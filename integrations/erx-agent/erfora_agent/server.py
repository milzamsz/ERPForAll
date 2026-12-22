# SPDX-License-Identifier: MIT OR Apache-2.0
"""Private, single-identity A2A 1.0 agent for operational reviews."""
import asyncio
import hashlib
import hmac
import json
import os
import time
from dataclasses import dataclass
from uuid import uuid4

import uvicorn
from starlette.applications import Starlette
from starlette.requests import Request
from starlette.responses import JSONResponse
from starlette.routing import Route

from .transport import Erp, Unavailable, credential, endpoint, validate_report

MIME = "application/a2a+json"
PENDING = "TASK_STATE_INPUT_REQUIRED"
COMPLETE = "TASK_STATE_COMPLETED"
CANCELED = "TASK_STATE_CANCELED"
LIMIT = 256
LIFETIME = 900


def card(origin):
    return {
        "name": "Erfora Operations",
        "description": "Review company work visible to a single delegated ERP user.",
        "version": "0.1.0",
        "supportedInterfaces": [{"url": origin, "protocolBinding": "HTTP+JSON", "protocolVersion": "1.0"}],
        "capabilities": {"streaming": False, "pushNotifications": False},
        "securitySchemes": {"access": {"httpAuthSecurityScheme": {"scheme": "Bearer"}}},
        "securityRequirements": [{"schemes": {"access": {"list": []}}}],
        "defaultInputModes": ["application/json"],
        "defaultOutputModes": ["application/json", "text/plain"],
        "skills": [{
            "id": "operational-review", "name": "Review operational priorities",
            "description": "Send one data part with operation brief. With review true, continue "
                           "the same task and context using operation focus and a returned group key. "
                           "Follow priority_rank, lowest first. Use document_count per group. "
                           "Groups can overlap.",
            "tags": ["erp", "erx", "operations"],
            "examples": ['{"operation":"brief","review":true}', '{"operation":"focus","key":"stock_ready"}'],
        }],
    }


class Fault(Exception):
    def __init__(self, code, reason, message):
        self.code, self.reason, self.message = code, reason, message


def invalid():
    return Fault(400, "INVALID_PARAMS", "Expected a structured ERX brief or focus request.")


def missing():
    return Fault(404, "TASK_NOT_FOUND", "Task unavailable. Start a new briefing.")


def digest(data):
    return hashlib.sha256(json.dumps(data, sort_keys=True, separators=(",", ":")).encode()).digest()


@dataclass(frozen=True)
class Entry:
    # No ERP results, tokens or incoming text are kept in the task store.
    context: str
    expires: float
    state: str
    keys: tuple[str, ...]
    checksum: bytes
    messages: dict[str, bytes]
    artifact: str


def render(task_id, entry, report=None):
    status = {"state": entry.state}
    task = {"id": task_id, "contextId": entry.context, "status": status}
    if entry.state == PENDING:
        status["message"] = {
            "role": "ROLE_AGENT", "messageId": entry.artifact, "taskId": task_id,
            "contextId": entry.context,
            "parts": [{"text": "Choose a returned work group key to review, or cancel this task."}],
        }
    if report is not None:
        task["artifacts"] = [{"artifactId": entry.artifact, "name": "Operational priorities",
                              "parts": [{"data": report}]}]
    return task


def selection(report, key):
    return {"asOf": report["asOf"], "groups": [r for r in report["groups"] if r["key"] == key]}


