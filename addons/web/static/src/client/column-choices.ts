/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, el } from "./dom.js";
import { icon } from "./icons.js";
import type { Field } from "./metadata.js";
import type { PopoverHandle, PopoverService } from "./popover.js";

/** The first declared visible field identifies the row. Preferences affect presentation only. */
export function columnChoices(fields: readonly Field[], scope: string | undefined, popovers: PopoverService | undefined,
  changed: () => void, report: (error: unknown) => void) {
  const allowed = fields.filter(field => !field.invisible);
  const anchor = allowed.find(field => !field.defaultHidden) ?? allowed[0];
  const optional = allowed.filter(field => field.name !== anchor?.name);
  const key = scope && `erpforall.columns.${scope}`;
  const choicesByName = new Map<string, boolean>();
  let layout: Map<string, boolean> | undefined;
  let order: string[] = [], dragging: string | undefined;
  const visible = (field: Field) => field.name === anchor?.name || ((layout ?? choicesByName).get(field.name) ?? !field.defaultHidden);
  const selected = (): Field[] => {
    const fields = allowed.filter(visible);
    if (!order.length) return fields;
    const ranks = new Map(order.map((name, i) => [name, i]));
    const rank = (field: Field) => field === anchor ? -1 : ranks.get(field.name) ?? order.length;
    return fields.sort((a, b) => rank(a) - rank(b));
  };
  if (key) {
    try {
      const saved: unknown = JSON.parse(localStorage.getItem(key) ?? "{}");
      // Older clients stored an array of explicitly hidden columns.
      if (Array.isArray(saved) && saved.every(name => typeof name === "string")) {
        for (const field of optional) if (saved.includes(field.name)) choicesByName.set(field.name, false);
      } else if (saved !== null && typeof saved === "object" && !Array.isArray(saved) && Object.values(saved).every(value => typeof value === "boolean")) {
        for (const field of optional) if (Object.hasOwn(saved, field.name)) choicesByName.set(field.name, (saved as Record<string, boolean>)[field.name]!);
      } else throw new Error("Invalid saved column choices.");
    } catch (error) { report(error); }
  }
  let panel: PopoverHandle | undefined;
  const trigger = button("", () => {
    if (panel) { panel.close(); return; }
    if (!popovers) return;
    const choices = el("div", undefined, "column-choices");
    for (const field of optional) {
      const label = el("label"), input = el("input");
      input.type = "checkbox"; input.checked = visible(field);
      input.addEventListener("change", () => {
        (layout ?? choicesByName).set(field.name, input.checked);
        if (!layout && key) try {
          localStorage.setItem(key, JSON.stringify(Object.fromEntries(choicesByName)));
        } catch (error) { report(error); }
        changed();
      });
      label.append(input, document.createTextNode(field.label)); choices.append(label);
    }
    panel = popovers.open(trigger, choices, { role: "dialog", restoreFocus: true,
      onClose: () => { panel = undefined; trigger.setAttribute("aria-expanded", "false"); } });
    trigger.setAttribute("aria-expanded", "true");
    choices.querySelector("input")?.focus();
  }, "icon-button column-choices-trigger");
  trigger.append(icon("sliders-horizontal"));
  trigger.title = "Choose columns"; trigger.setAttribute("aria-label", trigger.title);
  trigger.setAttribute("aria-haspopup", "dialog"); trigger.setAttribute("aria-expanded", "false");
  return {
    visible: selected,
    applyLayout(names?: string[]) {
      layout = names ? new Map(optional.map(field => [field.name, names.includes(field.name)])) : undefined;
      order = names ? [...names] : [];
    },
    moveButtons(field: Field, title: HTMLButtonElement, announce: HTMLElement) {
      title.dataset["column"] = field.name;
      if (field === anchor) return;
      title.draggable = true;
      title.title += " · Drag or press Ctrl+Shift+Left/Right to move";
      title.setAttribute("aria-keyshortcuts", "Control+Shift+ArrowLeft Control+Shift+ArrowRight");
      const move = (name: string, target: number): void => {
        const names = selected().map(item => item.name), source = names.indexOf(name);
        const owner = title.closest(".list-results");
        if (source < 0 || target < 0 || source === target || target >= names.length || names[target] === anchor?.name) return;
        names.splice(source, 1); names.splice(target, 0, name);
        order = names;
        changed();
        const controls = owner?.querySelectorAll<HTMLButtonElement>("button[data-column]");
        const control = controls && [...controls].find(button => button.dataset["column"] === name);
        control?.focus();
        announce.textContent = `${allowed.find(item => item.name === name)!.label} moved to column ${target + 1} of ${names.length}.`;
      };
      const position = () => selected().indexOf(field);
      title.addEventListener("keydown", event => {
        if (!event.ctrlKey || !event.shiftKey || !["ArrowLeft", "ArrowRight"].includes(event.key)) return;
        event.preventDefault();
        move(field.name, position() + (event.key === "ArrowRight" ? 1 : -1));
      });
      title.addEventListener("dragstart", event => {
        dragging = field.name;
        event.dataTransfer?.setData("text/plain", field.label);
      });
      title.addEventListener("dragover", event => { if (dragging !== undefined) event.preventDefault(); });
      title.addEventListener("dragend", () => { dragging = undefined; });
      title.addEventListener("drop", event => {
        if (dragging === undefined) return;
        event.preventDefault();
        move(dragging, position()); dragging = undefined;
      });
    },
    attach(cell?: HTMLTableCellElement) {
      if (!cell || !optional.length || !popovers) return;
      cell.classList.add("column-choices-anchor"); cell.append(trigger);
    },
    dispose: () => panel?.close("dispose"),
  };
}
