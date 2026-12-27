/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/// <reference types="node" />
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, expect, test, vi } from "vitest";
import { mcpConnections } from "../src/client/mcp-connections.js";
import type { RpcClient } from "../src/client/transport.js";
const item = { company_ids: [12], activity: [
  { at: "2026-12-03T10:00:00Z", company: 12, tool: "erp_search_read", outcome: "ok", reference: crypto.randomUUID() },
], id: 33, name: "Reporting", read_only: true, models: ["sale.order"], methods: ["search_read"],
  expires_at: "2027-01-15T08:00:00Z", expired: false, last_used_at: null };
function fixture() {
  let items: (typeof item)[] = [];
  const call = vi.fn(async (_: string, method: string, args: Record<string, unknown>) => {
    if (method === "erp_mcp_connections") return { db: "tenant", login: "viewer", items, next: null,
      companies: [{ id: 12, name: "Contoh" }], expires_at: item.expires_at };
    if (method === "erp_mcp_review") return [{ model: "sale.order", method: "write", policy: "Approval required" }];
    if (method === "erp_revoke_mcp_connection" && args["connection_id"] === 33) { items = []; return true; }
    throw new Error(method);
  });
  const view = mcpConnections({ rpc: { call } as unknown as RpcClient, context: {} });
  document.body.append(view.node);
  const click = (name: string) => {
    const found = [...view.node.querySelectorAll("button")].find(b => (b.getAttribute("aria-label") ?? b.textContent) === name && !b.hidden);
    if (!found) throw new Error(`Button not found: ${name}`);
    found.click();
  };
  const access = (value: string) => { const mode = view.node.querySelector("select")!; mode.value = value; mode.dispatchEvent(new Event("input", { bubbles: true })); };
  const type = (name: string, value: string) => { field(name).value = value; field(name).dispatchEvent(new Event("input", { bubbles: true })); };
  const problem = () => view.node.querySelector<HTMLElement>(".mcp-problem")!;
  const field = (name: string) => Array.from(view.node.querySelectorAll("label")).find(l => l.textContent?.startsWith(name))!.querySelector("input")!;
  return { ...view, click, field, access, type, problem, call, add: () => { items = [item]; } };
}
afterEach(() => { document.body.replaceChildren(); vi.unstubAllGlobals(); vi.restoreAllMocks(); });

test("the owner creates a read-only scoped connection, copies the token once, and explicitly revokes by id", async () => {
  const v = fixture();
  const token = crypto.randomUUID();
  const writeText = vi.fn(async () => undefined);
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  const fetcher = vi.fn(async (_url: string, options: RequestInit) => {
    const args = JSON.parse(String(options.body));
    expect(args.mcp_access).toEqual({ read_only: true, company_ids: [12], expires_at: item.expires_at, models: ["sale.order"], methods: ["search_read"] });
    expect([args.db, args.login, args.device_name, args.audience]).toEqual(["tenant", "viewer", "Reporting", "mcp"]);
    expect(options.cache).toBe("no-store"); expect(options.credentials).toBe("omit");
    v.add();
    return Response.json({ api_key: token, expires_at: item.expires_at });
  });
  vi.stubGlobal("fetch", fetcher);
  v.click("Manage MCP connections"); await vi.waitFor(() => expect(v.node.textContent).toContain("No MCP connections."));
  v.click("New MCP connection"); v.field("Connection name").value = "Reporting";
  v.field("Models").value = "sale.order"; v.field("Methods").value = "search_read";
  v.field("Confirm your ERP password").value = "fixture-only";
  v.click("Create connection");
  await vi.waitFor(() => expect(v.field("One-time token").value === token).toBe(true));
  expect(v.field("Confirm your ERP password").value).toBe("");
  expect(v.node.querySelector("pre")!.textContent).toContain("/erp/mcp");
  expect(v.node.textContent!.includes(token)).toBe(false);
  v.click("Copy token"); expect(writeText.mock.calls.length).toBe(1);
  const secretField = v.field("One-time token");
  v.click("Done"); expect(secretField.value).toBe("");
  expect(v.node.querySelector(".mcp-list")!.textContent).toContain("erp_search_read");
  expect(v.node.querySelector(".mcp-list")!.textContent).toContain("Companies: Contoh");
  expect(v.node.querySelector(".mcp-list")!.textContent).toContain("Models: sale.order");
  v.click("Revoke Reporting");
  expect(v.call.mock.calls.some(([,m]) => m === "erp_revoke_mcp_connection")).toBe(false);
  v.click("Confirm revocation"); await vi.waitFor(() => expect(v.node.textContent).toContain("Revoked Reporting."));
  expect(v.call.mock.calls.some(([,method, args]) => method === "erp_revoke_mcp_connection" && args["connection_id"] === 33)).toBe(true);
  expect(v.node.textContent!.includes(token)).toBe(false); v.dispose();
});

