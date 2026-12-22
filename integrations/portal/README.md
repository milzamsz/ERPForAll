# Connect a custom customer portal

[ERPForAll](https://erfora.org/) · [Preview the customer portal](../../docs/showcase/current/customer-portal.jpg)

The [ERPForAll Portal](https://github.com/IndoERP/erpforall-portal) is a separate frontend. Select **Helpdesk** and, for careers, **Recruitment** in [Advanced setup](../../docs/install.md#guided-setup-and-database-manager) to explore the backend. A shared site also needs an [HTTPS deployment](../../docs/deployment.md#https-behind-a-reverse-proxy) and the corresponding portal gateway.

This directory covers the Helpdesk API. Use the [portal integration guide](https://github.com/IndoERP/erpforall-portal/blob/main/docs/integrasi.md) for the frontend and careers gateway. Configure [customer communication](../../docs/helpdesk.md#customer-communication) and [vacancy publication](../../docs/workforce.md#recruitment-and-onboarding) in ERPForAll.

## Sign-in and ticket routes

Serve the frontend on the ERP site's canonical HTTPS origin. The browser signs in at `/erp/login` and uses its HttpOnly session cookie for portal API calls. ERPForAll associates each ticket operation with the signed-in portal contact and company and checks the operation against that ticket. The frontend never needs the customer's password or a service API key. Keep anonymous website form integration credentials in the website backend.

The supplied Nginx gateway exposes eight Helpdesk operations under `/portal/api/v1/tickets/`. Include [routes.conf](nginx/routes.conf) in the existing `http` block and [api.conf](nginx/api.conf) in the canonical ERP `server` block. The server's primary `server_name` must be the exact public DNS name on standard HTTPS port 443. Its existing `/erp/` upstream must already pin the ERP database, overwrite trusted proxy headers and disable response caching. Put your frontend bundle under a separate path on that origin. Preserve the ERP login, external sign-in callback and logout handlers. Run `nginx -t` before reloading the gateway.

Every operation accepts a JSON object via POST. The browser supplies the same-origin Origin header. Send `Content-Type: application/json`; use `credentials: "same-origin"` and `cache: "no-store"`. Keep one client-generated UUID per submission and reuse it as the `Idempotency-Key` when retrying a write. To return a customer to a custom page after sign-in, set the top-level `portal_return_paths = ["/portal/tickets/"]` in the server configuration. Register each frontend path exactly, including its trailing slash. A customer with portal actions can return to that page with its query and fragment. Other frontend paths default to the built-in portal. Use the ERP logout flow to end it.

| Operation | JSON fields |
| --- | --- |
| `list` | `before_id` (use 0 for the first page and the returned cursor for the next) |
| `detail` | `ticket_id` |
| `history` | `ticket_id`, positive `before_id` from the preceding `before_event`. Returns `events` and the next `before_event` (0 ends pagination). |
| `file` | `ticket_id`, `file_id` from a public update of this ticket. For inline public files (no `attachment_id`), returns the file bytes as a base64 JSON string. |
| `create` | `team_id` from the customer's list response, `subject`, `body` |
| `reply` | `ticket_id`, `body`, `filename`, `content` (empty strings for a text-only reply, base64 for file content) |
| `reopen` | `ticket_id` |
| `rate` | `ticket_id`, `stars` |

```javascript
const response = await fetch("/portal/api/v1/tickets/list", {
  method: "POST",
  credentials: "same-origin",
  cache: "no-store",
  headers: { "Content-Type": "application/json" },
  body: JSON.stringify({ before_id: 0 }),
});
if (response.status === 401) {
  window.location.assign("/erp/login?" + new URLSearchParams({redirect: location.pathname + location.search + location.hash}));
} else if (response.ok) {
  const { tickets, teams, before_id } = await response.json();
  renderTickets(tickets, teams, before_id);
} else {
  showError(response.status);
}
```

Use the permissions on the ticket detail to decide which controls to show. The ERP rechecks access on each call. Register future customer-facing operations individually with their own contact and company policy before adding a gateway route. Candidate application status requires its own authenticated candidate-to-application relationship and a response restricted to candidate-visible fields.
