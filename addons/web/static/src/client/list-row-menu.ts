/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import type { BoundAction } from "./bound-actions.js";
import { button, el } from "./dom.js";
import { icon } from "./icons.js";
import type { PopoverHandle, PopoverService } from "./popover.js";
import type { PrintableReport } from "./report-print.js";

export interface RowCommands {
  popovers: PopoverService;
  selected: ReadonlySet<number>;
  open?: (id: number, newTab: boolean) => void;
  actions: () => Promise<BoundAction[]>;
  reports: () => Promise<PrintableReport[]>;
  run: (action: BoundAction, ids: number[]) => void;
  print: (report: PrintableReport, ids: number[]) => void;
  report: (error: unknown) => void;
}

/** One accessible, nested set of commands for this record or its current selection. */
export function rowMenu(row: HTMLTableRowElement, id: number, commands: RowCommands): HTMLButtonElement {
  let panel: PopoverHandle | undefined;
  const trigger = button("", () => {
    if (panel) { panel.close(); return; }
    const targets = () => commands.selected.has(id) ? [...commands.selected] : [id];
    const group = el("div", undefined, "list-row-menu");
    const add = (label: string, act: () => void) => group.append(button(label, () => { panel?.close(); act(); }));
    if (commands.open) add("Open record", () => commands.open!(id, false));
    const initial = targets(), count = initial.length;
    group.append(el("strong", count > 1 ? `${count} selected records` : `Record ${id}`));
    const loading = el("span", "Loading actions…", "muted"); group.append(loading);
    if (!row.contains(document.activeElement)) trigger.focus();
    panel = commands.popovers.open(trigger, group, { restoreFocus: true,
      onClose: () => { panel = undefined; trigger.setAttribute("aria-expanded", "false"); } });
    trigger.setAttribute("aria-expanded", "true");
    group.tabIndex = -1; (group.querySelector("button") ?? group).focus();
    const section = <T extends { name: string }>(label: string, items: T[], pick: (item: T, ids: number[]) => void): void => {
      if (!items.length) return;
      const details = el("details"); details.append(el("summary", label));
      for (const item of items) details.append(button(item.name, () => {
        const ids = targets();
        panel?.close();
        if (ids.length !== count || ids.some((id, index) => id !== initial[index])) { commands.report(new Error("The selection changed. Open the row menu again.")); return; }
        pick(item, ids);
      }));
      group.append(details);
    };
    void Promise.all([commands.actions(), commands.reports()]).then(([actions, reports]) => {
      if (!group.isConnected) return;
      if (actions.length || reports.length) loading.remove(); else loading.textContent = "No additional actions";
      section("Actions", actions, commands.run); section("Print", reports, commands.print);
    }).catch(error => { if (group.isConnected) { loading.textContent = "Actions unavailable"; commands.report(error); } });
  }, "icon-button list-row-actions");
  trigger.append(icon("chevron-down")); trigger.title = `Actions for record ${id}`;
  trigger.setAttribute("aria-label", trigger.title); trigger.setAttribute("aria-haspopup", "dialog"); trigger.setAttribute("aria-expanded", "false");
  trigger.addEventListener("click", event => event.stopPropagation());
  row.addEventListener("contextmenu", event => {
    if ((event.target as Element).closest("a, button, input, select, textarea")) return;
    event.preventDefault(); trigger.click();
  });
  row.addEventListener("keydown", event => {
    if ((event.key === "ContextMenu" || event.shiftKey && event.key === "F10") &&
        (event.target as Element).matches("td[tabindex], [data-record-open]")) {
      event.preventDefault(); trigger.click();
    }
  });
  return trigger;
}
