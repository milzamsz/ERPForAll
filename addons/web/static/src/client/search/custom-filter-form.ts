/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { valueFromParts } from "../datetime-values.js";
import type { Field } from "../metadata.js";
import { customOperators, domainPreview, isMembership, operatorLabels, picksRecords } from "./custom-filter.js";
import type { SearchModel } from "./search-model.js";

type ReadValue = () => { value: unknown; labels?: string[] };

function recordPicker(model: SearchModel, field: Field, multiple: boolean, input: HTMLInputElement, host: HTMLElement,
  update: () => void, report: (error: unknown) => void): ReadValue {
  const selected = new Map<number, string>();
  const chosen = document.createElement("div"), matches = document.createElement("div");
  input.type = "search";
  input.placeholder = `Search ${field.label}…`;
  host.append(chosen, input, matches);
  let request = 0;
  const showSelection = (): void => {
    chosen.replaceChildren();
    for (const [id, label] of selected) {
      const remove = document.createElement("button");
      remove.type = "button";
      remove.textContent = `${label} ×`;
      remove.setAttribute("aria-label", `Remove ${label}`);
      remove.addEventListener("click", () => { selected.delete(id); showSelection(); });
      chosen.append(remove);
    }
    input.focus();
    update();
  };
  input.addEventListener("input", async () => {
    const current = ++request;
    matches.replaceChildren();
    if (!input.value.trim()) return;
    try {
      const records = await model.customRecords(field.name, input.value);
      if (current !== request || !host.contains(input)) return;
      if (!records.length) matches.textContent = "No matching records.";
      for (const { id, display_name } of records) {
        const option = document.createElement("button");
        option.type = "button";
        option.className = "erp-search-menu-item";
        option.textContent = display_name;
        option.addEventListener("click", () => {
          if (!multiple) selected.clear();
          selected.set(id, display_name);
          input.value = "";
          matches.replaceChildren();
          showSelection();
        });
        matches.append(option);
      }
    } catch (error) {
      if (current === request && host.contains(input)) report(error);
    }
  });
  return () => ({ value: multiple ? [...selected.keys()] : [...selected.keys()][0], labels: [...selected.values()] });
}

function valueControl(model: SearchModel, field: Field, operator: string, host: HTMLElement,
  update: () => void, report: (error: unknown) => void): ReadValue {
  host.replaceChildren();
  host.hidden = operator === "set" || operator === "unset";
  if (host.hidden) return () => ({ value: null });
  const multiple = isMembership(operator);
  const options = field.kind === "boolean" ? [["true", "Yes"], ["false", "No"]] as const : field.selection;
  const control = document.createElement(options ? "select" : "input");
  control.className = "erp-custom-val-input";
  control.setAttribute("aria-label", "Custom filter value");
  host.append(control);
  if (control instanceof HTMLSelectElement) {
    control.multiple = multiple;
    for (const [key, label] of options ?? []) control.append(new Option(label, key));
    control.addEventListener("change", update);
    return () => ({ value: multiple ? [...control.selectedOptions].map(option => option.value) : control.value });
  }
  control.maxLength = 256;
  if (picksRecords(field.kind, operator)) return recordPicker(model, field, multiple, control, host, update, report);
  control.placeholder = multiple ? "Comma-separated values…" : "Value…";
  if (["integer", "float", "monetary"].includes(field.kind)) {
    control.type = "number";
    control.step = field.kind === "integer" ? "1" : "any";
  } else if (field.kind === "date") control.type = "date";
  else if (field.kind === "datetime") { control.type = "datetime-local"; control.step = "1"; }
  control.addEventListener("input", update);
  return () => {
    const value = control.value.trim();
    if (field.kind === "datetime" && value) {
      const [year, month, day, hour, minute, second = 0] = value.split(/[-T:]/).map(Number);
      if (!model.editorLocale) return { value: value.replace("T", " ") + (value.length === 16 ? ":00" : "") };
      const parsed = valueFromParts("datetime", { year: year!, month: month!, day: day!, hour: hour!, minute: minute!, second }, model.editorLocale);
      if (!parsed.ok) throw parsed.error;
      return { value: parsed.value };
    }
    return { value: multiple ? value.split(",").map(item => item.trim()) : value };
  };
}

export function customFilterForm(model: SearchModel, applied: () => void): HTMLFormElement {
  const form = document.createElement("form");
  form.className = "erp-custom-filter-form";
  form.noValidate = true; // A manually edited domain is independent of the visual input.
  const field = document.createElement("select"), operator = document.createElement("select");
  field.className = "erp-custom-field-select";
  operator.className = "erp-custom-op-select";
  field.setAttribute("aria-label", "Custom filter field");
  operator.setAttribute("aria-label", "Custom filter operator");
  for (const item of model.fields.values()) {
    if (!item.options?.password && customOperators(item.kind).length) field.append(new Option(model.fieldLabel(item.name), item.name));
  }
  const host = document.createElement("div");
  const source = document.createElement("textarea");
  source.setAttribute("aria-label", "Domain");
  source.placeholder = "Domain";
  source.spellcheck = false;
  source.rows = 4;
  const note = document.createElement("p");
  note.className = "erp-custom-filter-note muted";
  note.hidden = true;
  const report = (error: unknown): void => {
    note.setAttribute("role", "alert");
    note.hidden = false;
    note.textContent = error instanceof Error ? error.message : "Unable to apply this filter.";
  };
  const submit = document.createElement("button");
  submit.type = "submit";
  submit.className = "erp-btn erp-btn-sm erp-btn-primary";
  submit.textContent = "Apply";
  form.append(field, operator, host);
  if (model.debug) form.append(source);
  form.append(note, submit);

  let read: ReadValue = () => ({ value: null });
  let preview = "";
  const update = (): void => {
    note.hidden = true;
    if (!model.debug) return;
    try {
      const { value, labels } = read();
      preview = domainPreview(model.customCondition(field.value, operator.value, value, labels).domain);
    } catch {
      // An incomplete condition has no preview. Apply reports the exact validation error.
      preview = "";
    }
    source.value = preview;
  };
  const changeOperator = (): void => {
    const item = model.fields.get(field.value);
    if (item) read = valueControl(model, item, operator.value, host, update, report);
    update();
  };
  const changeField = (): void => {
    operator.replaceChildren();
    for (const op of customOperators(model.fields.get(field.value)?.kind ?? "")) operator.append(new Option(operatorLabels[op], op));
    changeOperator();
  };
  field.addEventListener("change", changeField);
  operator.addEventListener("change", changeOperator);
  changeField();
  form.addEventListener("submit", event => {
    event.preventDefault();
    event.stopPropagation();
    try {
      if (model.debug && source.value !== preview) model.addCustomDomain(source.value.trim());
      else {
        const { value, labels } = read();
        model.addCustomFilter(field.value, operator.value, value, labels);
      }
    } catch (error) { report(error); return; }
    applied();
  });
  return form;
}
