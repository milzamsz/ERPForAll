/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import type { ClientActionEnvironment } from "@erpforall/client";
import { conversation, tickets } from "../src/portal.js";

const item = { id: 19, name: "Replacement", reference: "HD-19", state: "open" };
const detail = { ...item, owner: "Repair Team", next_action: "Collect the parcel", next_update_at: "2025-01-01 10:00:00",
  actor: "support", can_reply: false, agent: false, rating: 0, events: [], before_event: 0,
  milestones: [{ kind: "return", body: "Return received", reference: "RET-47", at: "2025-01-01 09:00:00" }] };
function mount(tag: string, initialTicket?: number, response: Record<string, unknown> = detail) {
  const call = vi.fn(async (_model: string, method: string) => method === "portal_index" ? { tickets: [item], teams: [], before_id: 0 } : response);
  const env = { host: document.createElement("div"), controls: document.createElement("div"),
    editorLocale: { lang: "en_US", tz: "Asia/Jakarta" }, action: { id: 5, tag, params: initialTicket ? {ticket_id: initialTicket} : tag === "helpdesk.public_conversation" ? { ticket_id: 19 } : {} },
    rpc: { call }, run: (f: () => Promise<void>) => void f(), notice: vi.fn(),
  } as unknown as ClientActionEnvironment;
  return { env, call };
}
test("a supervisor contact can read the owner, promise and released reference on one screen", async () => {
  const { env } = mount("helpdesk.my_tickets");
  const screen = await tickets(env);
  const link = [...env.host.querySelectorAll("button")].find(b => b.textContent?.includes("HD-19"));
  expect(link).toBeDefined(); link!.click();
  await vi.waitFor(() => expect(env.host.textContent).toContain("RET-47"));
  expect(env.host.textContent).toContain("Repair Team");
  expect(env.host.textContent).toContain("Collect the parcel");
  expect(env.host.textContent).toContain("Overdue");
  expect(env.host.querySelector("textarea")).toBeNull();
  screen.dispose();
});
test("internal conversation requests the selected ticket through an authorized detail method", async () => {
  const { env, call } = mount("helpdesk.public_conversation");
  const screen = await conversation(env);
  expect(call).toHaveBeenCalledWith("helpdesk.ticket", "agent_detail", expect.objectContaining({ ticket_id: 19 }), expect.anything());
  screen.dispose();
});

test("a supported active-record link checks the ticket without visiting its directory", async () => {
  const previous = window.location.href;
  try {
    window.history.replaceState(null, "", "/erp/action-5?active_id=47&cids=2");
    const {env, call} = mount("helpdesk.my_tickets", undefined, {...detail,id:47});
    const screen = await tickets(env);
    expect(call).toHaveBeenCalledWith("helpdesk.ticket", "portal_detail", expect.objectContaining({ticket_id: 47}), expect.anything());
    expect(call.mock.calls.some(([,method]) => method === "portal_index")).toBe(false);
    screen.dispose();
    window.history.replaceState(null, "", "/erp/action-6?active_id=47&cids=2");
    const other = mount("helpdesk.my_tickets");
    const viaTab = await tickets(other.env);
    expect(other.call).toHaveBeenCalledWith("helpdesk.ticket", "portal_index", expect.anything(), expect.anything());
    expect(other.call.mock.calls.some(([,method]) => method === "portal_detail")).toBe(false);
    viaTab.dispose();
  } finally {
    window.history.replaceState(null, "", previous);
  }
});

test("returning to the ticket list and selecting a case preserve its reload address", async () => {
  const previous = window.location.href;
  try {
    window.history.replaceState({tab: 1}, "", "/erp/action-5?active_id=19&cids=2");
    const {env} = mount("helpdesk.my_tickets");
    const screen = await tickets(env);
    const back = [...env.host.querySelectorAll("button")].find(button => button.textContent === "Back to tickets");
    back!.click();
    await vi.waitFor(() => expect(env.host.textContent).toContain("My support tickets"));
    expect(window.location.search).toBe("?cids=2");
    const ticket = [...env.host.querySelectorAll("button")].find(button => button.textContent?.includes("HD-19"));
    ticket!.click();
    await vi.waitFor(() => expect(new URL(window.location.href).searchParams.get("active_id")).toBe("19"));
    expect(new URL(window.location.href).searchParams.get("cids")).toBe("2");
    expect(window.history.state).toEqual({tab: 1});
    screen.dispose();
  } finally { window.history.replaceState(null, "", previous); }
});

