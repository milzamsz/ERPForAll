# Automation with Luau: server actions and scheduled actions

An administrator can automate work without compiling an addon: a **server action** runs a short script on the
records a user selected, and a **scheduled action** runs one on a timer. The scripts are written in
[Luau](https://luau.org), a sandboxed dialect of Lua. Both screens are under **Settings > Technical**, for the
*Settings Administration* group.

Work that must be fast, batched over many thousands of records, or shipped with an addon belongs in Rust instead:
see [Recurring jobs of an addon](development.md#recurring-jobs-of-an-addon).

## Server actions

**Settings > Technical > Actions > Server Actions.** Create one with:

| Field | Value |
|---|---|
| Name | What the Actions button shows |
| Model | The model whose records it runs on |
| Type | `Execute Code` |
| Binding Model | The same model, to offer the action on that model's lists and forms. Empty: not offered |
| Allowed Groups | Who may see and run it. Empty: anyone who may write the selected records |
| Code | The Luau script |

A bound action appears in the **Actions** button of the model: beside Print when records are selected in a list,
and in a form's header. It runs as the user who clicked, with that user's rights, inside one transaction: an
error in the script undoes everything it wrote.

## Scheduled actions

**Settings > Technical > Automation > Scheduled Actions.** A scheduled action is a server action plus a
schedule: name, model, type and code as above, then the interval (`Interval Number` × `Interval Type`) and the
next run. **Run Manually** runs it as soon as a worker is free. It runs as its *Scheduler User*, which is the
administrator who created it.

Only that user can change a scheduled action; another administrator is refused for now (running as someone
else needs an audited elevation that is not available yet). Its script is still editable by any administrator
under **Server Actions**, where every scheduled action has its own entry. The demo scheduled action was loaded
by the system, so that is where its script is changed.

Scheduled actions run on the background job queue, so at least one server needs the job runner
(`jobs_run_in_app = true`, see [Deployment](deployment.md#dedicating-a-server-job-runner)). After five failures
spread over a week or more, a scheduled action switches itself off.

A scheduled action has no selected records: `record` is `nil` and `records` is empty. The script searches for
what it works on.

## What a script can use

| Name | Meaning |
|---|---|
| `records` | The selected records, each `{id, model}`. At most 256 |
| `record` | The first of them, or `nil` |
| `env.uid` | The id of the user the script runs as |
| `env.context` (also `context`) | The request context |
| `env.search(model, domain [, limit])` | Records matching the domain, each `{id, model}`. `limit` is 1 to 256, default 256 |
| `env.read(model, ids, fields)` | One table per record with the fields asked for (1 to 32 fields) |
| `env.write(model, ids, values)` | Write `values` on the records |
| `env.create(model, values)` | Create a record; returns `{id, model}` |
| `env.unlink(model, ids)` | Delete the records |
| `env.ref("module.name")` | The record of an external id, as `{id, model}` |
| `log(text)` | Write a line to the server log (`erp::server_action`) |

Every `env.*` call goes through the ORM as the running user: access rules, record rules and field checks apply
exactly as for a click in the interface.

To make the client do something after the script, set the global `action` (or `return` the same table, not
both). The Actions button shows a notification; other results are refused there.

```lua
action = {
    type = "ir.actions.client",
    tag = "display_notification",
    params = { title = "Done", message = "3 contacts updated", type = "success" },  -- info, success, warning, danger
}
```

### Limits

A script that passes a limit stops with an error and its transaction is undone.

| Limit | Value |
|---|---|
| Source size | 256 KiB |
| Run time | 5 seconds |
| Interpreter steps | 10 million |
| Memory | 16 MiB |
| `env.*` and `log` calls per run | 1024 |
| Records per call, and selected records | 256 |
| Log text per run | 64 KiB |

The server runs one script worker per available processor. When all workers are busy, up to one
additional run per worker can wait in arrival order. The five-second limit includes the wait.
A full queue or a wait that reaches the deadline returns a busy error.

Only `math`, `string`, `table`, `utf8` and `bit32` are available, with the basic functions (`ipairs`, `pairs`,
`tostring`, `tonumber`, `assert`, `error`, `pcall`, ...). There is no file, network, clock or operating-system
access, and no `require`.

## Examples

**Mark the selected contacts that have no phone number** (server action on `res.partner`; this one ships with
the demo data):

```lua
local ids = {}
for _, r in ipairs(records) do
    table.insert(ids, r.id)
end

local flagged = {}
for _, r in ipairs(env.search("res.partner", {{"id", "in", ids}, {"phone", "=", false}})) do
    table.insert(flagged, r.id)
end
if #flagged > 0 then
    env.write("res.partner", flagged, {ref = "NO-PHONE"})
end

action = {
    type = "ir.actions.client",
    tag = "display_notification",
    params = { message = #flagged .. " of " .. #ids .. " selected contacts have no phone number." },
}
```

**Read fields and decide per record** (server action on `res.partner`): put the city in capitals.

```lua
for _, r in ipairs(records) do
    local row = env.read("res.partner", {r.id}, {"city"})[1]
    if row.city then
        env.write("res.partner", {r.id}, {city = string.upper(row.city)})
    end
end
```

**Nightly clean-up** (scheduled action on `res.partner`, every 1 day; also in the demo data): clear the mark once
a contact has a phone number.

```lua
local done = env.search("res.partner", {{"ref", "=", "NO-PHONE"}, {"phone", "!=", false}}, 256)
local ids = {}
for _, r in ipairs(done) do
    table.insert(ids, r.id)
end
if #ids > 0 then
    env.write("res.partner", ids, {ref = false})
end
log("cleared the NO-PHONE mark of " .. #ids .. " contacts")
```

A search returns at most 256 records, so a scheduled action over a larger set handles 256 per run and catches up
on the following runs.

## Try the demo

Create a database with demo data, sign in as the administrator and open **Contacts**. Select a few contacts,
choose **Actions > Flag contacts without a phone number**: a notification gives the count, and the Reference of
the contacts without a phone number becomes `NO-PHONE`. Give one of them a phone number, then open
**Settings > Technical > Automation > Scheduled Actions**, open *Clear the NO-PHONE mark...* and press
**Run Manually**: its Reference is cleared on the next worker pass.

## Not available yet

The `Duplicate Record` and `Send Webhook Notification` action types, server actions in the data files of a package addon,
and progress reporting from a Luau scheduled action.