test("disposing the preferences page during issuance clears the password and suppresses delayed secrets", async () => {
  const v = fixture();
  let resolve!: (r: Response) => void; const pending = new Promise<Response>(r => { resolve = r; });
  vi.stubGlobal("fetch", () => pending);
  v.click("Manage MCP connections"); await vi.waitFor(() => expect(v.node.textContent).toContain("No MCP connections."));
  v.click("New MCP connection"); v.field("Connection name").value = "Test"; v.field("Confirm your ERP password").value = "test-password";
  v.click("Create connection"); v.dispose();
  resolve(Response.json({ api_key: crypto.randomUUID(), expires_at: item.expires_at }));
  await new Promise(resolve => setTimeout(resolve, 0));
  expect(document.body.textContent).toBe(""); expect(v.node.querySelector(".mcp-receipt")!.textContent).toBe("");
  expect(v.field("Confirm your ERP password").value).toBe("");
});

test("Connect AI offers a redacted example and a token check that handles throttling without leaking errors", async () => {
  const v = fixture();
  const token = crypto.randomUUID();
  const writeText = vi.fn(async (_s: string) => undefined);
  vi.stubGlobal("navigator", { clipboard: { writeText } });
  const request = vi.fn(async (url: string, options: RequestInit) => {
    if (url.startsWith("/.well-known/")) return new Response(null, { status: 404 });
    if (url === "/erp/session/api-key") return Response.json({ api_key: token, expires_at: item.expires_at });
    expect(url).toBe(location.origin + "/erp/mcp");
    expect(options.credentials).toBe("omit");
    expect(options.redirect).toBe("error");
    expect(JSON.parse(String(options.body)).method).toBe("ping");
    return new Response(token, { status: 429 });
  });
  vi.stubGlobal("fetch", request);
  v.click("Manage MCP connections");
  await vi.waitFor(() => expect(v.node.textContent).toContain("No MCP connections."));
  v.click("Check OAuth availability");
  await vi.waitFor(() => expect(v.node.textContent).toContain("OAuth is disabled"));
  v.click("Copy server URL"); v.click("Copy configuration");
  expect(writeText.mock.calls[0]![0]).toBe(location.origin + "/erp/mcp");
  expect(writeText.mock.calls[1]![0]).toContain("<MCP_TOKEN>");
  v.click("New MCP connection");
  expect(v.node.textContent).toContain("Companies: Contoh");
  v.field("Connection name").value = "Test"; v.field("Confirm your ERP password").value = "fixture-only";
  v.click("Create connection");
  await vi.waitFor(() => expect(v.node.textContent).toContain("Check connection"));
  v.click("Check connection");
  await vi.waitFor(() => expect(v.node.textContent).toContain("Too many requests"));
  expect(v.node.textContent!.includes(token)).toBe(false);
  v.dispose();
});

test("a changed write allowlist requires another policy review before consent", async () => {
  const v = fixture();
  const request = vi.fn();
  vi.stubGlobal("fetch", request);
  v.click("Manage MCP connections");
  await vi.waitFor(() => expect(v.node.textContent).toContain("No MCP connections."));
  v.click("New MCP connection");
  v.access("write"); v.field("Connection name").value = "Test";
  v.field("Models").value = "sale.order"; v.field("Methods").value = "write";
  v.click("Review access");
  await vi.waitFor(() => expect(v.node.textContent).toContain("sale.order.write · Approval required"));
  v.field("Methods").value = "create"; v.field("Methods").dispatchEvent(new Event("input"));
  expect(v.node.textContent).not.toContain("Approval required");
  expect(v.node.textContent).toContain("Review access");
  expect(request).not.toHaveBeenCalled();
  v.dispose();
});

