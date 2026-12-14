/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, el } from "./dom.js";
import { icon } from "./icons.js";
import { attachMenuDropdown } from "./menu-dropdown.js";
import { ClientError, type CallOptions, type RpcClient } from "./transport.js";

/** A server action the Actions menu offers for a model (`ir.actions.server.erp_bound_actions`). */
export interface BoundAction { readonly id: number; readonly name: string }

const MODEL = "ir.actions.server";

/** The server actions bound to `model` that the user may see; the server decides (the actions' groups). */
export async function loadBoundActions(rpc: RpcClient, model: string, options: CallOptions = {}): Promise<BoundAction[]> {
  const answer = await rpc.call(MODEL, "erp_bound_actions", { res_model: model }, options);
  if (!Array.isArray(answer)) throw new ClientError("server", "The server did not answer the action list with a list.");
  return answer.map(item => {
    const entry = typeof item === "object" && item !== null ? item as Record<string, unknown> : {};
    if (!Number.isSafeInteger(entry["id"]) || typeof entry["name"] !== "string") throw new ClientError("server", "An action of the Actions menu has no id or no name.");
    return { id: entry["id"] as number, name: entry["name"] };
  });
}

/**
 * Run `action` on `ids` of `model` as the user. Answers what the server wants done next (an action dictionary for
 * `erp_normalize_action_result`), or `false` when the action only changed records. `context` is the session context
 * of the page (its `allowed_company_ids`, current company first, with `lang` and `tz`): without it the server runs
 * the action in the companies last saved for the user, which differ from the page's when it was opened from an
 * address naming other companies.
 */
export async function runBoundAction(rpc: RpcClient, action: BoundAction, model: string, ids: readonly number[],
  context?: Readonly<Record<string, unknown>>): Promise<unknown> {
  if (!ids.length) throw new ClientError("validation", "Select at least one record to run the action on.");
  const args: Record<string, unknown> = { action_id: action.id, res_model: model, res_ids: [...ids] };
  if (context !== undefined) args["context"] = { ...context };
  return rpc.call(MODEL, "erp_run", args, { write: true });
}

export interface BoundActionsDropdown { readonly node: HTMLElement; dispose(): void }

/**
 * The Actions button of a list selection or a form, after Print: one entry per bound server action. A model without
 * one has no button. It carries the Print button's classes so both look and disable alike.
 */
export function boundActionsDropdown(rpc: RpcClient, model: string, pick: (action: BoundAction) => void, report: (error: unknown) => void,
  actions: () => Promise<BoundAction[]> = () => loadBoundActions(rpc, model, { background: true })): BoundActionsDropdown {
  const node = el("div", undefined, "nav-dropdown print-dropdown bound-actions-dropdown");
  node.hidden = true;
  const toggle = button("Actions", () => {}, "print-toggle-btn bound-actions-toggle-btn has-action-icon");
  toggle.prepend(icon("zap"));
  toggle.setAttribute("aria-haspopup", "menu");
  const menu = el("div", undefined, "nav-dropdown-menu print-menu bound-actions-menu");
  menu.setAttribute("aria-label", "Actions");
  node.append(toggle, menu);
  let live = true;
  let state: "idle" | "loading" | "done" = "idle";
  const load = (asked: boolean): void => {
    if (state !== "idle") return;
    state = "loading";
    void actions().then(entries => {
      if (!live) return;
      menu.replaceChildren();
      for (const entry of entries) {
        const item = button(entry.name, () => { dropdown.close(true); pick(entry); }, "dropdown-item bound-action-btn");
        item.setAttribute("role", "menuitem");
        menu.append(item);
      }
      state = "done";
      if (!entries.length) { dropdown.close(false); node.hidden = true; return; }
      node.hidden = false;
      dropdown.refresh();
    }).catch((error: unknown) => {
      // A failed background read hides nothing for good: the next page reads again. Only an asked read is reported.
      state = "idle";
      if (live && asked) report(error);
    });
  };
  const dropdown = attachMenuDropdown({ trigger: toggle, menu, mode: "class-open", onOpen: () => load(true) });
  load(false);
  return { node, dispose: () => { live = false; dropdown.dispose(); } };
}
