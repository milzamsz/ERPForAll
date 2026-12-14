/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import { boundActionsDropdown, loadBoundActions, runBoundAction } from "../src/client/bound-actions.js";
import type { RpcClient } from "../src/client/transport.js";

afterEach(() => { vi.restoreAllMocks(); document.body.replaceChildren(); });

type Call = { model: string; method: string; args: Record<string, unknown>; options: unknown };
function fakeRpc(answer: (call: Call) => unknown): { rpc: RpcClient; calls: Call[] } {
  const calls: Call[] = [];
  const rpc = { call: vi.fn(async (model: string, method: string, args: Record<string, unknown>, options: unknown) => { const call = { model, method, args, options }; calls.push(call); return answer(call); }) };
  return { rpc: rpc as unknown as RpcClient, calls };
}
const flag = { id: 41, name: "Flag contacts without email" };

test("the bound actions of a model are read from the server", async () => {
  const { rpc, calls } = fakeRpc(() => [flag]);
  expect(await loadBoundActions(rpc, "res.partner")).toEqual([flag]);
  expect(calls).toEqual([{ model: "ir.actions.server", method: "erp_bound_actions", args: { res_model: "res.partner" }, options: {} }]);
});

test("an answer that is not a list of named actions is refused", async () => {
  await expect(loadBoundActions(fakeRpc(() => ({})).rpc, "res.partner")).rejects.toThrow("did not answer the action list with a list");
  await expect(loadBoundActions(fakeRpc(() => [{ id: "41", name: "x" }]).rpc, "res.partner")).rejects.toThrow("no id or no name");
  await expect(loadBoundActions(fakeRpc(() => [{ id: 41 }]).rpc, "res.partner")).rejects.toThrow("no id or no name");
});

test("running an action sends its id and the records as a write, and hands the answer back", async () => {
  const next = { type: "ir.actions.client", tag: "display_notification", params: { message: "2 flagged" } };
  const { rpc, calls } = fakeRpc(() => next);
  expect(await runBoundAction(rpc, flag, "res.partner", [7, 9])).toBe(next);
  expect(calls).toEqual([{ model: "ir.actions.server", method: "erp_run", args: { action_id: 41, res_model: "res.partner", res_ids: [7, 9] }, options: { write: true } }]);
});

test("running an action sends the page's companies, current first, so the script works in them", async () => {
  const { rpc, calls } = fakeRpc(() => false);
  const context = { allowed_company_ids: [2, 1, 3], lang: "en_US", tz: "Asia/Jakarta" };
  expect(await runBoundAction(rpc, flag, "res.partner", [7], context)).toBe(false);
  expect(calls).toEqual([{ model: "ir.actions.server", method: "erp_run",
    args: { action_id: 41, res_model: "res.partner", res_ids: [7], context: { allowed_company_ids: [2, 1, 3], lang: "en_US", tz: "Asia/Jakarta" } },
    options: { write: true } }]);
});

test("running an action on no record is refused before any call", async () => {
  const { rpc, calls } = fakeRpc(() => false);
  await expect(runBoundAction(rpc, flag, "res.partner", [])).rejects.toThrow("Select at least one record");
  expect(calls).toEqual([]);
});

test("the Actions button lists the bound actions and picks the one clicked", async () => {
  const { rpc } = fakeRpc(() => [flag, { id: 42, name: "Archive stale" }]);
  const pick = vi.fn();
  const actions = boundActionsDropdown(rpc, "res.partner", pick, () => {});
  document.body.append(actions.node);
  expect(actions.node.hidden).toBe(true);
  await vi.waitFor(() => expect(actions.node.hidden).toBe(false));
  const toggle = actions.node.querySelector<HTMLButtonElement>(".bound-actions-toggle-btn")!;
  expect(toggle.textContent).toBe("Actions");
  toggle.click();
  expect([...actions.node.querySelectorAll(".bound-action-btn")].map(item => item.textContent)).toEqual(["Flag contacts without email", "Archive stale"]);
  actions.node.querySelector<HTMLButtonElement>(".bound-action-btn")!.click();
  expect(pick).toHaveBeenCalledWith(flag);
  expect(rpc.call).toHaveBeenCalledTimes(1);
  actions.dispose();
});

test("a model without a bound action has no Actions button, and a failed background read reports nothing", async () => {
  const none = boundActionsDropdown(fakeRpc(() => []).rpc, "res.partner", () => {}, () => {});
  const report = vi.fn();
  const failing = boundActionsDropdown(fakeRpc(() => { throw new Error("offline"); }).rpc, "res.partner", () => {}, report);
  document.body.append(none.node, failing.node);
  await new Promise(resolve => setTimeout(resolve, 0));
  expect(none.node.hidden).toBe(true);
  expect(failing.node.hidden).toBe(true);
  expect(report).not.toHaveBeenCalled();
  none.dispose(); failing.dispose();
});
