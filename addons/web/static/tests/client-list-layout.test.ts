/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import { columnChoices } from "../src/client/column-choices.js";
import { rowMenu } from "../src/client/list-row-menu.js";
import type { Field } from "../src/client/metadata.js";
import { PopoverService } from "../src/client/popover.js";
import { favoriteStore } from "../src/client/search/favorites.js";
import { SearchModel } from "../src/client/search/search-model.js";

afterEach(() => { document.body.replaceChildren(); });
const field = (name: string, relation: string | null = null): Field => ({
  name, label: name, kind: relation ? "many2one" : "char", relation, relationField: null,
  selection: null, required: false, readonly: false
});
const fields = [field("name"), field("user_id", "res.users"), field("company_id", "res.company"), field("status")];

test("shared layouts save a symbolic assignment, group and order, and bind the caller's current user and company after a reload", async () => {
  let saved: Record<string, unknown> | undefined;
  const store = favoriteStore({ call: async (_, method, args) => {
    if (method === "erp_get_favorites") return saved ? [saved] : [];
    saved = { id: 3, own: false, shared: true, name: args["name"], is_default: false, domain: args["domain"],
      group_by: args["group_by"], columns: args["columns"], sort: [args["sort"]] };
    return saved;
  } }, "sale.order", 12, {});
  const load = async (userId: number, companyId: number, available = fields) => {
    const search = new SearchModel({
      model: "sale.order", fields: new Map(available.map(item => [item.name, item])),
      userId, companyId, layout: () => ({ columns: ["name", "status", "user_id"], sort: "name desc" }),
      groupBy: { load: async () => ({ items: [], fields: [{ name: "status", label: "Status", kind: "char", selection: null }], skipped: [] }) }
    });
    search.declareFavorites(store); await search.loadFavorites();
    return search;
  };
  const creator = await load(42, 7);
  await creator.loadGroupByCatalogue(); creator.addCustomGroupBy("status");
  creator.addCustomFilter("user_id", "=", "@me");
  expect(creator.getDomain()).toEqual([["user_id", "=", 42], ["company_id", "=", 7]]);
  await creator.saveFavorite("My orders", false, true);
  expect(saved).toMatchObject({ columns: ["name", "status", "user_id"], sort: ["name desc"], group_by: ["status"], domain: [["user_id", "=", "@me"]] });
  const params = new URLSearchParams(); creator.serializeToUrlParams(params);
  const reader = await load(57, 9);
  reader.loadFromUrlParams(params);
  expect(reader.getDomain()).toEqual([["user_id", "=", 57], ["company_id", "=", 9]]);
  expect(reader.getGroupBy()).toEqual(["status"]);
  expect(() => reader.addCustomFilter("company_id", "=", "@me")).toThrow(/user field/);
  const restricted = await load(42, 9, fields.filter(item => item.name !== "user_id"));
  restricted.addCustomFilter("name", "ilike", "Contoh");
  expect(() => restricted.toggleFavorite("3")).toThrow(/unavailable filter/);
  expect(restricted.getDomain()).toEqual([["name", "ilike", "Contoh"]]);
});

test("layout ignores unavailable display fields, keeps the identifier, supports keyboard and drag, then resets", () => {
  const host = document.createElement("div"), status = document.createElement("span");
  host.className = "list-results"; document.body.append(host, status);
  const choices = columnChoices(fields, undefined, undefined, draw, vi.fn());
  function draw() {
    host.replaceChildren();
    for (const item of choices.visible()) {
      const button = document.createElement("button");
      choices.moveButtons(item, button, status); host.append(button);
    }
  }
  const names = () => choices.visible().map(item => item.name);
  choices.applyLayout(["deleted", "company_id", "name", "status"]);
  draw();
  expect(names()).toEqual(["name", "company_id", "status"]);
  const last = host.querySelector<HTMLButtonElement>("[data-column='status']")!;
  last.focus();
  last.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowLeft", ctrlKey: true, shiftKey: true }));
  expect(names()).toEqual(["name", "status", "company_id"]);
  expect(status.textContent).toContain("column 2");
  expect(document.activeElement).toBe(host.children[1]);
  host.children[2]!.dispatchEvent(new Event("dragstart"));
  host.children[1]!.dispatchEvent(new Event("drop"));
  expect(names()).toEqual(["name", "company_id", "status"]);
  choices.applyLayout();
  expect(names()).toEqual(fields.map(item => item.name));
});

test("row action groups honor the focused record, selection, lost access and Escape", async () => {
  const host = document.createElement("table"), row = host.insertRow(), cell = row.insertCell();
  document.body.append(host);
  const popovers = new PopoverService(document.body), run = vi.fn(), selected = new Set([1, 2]);
  const task = { id: 17, name: "Review" };
  let allowed = true;
  const trigger = rowMenu(row, 2, { popovers, selected, actions: async () => allowed ? [task] : [],
    reports: async () => [], run, print: vi.fn(), report: vi.fn() });
  cell.append(trigger);
  try {
    trigger.focus(); trigger.click();
    await vi.waitFor(() => expect(document.querySelector("summary")?.textContent).toBe("Actions"));
    document.querySelector<HTMLButtonElement>("details button")!.click();
    expect(run).toHaveBeenCalledWith(task, [1, 2]);
    selected.delete(2);
    cell.dispatchEvent(new MouseEvent("contextmenu", { bubbles: true }));
    await vi.waitFor(() => expect(document.querySelector("details button")).not.toBeNull());
    document.querySelector<HTMLButtonElement>("details button")!.click();
    expect(run).toHaveBeenLastCalledWith(task, [2]);
    allowed = false; cell.tabIndex = 0; cell.focus();
    cell.dispatchEvent(new KeyboardEvent("keydown", { key: "F10", shiftKey: true, bubbles: true }));
    await vi.waitFor(() => expect(document.querySelector(".list-row-menu")?.textContent).toContain("No additional actions"));
    expect(document.querySelector("details")).toBeNull();
    document.activeElement!.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true }));
    expect(document.activeElement).toBe(cell);
  } finally { popovers.dispose(); }
});
