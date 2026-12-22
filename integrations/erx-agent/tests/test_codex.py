# SPDX-License-Identifier: MIT OR Apache-2.0
"""Check the Codex tool contract without an external agent or ERP credentials."""

import json
import os
import unittest
from unittest.mock import patch
from uuid import UUID, uuid4

import httpx
from httpx import AsyncClient

from erfora_agent import codex


class CodexTest(unittest.IsolatedAsyncioTestCase):
    def setUp(self):
        self.origin = "http://127.0.0.1:8100"
        self.token = uuid4().hex + uuid4().hex
        self.enterContext(patch.dict(os.environ, {
            "ERFORA_A2A_TOKEN": self.token, "ERFORA_A2A_URL": self.origin,
        }))
        self.enterContext(patch.object(httpx, "AsyncClient", self.client))
        self.requests = []
        self.task_id, self.context_id = str(uuid4()), str(uuid4())
        self.group = {
            "key": "stock_ready", "name": "Transfers ready", "domain": "Inventory",
            "priority": "ready", "count": 7, "hint": "Check the stock transfers.",
        }
        self.report = {"asOf": "2026-03-05", "groups": [self.group]}
        self.task = {
            "id": self.task_id,
            "contextId": self.context_id,
            "status": {"state": "TASK_STATE_COMPLETED"},
            "artifacts": [{
                "artifactId": str(uuid4()), "name": "Operational priorities",
                "parts": [{"data": self.report}],
            }],
        }
        self.reply = httpx.Response(200, json={"task": self.task})

    def client(self, **kwargs):
        self.assertIs(kwargs["trust_env"], False)
        self.assertIs(kwargs["follow_redirects"], False)
        return AsyncClient(transport=httpx.MockTransport(self.handle), **kwargs)

    def handle(self, request):
        self.assertTrue(request.headers["authorization"] == "Bearer " + self.token)
        self.assertEqual(request.headers["a2a-version"], "1.0")
        self.assertIn("application/a2a+json", request.headers["accept"])
        self.assertTrue(str(request.url).startswith(self.origin + "/"))
        self.requests.append((request.method, request.url.path))
        if request.method == "POST":
            self.assertEqual(request.headers["content-type"], "application/a2a+json")
            self.body = json.loads(request.content)
        else:
            self.assertFalse(request.content)
        return self.reply

    async def test_tool_surface_and_complete_brief(self):
        tools = await codex.server.list_tools()
        self.assertEqual({tool.name for tool in tools}, {"erfora_delegate", "erfora_task", "erfora_cancel"})
        self.assertEqual(await codex.erfora_delegate(), self.task)
        self.assertEqual(self.requests, [("POST", "/message:send")])
        message = self.body["message"]
        self.assertEqual(message["role"], "ROLE_USER")
        self.assertEqual(message["parts"], [{"data": {"operation": "brief", "review": False}}])
        self.assertNotIn("taskId", message)
        self.assertNotIn("contextId", message)

    async def test_focus_is_bound_to_the_returned_task_and_context(self):
        waiting = {**self.task, "status": {"state": "TASK_STATE_INPUT_REQUIRED"}}
        self.reply = httpx.Response(200, json={"task": waiting}, headers={"content-type": "application/a2a+json"})
        task = await codex.erfora_delegate(review=True)
        first = self.body["message"]
        self.assertTrue(first["parts"][0]["data"]["review"])
        self.reply = httpx.Response(200, json={"task": self.task})
        result = await codex.erfora_delegate(
            operation="focus", key="stock_ready", task_id=task["id"], context_id=task["contextId"],
        )
        self.assertEqual(result, self.task)
        follow_up = self.body["message"]
        self.assertNotEqual(UUID(first["messageId"]), UUID(follow_up["messageId"]))
        self.assertEqual(follow_up["taskId"], self.task_id)
        self.assertEqual(follow_up["contextId"], self.context_id)
        self.assertEqual(follow_up["parts"], [{"data": {"operation": "focus", "key": "stock_ready"}}])

    async def test_get_and_cancel_do_not_send_erp_commands(self):
        self.reply = httpx.Response(200, json={**self.task, "history": [{"text": "untrusted"}]})
        self.assertEqual(await codex.erfora_task(self.task_id), self.task)
        canceled = {"id": self.task_id, "contextId": self.context_id, "status": {"state": "TASK_STATE_CANCELED"}}
        self.reply = httpx.Response(200, json=canceled)
        self.assertEqual(await codex.erfora_cancel(self.task_id), canceled)
        self.assertEqual(self.body, {})
        self.assertEqual(self.requests, [("GET", f"/tasks/{self.task_id}"), ("POST", f"/tasks/{self.task_id}:cancel")])

    async def test_bad_arguments_never_reach_the_agent(self):
        for args in (
            {"operation": "pay"}, {"review": "yes"}, {"key": "stock_ready"},
            {"operation": "focus", "key": "stock_ready"},
            {"operation": "focus", "key": "../sales", "task_id": self.task_id, "context_id": self.context_id},
            {"operation": "focus", "key": ["stock_ready"], "task_id": self.task_id, "context_id": self.context_id},
            {"operation": "focus", "key": "stock_ready", "task_id": self.task_id,
             "context_id": self.context_id, "review": True},
        ):
            with self.assertRaises(ValueError):
                await codex.erfora_delegate(**args)
        with self.assertRaises(ValueError):
            await codex.erfora_cancel("../tasks")
        self.assertFalse(self.requests)

    async def test_untrusted_errors_and_mismatched_results_are_not_returned(self):
        for response in (
            httpx.Response(307, headers={"location": "https://erpforall.example.id/other"}),
            httpx.Response(403, json={"details": self.token}),
            httpx.Response(200, text="not a task"),
            httpx.Response(200, json={"extra": "x" * codex.MAX_RESPONSE, **self.task}),
            httpx.Response(200, json={**self.task, "id": str(uuid4())}),
            httpx.Response(200, json={**self.task, "status": {"state": "TASK_STATE_FAILED", "message": self.token}}),
        ):
            self.reply = response
            with self.assertRaises(RuntimeError) as error:
                await codex.erfora_task(self.task_id)
            self.assertTrue(self.token not in str(error.exception))

    async def test_conflicting_task_transitions_fail(self):
        with self.assertRaises(RuntimeError):
            await codex.erfora_delegate(
                operation="focus", key="stock_ready", task_id=self.task_id, context_id=str(uuid4()),
            )
        self.reply = httpx.Response(200, json=self.task)
        with self.assertRaises(RuntimeError):
            await codex.erfora_cancel(self.task_id)

    async def test_report_validation_and_credential_redaction(self):
        for change in ({"count": -1}, {"hint": self.token}):
            self.group.update(change)
            self.reply = httpx.Response(200, json=self.task)
            with self.assertRaises(RuntimeError) as error:
                await codex.erfora_task(self.task_id)
            self.assertTrue(self.token not in str(error.exception))
            self.group["count"] = 7
