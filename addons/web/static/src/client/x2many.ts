/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { passwordResetRows } from "./password-editor.js";
import { t } from "./translate.js";
import { actionButton, button, dialogCloseButton, el } from "./dom.js";
import { renderFormLayout } from "./form-layout.js";
import { renderRibbon, notificationPermissionWidget } from "./message-widgets.js";
import { icon } from "./icons.js";
import { array, integer, object, type Description, type Field, type Node, type Subview, type View } from "./metadata.js";
import { applyOnchangeUpdate, lineFields, lineOnchangeValues, linePolicy, mergeLines, newLineKey, parentOnchangeValues, parseOnchangeWarning, specification, touchNewLine, type Line, type OnchangeWarning } from "./record.js";
import { effectiveField, effectiveNodes } from "./field-modifiers.js";
import { controlDraft } from "./field-shell.js";
import { FormUse, holdTyping, keepFocus } from "./form-changes.js";
import { CurrencyDisplayCache } from "./field-currency.js";
import { constantRelationContext, relationQuery } from "./field-relations.js";
import { resolveFieldWidget, registerFieldWidget, type WidgetEnvironment, type WidgetHandle, type WidgetDraft } from "./registry.js";
import { ClientError } from "./transport.js";
import { columnChoices } from "./column-choices.js";
import { resizeColumns } from "./columns.js";

/** Column widths of each sub-list, kept across the redraws a line change causes (one map per field's sub-view). */
const subListWidths = new WeakMap<Subview, Map<string, number>>();

/** The lines a mounted table shows. A line's onchange can outlive the table, and goes on with the one drawn last. */
interface LineTable {
  readonly signal: AbortSignal | undefined;
  /** The lines as edited here, on top of what the record holds by now. */
  lines(): Line[];
  /** Keeps an edit in the table; `emit` also hands the lines to the record. */
  stage(next: Line[]): void;
  emit(next: Line[]): void;
}
/** Active inline-editing row of each sub-list, kept across parent RecordForm re-renders triggered by line edits/onchange. */
interface InlineEditState {
  rowKey: string;
  focusColumn?: string;
  /** Added here and not edited yet, so the record does not hold it; it ends with the record's `revision`. */
  fresh?: boolean;
  revision: object | undefined;
  pendingOnchange?: Promise<void>;
  table: LineTable;
}
const subListInlineEdit = new WeakMap<Subview, Map<string, InlineEditState>>();

const INLINE_EDIT_KINDS = new Set([
  "char", "text", "integer", "float", "monetary", "selection", "boolean", "date", "datetime", "many2one", "many2many",
]);
const INLINE_UNSUPPORTED_WIDGETS = new Set([
  "password", "html", "code", "image", "binary", "image_url", "many2many_tags_avatar", "one2many",
]);

function rowIdentity(line: Line, index: number): string {
  if (typeof line["__key"] === "string" && line["__key"]) return `k:${line["__key"]}`;
  if (typeof line["id"] === "number" && Number.isSafeInteger(line["id"])) return `i:${line["id"]}`;
  return `n:${index}`;
}

function getInlineEdit(subview: Subview | undefined, fieldName: string): InlineEditState | undefined {
  return subview ? subListInlineEdit.get(subview)?.get(fieldName) : undefined;
}

function setInlineEdit(subview: Subview, fieldName: string, state: InlineEditState): void {
  let map = subListInlineEdit.get(subview);
  if (!map) { map = new Map(); subListInlineEdit.set(subview, map); }
  map.set(fieldName, state);
}

function clearInlineEdit(subview: Subview | undefined, fieldName: string): void {
  if (!subview) return;
  subListInlineEdit.get(subview)?.delete(fieldName);
}

function isInlineEditableColumn(column: Field, environment: WidgetEnvironment): boolean {
  if (!INLINE_EDIT_KINDS.has(column.kind)) return false;
  if (column.options?.password === true) return false;
  if (column.widget && INLINE_UNSUPPORTED_WIDGETS.has(column.widget)) return false;
  if ((column.kind === "many2one" || column.kind === "many2many") && !environment.messages) return false;
  return true;
}

/** How many line-form levels below the opened form get their one2many views attached. A deeper
 *  one2many keeps the name-only list. */
export const SUBVIEW_DEPTH = 3;

/** The views a one2many names for its lines in its constant context (`list_view_ref`, `form_view_ref`), merged into the
 *  context of the comodel's view request: two fields on one comodel (invoice lines and journal items) show different columns. */
export type ViewRefs = Readonly<Record<string, string>>;
function viewRefs(field: Field): ViewRefs | undefined {
  const context = constantRelationContext(field), refs: Record<string, string> = {};
  for (const key of ["list_view_ref", "form_view_ref"]) { const value = context?.[key]; if (typeof value === "string" && value) refs[key] = value; }
  return Object.keys(refs).length ? refs : undefined;
}

/**
 *  One request per comodel; a comodel
 *  that cannot be described leaves its fields with `subviewError`, which the widget shows.
 *  The comodel's own line form is attached the same way, so a line opened in a dialog shows its
 *  one2many with the comodel's list columns. Recursion stops at `SUBVIEW_DEPTH` and at a model
 *  already on the chain (`res.partner` lines inside a partner): such a one2many keeps the
 *  name-only list, and the read specification stays finite. 
 */
export async function attachSubviews(description: Description, view: View, load: (model: string, refs?: ViewRefs) => Promise<Description>,
  chain: ReadonlySet<string> = new Set([description.model]), byModel = new Map<string, Promise<Description>>(), depth = 0): Promise<void> {
  // Every comodel of one level (and each one's own lines) is requested together, not one after another.
  await Promise.all(view.fields.map(async field => {
    if (field.kind !== "one2many" || field.relation === null) return;
    const relation = field.relation;
    // Never attach a recursive subview onto a nested model that is already on the ancestor chain
    // (e.g. project.milestone -> task_ids -> project.task.child_ids): doing so mutates the shared
    // comodel Description into a self-referential cycle and overflows specification().
    // Depth 0 keeps 1-level self-referential one2many editable (e.g. project.task -> child_ids)
    // because load() returns a distinct Description from the outer view.
    if (depth > 0 && chain.has(relation)) return;
    const refs = viewRefs(field), key = refs ? `${relation} ${JSON.stringify(refs)}` : relation;
    let comodel = byModel.get(key);
    if (!comodel) { comodel = load(relation, refs); byModel.set(key, comodel); }
    let subview: Subview | undefined, error: string | undefined;
    try {
      const target = await comodel;
      const list = target.views.get("list"), form = target.views.get("form");
      if (!list && !form) throw new ClientError("unsupported", `${relation} has no list or form view.`);
      const inverse = (candidate: Field): boolean => candidate.name === field.relationField;
      subview = {
        model: relation,
        canCreate: (list ?? form)?.canCreate !== false,
        canDelete: (list ?? form)?.canDelete !== false,
        list: (list?.fields ?? form?.fields ?? []).filter(candidate => !inverse(candidate)),
        form: form?.mode === "record" ? form : undefined,
        fields: target.fields
      };
      if (subview.form && depth + 1 < SUBVIEW_DEPTH && !chain.has(relation))
        await attachSubviews(target, subview.form, load, new Set([...chain, relation]), byModel, depth + 1);
    } catch (failure) {
      error = failure instanceof Error ? failure.message : "The lines cannot be described.";
    }
    const occurrences: Field[] = [];
    const collect = (nodes: readonly Node[]): void => { for (const node of nodes) {
      if (node.kind === "field" && node.field.name === field.name) occurrences.push(node.field);
      else if ("children" in node) collect(node.children);
    } };
    collect(view.nodes);
    for (const target of [...occurrences, ...view.fields.filter(candidate => candidate.name === field.name)]) {
      if (!target) continue;
      if (subview) target.subview = subview;
      if (error !== undefined) target.subviewError = error;
    }
  }));
}