/** A field that caused the message is marked, tied to it and, when it is the first one, focused. */
function expectBlamed(v: ReturnType<typeof fixture>, message: string, ...names: string[]) {
  expect(v.problem().textContent).toBe(message);
  expect(v.problem().getAttribute("role")).toBe("status");
  expect(v.problem().previousElementSibling!.querySelector("button.primary")).not.toBeNull();
  expect([...v.node.querySelectorAll("[aria-invalid=true]")]).toEqual(names.map(v.field));
  for (const name of names) expect(v.field(name).getAttribute("aria-describedby")).toBe(v.problem().id);
  expect(document.activeElement).toBe(v.field(names[0]!));
}

test("write access without models or methods is explained beside the button and marks the empty fields", async () => {
  const v = fixture();
  v.click("Manage MCP connections"); await vi.waitFor(() => expect(v.node.textContent).toContain("No MCP connections."));
  v.click("New MCP connection"); v.access("write");
  v.node.querySelector<HTMLDetailsElement>(".mcp-editor details")!.open = false;
  v.click("Review access");
  expectBlamed(v, "Specify models and methods for write access.", "Models", "Methods");
  expect(v.node.querySelector<HTMLDetailsElement>(".mcp-editor details")!.open).toBe(true);
  v.type("Models", "sale.order");
  expect(v.field("Models").hasAttribute("aria-invalid")).toBe(false); expect(v.field("Models").hasAttribute("aria-describedby")).toBe(false);
  expect(v.field("Methods").getAttribute("aria-invalid")).toBe("true"); expect(v.problem().textContent).not.toBe("");
  v.access("read"); expect(v.node.querySelector("[aria-invalid]")).toBeNull(); expect(v.problem().textContent).toBe("");
  v.access("write"); v.click("Review access"); expectBlamed(v, "Specify models and methods for write access.", "Methods");
  v.type("Methods", "write");
  expect(v.node.querySelector("[aria-invalid]")).toBeNull(); expect(v.problem().textContent).toBe("");
  // The name is asked before the review: filling it in afterwards would discard the review.
  v.click("Review access"); expectBlamed(v, "Enter a connection name.", "Connection name");
  expect(v.call.mock.calls.some(([, method]) => method === "erp_mcp_review")).toBe(false);
  const step = v.node.querySelector<HTMLElement>(".mcp-step")!, password = v.field("Confirm your ERP password");
  expect([step.textContent, step.hidden, password.closest("label")!.hidden]).toEqual(["Step 1 of 2: review access", false, true]);
  v.type("Connection name", "Test"); v.click("Review access");
  await vi.waitFor(() => expect(document.activeElement).toBe(password));
  expect([step.textContent, password.closest("label")!.hidden]).toEqual(["Step 2 of 2: confirm your ERP password and create the connection", false]);
  v.click("Create connection"); expectBlamed(v, "Confirm your password.", "Confirm your ERP password");
  v.dispose();
});

test("unavailable operations mark the methods, and also the models when a model has nothing available", async () => {
  const v = fixture();
  v.click("Manage MCP connections"); await vi.waitFor(() => expect(v.node.textContent).toContain("No MCP connections."));
  v.click("New MCP connection"); v.access("write"); v.type("Connection name", "Test");
  v.type("Models", "sale.order"); v.type("Methods", "read, unlink");
  v.call.mockResolvedValueOnce([{ model: "sale.order", method: "read", policy: "Read only" }, { model: "sale.order", method: "unlink", policy: "Unavailable" }]);
  v.click("Review access");
  await vi.waitFor(() => expectBlamed(v, "Remove unavailable operations before connecting.", "Methods"));
  expect(v.node.textContent).toContain("sale.order.unlink · Unavailable");
  v.type("Models", "sale.ordr"); v.type("Methods", "read");
  v.call.mockResolvedValueOnce([{ model: "sale.ordr", method: "read", policy: "Unavailable" }]);
  v.click("Review access");
  await vi.waitFor(() => expectBlamed(v, "Remove unavailable operations before connecting.", "Models", "Methods"));
  v.type("Models", "sale.order");
  expect(v.node.querySelector("[aria-invalid]")).toBeNull(); expect(v.problem().textContent).toBe("");
  v.dispose();
});

