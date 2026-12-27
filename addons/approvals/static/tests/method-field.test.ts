/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import { MessageServices, type WidgetEnvironment, type WidgetHandle } from "@erpforall/client";
import { methodField } from "../src/method-field.js";

let field: WidgetHandle;
let services: MessageServices;
afterEach(() => { field.dispose(); services.dispose(); document.body.replaceChildren(); });

function mount(model: unknown, readonly = false, value: string | false = "") {
  const change = vi.fn();
  const report = vi.fn();
  const call = vi.fn(async (resource: string) => resource === "ir.model" ? [{ model: "res.partner" }] : ["web_save"]);
  services = new MessageServices(document.body, report);
  field = methodField({
    values: { model_id: model, effect: "write" }, value, field: { kind: "char", name: "method", label: "Method", readonly },
    context: {}, messages: services, change, report, rpc: { call },
  } as unknown as WidgetEnvironment);
  document.body.append(field.node);
  const input = document.querySelector<HTMLInputElement>("input")!;
  return { call, change, input };
}

test("a model and effect determine the searchable methods and the selected value", async () => {
  const { call, change, input } = mount({ id: 23, display_name: "Contact" });
  expect(input.labels?.[0]?.textContent).toBe("Method");
  input.value = "save";
  input.dispatchEvent(new Event("input"));
  await vi.waitFor(() => expect(document.querySelector('[role="option"][aria-selected]')?.textContent).toBe("web_save"));
  (document.querySelector('[role="option"][aria-selected]') as HTMLElement).click();
  expect(call).toHaveBeenCalledWith("ir.approval.policy", "erp_workflow_methods", { model: "res.partner", effect: "write", query: "save", context: {} }, expect.anything());
  expect(change).toHaveBeenCalledWith("web_save");
  input.click();
  await vi.waitFor(() => expect(document.querySelector('[role="option"]')?.textContent).toBe("All methods"));
  (document.querySelector('[role="option"]') as HTMLElement).click();
  expect(change).toHaveBeenCalledWith(false);
});

test("the methods follow a model chosen while the form is still computing", async () => {
  const values = { model_id: { id: 23 }, effect: "write" };
  const call = vi.fn(async (resource: string, _method: string, args: Record<string, unknown>) =>
    resource === "ir.model" ? [{ model: (args["ids"] as number[])[0] === 23 ? "res.partner" : "res.users" }] : ["web_save"]);
  services = new MessageServices(document.body, vi.fn());
  field = methodField({
    values, value: "", field: { kind: "char", name: "method", label: "Method", readonly: false },
    context: {}, messages: services, change: vi.fn(), report: vi.fn(), rpc: { call },
  } as unknown as WidgetEnvironment);
  document.body.append(field.node);
  const input = document.querySelector<HTMLInputElement>("input")!;
  const searched = () => call.mock.calls.filter(([, method]) => method === "erp_workflow_methods").map(([, , args]) => [args["model"], args["effect"]]);
  input.click();
  await vi.waitFor(() => expect(searched()).toEqual([["res.partner", "write"]]));
  Object.assign(values, { model_id: { id: 24 }, effect: "unlink" });
  input.value = "save";
  input.dispatchEvent(new Event("input"));
  await vi.waitFor(() => expect(searched().at(-1)).toEqual(["res.users", "unlink"]));
});

test("a workflow across all models has no method picker queries", () => {
  const { input, call } = mount(false);
  expect(input.disabled).toBe(true);
  expect(call).not.toHaveBeenCalled();
});

test.each([[false, "All methods"], ["web_save", "web_save"]] as const)("a read-only workflow displays its method scope for %s", (value, display) => {
  const { call } = mount({ id: 23 }, true, value);
  expect(field.node.querySelector(".field-read-value")?.textContent).toBe(display);
  expect(call).not.toHaveBeenCalled();
});
