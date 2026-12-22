# SPDX-License-Identifier: MIT OR Apache-2.0
"""The only permitted upstream operation is a live ERX briefing."""
import asyncio
import json
import os
import re
from datetime import date
from urllib.parse import urlsplit

import httpx

MCP_VERSION = "2025-11-25"
TOOL = "erx.work.agent_brief"


def endpoint(url: str) -> str:
    """Take a fixed origin from the operator. Never resolve addresses supplied in tasks."""
    if not url or not url.isascii() or any(c in url for c in "\\@?#%") or any(
        ord(c) <= 32 or ord(c) == 127 for c in url
    ):
        raise ValueError("Invalid service origin.")
    parsed = urlsplit(url)
    local = parsed.hostname in ("localhost", "127.0.0.1", "::1")
    if not parsed.hostname or parsed.path not in ("", "/") or parsed.port == 0 or (
        parsed.scheme != "https" and not (local and parsed.scheme == "http")
    ):
        raise ValueError("Use an HTTPS origin or a local loopback server.")
    return url.removesuffix("/")


def credential(name: str) -> str:
    value = os.environ.get(name, "")
    if not re.fullmatch(r"[A-Za-z0-9._~+/=-]{32,4096}", value):
        raise ValueError(f"Missing or invalid {name}.")
    return value


def validate_report(data: object, *, allow_focus: bool = False) -> dict:
    """Apply the aggregate-only contract on both sides of the agent boundary."""
    if not isinstance(data, dict) or data.keys() != {"asOf", "groups"}:
        raise ValueError("Invalid report.")
    day, groups = data["asOf"], data["groups"]
    if not isinstance(day, str) or date.fromisoformat(day).isoformat() != day:
        raise ValueError("Invalid date.")
    if not isinstance(groups, list) or len(groups) > 128:
        raise ValueError("Invalid work list.")
    labels = {"key", "priority", "domain", "name", "hint"}
    fields = labels | {"count"}
    # Keep legacy reports intact. Never infer a missing rank or mix contracts.
    ranked = any(isinstance(r, dict) and "priority_rank" in r for r in groups)
    if ranked:
        fields.update(("document_count", "priority_rank"))
    seen = set()
    ready = False
    for position, row in enumerate(groups, start=1):
        if not isinstance(row, dict) or row.keys() != fields:
            raise ValueError("Unexpected work fields.")
        if any(not isinstance(v, str) or not v.strip() or len(v) > 512 or not v.isprintable()
               for k, v in row.items() if k in labels):
            raise ValueError("Invalid label.")
        key = row["key"]
        if (not re.fullmatch(r"[a-z][a-z0-9_]{0,62}", key) or key in seen
                or row["priority"] not in ("due", "ready")
                or type(row["count"]) is not int or not 0 < row["count"] < 2**53):
            raise ValueError("Invalid work group.")
        if ranked:
            rank = row["priority_rank"]
            if (type(row["document_count"]) is not int or row["document_count"] != row["count"]
                    or type(rank) is not int or not 1 <= rank <= 128
                    or (rank != position and not (allow_focus and len(groups) == 1))
                    or (ready and row["priority"] == "due")):
                raise ValueError("Invalid ERP document count or priority rank.")
            ready = row["priority"] == "ready"
        seen.add(key)
    return data


class Unavailable(Exception):
    """The authenticated ERP did not confirm the result."""


class Erp:
    def __init__(self, origin: str, token: str, company: int):
        self.url = endpoint(origin) + "/erp/mcp"
        self._token = token
        if company <= 0:
            raise ValueError("Expected a company ID.")
        self.company = company

    async def _call(self, client, method, params, request_id):
        body = {"jsonrpc": "2.0", "method": method, "params": params}
        if request_id is not None:
            body["id"] = request_id
        async with client.stream("POST", self.url, json=body) as response:
            if request_id is None and response.status_code == 202:
                return None
            if (response.status_code != 200 or
                    response.headers.get("content-encoding", "identity") != "identity" or
                    response.headers.get("content-type", "").split(";")[0] != "application/json"):
                raise Unavailable()
            payload = bytearray()
            async for chunk in response.aiter_bytes():
                payload.extend(chunk)
                if len(payload) > 256 * 1024:
                    raise Unavailable()
            result = json.loads(payload)
            if result["jsonrpc"] != "2.0" or result["id"] != request_id or "error" in result:
                raise Unavailable()
            return result["result"]

    async def __call__(self) -> dict:
        headers = {"Authorization": "Bearer " + self._token, "MCP-Protocol-Version": MCP_VERSION,
                   "Accept": "application/json, text/event-stream", "Accept-Encoding": "identity"}
        try:
            async with asyncio.timeout(15), httpx.AsyncClient(
                headers=headers, timeout=12, follow_redirects=False, trust_env=False
            ) as client:
                init = await self._call(client, "initialize", {
                    "protocolVersion": MCP_VERSION, "capabilities": {},
                    "clientInfo": {"name": "erfora-agent", "version": "0.1.0"},
                }, 1)
                if init["protocolVersion"] != MCP_VERSION or "tools" not in init["capabilities"]:
                    raise Unavailable()
                await self._call(client, "notifications/initialized", {}, None)
                response = await self._call(client, "tools/call", {"name": TOOL, "arguments": {}}, 2)
            if response.get("isError", False) is not False:
                raise Unavailable()
            result = response["structuredContent"]
            source = result["source"]
            if (source["model"] != "erx.work" or source["method"] != "agent_brief"
                    or type(source["authenticated_company_id"]) is not int
                    or source["authenticated_company_id"] != self.company):
                raise Unavailable()
            report = validate_report(result["data"])
            if self._token in json.dumps(report):
                raise Unavailable()
            return report
        except (ValueError, TypeError, KeyError, AttributeError, RecursionError, TimeoutError, httpx.HTTPError):
            raise Unavailable() from None
