/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { DialogService, type DialogHandle } from "./dialog-service.js";
import { icon, type IconName } from "./icons.js";
import { t } from "./translate.js";

/** Built-in commands with a fixed icon. Only code opts in through `actionButton`: a label that comes from data
 *  (a menu, view, page or arch button that happens to read "Actions" or "Delete") never gets one. */
const actionIcons = {"Edit layout":"panels-top-left", New:"plus", Save:"save", Discard:"rotate-ccw", Reload:"refresh-cw", Archive:"archive", Unarchive:"archive-restore", Delete:"trash", Duplicate:"files", Search:"search", Previous:"chevron-left", Next:"chevron-right", Actions:"chevron-down"} as const satisfies Readonly<Record<string, IconName>>;
export type ActionLabel = keyof typeof actionIcons;
export function isActionLabel(label: string): label is ActionLabel { return Object.hasOwn(actionIcons, label); }
/** The shown text of each built-in command, in the user's language (translate.ts); written as literal calls so they extract. */
const actionTexts: { readonly [K in ActionLabel]: () => string } = {
  "Edit layout": () => t("Edit layout"), New: () => t("New"), Save: () => t("Save"), Discard: () => t("Discard"), Reload: () => t("Reload"), Archive: () => t("Archive"),
  Unarchive: () => t("Unarchive"), Delete: () => t("Delete"), Duplicate: () => t("Duplicate"), Search: () => t("Search"),
  Previous: () => t("Previous"), Next: () => t("Next"), Actions: () => t("Actions"),
};

export function el<K extends keyof HTMLElementTagNameMap>(tag: K, label?: string, className?: string): HTMLElementTagNameMap[K] {
  const node = document.createElement(tag);
  if (label !== undefined) node.textContent = label;
  if (className) node.className = className;
  return node;
}
export function button(label: string, action: () => void, className?: string): HTMLButtonElement {
  const node = el("button", label, className);
  node.type = "button"; node.addEventListener("click", action); return node;
}
export function dialogCloseButton(action: () => void, className = "message-dialog-close"): HTMLButtonElement {
  const node = button("", action, className);
  node.title = t("Close");
  node.setAttribute("aria-label", node.title);
  node.append(icon("x"));
  return node;
}
export function actionButton(label: ActionLabel, action: () => void, className?: string): HTMLButtonElement {
  const node = button(actionTexts[label](), action, className);
  node.classList.add("has-action-icon");
  if (label === "New") node.dataset["hotkey"] = "c";
  if (label === "Actions") node.append(icon(actionIcons[label]));
  else node.prepend(icon(actionIcons[label]));
  return node;
}
/** Swaps the label of an `actionButton` and its icon together (Archive becomes Unarchive); a bare textContent would drop the icon. */
export function relabelActionButton(node: HTMLButtonElement, label: Exclude<ActionLabel, "Actions">): void {
  node.replaceChildren(actionTexts[label]()); node.prepend(icon(actionIcons[label]));
}
export function labelled(label: string, control: HTMLElement): HTMLElement {
  const wrapper = el("label", undefined, "field-label"); wrapper.append(el("span", label), control); return wrapper;
}
export function errorMessage(error: unknown): string { return error instanceof Error ? error.message : "The operation failed. Please reload and try again."; }
/** The caller names no intent for a choice, so a delete-like caption gets the destructive style. */
const DESTRUCTIVE_CAPTION = /^(delete|remove|unlink|archive)\b/i;
const choiceServices = new WeakMap<Document, DialogService>();
/** Confirmation decision identity is independent of its visible captions. */
export async function confirmChoice(options: {title:string;message:string;accept:string;cancel:string;signal?:AbortSignal;service?:DialogService}): Promise<boolean> {
  if(options.signal?.aborted)return false;
  let dialogs=options.service??choiceServices.get(document);
  if(dialogs?.active() && !dialogs.active()!.isConnected){dialogs.dispose();dialogs=undefined;}
  if(!dialogs){dialogs=new DialogService(error=>{queueMicrotask(()=>{throw error;});});choiceServices.set(document,dialogs);}
  const handle=dialogs.confirm({title:options.title,message:options.message,confirmLabel:options.accept,cancelLabel:options.cancel,
    destructive:DESTRUCTIVE_CAPTION.test(options.accept),...(options.signal?{signal:options.signal}:{})});
  handle.dialog.querySelector<HTMLButtonElement>('.message-dialog-footer [data-default-action]')?.focus();
  return await handle.result==='confirm';
}
/** Standalone choices share a document stack; app callers supply their owned service explicitly. */
export async function choose(title: string, message: string, choices: readonly string[], signal?: AbortSignal, service?: DialogService): Promise<string | null> {
  if (signal?.aborted) return null;
  let dialogs = service ?? choiceServices.get(document);
  if (dialogs?.active() && !dialogs.active()!.isConnected) { dialogs.dispose(); dialogs = undefined; }
  if (!dialogs) {
    dialogs = new DialogService(error => { queueMicrotask(() => { throw error; }); });
    choiceServices.set(document, dialogs);
  }
  const actions = el("div", undefined, "actions");
  return new Promise(resolve => {
    let settled = false, handle: DialogHandle | undefined;
    const finish = (value: string | null): void => {
      if (settled) return;
      settled = true; handle?.close(); resolve(value);
    };
    // The first choice is the primary one: it is listed last (right-aligned footer), focused first, and uses the danger
    // style when its caption is destructive. Ctrl+Enter runs it.
    const built = choices.map((choice, index) => {
      const action = (): void => finish(choice);
      const className = index !== 0 ? "" : DESTRUCTIVE_CAPTION.test(choice) ? "danger" : "primary";
      const node = isActionLabel(choice) ? actionButton(choice, action, className) : button(choice, action, className);
      if (choice === "Save") node.dataset["hotkey"] = "s";
      if (choice === "Discard") node.dataset["hotkey"] = "j";
      if (choice === "Cancel") node.dataset["hotkey"] = "x";
      if (index === 0) node.dataset["defaultAction"] = "";
      return node;
    });
    actions.append(...built.reverse());
    handle = dialogs.open({ title, body: message, size: "sm", footer: actions,
      dismiss: () => { finish(null); }, onClose: () => finish(null), ...(signal ? { signal } : {}) });
    // Choices preserve their primary-action keyboard path; the generic shell defaults to its close control.
    if (handle.dialog.isConnected) actions.querySelector<HTMLButtonElement>("[data-default-action]")?.focus();
  });
}
