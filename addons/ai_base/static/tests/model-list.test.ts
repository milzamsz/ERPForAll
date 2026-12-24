/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import type { WidgetEnvironment } from "@erpforall/client";
import { modelList } from "../src/model-list.js";

afterEach(() => vi.unstubAllGlobals());
const field = { name: "allowed_models", label: "Allowed models", required: true, readonly: false };
function setup(value: unknown, readonly = false, limit = 5, active = true) {
  const stage = vi.fn();
  const widget = modelList({ value, field: { ...field, readonly }, values: { name: "example", family: "anthropic",
    base_url: "https://example.test", model_limit: limit, active }, rpc: { csrfToken: "session" }, draft: { stage, commit: () => {} },
  } as unknown as WidgetEnvironment);
  const select = widget.node.querySelector("select")!;
  return { widget, stage, select };
}

test.each([["a","a"],["two words"],["é"],["x".repeat(1025)]])("rejects malformed stored identifiers", (...ids) => {
  expect(() => setup(ids)).toThrow("invalid model list");
});
test("inactive providers show saved models and only contact the catalog on request", async () => {
  const fetch = vi.fn().mockResolvedValue(Response.json({ models: ["new"], allowed_models: [] }));
  vi.stubGlobal("fetch", fetch);
  const { widget, select, stage } = setup(["saved"], false, 5, false);
  const load = widget.node.querySelector<HTMLButtonElement>(".ai-model-actions button")!;
  expect(fetch).not.toHaveBeenCalled();
  expect(widget.node.textContent).toContain("saved");
  expect(select.disabled).toBe(true);
  expect(load.hidden).toBe(false);
  expect(load.textContent).toBe("Load models");
  load.click();
  await vi.waitFor(() => expect(select.disabled).toBe(false));
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(select.options[1]!.value).toBe("new");
  expect(stage).not.toHaveBeenCalled();
  widget.dispose();
});
test("disabling a provider cancels discovery and enabling it starts a fresh request", async () => {
  const fetch = vi.fn().mockReturnValueOnce(new Promise(() => {}))
    .mockResolvedValueOnce(Response.json({ models: ["available"], allowed_models: [] }));
  vi.stubGlobal("fetch", fetch);
  const { widget, select } = setup(["saved"]);
  const update = (active: boolean) => widget.draft!.update(["saved"], field as WidgetEnvironment["field"],
    { name: "example", family: "anthropic", base_url: "https://example.test", active });
  update(false);
  expect(fetch.mock.calls[0]![1].signal.aborted).toBe(true);
  expect(fetch).toHaveBeenCalledTimes(1);
  update(true);
  await vi.waitFor(() => expect(select.disabled).toBe(false));
  expect(fetch).toHaveBeenCalledTimes(2);
  widget.dispose();
});
test("a malformed upstream list cannot overwrite the saved allowance", async () => {
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json({ models: ["two words"], allowed_models: [] })));
  const { widget, select, stage } = setup(["saved"]);
  await vi.waitFor(() => expect(widget.node.textContent).toContain("invalid model list"));
  expect(select.disabled).toBe(true); expect(widget.node.textContent).toContain("saved"); expect(stage).not.toHaveBeenCalled();
  widget.dispose();
});
test("readonly selection is visible and has no editing controls", async () => {
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json({ models: ["one","two"], allowed_models: [] })));
  const { widget, select, stage } = setup(["one"], true);
  await vi.waitFor(() => expect(select.options.length).toBe(2));
  expect(select.disabled).toBe(true);
  expect(widget.node.querySelector("li button")).toBeNull();
  expect(stage).not.toHaveBeenCalled(); widget.dispose();
});
test("removing allowed models keeps keyboard focus in the model picker", async () => {
  const models = ["one", "two", "three"];
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json({ models, allowed_models: models })));
  const { widget, select } = setup(models);
  document.body.append(widget.node);
  const remove = (id: string) => widget.node.querySelector<HTMLButtonElement>(`button[data-model-id="${id}"]`)!;
  try {
    await vi.waitFor(() => expect(select.disabled).toBe(false));
    expect(select.labels?.[0]?.textContent).toBe("Allowed models");
    expect(select.getAttribute("aria-required")).toBe("true");
    remove("two").focus();
    widget.draft!.update(models, field as WidgetEnvironment["field"]);
    expect(document.activeElement).toBe(remove("two"));
    remove("two").click();
    expect(document.activeElement).toBe(remove("three"));
    remove("three").click();
    expect(document.activeElement).toBe(remove("one"));
    remove("one").click();
    expect(document.activeElement).toBe(select);
  } finally {
    widget.dispose();
    widget.node.remove();
  }
});
test("validates the model count against the current form limit; discard restores the saved selection", async () => {
  vi.stubGlobal("fetch", vi.fn().mockResolvedValue(Response.json({ models: ["one","two"], allowed_models: [] })));
  const { widget, select, stage } = setup(["one"], false, 1);
  await vi.waitFor(() => expect(select.disabled).toBe(false));
  select.value = "two"; select.dispatchEvent(new Event("change"));
  expect(stage).toHaveBeenCalledWith(["one","two"]);
  expect(widget.draft!.validate()).toBe(false);
  widget.draft!.update(["one"], field as WidgetEnvironment["field"]);
  expect(widget.draft!.validate()).toBe(true);
  widget.dispose();
});
