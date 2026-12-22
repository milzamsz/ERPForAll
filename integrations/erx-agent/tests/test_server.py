# SPDX-License-Identifier: MIT OR Apache-2.0
"""A2A interoperation, authorization, replay and concurrent task updates."""
import asyncio
import secrets
import unittest
from unittest.mock import AsyncMock, patch
from uuid import uuid4

import httpx
from a2a import types
from a2a.client.transports.rest import RestTransport
from google.protobuf.json_format import ParseDict

from erfora_agent import server


def message(operation="brief", **fields):
    return {
        "messageId": str(uuid4()), "role": "ROLE_USER",
        "parts": [{"data": {"operation": operation, **fields}}],
    }


class AgentTest(unittest.IsolatedAsyncioTestCase):
    async def asyncSetUp(self):
        self.origin = "http://127.0.0.1:8100"
        self.token = secrets.token_urlsafe(32)
        self.report = {"asOf": "2026-03-05", "groups": [
            {"key": "stock_due", "domain": "Inventory", "name": "Transfers due",
             "priority": "due", "count": 4, "hint": "Review the transfers."},
        ]}
        self.read = AsyncMock(return_value=self.report)
        app = server.create_app(self.origin, self.token, self.read)
        self.client = await self.enterAsyncContext(httpx.AsyncClient(
            transport=httpx.ASGITransport(app=app), base_url=self.origin,
            headers={"Authorization": "Bearer " + self.token, "A2A-Version": "1.0"},
        ))

    async def send(self, msg, **config):
        return await self.client.post("/message:send", json={"message": msg, "configuration": config})

    async def test_a2a_sdk_can_send_get_and_cancel(self):
        card = await self.client.get("/.well-known/agent-card.json")
        self.assertFalse(self.token in card.text)
        sdk = RestTransport(self.client, ParseDict(card.json(), types.AgentCard()), self.origin)
        reply = await sdk.send_message(ParseDict({
            "message": message(review=True),
            "configuration": {"acceptedOutputModes": ["application/json"], "returnImmediately": False},
        }, types.SendMessageRequest()))
        task = await sdk.get_task(types.GetTaskRequest(id=reply.task.id, history_length=1))
        self.assertEqual(task, reply.task)
        canceled = await sdk.cancel_task(types.CancelTaskRequest(id=task.id))
        self.assertEqual(canceled.status.state, types.TaskState.TASK_STATE_CANCELED)
        self.assertFalse(canceled.artifacts)

    async def test_no_read_before_authorization_and_validation(self):
        for headers, code in [
            ({"Authorization": ""}, 401),
            ({"A2A-Version": "0.3"}, 400),
            ({"Content-Type": "text/plain"}, 415),
        ]:
            reply = await self.client.post("/message:send", json={"message": message()}, headers=headers)
            self.assertEqual(reply.status_code, code)
        for data in (message("post"), message(company=2), message(review=1),
                     dict(message(), metadata={"context": {}})):
            self.assertEqual((await self.send(data)).status_code, 400)
        for config in ({"historyLength": -1}, {"returnImmediately": 1}, {"acceptedOutputModes": ["text/plain"]}):
            self.assertGreaterEqual((await self.send(message(), **config)).status_code, 400)
        self.assertEqual((await self.send(message(key="x" * 8192))).status_code, 413)
        self.read.assert_not_awaited()

    async def test_replay_is_bound_to_body_and_current_data(self):
        msg = message()
        task = (await self.send(msg)).json()["task"]
        self.assertEqual((await self.send(msg)).json()["task"], task)
        self.assertEqual((await self.send(dict(message(review=True), messageId=msg["messageId"]))).status_code, 400)
        self.report["groups"][0]["count"] += 1
        self.assertEqual((await self.send(msg)).status_code, 404)
        self.assertEqual((await self.client.get("/tasks/" + task["id"])).status_code, 404)
        self.assertEqual((await self.client.post("/tasks/" + task["id"] + ":cancel", json={})).status_code, 400)

    async def test_cancel_during_read_wins_and_invalid_context_never_reads(self):
        task = (await self.send(message(review=True))).json()["task"]
        msg = dict(message("focus", key="stock_due"), taskId=task["id"], contextId=task["contextId"])
        self.assertEqual((await self.send(dict(msg, contextId=str(uuid4())))).status_code, 404)
        bad = dict(message("focus", key="finance_payable"), taskId=task["id"], contextId=task["contextId"])
        self.assertEqual((await self.send(bad)).status_code, 400)
        self.read.assert_awaited_once()
        started, resume = asyncio.Event(), asyncio.Event()

        async def delayed():
            started.set()
            await resume.wait()
            return self.report

        self.read.side_effect = delayed
        path = "/tasks/" + task["id"]
        async with asyncio.timeout(5):
            focus = asyncio.create_task(self.send(msg))
            await started.wait()
            self.assertEqual((await self.client.post(path + ":cancel", json={})).status_code, 200)
            resume.set()
            self.assertEqual((await focus).status_code, 404)
            self.assertNotIn("artifacts", (await self.client.get(path)).json())

    async def test_reject_unexpected_output_and_apply_capacity(self):
        self.report["groups"][0]["name"] = self.token
        denied = await self.send(message())
        self.assertEqual(denied.status_code, 503)
        self.assertFalse(self.token in denied.text)
        self.report["groups"] = []
        with patch.object(server, "LIMIT", 1):
            result = (await self.send(message(review=True))).json()["task"]
            self.assertEqual(result["status"]["state"], server.COMPLETE)
            self.assertEqual((await self.send(message())).status_code, 429)