function lineList(value: unknown): Line[] {
  return value === undefined || value === false ? [] : array(value, "one2many lines").map(line => object(line, "one2many line"));
}
function lineLabel(line: Line, subview: Subview | undefined): string {
  if (typeof line["display_name"] === "string" && line["display_name"]) return line["display_name"];
  const first = subview?.list.find(field => field.kind === "char");
  const name = first ? line[first.name] : undefined;
  return typeof name === "string" && name ? name : line["id"] === undefined ? "New line" : `#${String(line["id"])}`;
}

/** `one2many`: the lines as an embedded list. Editable tables edit rows inline by default (clicking a row or
 *  "Add a line" activates inline editing, with `Search more…` on relation dropdowns and an explicit Open form button
 *  for full line details); read-only tables open lines in a read-only detail dialog. */
export function one2manyField(environment: WidgetEnvironment): WidgetHandle {
  const { field, value, change, run } = environment;
  const subview = field.subview, items = lineList(value);
  if (environment.model === "change.password.wizard" && field.name === "user_ids" && field.relation === "change.password.user") {
    if (field.readonly || !subview?.form) throw new ClientError("validation", field.subviewError || "Password reset fields are unavailable.");
    return passwordResetRows(items, subview.form.fields);
  }
  const editable = !field.readonly && subview?.form !== undefined;
  const searchField = constantRelationContext(field)?.["inline_search_field"];
  const inlineCapable = editable && subview !== undefined && subview.list.length > 0;

  const wrapper = el("div", undefined, "x2many-field");
  wrapper.setAttribute("role", "group");
  const nolabel = field.options?.nolabel === true;
  if (!nolabel && field.label.trim()) {
    const caption = el("span", field.label + (field.required ? " *" : ""), "x2many-caption");
    caption.id = `x2many-${field.name}-${Math.random().toString(36).slice(2, 8)}`;
    wrapper.setAttribute("aria-labelledby", caption.id);
    wrapper.append(caption);
  } else {
    wrapper.setAttribute("aria-label", field.label + (field.required ? " *" : ""));
  }
  if (field.required) wrapper.classList.add("field-required");
  if (field.readonly) wrapper.classList.add("field-readonly");
  if (field.subviewError !== undefined) wrapper.append(el("p", `These lines cannot be shown: ${field.subviewError}`, "x2many-note"));

  // Every field of the line model, read-only: a cell widget may depend on a field that is not a column (a date range's
  // end, a currency), as the main list passes the whole view.
  const readonlyColumns = subview ? [...subview.fields.values()].map(candidate => ({ ...candidate, readonly: true })) : [];
  const lineCurrencies = environment.currencies ?? new CurrencyDisplayCache(), cellStops: (() => void)[] = [];
  let disposed = false;
  let liveItems: Line[] = items, known: unknown = value;
  const own: LineTable = {
    signal: environment.signal,
    lines: () => {
      const held = environment.values?.[field.name];
      if (held !== undefined && held !== known) { liveItems = mergeLines(known, liveItems, held); known = held; }
      return liveItems;
    },
    stage: next => { liveItems = next; },
    emit: next => { liveItems = next; change(next); known = environment.values?.[field.name] ?? next; },
  };
  const editRow = (state: Pick<InlineEditState, "rowKey" | "fresh"> & { focusColumn?: string | undefined }): void => {
    const { focusColumn, ...rest } = state;
    if (subview) setInlineEdit(subview, field.name, { ...rest, ...(focusColumn ? { focusColumn } : {}), revision: environment.revision, table: own });
  };
  let opening = false;
  /** Opens one line form at a time: a double click asks again before the first one is there. */
  const openForm = async (index: number | null, initial?: Line): Promise<void> => {
    if (opening) return;
    opening = true;
    try { await openLine(environment, own.lines(), index, initial); } finally { opening = false; }
  };
  const scroller = el("div", undefined, "x2many-scroll");
  const scope = environment.columnScope && JSON.stringify([environment.columnScope, field.name, subview?.model, viewRefs(field)]);
  const choices = columnChoices(subview?.list ?? [], scope, environment.messages?.popovers, () => drawTable(), environment.report);

  const kept = inlineCapable ? getInlineEdit(subview, field.name) : undefined;
  if (kept) {
    // A blank new row is only in the table that was replaced.
    const blank = kept.fresh && environment.revision && kept.revision === environment.revision
      ? kept.table.lines().find((line, index) => rowIdentity(line, index) === kept.rowKey) : undefined;
    if (blank) liveItems = [...items, blank];
    kept.table = own;
  }

  /** Ends the edit of a line without drawing it. A new line nobody typed into goes with its edit, unless `kept` names it:
   *  it is only in this table until its first cell edit, so the parent record has nothing to compute. */
  const endInlineEdit = (kept?: string): void => {
    if (!subview) return;
    const current = getInlineEdit(subview, field.name);
    clearInlineEdit(subview, field.name);
    if (current?.fresh && current.rowKey !== kept) liveItems = liveItems.filter((line, i) => rowIdentity(line, i) !== current.rowKey);
  };
  const exitInlineEdit = (kept?: string): void => {
    if (!subview || !getInlineEdit(subview, field.name)) return;
    endInlineEdit(kept);
    if (!disposed) drawTable();
  };

  function drawTable(): void {
    for (const stop of cellStops.splice(0)) stop();
    own.lines();
    // Prune stale inline edit state when the line was removed, saved under a new id, or the parent reloaded.
    let editState = inlineCapable ? getInlineEdit(subview, field.name) : undefined;
    if (editState && !liveItems.some((line, i) => rowIdentity(line, i) === editState!.rowKey)) {
      clearInlineEdit(subview, field.name);
      editState = undefined;
    }
    if (editState) editState.table = own;
    // Keep mixed rows aligned, but neither mount a hidden widget nor advertise its column
    // when no row uses it. A hidden relation widget can otherwise expose a working action.
    const hiddenRows = new Map<Field, Set<Line>>();
    const columns = choices.visible().filter(column => {
      if (!column.modifiers?.invisible) return true;
      const hidden = new Set(liveItems.filter(line => effectiveField(column, readonlyColumns, line).invisible));
      hiddenRows.set(column, hidden);
      return hidden.size < liveItems.length;
    });
    const table = el("table", undefined, "x2many-table");
    const head = el("thead"), headRow = el("tr");
    if (columns.length) for (const column of columns) headRow.append(el("th", column.label, column.kind === "integer" || column.kind === "float" || column.kind === "monetary" ? "numeric" : column.kind === "boolean" ? "x2many-boolean" : undefined));
    else headRow.append(el("th", "Name"));
    if (editable) {
      const th = el("th", undefined, "x2many-actions");
      th.scope = "col";
      th.setAttribute("aria-label", "Actions");
      th.append(el("span", "Actions", "visually-hidden"));
      headRow.append(th);
    }
    choices.attach(headRow.cells[headRow.cells.length - 1]);
    head.append(headRow);
    const body = el("tbody");
    const width = (columns.length || 1) + (editable ? 1 : 0);
    const searchColumn = columns.find(column => column.name === searchField && column.kind === "many2one" && !column.readonly);
    if (!liveItems.length) {
      const row = el("tr", undefined, "x2many-empty"), cell = el("td", field.readonly ? t("No lines.") : t("No lines yet."), "muted");
      cell.colSpan = width; row.append(cell); body.append(row);
    }
    let activeEditRow: HTMLTableRowElement | undefined;
    let activeFocusTarget: string | undefined;

    liveItems.forEach((line, index) => {
      const rKey = rowIdentity(line, index);
      const isEditingRow = Boolean(inlineCapable && subview && editState && editState.rowKey === rKey);
      const row = el("tr", undefined, "x2many-row");
      if (line["id"] === undefined || line["__changed"] !== undefined) row.classList.add("x2many-row-dirty");
      if (isEditingRow) {
        row.classList.add("x2many-row-editing");
        activeEditRow = row;
        if (editState?.focusColumn) activeFocusTarget = `x2many:${field.name}:${rKey}:${editState.focusColumn}`;
      }
      const rowPolicy = isEditingRow && subview ? linePolicy(subview, line) : undefined;
      const rowContext = (): Record<string, unknown> => isEditingRow ? relationQuery(field, environment.values ?? {}, environment.context, environment.fields ?? [], "context").context : environment.context;
      const position = (list: readonly Line[]): number => list.findIndex((item, i) => rowIdentity(item, i) === rKey);
      const openRow = async (): Promise<void> => { const at = position(own.lines()); if (at >= 0) await openForm(at); };
      const currentLine = (): Line => own.lines()[position(liveItems)] ?? line;
      const rowFormFields = isEditingRow && subview ? lineFields(subview).filter(candidate => candidate.name !== field.relationField) : undefined;

      const commitInlineCell = (columnName: string, next: unknown, triggerOnchange: boolean): void => {
        if (disposed || environment.signal?.aborted || !subview) return;
        const bridge = getInlineEdit(subview, field.name);
        const latest = (): LineTable => (getInlineEdit(subview, field.name) ?? bridge)?.table ?? own;
        const currentList = latest().lines(), idx = position(currentList);
        if (idx < 0) return;
        const current = currentList[idx]!;
        if (bridge && bridge.rowKey === rKey) bridge.fresh = false;
        const draft: Line = { ...current, [columnName]: next };
        if (typeof draft["__key"] === "string") touchNewLine(draft["__key"], [columnName]);
        if (draft["id"] !== undefined) {
          const previous = draft["__changed"] === undefined ? [] : array(draft["__changed"], "changed line fields");
          draft["__changed"] = [...new Set([...previous, columnName])];
        }
        const stagedList = currentList.map((item, i) => i === idx ? draft : item);
        if (!triggerOnchange || !rowFormFields) {
          latest().emit(stagedList);
          return;
        }
        latest().stage(stagedList);
        // Run line onchange FIRST (without locking the parent form) so derived line fields
        // (price_unit, name, currency_id, tax_ids, price_subtotal) populate before emitting a
        // single parent change/onchange — preventing double-submit "Wait for the current operation"
        // races and premature required-field errors.
        const prior = bridge?.pendingOnchange;
        const work = (async () => {
          if (prior) { try { await prior; } catch {} }
          // A line is computed from the form around it: what the server makes of the edits there comes first.
          if (environment.settled) await environment.settled();
          const ended = (): boolean => environment.signal?.aborted === true || bridge?.table.signal?.aborted === true;
          if (ended()) return;
          const before = latest().lines(), sent = before[position(before)];
          if (!sent) return;
          let outcome: { values: Line; changedKeys: string[]; warning: OnchangeWarning | undefined } | undefined;
          try {
            outcome = await runLineOnchange(environment, subview, rowFormFields, sent, [columnName], rowContext());
          } catch (error) {
            if (ended()) return;
            // Preserve the edited draft, but let the owner cancel any queued save.
            latest().emit(latest().lines());
            throw error;
          }
          if (ended()) return;
          if (outcome.warning) environment.messages?.warning(outcome.warning);
          const table = latest(), latestList = table.lines(), curIdx = position(latestList);
          if (curIdx < 0) return;
          const now = latestList[curIdx]!;
          const merged: Line = { ...now };
          const appliedKeys: string[] = [];
          for (const key of outcome.changedKeys) {
            if (Object.is(now[key], sent[key]) && JSON.stringify(now[key]) !== JSON.stringify(outcome.values[key])) {
              merged[key] = outcome.values[key];
              appliedKeys.push(key);
            }
          }
          if (appliedKeys.length) {
            if (typeof merged["__key"] === "string") touchNewLine(merged["__key"], appliedKeys);
            if (merged["id"] !== undefined) {
              const previous = merged["__changed"] === undefined ? [] : array(merged["__changed"], "changed line fields");
              merged["__changed"] = [...new Set([...previous, ...appliedKeys])];
            }
          }
          table.emit(latestList.map((item, i) => i === curIdx ? merged : item));
        })();
        if (bridge) {
          const tracked = work.finally(() => { if (bridge.pendingOnchange === tracked) bridge.pendingOnchange = undefined; });
          void tracked.catch(() => {});
          bridge.pendingOnchange = tracked;
        }
        // The parent change comes only once this onchange answers: a Save clicked meanwhile waits for it.
        environment.hold?.(work, `${rKey}:${columnName}`, value =>
          lineList(value).some((line, i) => rowIdentity(line, i) === rKey));
        void work.catch(error => { if (!environment.signal?.aborted) environment.report?.(error); });
      };

      if (columns.length) for (const column of columns) {
        const numeric = column.kind === "integer" || column.kind === "float" || column.kind === "monetary";
        const cell = el("td", undefined, numeric ? "numeric" : column.kind === "boolean" ? "x2many-boolean" : undefined);
        cell.dataset["column"] = column.name;
        if (hiddenRows.get(column)?.has(line)) { row.append(cell); continue; }
        if (column.widget === "password" || column.options?.password === true) {
          // Same masking as the main list and the form; reveal stays on those surfaces.
          const raw = line[column.name];
          cell.textContent = raw === false || raw === null || raw === undefined || raw === "" ? "" : "••••••••";
          row.append(cell); continue;
        }
        const listWidget = resolveFieldWidget(column.widget ?? column.kind, "list");
        const writableInRow = isEditingRow && rowPolicy
          ? rowPolicy.find(candidate => candidate.name === column.name && !candidate.readonly && !candidate.invisible)
          : undefined;
        if (isEditingRow && subview && writableInRow && isInlineEditableColumn(column, environment)) {
          const inlineWidget = column.widget === "badge" ? writableInRow.widget : (column.widget ?? writableInRow.widget);
          const inlineField: Field = { ...writableInRow, widget: inlineWidget, label: column.label, readonly: false };
          const formWidget = resolveFieldWidget(inlineField.widget ?? inlineField.kind, "form");
          const control = formWidget.render({
            field: inlineField,
            get value() { return currentLine()[column.name]; },
            get values() { return currentLine(); },
            model: subview.model,
            fields: rowPolicy!,
            viewContext: "form",
            mode: "edit",
            get parentValues() { return environment.values; },
            currencies: lineCurrencies,
            numericLocale: environment.numericLocale,
            editorLocale: environment.editorLocale,
            rpc: environment.rpc,
            context: rowContext(),
            messages: environment.messages,
            ...(environment.views ? { views: environment.views } : {}),
            ...(environment.openRecord ? { openRecord: environment.openRecord } : {}),
            run,
            report: environment.report,
            signal: environment.signal,
            change: next => commitInlineCell(column.name, next, true),
          });
          const primary = control.node.querySelector<HTMLElement>("input:not([disabled]),select:not([disabled]),textarea:not([disabled])");
          if (primary) {
            primary.dataset["focusKey"] = `x2many:${field.name}:${rKey}:${column.name}`;
            if (primary instanceof HTMLInputElement || primary instanceof HTMLTextAreaElement || primary instanceof HTMLSelectElement) {
              primary.name = `${field.name}__${rKey}__${column.name}`;
            }
            if (column.kind === "text" && primary instanceof HTMLTextAreaElement) primary.rows = 1;
          }
          cell.classList.add("x2many-cell-editing");
          // The field help stays the control's accessible description but is hidden in the row (it would overflow
          // the cell); sighted users get it as the cell's tooltip.
          if (inlineField.options?.help) cell.title = inlineField.options.help;
          if (numeric) cell.classList.add("x2many-inline-number");
          cell.append(control.node);
          cellStops.push(control.dispose);
        } else if (editable && subview && listWidget.editableLineCell && !effectiveField(column, readonlyColumns, line).readonly) {
          const policy = linePolicy(subview, line);
          const writable = policy.find(candidate => candidate.name === column.name && !candidate.readonly && !candidate.invisible);
          const control = listWidget.render({
            field: { ...column, readonly: !writable }, get value() { return currentLine()[column.name]; }, get values() { return currentLine(); },
            fields: policy, viewContext: "list", numericLocale: environment.numericLocale,
            mode: writable ? "edit" : "read", get parentValues() { return environment.values; }, editorLocale: environment.editorLocale,
            rpc: environment.rpc, context: environment.context, run, report: environment.report, signal: environment.signal,
            change: next => {
              if (!writable) throw new ClientError("validation", `${column.label} is read-only.`);
              commitInlineCell(column.name, next, false);
            }
          });
          cell.append(control.node); cellStops.push(control.dispose);
        } else {
          // The comodel's list widgets (color swatch, priority stars, badge, tags, percentage, favorite), read-only, the
          // same adapters the main list uses, so a line reads the same in both places.
          if (isEditingRow) cell.classList.add("x2many-cell-readonly");
          const handle = listWidget.render({
            field: { ...column, readonly: true }, value: line[column.name], values: line, ...(field.relation === null ? {} : { model: field.relation }), fields: readonlyColumns, viewContext: "list",
            rpc: environment.rpc, context: environment.context, currencies: lineCurrencies, numericLocale: environment.numericLocale,
            editorLocale: environment.editorLocale, messages: environment.messages, run, report: environment.report, signal: environment.signal,
            ...(environment.openRecord ? { openRecord: environment.openRecord } : {}),
            change: () => { throw new ClientError("validation", "Line cells are edited inline or in the line form."); },
          });
          cellStops.push(handle.dispose);
          cell.append(handle.node);
        }
        row.append(cell);
      } else row.append(el("td", lineLabel(line, subview)));

      if (isEditingRow) {
        row.addEventListener("keydown", event => {
          if (event.key === "Escape" && !event.defaultPrevented) {
            event.preventDefault();
            event.stopPropagation();
            exitInlineEdit();
            return;
          }
          if (event.key === "Enter" && !event.defaultPrevented && event.target instanceof HTMLInputElement && event.target.getAttribute("aria-expanded") !== "true") {
            event.preventDefault();
            event.target.blur();
            exitInlineEdit(rKey);
          }
        });
      } else if (inlineCapable && subview) {
        row.tabIndex = 0;
        row.classList.add("x2many-row-open");
        row.setAttribute("aria-label", `Edit ${lineLabel(line, subview)}`);
        const startRowEdit = (focusColumn?: string): void => {
          if (document.activeElement instanceof HTMLElement && wrapper.contains(document.activeElement)) {
            const activeEditing = document.activeElement.closest(".x2many-row-editing");
            if (activeEditing && activeEditing !== row) document.activeElement.blur();
          }
          endInlineEdit(rKey);
          editRow({ rowKey: rKey, focusColumn });
          drawTable();
        };
        row.addEventListener("click", event => {
          if (event.target instanceof HTMLElement && event.target.closest(".x2many-remove,.x2many-open-form,a[href],button:not([disabled]),input:not([disabled]),select,textarea")) return;
          const clickedCell = event.target instanceof HTMLElement ? event.target.closest<HTMLTableCellElement>("td[data-column]") : null;
          startRowEdit(clickedCell?.dataset["column"]);
        });
        row.addEventListener("keydown", event => {
          if (event.target === row && (event.key === "Enter" || event.key === " ")) {
            event.preventDefault();
            startRowEdit();
          }
        });
      } else if (subview?.form) {
        row.tabIndex = 0;
        row.classList.add("x2many-row-open");
        row.setAttribute("aria-label", `${editable ? "Edit" : "Open"} ${lineLabel(line, subview)}`);
        const open = (): void => run(openRow);
        // A link or control inside a cell (a URL, a related record) keeps its own action.
        row.addEventListener("click", event => { if (!(event.target instanceof HTMLElement && event.target.closest(".x2many-remove,.x2many-open-form,a[href],button:not([disabled]),input:not([disabled]),select,textarea"))) open(); });
        row.addEventListener("keydown", event => { if (event.target === row && (event.key === "Enter" || event.key === " ")) { event.preventDefault(); open(); } });
      }
      if (editable) {
        const cell = el("td", undefined, "x2many-actions");
        const rowActions = el("div", undefined, "x2many-row-actions");
        if (inlineCapable && subview?.form) {
          const openBtn = button("", () => {
            exitInlineEdit(rKey);
            run(openRow);
          }, "x2many-open-form icon-button");
          openBtn.tabIndex = -1;
          openBtn.append(icon("panels-top-left"));
          openBtn.title = "Open form";
          openBtn.setAttribute("aria-label", `Open form: ${lineLabel(line, subview)}`);
          rowActions.append(openBtn);
        }
        if (subview?.canDelete !== false) {
          const remove = button("", () => {
            endInlineEdit();
            own.emit(own.lines().filter((item, i) => rowIdentity(item, i) !== rKey));
            if (!disposed) drawTable();
          }, "x2many-remove icon-button");
          remove.tabIndex = -1;
          remove.append(icon("trash"));
          remove.setAttribute("aria-label", `Remove ${lineLabel(line, subview)}`);
          rowActions.append(remove);
        }
        cell.append(rowActions);
        row.append(cell);
      }
      body.append(row);
    });
    table.append(head, body);

    if (editable && subview && subview.canCreate !== false) {
      const footer = table.createTFoot(), cell = footer.insertRow().insertCell();
      cell.colSpan = width; cell.className = "x2many-entry";
      const actions = el("div", undefined, "x2many-entry-actions");
      const detail = (): void => {
        exitInlineEdit();
        run(() => openForm(null));
      };
      const addInlineRow = async (): Promise<void> => {
        if (!subview || add.disabled) return;
        add.disabled = true;
        try {
          const prev = getInlineEdit(subview, field.name);
          if (prev?.pendingOnchange) { try { await prev.pendingOnchange; } catch {} }
          if (disposed || !cell.isConnected || environment.signal?.aborted) return;
          const lineContext = relationQuery(field, environment.values ?? {}, environment.context, environment.fields ?? [], "context").context;
          const defaults = await readLineDefaults(environment, subview, lineContext);
          if (disposed || !cell.isConnected || environment.signal?.aborted) return;
          // `default_get` gives a relation as its id alone; the first onchange names it, as in the line form.
          const unnamed = columns.filter(column => column.kind === "many2one" && typeof defaults[column.name] === "number");
          if (unnamed.length) {
            const { values } = await runLineOnchange(environment, subview, lineFields(subview).filter(candidate => candidate.name !== field.relationField), defaults, [], lineContext);
            if (disposed || !cell.isConnected || environment.signal?.aborted) return;
            for (const { name } of unnamed) defaults[name] = values[name];
          }
          const policy = linePolicy(subview, defaults);
          const preferred = searchColumn && policy.some(c => c.name === searchColumn.name && !c.readonly && !c.invisible) && isInlineEditableColumn(searchColumn, environment)
            ? searchColumn
            : columns.find(col => isInlineEditableColumn(col, environment) && policy.some(c => c.name === col.name && !c.readonly && !c.invisible));
          if (!preferred) {
            await openForm(null, defaults);
            return;
          }
          const key = newLineKey();
          const newLine: Line = { ...defaults, __key: key };
          endInlineEdit();
          liveItems = [...own.lines(), newLine];
          editRow({ rowKey: `k:${key}`, focusColumn: preferred.name, fresh: true });
          // Stage the blank draft row locally first; parent change/onchange fires on the first real
          // cell edit so clicking "Add a line" never locks the form or triggers premature validation.
          if (!disposed) drawTable();
        } finally {
          add.disabled = false;
        }
      };
      const add = button(t("Add a line"), inlineCapable ? () => run(addInlineRow) : detail, "x2many-add link-button");
      add.prepend(icon("plus"));
      actions.append(add);
      if (inlineCapable) {
        const form = button("", detail, "x2many-detail-add");
        form.append(icon("panels-top-left"));
        form.title = "Open line form";
        form.setAttribute("aria-label", form.title);
        actions.append(form);
      }
      cell.append(actions);
    }

    // Click outside the active editing row commits the focused input and returns the row to resting display.
    if (activeEditRow) {
      const editingRow = activeEditRow;
      const onOutsidePointerDown = (event: PointerEvent): void => {
        const target = event.target;
        if (!(target instanceof HTMLElement)) return;
        if (editingRow.contains(target)) return;
        if (target.closest(".editor-overlay,.editor-popover,.editor-autocomplete,dialog,.x2many-add,.x2many-detail-add")) return;
        // The other lines and the header of this table act on the click; drawn again now, they would lose it.
        if (table.contains(target) && target.closest("thead,.x2many-row-open")) return;
        const active = document.activeElement;
        if (active instanceof HTMLElement && editingRow.contains(active)) active.blur();
        // Let the blur/change event flush before redrawing the row back to resting mode.
        queueMicrotask(() => {
          if (!disposed && editingRow.isConnected && getInlineEdit(subview, field.name)?.rowKey === editState?.rowKey) {
            exitInlineEdit();
          }
        });
      };
      document.addEventListener("pointerdown", onOutsidePointerDown, true);
      cellStops.push(() => document.removeEventListener("pointerdown", onOutsidePointerDown, true));
    }

    // The main list's width rules (kind, arch width, even fill, resize); measured once the form attaches the table.
    if (columns.length && subview) {
      const widths = subListWidths.get(subview) ?? new Map<string, number>(); subListWidths.set(subview, widths);
      for (const th of [...headRow.cells].slice(0, columns.length)) th.classList.add("x2many-column");
      resizeColumns(table, columns, widths, { selector: false, actions: editable ? (inlineCapable ? 68 : 40) : false });
    }
    scroller.replaceChildren(table);

    if (activeEditRow && editState?.focusColumn) {
      const targetKey = activeFocusTarget;
      editState.focusColumn = undefined;
      queueMicrotask(() => {
        if (disposed || !activeEditRow!.isConnected) return;
        const elToFocus = (targetKey ? activeEditRow!.querySelector<HTMLElement>(`[data-focus-key="${CSS.escape(targetKey)}"]`) : null)
          ?? activeEditRow!.querySelector<HTMLElement>("input:not([disabled]),select:not([disabled]),textarea:not([disabled])");
        elToFocus?.focus();
      });
    }
  }
  drawTable();
  wrapper.append(scroller);
  return { node: wrapper, dispose: () => { disposed = true; choices.dispose(); for (const stop of cellStops.splice(0)) stop(); } };
}

