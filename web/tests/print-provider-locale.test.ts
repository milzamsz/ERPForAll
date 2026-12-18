/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
// QA wiring check: the print-layout provider must receive the shell's application language
// (`env.editorLocale.lang`) and the model's company, exactly as the Print button path calls it. A direct call to
// `reports()` proves nothing about the shell, so this mounts the real HumanApp on a list action and lets its
// `reportsOf` reach the registered provider. A locale dropped or replaced by the browser's language fails here.
/// <reference path="../../addons/web/static/src/client/templates.d.ts" />
import { afterEach, expect, test, vi } from "vitest";
import { unmount } from "../src/index.js";
import { HumanApp } from "../../addons/web/static/src/client/app.js";
import { configureClientTemplates } from "../../addons/web/static/src/client/registry.js";
import { registerPrintLayouts } from "../../addons/web/static/src/client/print-layouts.js";
import { templates } from "./fixtures/client-landmark-templates.js";
import { bootstrap as bootstrapBase, description } from "./fixtures/client-landmark-data.js";

const bootstrap = { ...bootstrapBase, locale: { ...bootstrapBase.locale, lang: "id_ID" } };

let app: HumanApp | undefined;
let mountedHost: HTMLElement | undefined;
afterEach(() => {
  app?.dispose(); app = undefined;
  if (mountedHost) { unmount(mountedHost); mountedHost = undefined; }
  document.body.replaceChildren(); vi.unstubAllGlobals(); vi.restoreAllMocks();
  history.replaceState(null, "", "/erp");
});

function shell(): HTMLElement {
  const root = document.createElement("div"); root.append(templates.find(t => t.name === "web.HumanClient")!.render({})!);
  document.body.append(root); configureClientTemplates(templates); return root;
}

const reportCalls: { company: unknown; model: unknown; locale: unknown }[] = [];
registerPrintLayouts({
  source: "qa-locale-probe",
  reports: async (_rpc, company, model, locale) => {
    reportCalls.push({ company, model, locale });
    return [];
  },
  receipt: async () => undefined,
});

function mockRpc(): void {
  vi.stubGlobal("fetch", vi.fn(async (raw: string, init?: RequestInit) => {
    const path = String(raw), body = JSON.parse(String(init?.body ?? "{}")) as Record<string, unknown>;
    const action = { wire_major: 1, id: 20, name: "Notes", model: "test.note", target: "current", views: [{ id: 2, type: "list" }, { id: 1, type: "form" }], domain: null, context: null };
    const result = path.endsWith("erp_load_web_menus") ? { wire_major: 1, registry_version: "r1", roots: [10], nodes: [{ module: null, id: 10, parent_id: null, label: "Notes", action_id: 20, children: [], icon: null }] }
      : path.endsWith("erp_load_web_action_views") ? { action, views: description }
      : path.endsWith("erp_load_web_action") ? action : path.endsWith("get_views") ? description
      : path.endsWith("web_search_read") ? { length: 1, records: [{ id: 5, name: "Café" }] }
      : path.endsWith("erp_print_reports") ? []
      : path.endsWith("onchange") ? { value: body["values"] }
      : path.endsWith("default_get") ? { name: "" }
      : [{ id: 5, name: "Café" }];
    return new Response(JSON.stringify(result), { headers: { "Content-Type": "application/json" } });
  }));
}

test("the Print path of the shell hands the bootstrap language to the registered print-layout provider", async () => {
  history.replaceState(null, "", "/erp/action-20"); mockRpc();
  const root = shell(); app = new HumanApp(root, bootstrap); await app.start();
  // The list view builds its Print button at mount and reads the reports immediately (idle read).
  await vi.waitFor(() => expect(reportCalls.length).toBeGreaterThan(0));
  const call = reportCalls.at(-1)!;
  expect(call.locale).toBe("id_ID");
  expect(call.model).toBe("test.note");
  expect(call.company).toBe(1);
});