class Reviews:
    """Bounded one-worker store. Reauthorize every response that includes ERP data."""
    def __init__(self, read):
        self.read = read
        self.tasks = {}

    def expire(self):
        now = time.monotonic()
        self.tasks = {k: v for k, v in self.tasks.items() if v.expires > now}

    def find(self, task_id):
        self.expire()
        if task_id not in self.tasks:
            raise missing()
        return self.tasks[task_id]

    async def get(self, task_id):
        entry = self.find(task_id)
        if entry.state == CANCELED:
            return render(task_id, entry)
        live = await self.read()
        if entry is not self.find(task_id):
            raise missing()
        if len(entry.messages) == 2:
            live = selection(live, entry.keys[0])
        if digest(live) != entry.checksum:
            raise missing()
        return render(task_id, entry, live)

    def cancel(self, task_id):
        entry = self.find(task_id)
        if entry.state != PENDING:
            raise Fault(400, "TASK_NOT_CANCELABLE", "Only pending reviews can be canceled.")
        self.tasks[task_id] = Entry(entry.context, entry.expires, CANCELED, (), b"", entry.messages, "")
        return render(task_id, self.tasks[task_id])

    def replay(self, message_id, signature):
        self.expire()
        for task_id, entry in self.tasks.items():
            if message_id in entry.messages:
                if entry.messages[message_id] != signature:
                    raise invalid()
                return task_id
        return None

    async def send(self, message):
        if not isinstance(message, dict) or message.keys() - {"messageId", "role", "parts", "taskId", "contextId"}:
            raise invalid()
        if message.get("role") != "ROLE_USER":
            raise invalid()
        for field in ("messageId", "taskId", "contextId"):
            value = message.get(field)
            if field == "messageId" or field in message:
                if not isinstance(value, str) or not value.strip() or len(value) > 128:
                    raise invalid()
        parts = message.get("parts")
        if not isinstance(parts, list) or len(parts) != 1 or not isinstance(parts[0], dict):
            raise invalid()
        part = parts[0]
        if part.keys() - {"data", "mediaType"} or part.get("mediaType", "application/json") != "application/json":
            raise invalid()
        data = part.get("data")
        if not isinstance(data, dict):
            raise invalid()
        mid, signature = message["messageId"], digest(message)
        duplicate = self.replay(mid, signature)
        if duplicate:
            return await self.get(duplicate)
        if data.get("operation") == "brief":
            review = data.get("review", False)
            if type(review) is not bool or data.keys() - {"operation", "review"} or "taskId" in message or "contextId" in message:
                raise invalid()
            if len(self.tasks) >= LIMIT:
                raise Fault(429, "RESOURCE_EXHAUSTED", "Too many active tasks.")
            live = await self.read()
            # An identical retry may have completed during the ERP query.
            duplicate = self.replay(mid, signature)
            if duplicate:
                return await self.get(duplicate)
            if len(self.tasks) >= LIMIT:
                raise Fault(429, "RESOURCE_EXHAUSTED", "Too many active tasks.")
            state = PENDING if review and live["groups"] else COMPLETE
            task_id = str(uuid4())
            entry = Entry(str(uuid4()), time.monotonic() + LIFETIME, state,
                          tuple(r["key"] for r in live["groups"]), digest(live), {mid: signature}, str(uuid4()))
        elif data.get("operation") == "focus" and data.keys() == {"operation", "key"}:
            task_id = message.get("taskId")
            prior = self.find(task_id)
            if prior.context != message.get("contextId"):
                raise missing()
            if prior.state != PENDING or data["key"] not in prior.keys:
                raise invalid()
            live = selection(await self.read(), data["key"])
            duplicate = self.replay(mid, signature)
            if duplicate:
                return await self.get(duplicate)
            if prior is not self.find(task_id) or not live["groups"]:
                raise missing()
            entry = Entry(prior.context, prior.expires, COMPLETE, (data["key"],), digest(live),
                          {**prior.messages, mid: signature}, str(uuid4()))
        else:
            raise invalid()
        self.tasks[task_id] = entry
        return render(task_id, entry, live)


def response(value, code=200):
    return JSONResponse(value, status_code=code, media_type=MIME, headers={"Cache-Control": "private, no-store"})


def failure(fault):
    detail = {"@type": "type.googleapis.com/google.rpc.ErrorInfo",
              "reason": fault.reason, "domain": "a2a-protocol.org"}
    reply = response({"error": {"code": fault.code, "message": fault.message, "details": [detail]}}, fault.code)
    if fault.code == 401:
        reply.headers["WWW-Authenticate"] = "Bearer"
    return reply


