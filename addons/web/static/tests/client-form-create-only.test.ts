/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, beforeEach, describe, expect, test, vi } from "vitest";
import { configureClientTemplates } from "../src/client/registry.js";
import { HumanApp } from "../src/client/app.js";
import { ErrorDialog } from "../src/client/error-dialog.js";
import { describeViews } from "../src/client/metadata.js";

const modifiers = { readonly: null, required: null, invisible: null };
const textField = (label: string) => ({ type: "char", label, required: false, readonly: false, selection: null, relation: null, relation_field: null });
const fieldNode = (name: string, widget = "char") => ({ kind: "field", force_save: false, field: { model: "test.book", name }, widget, options: {}, modifiers, label: name });
const descriptionOf = (nodes: unknown[]) => ({
  wire_major: 1, registry_version: "r1", description_version: "d1", model: "test.book",
  fields: { "test.book": { name: textField("Name"), note: textField("Note") } },
  views: [{ identity: { kind: "stored", id: 1 }, type: "form", schema_major: 1, renderer: "web.form", root: 0, nodes }], notices: [],
});

const formNodes = (root: Record<string, unknown>) => [
  { kind: "form", record_mode: "record", children: [1], ...root }, fieldNode("name"),
];

describe("create-only form rights", () => {
  const bootstrap = {
    wire_major: 1, registry_version: "r1", asset_version: "a1", identity: { uid: 2, name: "Operator", internal: true },
    companies: [{ id: 1, name: "Company" }], current_company_id: 1, allowed_company_ids: [1], active_company_ids: [1],
    locale: { lang: "en_US", tz: "UTC", date_format: "%m/%d/%Y", time_format: "%H:%M:%S" }, csrf: { logout: "test-token-not-secret" },
  };
  let app: HumanApp | undefined;
  const presented: unknown[] = [];
  beforeEach(() => {
    presented.length = 0; 
    vi.spyOn(ErrorDialog.prototype, "show").mockImplementation((error: unknown) => { presented.push(error); });
    Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value(this: HTMLDialogElement) { this.open = true; } });
    Object.defineProperty(HTMLDialogElement.prototype, "close", { configurable: true, value(this: HTMLDialogElement) { this.open = false; } });
    configureClientTemplates([{ name: "web.HumanControlPanel", render: () => {
      const root = document.createElement("section");
      root.setAttribute("data-control-panel", "");
      for (const key of ["breadcrumbs", "search", "actions", "extension", "tools"]) { const part = document.createElement("div"); part.setAttribute(`data-control-${key}`, ""); root.append(part); }
      return root;
    } }]);
  });
  afterEach(() => { app?.dispose(); app = undefined; vi.restoreAllMocks(); vi.unstubAllGlobals(); document.body.replaceChildren(); history.replaceState(null, "", "/"); });

  const start = async (options: { nodes?: unknown[]; fresh?: boolean; refuseSave?: boolean } = {}) => {
    const nodes = options.nodes ?? formNodes();
    history.replaceState(null, "", options.fresh ? "/erp/action-20?view_type=form" : "/erp/action-20?id=5&view_type=form");
    const calls: string[] = [];
    let stored = "Dune";
    vi.stubGlobal("fetch", vi.fn(async (path: string, init: RequestInit) => {
      const body = JSON.parse(String(init.body)) as Record<string, unknown>;
      calls.push(path.split("/").pop()!);
      if (path.endsWith("web_save") && options.refuseSave) return new Response(JSON.stringify({ name: "erp.exceptions.UserError", message: "The book cannot be saved." }), { status: 422, headers: { "Content-Type": "application/json" } });
      if (path.endsWith("web_save")) stored = String((body["vals"] as Record<string, unknown>)["name"] ?? stored);
      const value = path.endsWith("erp_load_web_menus") ? { wire_major: 1, registry_version: "r1", roots: [10], nodes: [{ module: null, id: 10, parent_id: null, label: "Books", action_id: 20, children: [], icon: null }] }
        : path.endsWith("erp_load_web_action_views") ? { action: { wire_major: 1, id: 20, name: "Books", model: "test.book", target: "current", views: [{ id: 1, type: "form" }], domain: null, context: null }, views: descriptionOf(nodes) }
        : path.endsWith("erp_load_web_action") ? { wire_major: 1, id: 20, name: "Books", model: "test.book", target: "current", views: [{ id: 1, type: "form" }], domain: null, context: null }
        : path.endsWith("get_views") ? descriptionOf(nodes)
        : path.endsWith("onchange") ? { value: {} }
        : path.endsWith("default_get") ? {}
        : [{ id: 5, name: stored, note: "kept" }];
      return new Response(JSON.stringify(value), { headers: { "Content-Type": "application/json" } });
    }));
    const root = document.createElement("div");
    for (const region of ["header", "navigation", "notice", "content"]) { const part = document.createElement("div"); part.setAttribute(`data-client-${region}`, ""); root.append(part); }
    document.body.append(root);
    app = new HumanApp(root, bootstrap);
    await app.start();
    await vi.waitFor(() => expect(root.querySelector("form.record-form [data-field]")).not.toBeNull());
    return { root, calls };
  };

  const nameInput = (root: HTMLElement) => root.querySelector<HTMLInputElement>('form.record-form input[name="name"]');
  const saveButton = (root: HTMLElement) => root.querySelector<HTMLButtonElement>(".status-btn-save")!;

  // A role holding create but not write: the server turns edit off on the form root (view_rights.rs).
  const createOnly = formNodes({ edit: false });

  test("a create-only user gets an editable new form and can create the record", async () => {
    const { root, calls } = await start({ nodes: createOnly, fresh: true });
    expect(nameInput(root)).not.toBeNull();
    expect(nameInput(root)!.disabled).toBe(false);
    nameInput(root)!.value = "Dune"; nameInput(root)!.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(nameInput(root)?.disabled).toBe(false));
    expect(saveButton(root).hidden).toBe(false);
    saveButton(root).click();
    await vi.waitFor(() => expect(calls).toContain("web_save"));
  });

  test("after creation the saved record is read-only for a create-only user", async () => {
    const { root, calls } = await start({ nodes: createOnly, fresh: true });
    nameInput(root)!.value = "Dune"; nameInput(root)!.dispatchEvent(new Event("change"));
    await vi.waitFor(() => expect(nameInput(root)?.disabled).toBe(false));
    saveButton(root).click();
    await vi.waitFor(() => expect(calls).toContain("web_save"));
    await vi.waitFor(() => expect(nameInput(root)?.disabled ?? true).toBe(true));
    expect(root.querySelector<HTMLElement>(".status-actions")!.style.display).toBe("none");
  });

  test("an existing record is read-only for a create-only user", async () => {
    const { root } = await start({ nodes: createOnly });
    expect(nameInput(root)?.disabled ?? true).toBe(true);
    expect(root.querySelector<HTMLElement>(".status-actions")!.style.display).toBe("none");
  });

  test("a user without the create right cannot start a new record", async () => {
    const { root, calls } = await start({ nodes: formNodes({ edit: false, create: false }), fresh: true });
    expect(nameInput(root)?.disabled ?? true).toBe(true);
    expect(root.querySelector<HTMLElement>(".status-actions")!.style.display).toBe("none");
    expect(calls).not.toContain("web_save");
  });
});
