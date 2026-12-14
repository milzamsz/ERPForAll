/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import type { ClientActionEnvironment, RpcClient } from "@erpforall/client";
import { Layout, type Source, type Entry } from "../src/layout.js";
import { Studio } from "../src/studio.js";
import { Store } from "../src/store.js";

const source = (): Source => ({
  root: 0,
  company: 10,
  digest: "shape",
  history: [],
  nodes: [
    { kind: "form", movable: false, order: [1, 2, 3, 7] },
    { kind: "header", movable: false, order: [] },
    { kind: "group", movable: true, label: "Contact", columns: 2, span: 2, order: [4, 5] },
    { kind: "group", movable: true, label: "Notes", columns: 2, span: 2, order: [6] },
    {
      kind: "field",
      movable: true,
      label: "Name",
      type: "char",
      name: "name",
      widget: "char",
      widgets: ["char", "email"],
    },
    {
      kind: "field",
      movable: true,
      label: "Active",
      type: "boolean",
      name: "active",
      widget: "boolean",
      widgets: ["boolean", "boolean_toggle"],
    },
    { kind: "field", movable: true, label: "Note", type: "text", widget: "text", rows: 3 },
    { kind: "footer", movable: false, order: [8] },
    { kind: "action", movable: false, caption: "Confirm" },
  ],
});
const view: Entry = { name: "Contact details", model: "sample.contact", kind: "wizard", id: 8, state: null };

afterEach(() => {
  document.body.replaceChildren();
  vi.unstubAllGlobals();
});

test("fixed regions keep their indexes and transfers cannot empty a section", () => {
  const page = new Layout(source());
  expect(page.move(2, 1)).toBe(false);
  expect(page.move(2, 3)).toBe(true);
  expect(page.node(0).order).toEqual([1, 3, 2, 7]);
  expect(page.move(4, 6)).toBe(true);
  expect(page.node(2).order).toEqual([5]);
  expect(page.node(3).order).toEqual([4, 6]);
  expect(page.move(5, 6)).toBe(false);
  expect(page.move(6, 8)).toBe(false);
  page.undo();
  expect(page.parents.get(4)).toBe(2);
  page.redo();
  expect(page.parents.get(4)).toBe(3);
  page.update(3, null);
  expect(page.node(2).order).toEqual([4, 5]);
  expect(page.node(3).order).toEqual([6]);
});

test("revisions keep only the patch, active company and expected next number", async () => {
  const call = vi.fn().mockResolvedValueOnce([12]).mockResolvedValueOnce([13]);
  const api = new Store({ call } as unknown as RpcClient, 10);
  const layout = new Layout(source());
  layout.update(4, { label: "Display name" });
  const draft = await api.save(view, layout, "draft");
  layout.savedAs(draft);
  expect(layout.dirty).toBe(false);
  expect(call.mock.calls[0]![2].vals_list[0]).toMatchObject({ revision: 1, view_id: 8, company_id: 10 });
  expect(JSON.parse(call.mock.calls[0]![2].vals_list[0].layout)).toEqual({
    digest: "shape",
    changes: { 4: { label: "Display name" } },
  });
  layout.update(4, { label: "Private draft" });
  await api.save(view, layout, "retired");
  expect(call.mock.calls[1]![2].vals_list[0].revision).toBe(2);
  expect(JSON.parse(call.mock.calls[1]![2].vals_list[0].layout).changes).toEqual({});
  expect(layout.dirty).toBe(true);
  layout.discard();
  expect(layout.node(4).label).toBe("Display name");
});

test("a stale draft is never silently replayed against a different installed layout", async () => {
  const call = vi
    .fn()
    .mockResolvedValue([{ revision: 1, layout: JSON.stringify({ digest: "old", changes: { 4: { label: "Old" } } }) }]);
  const api = new Store({ call } as unknown as RpcClient, 10);
  expect(await api.load(source(), { revision: 1, id: 1, state: "draft" })).toBeNull();
});

test("wizard controls change a widget and preserve the dialog actions", async () => {
  const host = document.createElement("main");
  document.body.append(host);
  const call = vi
    .fn()
    .mockResolvedValueOnce({ company: 10, views: [view] })
    .mockResolvedValueOnce(source())
    .mockResolvedValueOnce([1]);
  const editor = await new Studio({
    host,
    rpc: { call },
    restored: { id: 8 },
    currentCompanyId: 10,
    companies: [{ id: 10, name: "Contoh" }],
    notice: vi.fn(),
  } as unknown as ClientActionEnvironment).mount();
  const widget = host.querySelector<HTMLSelectElement>('[aria-label="Widget"]')!;
  widget.value = "email";
  widget.dispatchEvent(new Event("change"));
  expect(editor.edits.dirty()).toBe(true);
  expect(host.querySelector(".ve-node-footer")?.textContent).toContain("Confirm");
  expect(host.querySelector(".ve-node-footer .ve-grip")).toBeNull();
  host.querySelector<HTMLButtonElement>('[aria-label="Undo"]')!.click();
  expect(editor.edits.dirty()).toBe(false);
  host.querySelector<HTMLButtonElement>('[aria-label="Redo"]')!.click();
  await editor.edits.save();
  expect(JSON.parse(call.mock.calls[2]![2].vals_list[0].layout).changes).toEqual({ 4: { widget: "email" } });
  expect(editor.edits.dirty()).toBe(false);
  editor.dispose();
  expect(host.childElementCount).toBe(0);
});

test("an explicit source opens the exact eligible view instead of a previously restored layout", async () => {
  const host = document.createElement("main");
  document.body.append(host);
  const call = vi
    .fn()
    .mockResolvedValueOnce({ company: 10, views: [{ ...view, id: 7 }, view] })
    .mockResolvedValueOnce(source());
  const env = {
    host,
    rpc: { call },
    restored: { id: 7 },
    sourceView: { id: 8, model: view.model, type: "form" },
    currentCompanyId: 10,
    companies: [{ id: 10, name: "Contoh" }],
  } as unknown as ClientActionEnvironment;
  const editor = await new Studio(env).mount();
  expect(call).toHaveBeenLastCalledWith("view.editor.revision", "erp_editor_open", {
    view_id: 8,
    context: { allowed_company_ids: [10] },
  });
  expect(host.querySelector(".ve-paper.ve-wizard")).not.toBeNull();
  editor.dispose();
  for (const target of [
    { id: 9, model: view.model, type: "form" },
    { id: 8, model: "other.model", type: "form" },
    { id: 8, model: view.model, type: "list" },
  ] as const) {
    call.mockResolvedValueOnce({ company: 10, views: [view] });
    await expect(new Studio({ ...env, sourceView: target }).mount()).rejects.toThrow("unavailable");
  }
  expect(call.mock.calls.filter((args) => args[1] === "erp_editor_open")).toHaveLength(1);
});