/** Normalize a line default as the line form's widgets hold values. */
function lineDefault(field: Field, value: unknown): unknown {
  if (field.kind !== "many2many") return value;
  const items = value === false || value === undefined ? [] : array(value, "relation defaults");
  if (!items.some(Array.isArray)) return items.map(id => integer(id, "default relation id"));
  let ids: number[] = [];
  for (const raw of items) {
    const command = array(raw, "relation command");
    if (command[0] === 5) ids = [];
    else if (command[0] === 6) ids = array(command[2], "relation IDs").map(id => integer(id, "relation id"));
    else if (command[0] === 4) ids.push(integer(command[1], "relation id"));
    else throw new ClientError("unsupported", "Unsupported default for a line relation.");
  }
  return ids;
}

async function readLineDefaults(environment: WidgetEnvironment, subview: Subview, context: Record<string, unknown>): Promise<Line> {
  const fields = lineFields(subview).filter(field => field.name !== environment.field.relationField);
  const defaults = object(await environment.rpc.call(subview.model, "default_get", { fields: fields.map(field => field.name), context }), "line defaults");
  return Object.fromEntries(fields.filter(field => Object.hasOwn(defaults, field.name)).map(field => [field.name, lineDefault(field, defaults[field.name])]));
}

/** Run `<line_model>/onchange` with virtual parent header values so line computes and `#[onchange]`
 *  methods update the line live before Save. */