test("a directly invited customer sees only the resolution action granted for this ticket", async () => {
  const { env, call } = mount("helpdesk.my_tickets", 19, {
    ...detail, state: "resolved", can_reply: false, can_rate: true, can_reopen: false,
  });
  const screen = await tickets(env);
  expect(call).toHaveBeenCalledWith("helpdesk.ticket", "portal_detail", expect.objectContaining({ticket_id: 19}), expect.anything());
  expect(env.host.textContent).toContain("Rate the resolution");
  expect(env.host.textContent).not.toContain("Reopen ticket");
  expect(env.host.querySelector("textarea")).toBeNull();
  screen.dispose();
});


test("the original public author and plain text survive in the signed ticket timeline", async () => {
  const { env } = mount("helpdesk.my_tickets", 19, {
    ...detail, events: [{ id: 47, kind: "correspondence", author: "Original reader", at: "2021-06-04 17:00:00", body: "<strong>Received</strong>", files: [] }],
  });
  const screen = await tickets(env);
  expect(env.host.textContent).toContain("Original reader");
  expect(env.host.textContent).toContain("<strong>Received</strong>");
  expect([...env.host.querySelectorAll("strong")].some(node => node.textContent === "Received")).toBe(false);
  screen.dispose();
});

test("a dated original streams from its authorized native content route", async () => {
  const { env, call } = mount("helpdesk.my_tickets", 19, {
    ...detail, events: [{ id: 48, kind: "correspondence", author: "Support", at: "2021-01-01 09:00:00",
      body: "", files: [{ id: 123, name: "Original delivery receipt.pdf", attachment_id: 75 }] }],
  });
  const screen = await tickets(env);
  const link = env.host.querySelector("a[download]");
  expect(link?.textContent).toBe("Original delivery receipt.pdf");
  expect(link?.getAttribute("href")).toBe("/erp/content/75?download=true");
  expect(call.mock.calls.some(([, method]) => method === "portal_file")).toBe(false);
  screen.dispose();
});

test("a restored message links only its author's marked occurrence of a visible address", async () => {
  const url = "https://docs.example.test/support";
  const prefix = `😄 ${url} <b>read</b> `;
  const body = prefix + url;
  const {env, call} = mount("helpdesk.my_tickets", 19, {...detail, events: [{
    kind: "correspondence", body, literal_links: [[prefix.length, body.length]],
  }]});
  const screen = await tickets(env);
  const links = [...env.host.querySelectorAll("a")].filter(a => a.href === url);
  expect(links).toHaveLength(1);
  expect(links[0]?.previousSibling?.textContent).toBe(prefix);
  expect(links[0]?.parentElement?.textContent).toBe(body);
  expect(links[0]?.rel).toBe("noopener noreferrer");
  expect(links[0]?.parentElement?.querySelector("b, img, iframe")).toBeNull();
  expect(call).toHaveBeenCalledTimes(1);
  screen.dispose();
});

test("a customer reads published service quantities in their original order", async () => {
  const facts = {unit: "Hours", total: "1.5", display_total: "01:30", rows: [
    {date: "2025-06-12", worker: "Technician", description: "Final check", display_quantity: "00:00"},
    {date: "2025-06-11", worker: "Technician", description: "<b>Visit</b>", display_quantity: "01:30"},
  ]};
  const {env} = mount("helpdesk.my_tickets", 19, {...detail, work_statement: facts});
  const screen = await tickets(env);
  const table = env.host.querySelector("table")!;
  expect(table.caption?.textContent).toBe("Published service statement");
  expect([...table.tBodies[0]!.rows].map(r => r.cells[3]!.textContent)).toEqual(["00:00", "01:30"]);
  expect(table.tFoot?.textContent).toContain("01:30");
  expect(table.querySelector("b")).toBeNull();
  screen.dispose();
});

test("an employee opens the linked ticket and reads that support waits for the reporter", async () => {
  const { env, call } = mount("helpdesk.my_tickets", undefined, { ...detail, state: "waiting", actor: "customer" });
  Object.assign(env, { route: { action: "5", active_id: "19" }, action: { ...env.action, params: { employee: true } } });
  const screen = await tickets(env);
  expect(call).toHaveBeenCalledWith("helpdesk.ticket", "portal_detail", expect.objectContaining({ ticket_id: 19 }), expect.anything());
  const facts = env.host.querySelector("dl")!.textContent!;
  expect(facts).toContain("Waiting for reporter");
  expect(facts).toContain("Next to actReporter");
  screen.dispose();
});
