/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { valueFromParts, type EditorLocale } from "./datetime-values.js";
import { button, el, errorMessage, labelled } from "./dom.js";
import { icon } from "./icons.js";
import type { Field } from "./metadata.js";
import { parseNumeric, type NumericLocale } from "./numeric-values.js";
import type { PopoverHandle, PopoverService } from "./popover.js";
import type { SearchModel } from "./search/search-model.js";
import { ClientError } from "./transport.js";

/** Date inputs represent days in the signed-in user's timezone. */
function day(value: string, field: Field, end: boolean, locale: EditorLocale): string {
  if (field.kind === "date") return value;
  const [year, month, date] = value.split("-").map(Number);
  const parsed = valueFromParts("datetime", { year: year!, month: month!, day: date!,
    hour: end ? 23 : 0, minute: end ? 59 : 0, second: end ? 59 : 0 }, locale);
  if (!parsed.ok) throw parsed.error;
  if (!parsed.value) throw new ClientError("validation", "Enter a date.");
  return parsed.value;
}

/** Use the same typed custom filters, search chips and URL as the search menu. */
export function columnFilter(field: Field, search: SearchModel, popovers: PopoverService, locale: EditorLocale,
  numeric: NumericLocale, apply: () => void): HTMLButtonElement | undefined {
  const temporal = field.kind === "date" || field.kind === "datetime";
  const number = ["integer", "float", "monetary"].includes(field.kind);
  const text = ["char", "text", "many2one"].includes(field.kind);
  const options = field.kind === "boolean" ? [["true", "Yes"], ["false", "No"]] as const : field.selection;
  if (field.options?.password || !(temporal || number || text || options?.length)) return;
  let panel: PopoverHandle | undefined;
  const trigger = button("", () => {
    if (panel) { panel.close(); return; }
    const form = el("form", undefined, "list-input-panel");
    const operator = el("select"), value = options ? el("select") : el("input"), until = el("input");
    form.append(el("strong", field.label));
    if (temporal && value instanceof HTMLInputElement) {
      value.type = until.type = "date";
      form.append(labelled("From", value), labelled("Through", until));
    } else {
      if (field.kind === "many2one" && field.relation === "res.users") {
        form.append(button("Assigned to me (@me)", () => {
          try { search.addCustomFilter(field.name, "=", "@me"); }
          catch (failure) { error.textContent = errorMessage(failure); return; }
          panel?.close(); apply();
        }));
      }
      const operators = number ? ["=", "!=", ">", ">=", "<", "<="] : text ? ["ilike"] : ["=", "!="];
      for (const op of operators) operator.append(new Option(op === "ilike" ? "Contains" : op, op));
      if (options) for (const [key, label] of options) value.append(new Option(label, key));
      if (number) value.inputMode = "decimal";
      if (value instanceof HTMLInputElement) value.maxLength = 256;
      value.required = true;
      form.append(labelled("Operator", operator), labelled("Value", value));
    }
    const error = el("span", undefined, "field-error"), submit = el("button", "Apply", "primary");
    error.setAttribute("role", "alert"); submit.type = "submit";
    form.append(error, submit);
    form.addEventListener("submit", event => {
      event.preventDefault();
      try {
        if (temporal) {
          if (!value.value && !until.value) throw new ClientError("validation", "Enter at least one date.");
          if (value.value && until.value && value.value > until.value) throw new ClientError("validation", "The end must be on or after the start.");
          search.addCustomFilters(field.name, [
            ...(value.value ? [{ operator: ">=", value: day(value.value, field, false, locale) }] : []),
            ...(until.value ? [{ operator: "<=", value: day(until.value, field, true, locale) }] : []),
          ]);
        } else {
          const raw = number ? parseNumeric(value.value, field.kind === "integer" ? "integer" : "float", numeric) : value.value;
          search.addCustomFilter(field.name, operator.value, raw);
        }
      } catch (failure) { error.textContent = errorMessage(failure); return; }
      panel?.close();
      apply();
    });
    panel = popovers.open(trigger, form, { restoreFocus: true, onClose: () => {
      panel = undefined; trigger.setAttribute("aria-expanded", "false");
    } });
    trigger.setAttribute("aria-expanded", "true"); value.focus();
  }, "icon-button list-column-filter");
  trigger.title = `Filter ${field.label}`;
  trigger.setAttribute("aria-label", trigger.title);
  trigger.setAttribute("aria-haspopup", "dialog"); trigger.setAttribute("aria-expanded", "false");
  trigger.append(icon("search"));
  return trigger;
}
