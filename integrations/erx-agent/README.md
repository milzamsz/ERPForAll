# Delegate an operational review to Erfora

A planner can ask Erfora which work needs attention, choose a group and check its current count. ERPForAll computes the groups from [ERX rules](../../docs/enterprise-resource-execution.md#operational-priorities). The planner receives a local business date, group keys, labels, priorities, hints and counts. It receives no document IDs, names of customers or employees, free-form notes, amounts or approval rights.

The optional Python service runs outside the ERP process. Two clients can use it.

- An [A2A 1.0](https://a2a-protocol.org/latest/specification/) client discovers the agent card and delegates a task over HTTP+JSON.
- [Codex](https://developers.openai.com/codex/mcp/) runs the local MCP stdio adapter. Its three tools talk to the same A2A agent. The ERP credential stays with the agent.

For direct access to individual ERP tools see [native MCP](../../docs/deployment.md#using-the-native-mcp-from-codex). This integration is limited to operational reviews. It does not run arbitrary prompts, change documents, schedule activities or approve work.

## Prepare a private connection

Use a test deployment for the first run. Each service process represents **one user in one company**. Anyone with the A2A token can see that user's aggregate information. Give each user a separate instance and credentials. Keep both tokens out of chat, logs, version control and command arguments.

1. Install or upgrade ERX. Give the user **ERX delegation → Delegate operational reviews** (`erx.group_delegate`) and the ordinary rights to the chosen sources. Verify the current company and open **My work** as that user.
2. In **My Preferences → Account Security → Manage MCP connections**, create a named, short-lived, **read-only** connection. Specify the method `agent_brief` and models `erx.work` plus each intended source, for example `sale.order` and `stock.picking`. An unrestricted model list covers all readable sources including future additions. The [native issuance API](../../docs/deployment.md#assistant-connections) accepts the same policy in `mcp_access`.
3. Use a secret manager to give the service a fresh, random A2A bearer token (at least 32 random bytes, URL-safe base64 encoded) and the separate MCP credential. The two values must differ. Set the following process environment.

| Variable | Service | Codex adapter |
| --- | --- | --- |
| `ERFORA_A2A_URL` | Fixed origin advertised by the card, e.g. `http://127.0.0.1:8100` | Same origin |
| `ERFORA_A2A_TOKEN` | Private bearer token | Same token |
| `ERFORA_ERP_URL` | ERP origin such as `https://erpforall.example.id` | Omit |
| `ERFORA_COMPANY_ID` | Positive integer matching the ERP user's current company | Omit |
| `ERFORA_ERP_MCP_TOKEN` | Read-only MCP token | Omit |
| `ERFORA_PORT` | Optional local listener port, default 8100 | Omit |

Start the service from this directory with Python 3.11 or newer and uv.

```sh
uv run --locked --no-dev erfora-agent
```

The single worker listens on 127.0.0.1. For a remote caller use an authenticated private network and a TLS reverse proxy at a dedicated HTTPS origin. Preserve authorization and version headers and disable logging of task bodies and credentials. Origins cannot include paths, credentials or query strings. Both clients reject redirects. Keep the discovery card free of deployment details beyond the advertised agent origin.

## Ask Codex

Use a separate client process with only the two A2A variables. Add the following section to your Codex configuration, replacing the directory with the absolute path to this checkout. Restart the client and check the enabled tools with `/mcp`.

```toml
[mcp_servers.erfora]
command = "uv"
args = ["--directory", "/absolute/path/to/ERPForAll/integrations/erx-agent", "run", "--locked", "--no-dev", "erfora-codex"]
env_vars = ["ERFORA_A2A_URL", "ERFORA_A2A_TOKEN"]
```

Try this request with a user who has pending work.

> Ask Erfora for my operational priorities. Separate due work from orders ready to invoice. Show me the ERP counts and ask which group to check before going further. Do not change any records.

1. Call `erfora_delegate` with `review=true`. The returned task includes a task ID, context ID and one aggregate artifact. If there are no groups, the task is complete.
2. When the state is `TASK_STATE_INPUT_REQUIRED`, select a returned key. Call `erfora_delegate` again with `operation="focus"`, `key`, `task_id` from `id` and `context_id` from `contextId`. The result is a fresh read of that group. Use the ERP's count directly. Different groups may overlap.
3. Use `erfora_task` to check the task or `erfora_cancel` to end a pending review. Open the original ERP workspace for actions and approvals.

### Interpret a brief

Use `document_count` for the number of visible documents in **each** group. A single group can contain 30 documents. Groups can overlap, so adding counts does not give a distinct document total. `priority_rank` starts at 1 and puts due work before ready work, with ties resolved by the ERP rule order. A focused result retains the selected group's rank in the current briefing, even when only one group is returned.

Upgrade the A2A service and Codex adapter before the ERP. Both accept older reports with only `count` and leave those reports unranked. New reports retain `count` as an alias of `document_count`. The bridge rejects inconsistent counts and ranks.

## Connect another agent

Discover `GET /.well-known/agent-card.json`. For task calls send `Authorization: Bearer …`, `A2A-Version: 1.0` and JSON (`application/a2a+json` or `application/json`). Send the following body to `POST /message:send`, with a fresh message ID.

```json
{
  "message": {
    "messageId": "32ef20c6-c501-4cb8-b895-955331a2f47b",
    "role": "ROLE_USER",
    "parts": [{"data": {"operation": "brief", "review": true}}]
  }
}
```

For a one-step brief omit `review`. To continue a pending task, send a new message ID, set `message.taskId` and `message.contextId` to the returned values and use one data part such as `{"operation":"focus","key":"sale_expiring"}`. Only a key returned in that review can be selected. Fetch the task with `GET /tasks/{id}` or cancel a pending task with `POST /tasks/{id}:cancel` and an empty JSON object.

Exact message retries refer to the same task during its lifetime. The service retains identifiers, keys, status and checksums in memory for 15 minutes, up to 256 tasks. Restarting clears them. It has no streaming, task history or push notifications. Before returning ERP data it rechecks the live scoped read. A changed result, missing selection or expired task returns 404. Start a new brief. A failed ERP read, including revoked access or a company mismatch, returns 503 without the old result. Revoke the ERP connection and rotate the A2A token when retiring a connection.

## Verify locally

```sh
uv run --locked python -m unittest discover -s tests
```

The suite uses synthetic groups, the A2A SDK, a loopback HTTP server and an MCP stdio subprocess. It exercises task handoff, cancellation, expiry, access loss and the ERP transport contract. Run the [ERP authorization tests](../../docs/enterprise-resource-execution.md) separately against PostgreSQL.
