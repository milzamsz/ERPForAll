/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/** Leaves an edited field in the order a browser does: the field's `change` comes out of its blur, before the next control
 *  has the focus and before the button is released. Whatever the change handler does to the page happens in between. */

/** Types into the control that has the focus, as a keyboard or a barcode scanner does; without a focus the text is lost. */
export function type(text: string): void {
  const target = document.activeElement;
  if (!(target instanceof HTMLInputElement || target instanceof HTMLTextAreaElement) || target.disabled || target.readOnly) return;
  const start = target.selectionStart ?? target.value.length, end = target.selectionEnd ?? target.value.length;
  target.value = target.value.slice(0, start) + text + target.value.slice(end);
  target.setSelectionRange(start + text.length, start + text.length);
  target.dispatchEvent(new Event("input", { bubbles: true }));
}

/** An edited field tells its `change` when it loses the focus, whoever moves that. */
function changeOnBlur(from: HTMLElement): void {
  from.addEventListener("blur", () => from.dispatchEvent(new Event("change", { bubbles: true })), { once: true, capture: true });
}

/** Tab out of `from`; `to` is the control that follows it. A dialog moves the focus itself; elsewhere the browser does, and
 *  selects the text of the field it reaches. */
export function tab(from: HTMLElement, to: HTMLElement): void {
  changeOnBlur(from);
  if (!from.dispatchEvent(new KeyboardEvent("keydown", { key: "Tab", code: "Tab", bubbles: true, cancelable: true }))) return;
  from.blur();
  to.focus();
  if (to instanceof HTMLInputElement && document.activeElement === to) to.select();
}

/** Press Enter in `from` while it holds an edit. A field also loses the focus, and tells its `change`, when the page disables it. */
export function enter(from: HTMLInputElement): void {
  changeOnBlur(from);
  const { get, set } = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, "disabled")!;
  Object.defineProperty(from, "disabled", { configurable: true, get, set(value: boolean) { if (value) from.blur(); set!.call(from, value); } });
  from.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", code: "Enter", bubbles: true, cancelable: true }));
}

/** Press the button on `to` while `from` holds an edit. */
export function press(from: HTMLElement, to: HTMLElement): void {
  changeOnBlur(from);
  to.dispatchEvent(new MouseEvent("pointerdown", { bubbles: true, cancelable: true, buttons: 1 }));
  if (!to.dispatchEvent(new MouseEvent("mousedown", { bubbles: true, cancelable: true, buttons: 1 }))) return;
  from.blur();
  to.focus();
}

/** Release the button over `to`. The click is lost when the pressed element is no longer on the page. */
export function release(to: HTMLElement): void {
  if (!to.isConnected) return;
  to.dispatchEvent(new MouseEvent("pointerup", { bubbles: true, cancelable: true }));
  to.dispatchEvent(new MouseEvent("mouseup", { bubbles: true, cancelable: true }));
  to.click();
}

export function click(from: HTMLElement, to: HTMLElement): void { press(from, to); release(to); }
