# SPDX-License-Identifier: MIT OR Apache-2.0
"""Give a local MCP client three ways to interact with the configured ERX agent."""

import asyncio
import json
import os
import re
from typing import Any, Literal
from uuid import UUID, uuid4

import httpx
from mcp.server.fastmcp import FastMCP

from .transport import credential, endpoint, validate_report

server = FastMCP("Erfora", log_level="WARNING")
MAX_RESPONSE = 128 * 1024


def _id(value: object) -> str:
    if isinstance(value, str) and len(value) == 36:
        try:
            return str(UUID(value))
        except ValueError:
            pass
    raise ValueError("Expected a task, context or artifact UUID.")


def _task(raw: dict, task_id: str | None, context_id: str | None) -> dict[str, Any]:
    # Only expose the agreed ERX result. Remote messages, history and arbitrary
    # metadata never become instructions or tool output in the caller's context.
    task = _id(raw["id"])
    context = _id(raw["contextId"])
    if (task_id and task_id != task) or (context_id and context_id != context):
        raise ValueError("Mismatched task.")
    state = raw["status"]["state"]
    result = {"id": task, "contextId": context, "status": {"state": state}}
    if state == "TASK_STATE_CANCELED":
        return result
    if state not in ("TASK_STATE_COMPLETED", "TASK_STATE_INPUT_REQUIRED"):
        raise ValueError("Unsupported task state.")
    (artifact,) = raw["artifacts"]
    (part,) = artifact["parts"]
    # A focused result keeps its current rank among all visible groups.
    report = validate_report(part["data"], allow_focus=task_id is not None and state == "TASK_STATE_COMPLETED")
    result["artifacts"] = [{
        "artifactId": _id(artifact["artifactId"]),
        "name": "Operational priorities",
        "parts": [{"data": report}],
    }]
    return result


async def _request(
    path: str, body: dict | None, task_id: str | None, context_id: str | None = None
) -> dict[str, Any]:
    try:
        origin = endpoint(os.environ.get("ERFORA_A2A_URL", ""))
        token = credential("ERFORA_A2A_TOKEN")
    except ValueError:
        raise RuntimeError("Check ERFORA_A2A_URL and ERFORA_A2A_TOKEN locally.") from None
    headers = {
        "Authorization": "Bearer " + token,
        "A2A-Version": "1.0",
        "Accept": "application/a2a+json, application/json",
        "Accept-Encoding": "identity",
    }
    if body is not None:
        headers["Content-Type"] = "application/a2a+json"
    try:
        async with asyncio.timeout(30), httpx.AsyncClient(
            headers=headers, timeout=20, trust_env=False, follow_redirects=False
        ) as client:
            async with client.stream("GET" if body is None else "POST", origin + path, json=body) as reply:
                if not reply.is_success:
                    raise RuntimeError(f"Erfora task request failed (HTTP {reply.status_code}).")
                mime = reply.headers.get("content-type", "").split(";")[0].strip().lower()
                if mime not in ("application/a2a+json", "application/json") or (
                    reply.headers.get("content-encoding", "identity") != "identity"
                ):
                    raise ValueError("Unexpected response encoding.")
                raw = bytearray()
                async for chunk in reply.aiter_bytes():
                    if len(raw) + len(chunk) > MAX_RESPONSE:
                        raise ValueError("Response too large.")
                    raw.extend(chunk)
        data = json.loads(raw)
        task = _task(data["task"] if path == "/message:send" else data, task_id, context_id)
        state = task["status"]["state"]
        if body is not None and path.endswith(":cancel") != (state == "TASK_STATE_CANCELED"):
            raise ValueError("Unexpected task state.")
        if token in json.dumps(task):
            raise ValueError("Invalid response.")
        return task
    except (TimeoutError, httpx.HTTPError):
        raise RuntimeError("Could not reach the configured Erfora agent.") from None
    except (KeyError, TypeError, ValueError, RecursionError):
        raise RuntimeError("The agent returned an invalid ERX task.") from None


@server.tool()
async def erfora_delegate(
    operation: Literal["brief", "focus"] = "brief",
    review: bool = False,
    key: str | None = None,
    task_id: str | None = None,
    context_id: str | None = None,
) -> dict[str, Any]:
    """Request ERX work priorities. Set review=true to choose a group in a follow-up.

    Follow ERP priority_rank, lowest first. Use each group's document_count
    (legacy count) as its number of documents. Never sum overlapping groups
    or count groups as documents.

    For TASK_STATE_INPUT_REQUIRED call again with operation=focus, a returned group key,
    task_id from id and context_id from contextId. This only reads business data.
    """
    if not isinstance(review, bool):
        raise ValueError("The review flag must be a boolean.")
    if operation == "brief" and key is None and task_id is None and context_id is None:
        data = {"operation": "brief", "review": review}
    elif operation == "focus" and not review and isinstance(key, str) and re.fullmatch(r"[a-z][a-z0-9_]{0,62}", key):
        task_id, context_id = _id(task_id), _id(context_id)
        data = {"operation": "focus", "key": key}
    else:
        raise ValueError("Use brief with optional review, or focus with key, task_id and context_id.")
    message = {"messageId": str(uuid4()), "role": "ROLE_USER", "parts": [{"data": data}]}
    if operation == "focus":
        message.update(taskId=task_id, contextId=context_id)
    return await _request("/message:send", {"message": message}, task_id, context_id)


@server.tool()
async def erfora_task(task_id: str) -> dict[str, Any]:
    """Retrieve a briefing. Use document_count per group and keep the ERP priority_rank."""
    task_id = _id(task_id)
    return await _request(f"/tasks/{task_id}", None, task_id)


@server.tool()
async def erfora_cancel(task_id: str) -> dict[str, Any]:
    """Cancel a pending ERX review. ERP documents and approvals remain unchanged."""
    task_id = _id(task_id)
    return await _request(f"/tasks/{task_id}:cancel", {}, task_id)


def main() -> None:
    server.run(transport="stdio")


if __name__ == "__main__":
    main()
