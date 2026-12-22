# SPDX-License-Identifier: MIT OR Apache-2.0
"""Run Codex's stdio transport against a real loopback ERX agent with synthetic work."""

import asyncio
import secrets
import socket
import sys
import unittest
from contextlib import asynccontextmanager
from pathlib import Path
from unittest.mock import patch

import httpx
import uvicorn
from a2a import types
from google.protobuf.json_format import ParseDict
from mcp import ClientSession, StdioServerParameters
from mcp.client.stdio import stdio_client

from erfora_agent import server
from erfora_agent.transport import Unavailable


@asynccontextmanager
async def loopback(read, token):
    with socket.socket() as sock:
        sock.bind(("127.0.0.1", 0))
        origin = f"http://127.0.0.1:{sock.getsockname()[1]}"
        http = uvicorn.Server(uvicorn.Config(
            server.create_app(origin, token, read), access_log=False, log_config=None,
            proxy_headers=False, lifespan="off", ws="none",
        ))
        running = asyncio.create_task(http.serve(sockets=[sock]))
        try:
            async with asyncio.timeout(10):
                while not http.started:
                    if running.done():
                        raise RuntimeError("The private agent stopped before serving requests.")
                    await asyncio.sleep(0.01)
            yield origin
        finally:
            http.should_exit = True
            await running


class StdioDelegationTest(unittest.IsolatedAsyncioTestCase):
    async def test_review_focus_cancel_expiry_and_revocation(self):
        groups = [
            {"key": "stock_due", "name": "Transfers due", "domain": "Inventory",
             "priority": "due", "priority_rank": 1, "count": 4, "document_count": 4,
             "hint": "Check the scheduled transfers."},
            {"key": "sale_invoice", "name": "Orders to invoice", "domain": "Sales",
             "priority": "ready", "priority_rank": 2, "count": 7, "document_count": 7,
             "hint": "Review billable quantities."},
        ]
        revoked = False

        async def read():
            if revoked:
                raise Unavailable()
            return {"asOf": "2026-03-05", "groups": groups}

        token = secrets.token_urlsafe(32)
        async with asyncio.timeout(60), loopback(read, token) as origin:
            params = StdioServerParameters(
                command=sys.executable, args=["-m", "erfora_agent.codex"],
                cwd=str(Path(__file__).resolve().parents[1]),
                env={"ERFORA_A2A_URL": origin, "ERFORA_A2A_TOKEN": token},
            )
            async with (
                httpx.AsyncClient(base_url=origin, trust_env=False) as http,
                stdio_client(params) as streams,
                ClientSession(*streams[:2]) as client,
            ):
                card = await http.get("/.well-known/agent-card.json")
                card.raise_for_status()
                agent = ParseDict(card.json(), types.AgentCard())
                self.assertEqual(agent.supported_interfaces[0].url, origin)
                self.assertEqual(agent.skills[0].id, "operational-review")

                await client.initialize()
                tools = (await client.list_tools()).tools
                self.assertEqual({t.name for t in tools}, {"erfora_delegate", "erfora_task", "erfora_cancel"})

                async def call(name, **args):
                    reply = await client.call_tool(name, args)
                    self.assertFalse(reply.isError, name)
                    self.assertIsInstance(reply.structuredContent, dict)
                    ParseDict(reply.structuredContent, types.Task())
                    return reply.structuredContent

                pending = await call("erfora_delegate", review=True)
                task_id = pending["id"]
                self.assertEqual(pending["status"]["state"], "TASK_STATE_INPUT_REQUIRED")
                live = await http.get(f"/tasks/{task_id}", headers={
                    "Authorization": "Bearer " + token, "A2A-Version": "1.0",
                })
                live.raise_for_status()
                self.assertEqual(ParseDict(live.json(), types.Task()).id, task_id)

                # A handoff reads current work, even if it changed after the briefing.
                groups[1].update(count=5, document_count=5)
                focused = await call("erfora_delegate", operation="focus", key="sale_invoice",
                                     task_id=task_id, context_id=pending["contextId"])
                self.assertEqual(focused["id"], task_id)
                self.assertEqual(focused["status"]["state"], "TASK_STATE_COMPLETED")
                selected = focused["artifacts"][0]["parts"][0]["data"]["groups"]
                self.assertEqual(selected, [groups[1]])
                self.assertEqual(selected[0]["priority_rank"], 2)
                self.assertEqual(selected[0]["document_count"], 5)
                self.assertEqual(await call("erfora_task", task_id=task_id), focused)

                waiting = await call("erfora_delegate", review=True)
                canceled = await call("erfora_cancel", task_id=waiting["id"])
                self.assertEqual(canceled["status"]["state"], "TASK_STATE_CANCELED")
                self.assertNotIn("artifacts", canceled)
                self.assertEqual(await call("erfora_task", task_id=waiting["id"]), canceled)

                with patch.object(server, "LIFETIME", 0):
                    expired = await call("erfora_delegate")
                gone = await client.call_tool("erfora_task", {"task_id": expired["id"]})
                self.assertTrue(gone.isError)
                self.assertFalse(gone.structuredContent)
                revoked = True
                denied = await client.call_tool("erfora_task", {"task_id": task_id})
                self.assertTrue(denied.isError)
                self.assertFalse(denied.structuredContent)


if __name__ == "__main__":
    unittest.main()