test("a refused review or creation is explained beside the button, and success beside the token", async () => {
  const v = fixture();
  v.click("Manage MCP connections"); await vi.waitFor(() => expect(v.node.textContent).toContain("No MCP connections."));
  v.click("New MCP connection"); v.access("write"); v.type("Connection name", "Test"); v.type("Models", "sale.order"); v.type("Methods", "write");
  v.call.mockRejectedValueOnce(new Error("Review 1 to 64 model and method pairs at a time."));
  v.click("Review access");
  await vi.waitFor(() => expect(v.problem().textContent).toBe("Review 1 to 64 model and method pairs at a time."));
  expect(v.node.querySelector("[aria-invalid]")).toBeNull();
  expect(document.activeElement?.textContent).toBe("Review access");
  v.access("read"); expect(v.problem().textContent).toBe("");
  const answers = [Response.json({ error: "Wrong login/password" }, { status: 401 }), Response.json({ error: "Not allowed." }, { status: 403 }),
    Response.json({ api_key: crypto.randomUUID(), expires_at: item.expires_at })];
  vi.stubGlobal("fetch", async () => answers.shift()!);
  v.type("Confirm your ERP password", "fixture-only"); v.click("Create connection");
  await vi.waitFor(() => expectBlamed(v, "Wrong login/password", "Confirm your ERP password"));
  v.type("Confirm your ERP password", "fixture-only"); expect(v.problem().textContent).toBe("");
  v.click("Create connection");
  await vi.waitFor(() => expect(v.problem().textContent).toBe("Not allowed."));
  expect(document.activeElement?.textContent).toBe("Create connection");
  v.type("Confirm your ERP password", "fixture-only"); v.click("Create connection");
  await vi.waitFor(() => expect(v.node.querySelector(".mcp-receipt + .mcp-status")!.textContent).toBe("Connection created."));
  v.dispose();
});

test("the starting points fill the methods with what the server knows, and only the review confirms them", async () => {
  const server = readFileSync(resolve(process.cwd(), "../crates/erp-rpc/src/mcp.rs"), "utf8");
  const review = readFileSync(resolve(process.cwd(), "../addons/base/src/mcp_connections.rs"), "utf8");
  // `name_search` runs as `search_read`, and a connection is checked for that method.
  const known = [...server.matchAll(/operation\(\s*"erp_\w+",\s*"(\w+)"/g)].map(match => match[1]!).filter(name => name !== "name_search");
  const changing = [...server.matchAll(/^\s*(("\w+"(?: \| )?)+) => Effect::(?:Write|Destructive)/gm)].flatMap(match => match[1]!.match(/\w+/g)!);
  const reading = known.filter(name => !changing.includes(name));
  expect(known.length).toBeGreaterThan(reading.length); expect(reading.length).toBeGreaterThan(0);
  for (const name of reading) expect(review).toContain(`"${name}"`);
  const v = fixture(), listed = () => v.field("Methods").value.split(", ").sort();
  const offered = () => [...v.node.querySelectorAll<HTMLButtonElement>(".mcp-starts button")].filter(b => !b.hidden).map(b => b.textContent);
  v.click("Manage MCP connections"); await vi.waitFor(() => expect(v.node.textContent).toContain("No MCP connections."));
  v.click("New MCP connection"); expect(offered()).toEqual(["Read only"]);
  expect(v.node.querySelector<HTMLElement>(".mcp-step")!.hidden).toBe(true);
  v.access("write"); expect(offered()).toEqual(["Read only", "Read, create and write", "All standard methods"]);
  expect(v.node.textContent).toContain("Write access is limited to the models and methods you list");
  v.type("Connection name", "Test"); v.type("Models", "sale.order"); v.click("Review access");
  v.click("Read only"); expect(listed()).toEqual([...reading].sort());
  expect(v.field("Methods").hasAttribute("aria-invalid")).toBe(false); expect(document.activeElement).toBe(v.field("Methods"));
  v.click("Read, create and write"); expect(listed()).toEqual([...reading, "create", "write"].sort());
  v.click("Review access"); await vi.waitFor(() => expect(v.node.textContent).toContain("Step 2 of 2"));
  v.click("All standard methods"); expect(listed()).toEqual([...known].sort());
  expect(v.node.textContent).toContain("Step 1 of 2"); expect(v.node.textContent).not.toContain("Approval required");
  v.dispose();
});