async def body(request):
    if request.headers.get("content-type", "").split(";")[0].lower() not in (MIME, "application/json"):
        raise Fault(415, "CONTENT_TYPE_NOT_SUPPORTED", "Expected an A2A JSON request.")
    buffer = bytearray()
    async for chunk in request.stream():
        buffer.extend(chunk)
        if len(buffer) > 8192:
            raise Fault(413, "INVALID_PARAMS", "Request too large.")
    try:
        result = json.loads(buffer or b"{}")
    except (ValueError, RecursionError):
        raise invalid() from None
    if not isinstance(result, dict):
        raise invalid()
    return result


def create_app(origin, token, read):
    public = card(endpoint(origin))

    async def verified():
        try:
            report = validate_report(await read())
            if token in json.dumps(report):
                raise Unavailable()
            return report
        except (ValueError, TypeError):
            raise Unavailable() from None

    reviews = Reviews(verified)

    async def discover(request):
        return JSONResponse(public)

    async def handle(request: Request):
        try:
            supplied = request.headers.getlist("authorization")
            if len(supplied) != 1 or not hmac.compare_digest(supplied[0].encode(), ("Bearer " + token).encode()):
                raise Fault(401, "UNAUTHENTICATED", "Private connection required.")
            if request.headers.getlist("a2a-version") not in ([], ["1.0"]):
                raise Fault(400, "VERSION_NOT_SUPPORTED", "Use A2A version 1.0.")
            task_id = request.path_params.get("task_id")
            if request.method == "GET":
                history = request.query_params.get("historyLength", "0")
                if (set(request.query_params) - {"historyLength"}
                        or len(request.query_params.getlist("historyLength")) > 1
                        or not history.isascii() or not history.isdecimal()
                        or len(history) > 10 or int(history) > 2**31 - 1):
                    raise invalid()
                return response(await reviews.get(str(task_id)))
            if request.method != "POST" or request.query_params:
                raise invalid()
            payload = await asyncio.wait_for(body(request), timeout=5)
            if task_id is not None:
                if payload and payload != {"id": str(task_id)}:
                    raise invalid()
                return response(reviews.cancel(str(task_id)))
            if payload.keys() - {"message", "configuration"}:
                raise invalid()
            config = payload.get("configuration", {})
            if (not isinstance(config, dict)
                    or config.keys() - {"acceptedOutputModes", "returnImmediately", "historyLength"}
                    or type(config.get("returnImmediately", False)) is not bool
                    or type(config.get("historyLength", 0)) is not int
                    or not 0 <= config.get("historyLength", 0) < 2**31):
                raise invalid()
            modes = config.get("acceptedOutputModes", [])
            if (not isinstance(modes, list) or not all(isinstance(mode, str) for mode in modes)
                    or (modes and "application/json" not in modes)):
                raise Fault(415, "CONTENT_TYPE_NOT_SUPPORTED", "Operational results require application/json.")
            return response({"task": await reviews.send(payload.get("message"))})
        except Fault as error:
            return failure(error)
        except (Unavailable, TimeoutError):
            return failure(Fault(503, "UNAVAILABLE", "ERP could not verify access and current data."))

    return Starlette(routes=[
        Route("/.well-known/agent-card.json", discover),
        Route("/message:send", handle, methods=["POST"]),
        Route("/tasks/{task_id:uuid}:cancel", handle, methods=["POST"]),
        Route("/tasks/{task_id:uuid}", handle, methods=["GET"]),
    ])


def main():
    downstream = credential("ERFORA_A2A_TOKEN")
    upstream = credential("ERFORA_ERP_MCP_TOKEN")
    if hmac.compare_digest(downstream, upstream):
        raise ValueError("Use separate credentials for A2A and ERP.")
    erp = Erp(os.environ["ERFORA_ERP_URL"], upstream, int(os.environ["ERFORA_COMPANY_ID"]))
    app = create_app(os.environ["ERFORA_A2A_URL"], downstream, erp)
    uvicorn.run(app, host="127.0.0.1", port=int(os.environ.get("ERFORA_PORT", "8100")),
                access_log=False, proxy_headers=False, limit_concurrency=24)


if __name__ == "__main__":
    main()