async function runLineOnchange(
  environment: WidgetEnvironment,
  subview: Subview,
  formFields: readonly Field[],
  line: Line,
  fieldNames: readonly string[],
  lineContext: Record<string, unknown>,
): Promise<{ values: Line; changedKeys: string[]; warning: OnchangeWarning | undefined }> {
  const payload = lineOnchangeValues(formFields, line);
  const inverse = environment.field.relationField;
  if (inverse) {
    if (environment.fields?.length && environment.values) {
      payload[inverse] = parentOnchangeValues(environment.fields, environment.values);
    } else if (environment.values && typeof environment.values["id"] === "number" && Number.isSafeInteger(environment.values["id"]) && environment.values["id"] > 0) {
      payload[inverse] = environment.values["id"];
    }
  }
  const id = line["id"];
  const ids = typeof id === "number" && Number.isSafeInteger(id) && id > 0 ? [id] : [];
  const response = await environment.rpc.call(subview.model, "onchange", {
    ids,
    values: payload,
    field_names: [...fieldNames],
    fields_spec: specification(formFields),
    context: lineContext,
  }, { signal: environment.signal });
  const result = object(response, "onchange response");
  const update = object(result["value"], "onchange values");
  const applied = applyOnchangeUpdate(formFields, line, update, fieldNames.length === 0);
  const warning = parseOnchangeWarning(result["warning"]);
  return { values: applied.values, changedKeys: applied.keys, warning };
}

