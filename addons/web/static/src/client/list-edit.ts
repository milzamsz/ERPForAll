/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, el, errorMessage } from "./dom.js";
import { effectiveField } from "./field-modifiers.js";
import type { Field, View } from "./metadata.js";
import { RecordState } from "./record.js";
import { resolveFieldWidget, type WidgetEnvironment } from "./registry.js";
import { ClientError } from "./transport.js";

/** Opt in on both list and column. A record form may narrow this further. */
export function editableColumn(list: View, form: View | undefined, field: Field, record: Record<string, unknown>): boolean {
  if (!list.canEdit || !field.modifiers?.readonly || field.readonly || field.options?.password ||
      !["char", "integer", "float", "date", "datetime"].includes(field.kind) || field.kind !== field.widget ||
      !form || form.mode !== "record" || form.canEdit === false) return false;
  const source = form.fields.find(item => item.name === field.name);
  if (!source || source.readonly || source.options?.password || source.widget !== source.kind) return false;
  // Refuse to guess at modifiers whose inputs the list did not read.
  for (const expression of Object.values(source.modifiers ?? {})) {
    if (expression?.nodes.some(node => node.kind === "name" && !Object.hasOwn(record, node.name))) return false;
  }
  const policy = effectiveField(source, list.fields, record);
  return !policy.invisible && !policy.readonly;
}

export async function editCell(anchor: HTMLElement, id: number, list: View, form: View, field: Field,
  env: Pick<WidgetEnvironment, "rpc" | "context" | "editorLocale" | "numericLocale" | "report" | "run" | "signal"> &
    Required<Pick<WidgetEnvironment, "messages" | "model">>, reload: () => Promise<void>): Promise<void> {
  // Onchange can read sibling values. Only the explicitly selected column is writable.
  const fields = list.fields.map(item => item.name === field.name ? item : { ...item, readonly: true, forceSave: false });
  const state = new RecordState(env.rpc, env.model, fields, env.context);
  await state.load(id);
  if (!anchor.isConnected) return;
  if (!editableColumn(list, form, field, state.values) || effectiveField(field, fields, state.values).invisible) {
    throw new ClientError("validation", "This field is no longer editable. Reload the list.");
  }
  const source = effectiveField(form.fields.find(item => item.name === field.name)!, fields, state.values);
  const editor = resolveFieldWidget(field.kind, "form").render({
    ...env, field: { ...source, required: source.required || field.required }, fields, value: state.values[field.name],
    values: state.values, change: value => state.change(field.name, value), viewContext: "form"
  });
  const area = el("div", undefined, "list-input-panel"), error = el("span", undefined, "field-error");
  error.setAttribute("role", "alert");
  const controls = el("div", undefined, "list-edit-actions");
  const cancel = button("Cancel", () => panel.close());
  const save = button("Save", () => env.run(async () => {
    if (save.disabled) return;
    const active = document.activeElement;
    if (active instanceof HTMLElement && editor.node.contains(active)) active.blur();
    editor.prepareValidation?.();
    const invalid = editor.node.querySelector<HTMLElement>(":invalid, [aria-invalid=true]");
    if (invalid) { invalid.focus(); return; }
    if (!state.dirty) { panel.close(); return; }
    error.textContent = ""; save.disabled = cancel.disabled = true; editor.node.inert = true;
    try {
      await state.onchange(field.name);
      if (!area.isConnected) return;
      await state.save();
    } catch (failure) {
      error.textContent = errorMessage(failure);
      save.disabled = state.writeUncertain; cancel.disabled = false; editor.node.inert = false;
      editor.node.querySelector("input")?.focus(); return;
    }
    panel.close(); await reload();
  }), "primary");
  controls.append(save, cancel); area.append(editor.node, error, controls);
  const panel = env.messages.popovers.open(anchor, area, {
    restoreFocus: true, dismissOnOutside: false, onClose: () => editor.dispose()
  });
  editor.node.querySelector("input")?.focus();
}