function missingLineField(subview: Subview, inverse: string | null, values: Line): Field | undefined {
  return linePolicy(subview, values).find(field => {
    if (field.name === inverse || !field.required || field.readonly || field.invisible || field.kind === "boolean") return false;
    const value = values[field.name];
    return value === undefined || value === null || value === false || value === "" || Array.isArray(value) && value.length === 0;
  });
}

const nativeLineScalars = new Set(["char", "text", "integer", "float", "monetary"]);

function lineDependency(value: unknown, name: string): boolean {
  if (value === null || typeof value !== "object") return false;
  return "name" in value && value.name === name || "nodes" in value && Array.isArray(value.nodes)
    && value.nodes.some(node => node?.kind === "name" && node.name === name);
}

/** Custom widgets and declarations that read a record value still get a fresh line presentation. */
function presentationReads(nodes: readonly Node[], name: string): boolean {
  return nodes.some(node => {
    if (node.kind === "field") {
      const { field, widget } = node;
      return widget !== field.kind && widget !== "many2many_tags"
        || Object.values(field.modifiers ?? {}).some(expression => lineDependency(expression, name))
        || Object.values(field.options ?? {}).some(option => lineDependency(option, name));
    }
    if (node.kind === "widget") return true;
    if ((node.kind === "page" || node.kind === "ribbon") && lineDependency(node.invisible, name)) return true;
    return "children" in node && presentationReads(node.children, name);
  });
}

/**
 *  Save & New keeps the dialog open for the next line; every saved line reaches the parent
 *  record in one change when the dialog closes. 
 */
async function openLine(environment: WidgetEnvironment, items: readonly Line[], index: number | null, initial?: Line): Promise<void> {
  const { field, rpc, context, change, run, report, signal } = environment;
  if (signal?.aborted) return;
  const subview = field.subview, form = subview?.form;
  if (!subview || !form) throw new ClientError("unsupported", `${field.label}: no line form is available.`);
  const readonly = field.readonly;
  const formFields = lineFields(subview).filter(candidate => candidate.name !== field.relationField);
  let working = [...items];
  let committed = false;
  let current = index;
  let values: Line = {};
  let changed = new Set<string>();

  // Every line's widgets get the field's context (default_*, lang, company keys); the domain is never evaluated here.
  let lineContext = context;
  let lineEpoch = 0;
  let pendingChange: Promise<void> | undefined;

  const load = async (): Promise<void> => {
    lineEpoch += 1;
    pendingChange = undefined;
    changed = new Set();
    lineContext = relationQuery(field, environment.values ?? {}, context, environment.fields ?? [], "context").context;
    if (current !== null) { values = { ...working[current]! }; return; }
    if (initial !== undefined) {
      const key = typeof initial["__key"] === "string" ? initial["__key"] : newLineKey();
      values = { ...initial, __key: key };
      initial = undefined;
      return;
    }
    const defaults = await readLineDefaults(environment, subview, lineContext);
    if (signal?.aborted) return;
    const key = newLineKey();
    const outcome = await runLineOnchange(environment, subview, formFields, { ...defaults, __key: key }, [], lineContext);
    if (signal?.aborted) return;
    values = { ...outcome.values, __key: key };
    if (outcome.changedKeys.length) touchNewLine(key, outcome.changedKeys);
    if (outcome.warning) environment.messages?.warning(outcome.warning);
  };
  await load();
  if (signal?.aborted) return;

  const prior = document.activeElement;
  const dialog = el("dialog", undefined, "choice-dialog message-dialog x2many-dialog");
  dialog.dataset["size"] = "lg";
  const heading = el("h2", undefined, "x2many-dialog-title");
  heading.id = `x2many-dialog-${field.name}`;
  dialog.setAttribute("aria-labelledby", heading.id);
  const body = el("form", undefined, "record-form x2many-form");
  body.noValidate = true;
  const actions = el("div", undefined, "actions");
  // The shared dialog anatomy (dialog-service.ts): header with the title and a close button, body, footer.
  const header = el("header", undefined, "message-dialog-header");
  const headerClose = dialogCloseButton(() => close());
  header.append(heading, headerClose);
  const bodyWrap = el("div", undefined, "message-dialog-body"); bodyWrap.append(body);
  const footer = el("footer", undefined, "message-dialog-footer"); footer.append(actions);
  dialog.append(header, bodyWrap, footer);
  let disposers: (() => void)[] = [];
  let widgetHandles: { name: string; represented: unknown; handle: WidgetHandle }[] = [];
  const retainedDrafts = new Map<string, WidgetHandle>();
  const retainedReadonly = new Map<string, boolean>();
  const pendingDrafts = new Set<string>();
  const selectedPages = new Map<Node, number>();
  let renderingLine = false;
  const disposeWidgets = (): void => { for (const stop of disposers) stop(); disposers = []; widgetHandles = []; };
  const disposeRetained = (): void => {
    for (const handle of retainedDrafts.values()) handle.dispose();
    retainedDrafts.clear();
    retainedReadonly.clear();
    pendingDrafts.clear();
    selectedPages.clear();
  };
  let closed = false;
  const abort = (): void => close(true);
  const close = (discard = false): void => {
    if (closed) return;
    lineEpoch += 1;
    pendingChange = undefined;
    signal?.removeEventListener("abort", abort);
    clearTimeout(waiting); use.dispose();
    closed = true; disposeWidgets(); disposeRetained(); dialog.close(); dialog.remove();
    if (committed && !discard) change(working);
    else if (prior instanceof HTMLElement && prior.isConnected) prior.focus();
  };

  let waiting: ReturnType<typeof setTimeout> | undefined, submitting = false;
  /** What the widgets still do. */
  const jobs = new Set<Promise<void>>();
  /** Draws the line again once that takes nothing out of the user's hands. The focus is nowhere while it goes from one field to the next. */
  const redraw = (arrived = dialog.contains(document.activeElement)): void => {
    clearTimeout(waiting);
    if (arrived && !submitting && !jobs.size && !use.occupied()) render();
    else waiting = setTimeout(() => { try { redraw(true); } catch (error) { report(error); } }, 50);
  };
  /** Runs a widget's job behind the edits made before it, but not on top of one the server refused (its own run reports that). */
  const runJob = (job: () => Promise<void>): void => run(() => {
    const work: Promise<void> = (async () => {
      if (pendingChange) try { await pendingChange; } catch { return; }
      if (!closed) await job();
    })().finally(() => { jobs.delete(work); });
    jobs.add(work);
    return work;
  });

  const applyLineChange = (names: readonly string[], patch: Readonly<Record<string, unknown>>, scalar?: string): void => {
    values = { ...values, ...patch };
    for (const name of names) changed.add(name);
    if (typeof values["__key"] === "string") touchNewLine(values["__key"], names);
    // Nothing else shows a plain input's edit, unless the form has the field twice or reads its value.
    if (scalar === undefined || widgetHandles.filter(item => item.name === scalar).length !== 1 || presentationReads(form.nodes, scalar)) redraw();
    // The widget shows the edit already: text typed from here on is a draft on top of it.
    for (const item of widgetHandles) if (names.includes(item.name)) item.represented = values[item.name];
    const epoch = lineEpoch;
    const priorWork = pendingChange;
    const work = (async () => {
      if (priorWork) { try { await priorWork; } catch {} }
      if (closed || signal?.aborted || epoch !== lineEpoch) return;
      const sent: Line = { ...values };
      const outcome = await runLineOnchange(environment, subview, formFields, sent, names, lineContext);
      if (closed || signal?.aborted || epoch !== lineEpoch) return;
      // Merge server-derived keys without overwriting fields edited locally while this request was in flight.
      const merged: Line = { ...values };
      const appliedKeys: string[] = [];
      for (const key of outcome.changedKeys) {
        if (Object.is(values[key], sent[key]) && JSON.stringify(values[key]) !== JSON.stringify(outcome.values[key])) {
          merged[key] = outcome.values[key];
          appliedKeys.push(key);
        }
      }
      values = merged;
      for (const key of appliedKeys) changed.add(key);
      if (typeof values["__key"] === "string" && appliedKeys.length) touchNewLine(values["__key"], appliedKeys);
      if (outcome.warning) environment.messages?.warning(outcome.warning);
      if (appliedKeys.length) redraw();
    })();
    const tracked = work.finally(() => { if (pendingChange === tracked) pendingChange = undefined; });
    void tracked.catch(() => {});
    pendingChange = tracked;
    run(() => work);
  };

  const flushDrafts = (): void => {
    for (const handle of retainedDrafts.values()) handle.draft?.flush();
    if (!pendingDrafts.size) return;
    const names = [...pendingDrafts];
    pendingDrafts.clear();
    const patch: Record<string, unknown> = {};
    for (const name of names) patch[name] = values[name];
    applyLineChange(names, patch);
  };

  const flushLineChange = async (): Promise<void> => {
    flushDrafts();
    while (pendingChange) await pendingChange;
    // The checks before a save read the controls.
    if (waiting !== undefined) render();
  };

  const commit = (): void => {
    flushDrafts();
    for (const handle of retainedDrafts.values()) {
      if (handle.draft && !handle.draft.validate()) {
        handle.draft.focus();
        throw new ClientError("validation", "Correct the invalid line fields before saving.");
      }
    }
    const absent = missingLineField(subview, field.relationField, values);
    if (absent) { body.reportValidity(); throw new ClientError("validation", `${absent.label} is required.`); }
    if (!body.reportValidity()) throw new ClientError("validation", "Correct the invalid line fields before saving.");
    committed = true;
    if (current === null) {
      const key = typeof values["__key"] === "string" ? values["__key"] : newLineKey();
      touchNewLine(key, changed);
      working = [...working, { ...values, __key: key }];
    } else {
      const old = working[current]!;
      if (old["id"] === undefined && typeof old["__key"] === "string") touchNewLine(old["__key"], changed);
      const before = old["__changed"] === undefined ? [] : array(old["__changed"], "changed line fields");
      const line: Line = { ...old, ...values };
      if (old["id"] !== undefined && changed.size) line["__changed"] = [...new Set([...before, ...changed])];
      working = working.map((candidate, i) => i === current ? line : candidate);
    }
  };

  const currencies = new CurrencyDisplayCache();
  const render = (): void => {
    if (closed || signal?.aborted) return;
    clearTimeout(waiting); waiting = undefined;
    const restoreFocus = keepFocus(() => [body]);
    const drafts = new Map<string, WidgetDraft>();
    // A widget with its own draft policy decides whether there is anything to restore.
    const managed = new Set(widgetHandles.filter(({ handle }) => handle.captureDraft && handle.restoreDraft).map(({ name }) => name));
    const represented = new Map(widgetHandles.map(item => [item.name, item.represented]));
    for (const control of body.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>("input,textarea")) {
      if (control.closest(".code-field,.html-field")) continue;
      if (control.name && !managed.has(control.name) && Object.is(represented.get(control.name), values[control.name])
          && (control.closest(".field-dirty,.field-invalid") || !control.validity.valid)) {
        drafts.set(control.name, controlDraft(control));
      }
    }
    for (const { name, represented, handle } of widgetHandles) if (Object.is(represented, values[name])) {
      const draft = handle.captureDraft?.(); if (draft) drafts.set(name, draft);
    }
    const nodes = effectiveNodes(form.nodes, lineFields(subview), values);
    const policy = linePolicy(subview, values);
    disposeWidgets();
    body.replaceChildren();
    heading.textContent = current === null ? `Create ${field.label}` : `Open: ${field.label}`;
    const seenDrafts = new Set<string>();
    const occurrenceCount = new Map<string, number>();
    renderingLine = true;
    try {
      const renderField = (node: Extract<Node, { kind: "field" }>, parent: HTMLElement): void => {
        if (node.field.name === field.relationField) return;
        const occ = occurrenceCount.get(node.field.name) ?? 0;
        occurrenceCount.set(node.field.name, occ + 1);
        const draftKey = `${node.field.name}#${occ}`;
        const effective = { ...node.field, widget: node.widget, label: node.label, readonly: readonly || node.field.readonly || node.field.kind === "one2many" };
        retainedReadonly.set(draftKey, effective.readonly);
        const existing = retainedDrafts.get(draftKey);
        let handle: WidgetHandle;
        if (existing) {
          existing.draft!.update(values[node.field.name], effective, values);
          handle = existing;
          seenDrafts.add(draftKey);
        } else {
          handle = resolveFieldWidget(node.widget, "form").render({
            get parentValues() { return environment.values; },
            field: effective,
            columnScope: environment.columnScope && JSON.stringify([environment.columnScope, field.name, subview.model, form.id]),
            get value() { return values[node.field.name]; }, get values() { return values; }, ...(field.relation === null ? {} : { model: field.relation }), fields: policy.map(candidate => ({ ...candidate, readonly: readonly || candidate.readonly })), numericLocale: environment.numericLocale, currencies, viewContext: "form",
            changeValues: changes => {
              for (const name of Object.keys(changes)) if (!policy.some(field => field.name === name && !field.readonly) || readonly) throw new ClientError("validation", "Readonly line fields cannot be changed.");
              applyLineChange(Object.keys(changes), changes);
            },
            rpc, context: lineContext, run: runJob, report, signal, messages: environment.messages, editorLocale: environment.editorLocale,
            ...(environment.views ? { views: environment.views } : {}),
            ...(environment.openRecord ? { openRecord: async (model: string, id: number) => {
              if (closed || signal?.aborted || submitting) return;
              submitting = true;
              try {
                // The line's own edits reach the parent form first, then the dialog closes: leaving the form asks about them.
                await flushLineChange();
                if (closed || signal?.aborted) return;
                if (changed.size && !readonly) commit();
                close();
                await environment.openRecord!(model, id);
              } finally { submitting = false; }
            } } : {}),
            draft: {
              stage: next => {
                if (closed || renderingLine || retainedReadonly.get(draftKey) === true) throw new ClientError("validation", "This field cannot be edited.");
                values = { ...values, [node.field.name]: next };
                changed.add(node.field.name);
                if (typeof values["__key"] === "string") touchNewLine(values["__key"], [node.field.name]);
                pendingDrafts.add(node.field.name);
              },
              commit: () => {
                if (closed || renderingLine) return;
                const epoch = lineEpoch;
                queueMicrotask(() => {
                  if (closed || renderingLine || epoch !== lineEpoch) return;
                  flushDrafts();
                });
              },
            },
            change: next => {
              const scalar = node.widget === node.field.kind && nativeLineScalars.has(node.widget) ? node.field.name : undefined;
              applyLineChange([node.field.name], { [node.field.name]: next }, scalar);
            }
          });
          if (handle.draft) {
            retainedDrafts.set(draftKey, handle);
            seenDrafts.add(draftKey);
          } else {
            widgetHandles.push({ name: node.field.name, represented: values[node.field.name], handle });
            if (managed.has(node.field.name) && drafts.has(node.field.name)) handle.restoreDraft?.(drafts.get(node.field.name)!);
            disposers.push(handle.dispose);
          }
        }
        parent.append(handle.node);
      };
      const layout = renderFormLayout(body, nodes, renderField, selectedPages, undefined, undefined, {
        displayWidget: (node, parent) => {
          if (node.kind === "ribbon") {
            if (node.hidden) return;
            parent.append(renderRibbon({ text: node.text, background: node.background, ...(node.tooltip !== undefined ? { tooltip: node.tooltip } : {}) }));
            return;
          }
          const messages = environment.messages;
          if (!messages) throw new ClientError("unsupported", "Notification permission guidance requires the form message owner.");
          const handle = notificationPermissionWidget({
            open: () => {
              messages.dialogs.alert({
                title: "Browser notification permission",
                message: "Notifications are blocked for this site. Review the site's notification permission in your browser settings.",
              });
            },
            report,
          });
          parent.append(handle.node);
          disposers.push(handle.dispose);
        },
      });
      disposers.push(layout.dispose);
      for (const [key, handle] of retainedDrafts) {
        if (!seenDrafts.has(key)) { handle.dispose(); retainedDrafts.delete(key); retainedReadonly.delete(key); }
      }
    } finally {
      renderingLine = false;
    }
    for (const control of body.querySelectorAll<HTMLInputElement | HTMLTextAreaElement>("input,textarea")) if (!control.closest(".code-field,.html-field") && !control.disabled && !managed.has(control.name) && drafts.has(control.name)) {
      const draft = drafts.get(control.name)!; control.value = draft.value; control.dispatchEvent(new Event("input"));
      if (draft.message && control.validity.valid) { control.setCustomValidity(draft.message); control.setAttribute("aria-invalid", "true"); const error = control.closest(".datetime-editor,.field-shell")?.querySelector<HTMLElement>(".editor-validation,.field-error"); if (error) { error.textContent = draft.message; error.hidden = false; } }
    }
    restoreFocus();
  };

  const act = (job: () => Promise<void> | void): void => {
    if (closed || signal?.aborted) return;
    try {
      const result = job();
      if (result instanceof Promise) result.catch(report);
    } catch (error) { report(error); }
  };
  const submitOnce = (job: () => Promise<void>): void => {
    act(async () => {
      if (submitting || closed || signal?.aborted) return;
      submitting = true;
      try { await job(); } finally { submitting = false; }
    });
  };
  /** Takes the line with every edit and job asked for before, and goes on; not when one of them failed, which its own run reports.
   *  Text typed meanwhile would come too late for the line, so the text fields take none. */
  const take = (next: () => Promise<void> | void): void => submitOnce(async () => {
    flushDrafts();
    const letType = holdTyping([...body.querySelectorAll("input,textarea")]);
    try {
      // A dialog that one of them opened comes first too.
      while (!closed && (pendingChange || jobs.size || use.covered()))
        await (pendingChange || jobs.size ? Promise.all([pendingChange, ...jobs]) : new Promise(resolve => setTimeout(resolve, 50)));
    } catch { return; } finally { letType(); }
    await flushLineChange();
    if (closed || signal?.aborted) return;
    commit();
    await next();
  });
  const buttons = (): void => {
    actions.replaceChildren();
    if (readonly) {
      footer.hidden = true;
      return;
    }
    footer.hidden = false;
    // Destructive first (pushed left), the primary action last.
    if (current !== null) {
      actions.append(actionButton("Delete", () => { const at = current!; working = working.filter((_, i) => i !== at); committed = true; close(); }, "danger"));
    }
    actions.append(actionButton("Discard", () => close()));
    if (current === null) actions.append(button("Save & New", () => take(async () => { current = null; disposeRetained(); await load(); if (closed || signal?.aborted) return; render(); body.querySelector<HTMLElement>("input,select,textarea")?.focus(); })));
    actions.append(button("Save & Close", () => take(() => close()), "primary"));
  };
  render();
  buttons();
  const use = new FormUse(() => [body]);
  dialog.addEventListener("cancel", event => { event.preventDefault(); close(); });
  body.addEventListener("submit", event => { event.preventDefault(); if (!readonly) take(() => close()); });
  signal?.addEventListener("abort", abort, { once: true });
  document.body.append(dialog);
  dialog.showModal();
  body.querySelector<HTMLElement>("input:not([disabled]),select:not([disabled]),textarea:not([disabled])")?.focus();
}

registerFieldWidget("one2many", { kinds: ["one2many"], render: one2manyField });
