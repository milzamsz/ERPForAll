/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { array, integer, object, text, type Field } from "./metadata.js";
import { button, el, labelled } from "./dom.js";
import { icon } from "./icons.js";
import { registerFieldWidget, type WidgetHandle } from "./registry.js";
import { ClientError, RpcClient } from "./transport.js";
import { absentPlaceholderInput } from "./field-options.js";
import { createDateFieldControl } from "./field-dates.js";
import type { EditorLocale } from "./datetime-values.js";
import { renderCodeField } from "./code-field.js";
import { renderHtmlField, renderListHtmlField } from "./html-field.js";
import type { PopoverService } from "./popover.js";
import { createAutocomplete, type AutocompleteOption } from "./autocomplete.js";
import type { EditorEnvironment } from "./editor-types.js";
// Web-owned named widgets register with the builtins, so every form that loads fields sees them.
import "./menu-icon-picker.js";
import "./preference-choice.js";
import "./user-access-rights.js";
import "./mcp-connections.js";
import "./dashboard-card.js";
import { monetaryControl, type CurrencyDisplayCache } from "./field-currency.js";
import { relationQuery } from "./field-relations.js";
import { fieldShell } from "./field-shell.js";
import { scalarControl } from "./field-scalars.js";
import { radioControl } from "./field-radio.js";
import { priorityControl } from "./priority.js";
import { imageControl } from "./image-field.js";
import { binaryControl } from "./binary-field.js";
import { colorControl, colorPickerControl } from "./color.js";
import { copyClipboardControl } from "./copy-clipboard.js";
import type { NumericLocale } from "./numeric-values.js";
import { readRelationChoice } from "./relation-picker.js";
import { withRelationPicker } from "./field-picker.js";
import { selectCreateDialog } from "./select-create-dialog.js";
import type { DialogHandle } from "./dialog-service.js";
import "./x2many.js";
import "./statusbar.js";

const relationLabel = (item: unknown): string => typeof item === "number" ? `#${item}` : readRelationChoice(item).display_name;

export function displayValue(field: Field, value: unknown, locale: string): string {
  if (value === null || value === undefined || value === false && field.kind !== "boolean") return "";
  if (field.kind === "boolean") return value ? "Yes" : "No";
  if (field.selection) return field.selection.find(([key]) => key === value)?.[1] ?? String(value);
  if (field.kind === "one2many") {
    const count = array(value, "lines").length;
    return count === 1 ? "1 record" : `${new Intl.NumberFormat(locale).format(count)} records`;
  }
  if (field.relation) {
    return field.kind === "many2many" ? array(value, "relations").map(relationLabel).join(", ") : relationLabel(value);
  }
  if (typeof value === "number") return new Intl.NumberFormat(locale).format(value);
  if (typeof value === "string") return value;
  throw new Error(`Unsupported value for ${field.name}.`);
}

export interface FieldControl extends WidgetHandle {}
/** Explicit display and overlay ownership for the direct date/time control adapter. */
export interface FieldEditorEnvironment {
  locale: EditorLocale; popovers: PopoverService; signal?: AbortSignal;
  report(error: unknown): void;
}
export interface FieldControlOptions {
  viewContext?: "form" | "list" | "card";
  field: Field; value: unknown; rpc: RpcClient; context: Record<string, unknown>;
  change(value: unknown): void;
  changeValues?(changes: Readonly<Record<string, unknown>>): void;
  fields?: readonly Field[];
  run(job: () => Promise<void>): void;
  openRecord?: (model: string, id: number) => Promise<void>;
  /** Date/time needs its explicit locale; editable relational controls need message services. */
  editor?: EditorEnvironment | FieldEditorEnvironment;
  numericLocale?: NumericLocale;
  currencies?: CurrencyDisplayCache;
  values?: Readonly<Record<string, unknown>>;
  /** The model of the record `values` belongs to; a widget that reads more of the record (a picture read with `bin_size`) needs it. */
  model?: string;
  /** The record holds an unsaved change of this field (a widget may then skip a preview of the saved value). */
  changed?: boolean;
}

/** Node-only date/time callers bind cleanup to their owner signal; use createFieldControl
 * when the caller instead retains an explicit disposer. */
export function fieldControl(options: FieldControlOptions): HTMLElement {
  const { field, editor } = options;
  if (field.kind === "date" || field.kind === "datetime") {
    if (!editor || !("locale" in editor)) throw new ClientError("unsupported", "Date/time fields require an editor locale and the shared popover service.");
    if (!(editor.signal instanceof AbortSignal)) throw new ClientError("validation", "The node-only date/time field helper requires an owner AbortSignal; use createFieldControl for explicit disposal.");
  }
  return createFieldControl(options).node;
}

/** Builds a control and returns the cleanup for any listener it attached outside its own subtree. */
export function createFieldControl(options: FieldControlOptions): FieldControl {
  const { field, value } = options;
  if (field.widget === "monetary" || field.kind === "monetary" && field.widget !== "float") return monetaryControl(options);
  if (field.widget === "progressbar") return progressbarControl(options);
  if (field.kind === "date" || field.kind === "datetime") return createDateFieldControl(options);
  if (field.widget === "badge" && field.kind === "many2one") return scalarControl({ ...options, field: { ...field, kind: "char", readonly: true }, value: displayValue(field, value, "en-US") });
  if (field.widget === "radio") return radioControl(options);
  if (field.widget === "priority") return priorityControl(options);
  if (field.widget === "image" || field.widget === "image_url") return imageControl(options);
  if (field.widget === "binary" || field.widget === undefined && field.kind === "binary") return binaryControl(options);
  if (field.widget === "color") return colorControl(options);
  if (field.widget === "color_picker") return colorPickerControl(options);
  if (field.widget === "CopyClipboardChar" || field.widget === "CopyClipboardText" || field.widget === "CopyClipboardURL") return copyClipboardControl(options);
  if (field.kind === "many2one") return many2oneControl(options);
  if (field.kind === "many2many") return many2manyControl(options);
  return scalarControl(options);
}

function markRequired(wrapper: HTMLElement, label: string): void {
  wrapper.classList.add("field-required");
  const text = wrapper.querySelector(":scope > span > label") ?? wrapper.querySelector(":scope > span");
  if (!text) throw new ClientError("server", "A required field is missing its label.");
  const marker = el("span", "*", "field-required-marker"); marker.setAttribute("aria-hidden", "true");
  text.replaceChildren(label, " ", marker);
}

/** Relational adapters retain their existing seven visible records and quick-create protocol. */
const SEARCH_LIMIT = 7;
let relationInputIdentity = 0;
interface RelationAutocompleteOptions {
  field: Field; input: HTMLInputElement; host: HTMLElement; rpc: RpcClient;
  /** The domain and context of the search, from the record's values at that moment. */
  relation(): ReturnType<typeof relationQuery>;
  run(job: () => Promise<void>): void;
  exclude(): ReadonlySet<number>; pick(item: { id: number; display_name: string; [key: string]: unknown }): void;
  representedValue(): string;
  editor: EditorEnvironment | undefined;
  /** Opens the full picker with the typed text; a many2one finds its picker button instead. */
  searchMore?: (query: string) => void;
}
function relationAutocomplete(options: RelationAutocompleteOptions): ReturnType<typeof createAutocomplete> {
  const { field, input, host, rpc, relation, run, exclude, pick, editor, representedValue } = options;
  if (!editor) throw new ClientError("unsupported", "Editable relational fields require message services.");
  let disposed = false;
  relation(); // A domain that cannot be read fails when the field is drawn.
  // The bound is the server's integer option admission (0..=4096).
  const threshold = field.options?.search_threshold ?? 0, limit = SEARCH_LIMIT;
  if (!Number.isSafeInteger(threshold) || threshold < 0 || threshold > 4096) throw new ClientError("server", "Invalid relation search threshold.");
  /** A tag joins the others, so the text that found it leaves the search with the choice: the next name may follow at once.
   *  A many2one shows its choice in the same input. */
  const choose = (act: () => void) => (): void => { if (field.kind === "many2many") input.value = ""; act(); };
  // The picker button is appended by withRelationPicker inside the many2one buttons; the typed text travels in
  // data-query, which its click handler reads once.
  const searchMoreOption = (query: string): AutocompleteOption | undefined => {
    const open = options.searchMore;
    if (open) return { kind: "option", label: "Search more…", select: choose(() => open(query)) };
    const button = field.kind === "many2one" ? host.querySelector<HTMLButtonElement>(".relation-search-more") : null;
    return button ? { kind: "option", label: "Search more…", select: () => { button.dataset["query"] = query; button.click(); delete button.dataset["query"]; } } : undefined;
  };
  const complete = createAutocomplete({ input, owner: host, alignTo: host, environment: editor, debounceMs: 150, autoSelect: true, focusFirst: false, representedValue,
    sources: [{ options: (query, signal) => new Promise<readonly AutocompleteOption[]>((resolve, reject) => {
      const typed = [...query].length;
      if (typed < threshold) { const more = searchMoreOption(query); resolve([{ kind: "status", label: `Start typing ${threshold - typed} more character${threshold - typed === 1 ? "" : "s"}…` }, ...(more ? [more] : [])]); return; }
      const search = async (): Promise<void> => {
        try {
          const skip = exclude(), effective = relation();
          const rows = array(await rpc.call(field.relation!, "web_name_search", {
            name: query, domain: effective.domain, specification: { display_name: {}, ...(field.options?.color_field ? { [field.options.color_field.name]: {} } : {}) }, limit: limit + 1 + skip.size, context: effective.context
          }, { signal }), "relation search");
          if (disposed || signal.aborted) { resolve([]); return; }
          const items: AutocompleteOption[] = rows.map(row => {
            const record = object(row);
            return { ...readRelationChoice(record), ...(field.options?.color_field ? { [field.options.color_field.name]: record[field.options.color_field.name] } : {}) };
          }).filter(item => !skip.has(item.id)).slice(0, limit).map(item => ({ kind: "option", label: item.display_name, select: choose(() => pick(item)) }));
          if (items.length > 0) { const more = searchMoreOption(query); if (more) items.push(more); }
          const trimmedQuery = query.trim();
          if (trimmedQuery !== "" && !field.options?.no_create && !field.options?.no_quick_create && field.options?.create !== false) items.push({ kind: "option", label: `Create "${trimmedQuery}"`, select: choose(() => {
            run(async () => {
              const created = array(await rpc.call(field.relation!, "name_create", { name: trimmedQuery, context: relation().context }, { write: true }), "created record");
              if (created.length !== 2) throw new ClientError("server", "Invalid quick-create response.");
              const choice = { id: integer(created[0], "created record id"), display_name: text(created[1], "created record name") };
              if (!disposed && !complete.isDisposed() && !editor.signal?.aborted && host.isConnected) pick(choice);
            });
          }) });
          resolve(items);
        } catch (error) { reject(error); }
      };
      // It starts behind the edits made before it, but a Save does not wait for its answer: a search changes nothing.
      run(async () => { void search(); });
    }) }] });
  return { ...complete, dispose: () => { if (disposed) return; disposed = true; complete.dispose(); } };
}

function relationQueryDraft(input: HTMLInputElement, complete: ReturnType<typeof createAutocomplete>): Pick<WidgetHandle, "captureDraft" | "restoreDraft" | "prepareValidation"> {
  let resumeSearch = false;
  return {
    prepareValidation: () => { resumeSearch = false; complete.close(false); },
    captureDraft: () => complete.isOpen() ? { value: input.value, message: input.validationMessage } : undefined,
    restoreDraft: draft => {
      input.value = draft.value;
      resumeSearch = true;
      // The owner inserts and refocuses the new control after restoring its draft.
      queueMicrotask(() => {
        if (!resumeSearch || !input.isConnected || input.ownerDocument.activeElement !== input || complete.isDisposed()) return;
        input.setSelectionRange(input.value.length, input.value.length);
        input.dispatchEvent(new Event("input"));
      });
    },
  };
}

function combobox({ field, className, placeholder, values, fields }: Pick<FieldControlOptions, "field" | "values" | "fields"> & { className: string; placeholder: string }): HTMLInputElement {
  const input = el("input", undefined, className);
  input.type = "text";
  const dependency = field.options?.placeholder_field;
  const supplied = dependency ? values?.[dependency.name] : undefined;
  if (dependency && supplied !== false && supplied !== null && !absentPlaceholderInput({ name: dependency.name, values, fields }) && typeof supplied !== "string") throw new ClientError("server", "Invalid relation placeholder field value.");
  input.placeholder = dependency ? typeof supplied === "string" ? supplied : "" : field.options?.placeholder ?? placeholder;
  input.name = field.name;
  input.autocomplete = "off";
  input.setAttribute("role", "combobox");
  input.setAttribute("aria-autocomplete", "list");
  input.setAttribute("aria-expanded", "false");
  input.setAttribute("aria-label", `Search ${field.label}`);
  return input;
}

function progressbarControl({ field, value, change, viewContext }: FieldControlOptions): FieldControl {
  const num = typeof value === "number" && Number.isFinite(value) ? Math.max(0, Math.min(100, value)) : 0;
  const wrap = el("div", undefined, "field-progressbar");
  const track = el("div", undefined, "field-progressbar-track");
  const fill = el("div", undefined, "field-progressbar-fill");
  track.setAttribute("role", "progressbar");
  track.setAttribute("aria-label", field.label);
  track.setAttribute("aria-valuemin", "0");
  track.setAttribute("aria-valuemax", "100");
  const show = (shown: number): void => {
    fill.style.width = `${shown}%`;
    track.setAttribute("aria-valuenow", String(Math.round(shown)));
  };
  show(num);
  track.append(fill);
  const label = el("span", `${Math.round(num)} %`, "field-progressbar-value");
  if (!field.readonly && viewContext !== "list" && viewContext !== "card") {
    const input = el("input", undefined, "field-progressbar-input");
    input.type = "number";
    input.min = "0";
    input.max = "100";
    input.value = String(Math.round(num));
    input.name = field.name;
    input.addEventListener("change", () => {
      // A cleared input clears the value, as the other number fields do; it is not a zero.
      if (input.value.trim() === "") { show(0); change(false); return; }
      const parsed = Math.max(0, Math.min(100, Number(input.value) || 0));
      show(parsed);
      label.textContent = `${Math.round(parsed)} %`;
      change(field.kind === "integer" ? Math.round(parsed) : parsed);
    });
    wrap.append(track, input);
    const shell = fieldShell(field, wrap, viewContext);
    return { node: shell.node, dispose: () => {} };
  }
  wrap.append(track, label);
  return { node: fieldShell(field, wrap, viewContext).node, dispose: () => {} };
}

function avatarChip(name: string): HTMLElement {
  const parts = name.trim().split(/\s+/u).filter(Boolean);
  const text = (parts.length > 1 ? [parts[0]!, parts[parts.length - 1]!] : parts.slice(0, 1)).map(w => [...w][0]!.toLocaleUpperCase()).join("") || "?";
  let hash = 0;
  for (const ch of name) hash = (hash * 31 + ch.codePointAt(0)!) >>> 0;
  const chip = el("span", text, `many2one-avatar-chip kanban-tone-${(hash % 11) + 1}`);
  chip.setAttribute("aria-hidden", "true");
  return chip;
}

function many2oneControl(options: FieldControlOptions): FieldControl {
  const { field, value, rpc, context, change: changed, run, openRecord, editor: owner, fields: authorizedFields, viewContext } = options;
  const editor = owner && "messages" in owner ? owner : undefined;
  let currentId: number | null = null;
  let currentName = "";

  if (typeof value === "number" && value > 0) {
    currentId = value;
    currentName = `#${value}`;
  } else if (value && typeof value === "object") {
    ({ id: currentId, display_name: currentName } = readRelationChoice(value));
  }

  if (field.readonly) {
    const area = el(viewContext === "list" ? "span" : "div", undefined, `many2one-readonly${field.widget === "many2one_avatar" ? " many2one-avatar-wrap" : ""}`);
    if (currentId !== null) {
      if (field.widget === "many2one_avatar" && currentName) area.append(avatarChip(currentName));
      if (openRecord && !field.options?.no_open) {
        const id = currentId;
        const open = button(currentName, () => run(() => openRecord(field.relation!, id)), "many2one-open-btn link-button");
        open.setAttribute("aria-label", `Open ${field.label}: ${currentName}`);
        if (viewContext === "form") {
          const arrow = icon("arrow-left");
          arrow.classList.add("related-record-arrow");
          open.classList.add("related-record-link");
          open.append(arrow);
        }
        area.append(open);
      } else area.append(el("span", currentName, "many2one-value"));
    } else {
      area.append(el("span", "—", "muted"));
    }
    if (viewContext === "list") return { node: fieldShell(field, area, viewContext).node, dispose: () => {} };
    const wrapper = labelled(field.label + (field.required ? " *" : ""), area);
    wrapper.classList.add("field-readonly");
    if (field.required) markRequired(wrapper, field.label);
    return { node: wrapper, dispose: () => {} };
  }

  const area = el("div", undefined, "many2one-control");
  const input = combobox({ field, className: "many2one-input", placeholder: `Search ${field.label}…`, values: options.values, fields: authorizedFields });
  input.id = `relation-input-${++relationInputIdentity}`;
  input.required = field.required;
  const restValue = viewContext === "form" ? el("span", undefined, "many2one-rest-value") : undefined;
  restValue?.setAttribute("aria-hidden", "true");
  const displaySelection = (name: string): void => {
    currentName = name;
    input.value = name;
    if (restValue) restValue.textContent = name;
  };
  displaySelection(currentName);

  const buttonsDiv = el("div", undefined, "many2one-buttons");
  const clearBtn = button("", () => {
    currentId = null;
    displaySelection("");
    clearBtn.style.display = "none";
    if (openBtn) openBtn.style.display = "none";
    complete.close();
    changed(false);
    input.focus();
  }, "many2one-clear-btn");
  clearBtn.append(icon("x"));
  clearBtn.setAttribute("aria-label", "Clear selection");
  clearBtn.style.display = currentId !== null ? "inline-flex" : "none";

  const openBtn = openRecord && !field.options?.no_open ? button("", () => run(async () => {
    const id = currentId;
    if (id === null) throw new ClientError("validation", "Choose a related record first.");
    await openRecord(field.relation!, id);
  }), "many2one-open-btn") : undefined;
  if (openBtn) {
    const openIcon = icon("arrow-left"); openIcon.style.transform = "rotate(135deg)"; openIcon.style.transformOrigin = "center";
    openBtn.append(openIcon);
    openBtn.setAttribute("aria-label", `Open ${field.label}`);
    openBtn.style.display = currentId === null ? "none" : "inline-flex";
    buttonsDiv.append(openBtn);
  }
  buttonsDiv.append(clearBtn);

  area.append(input);
  const complete = relationAutocomplete({ field, input, host: area, rpc, run, exclude: () => new Set(), representedValue: () => currentName, editor, relation: () => relationQuery(field, options.values ?? {}, context, authorizedFields), pick: item => {
    currentId = item.id;
    displaySelection(item.display_name);
    clearBtn.style.display = "inline-flex";
    if (openBtn) openBtn.style.display = "inline-flex";
    changed(item);
  } });
  // Focus
  // must not search: a re-render after a pick refocuses the input and would reopen the list.
  input.addEventListener("focus", () => input.select());
  input.addEventListener("click", () => complete.toggle(input.value === currentName ? "" : input.value.trim()));

  if (restValue) area.append(restValue);
  area.append(buttonsDiv);
  // The input moves into a touch sheet. A wrapping label would then retarget the
  // in-progress native activation to Clear; an explicit association keeps its identity.
  const wrapper = el("div", undefined, "field-label"); wrapper.setAttribute("role", "group");
  const caption = el("span"); caption.id = `${input.id}-label`;
  const label = el("label", field.label); label.htmlFor = input.id; caption.append(label);
  wrapper.setAttribute("aria-labelledby", caption.id); wrapper.append(caption, area);
  if (field.required) markRequired(wrapper, field.label);
  return { node: wrapper, dispose: complete.dispose, ...relationQueryDraft(input, complete) };
}

function many2manyControl(options: FieldControlOptions): FieldControl {
  const { field, value, rpc, context, change: changed, run, editor: owner, openRecord, fields: authorizedFields, viewContext } = options;
  if (field.widget === "many2many_tags_avatar") throw new ClientError("unsupported", "Avatar tags are not supported.");
  const editor = owner && "messages" in owner ? owner : undefined;
  const values = value ? array(value, "relations") : [];
  /** The records chosen by now: the form draws the tags again only later. */
  const chosen = (): unknown[] => { const held = options.values?.[field.name]; return held === undefined ? values : held ? array(held, "relations") : []; };
  const relation = (): ReturnType<typeof relationQuery> => relationQuery(field, options.values ?? {}, context, authorizedFields);
  const idOf = (item: unknown): number => typeof item === "number" ? integer(item, "relation id") : integer(object(item)["id"], "relation id");
  const area = el(viewContext === "list" ? "span" : "div", undefined, "many2many-tags");
  const tags = el(viewContext === "list" ? "span" : "div", undefined, "tag-list");
  const limit = field.options?.tag_limit ?? values.length;
  let expanded = false;
  const chips = (): HTMLElement[] => [...tags.querySelectorAll<HTMLElement>(".relation-chip")];
  const chip = (item: unknown): HTMLElement => {
    const tag = el("span", undefined, "relation-chip");
    if (field.options?.color_field) {
      if (typeof item !== "object" || item === null) throw new ClientError("server", "Missing tag color data.");
      const color = object(item)[field.options.color_field.name];
      if (color !== false && color !== null) {
        if (field.widget === "many2many_tags_color_dot") {
          if (typeof color !== "string" || !/^#(?:[0-9a-f]{3}|[0-9a-f]{4}|[0-9a-f]{6}|[0-9a-f]{8})$/i.test(color)) throw new ClientError("server", "Invalid tag color.");
          const dot = el("span", undefined, "relation-tag-dot"); dot.dataset["color"] = color; dot.style.backgroundColor = color; dot.setAttribute("aria-hidden", "true"); tag.append(dot);
        } else { if (typeof color !== "number" || !Number.isSafeInteger(color) || color < 0 || color > 11) throw new ClientError("server", "Invalid tag color."); tag.dataset["tagColor"] = String(color); }
      }
    }
    tag.append(el("span", relationLabel(item), "relation-chip-name"));
    if (field.options?.can_open && openRecord) { const name = tag.querySelector(".relation-chip-name")!; const open = button(relationLabel(item), () => run(() => openRecord(field.relation!, idOf(item))), "link-button"); name.replaceWith(open); }

    if (!field.readonly) {
      const remove = button("×", () => { tag.remove(); changed(chosen().filter(candidate => idOf(candidate) !== idOf(item))); }, "relation-chip-remove");
      remove.setAttribute("aria-label", `Remove ${relationLabel(item)}`);
      tag.append(remove);
    }
    return tag;
  };
  for (const [index, item] of values.entries()) { const tag = chip(item); tag.hidden = index >= limit; tags.append(tag); }
  if (values.length > limit) {
    const more = button(`Show ${values.length - limit} more`, () => { expanded = !expanded; for (const [index, tag] of chips().entries()) tag.hidden = !expanded && index >= limit; more.textContent = expanded ? "Show fewer" : `Show ${values.length - limit} more`; more.setAttribute("aria-expanded", String(expanded)); });
    more.setAttribute("aria-expanded", "false"); area.append(more);
  }
  area.append(tags);
  let dispose = (): void => {};
  let drafts: Pick<WidgetHandle, "captureDraft" | "restoreDraft" | "prepareValidation"> = {};
  if (field.readonly) {
    if (!values.length) tags.append(el("span", "—", "muted"));
  } else {
    const input = combobox({ field, className: "many2many-input", placeholder: values.length ? "" : `Add ${field.label}…`, values: options.values, fields: authorizedFields });
    input.setAttribute("aria-required", String(field.required));
    input.setCustomValidity(field.required && values.length === 0 ? `${field.label} is required.` : "");
    tags.append(input);
    /** A pick shows at once, wherever it comes from. */
    const add = (item: { id: number }): void => {
      const taken = chosen();
      if (taken.some(old => idOf(old) === item.id)) return;
      // A record that was just created or comes from the full picker has no colour until it is read back.
      const choice = { ...(field.options?.color_field ? { [field.options.color_field.name]: false } : {}), ...item }, last = chips().at(-1);
      if (last) last.after(chip(choice)); else tags.prepend(chip(choice));
      input.placeholder = "";
      changed([...taken, choice]);
    };
    // Search more…: the full picker, without the records already chosen; each pick adds one tag.
    let picker: DialogHandle | undefined;
    const searchMore = editor ? (query: string): void => {
      if (picker?.dialog.isConnected) return;
      const effective = relation(), taken = chosen().map(idOf);
      picker = selectCreateDialog({ dialogs: editor.messages.dialogs, rpc, model: field.relation!, title: `Add ${field.label}`, query,
        domain: taken.length ? [...effective.domain, ["id", "not in", taken]] : effective.domain, context: effective.context,
        select: add,
        report: editor.report, ...(editor.signal ? { signal: editor.signal } : {}) });
    } : undefined;
    const complete = relationAutocomplete({ field, input, host: area, rpc, run, exclude: () => new Set(chosen().map(idOf)), representedValue: () => "", editor, relation, ...(searchMore ? { searchMore } : {}), pick: add });
    input.addEventListener("keydown", event => {
      if (event.key === "Backspace" && input.value === "" && chosen().length) {
        event.preventDefault();
        chips().at(-1)?.remove();
        changed(chosen().slice(0, -1));
      }
    });
    input.addEventListener("click", () => complete.toggle(input.value.trim()));
    area.addEventListener("click", event => {
      if (event.target === area || event.target === tags) { input.focus(); complete.toggle(input.value.trim()); }
    });
    tags.append(input);

    dispose = () => { complete.dispose(); picker?.dispose(); };
    drafts = relationQueryDraft(input, complete);
  }
  if (viewContext === "list") return { node: fieldShell(field, area, viewContext).node, dispose };
  // A group, not a <label>: a click inside a label is forwarded to its first control, which here
  // is a tag's remove button.
  const wrapper = el("div", undefined, "field-label");
  const caption = el("span", field.label + (field.required ? " *" : ""));
  caption.id = `${field.name}-tags-${Math.random().toString(36).slice(2, 8)}`;
  wrapper.setAttribute("role", "group");
  wrapper.setAttribute("aria-labelledby", caption.id);
  wrapper.append(caption, area);
  if (field.required) markRequired(wrapper, field.label);
  if (field.readonly) wrapper.classList.add("field-readonly");
  return { node: wrapper, dispose, ...drafts };
}

// Builtin controls use the same registration contract as trusted addon widgets.
for (const kind of ["char", "text", "boolean", "integer", "float", "monetary", "date", "datetime", "selection", "many2one", "many2many"] as const) {
  registerFieldWidget(kind, { kinds: kind === "char" ? ["char", "text"] : kind === "float" ? ["float", "monetary"] : kind === "monetary" ? ["integer", "float", "monetary"] : [kind], render: environment =>
    withRelationPicker(createFieldControl({
      viewContext: environment.viewContext, field: { ...environment.field, widget: environment.field.widget ?? kind }, value: environment.value, numericLocale: environment.numericLocale, currencies: environment.currencies, get values() { return environment.values; }, fields: environment.fields, changeValues: environment.changeValues, rpc: environment.rpc, context: environment.context,
      change: environment.change, run: environment.run,
      ...(environment.openRecord ? { openRecord: environment.openRecord } : {}),
      ...(environment.messages ? { editor: environment.field.kind === "date" || environment.field.kind === "datetime"
        ? environment.editorLocale ? {
          locale: environment.editorLocale, popovers: environment.messages.popovers, signal: environment.signal, report: environment.report,
        } : undefined
        : { messages: environment.messages, report: environment.report, ...(environment.signal ? { signal: environment.signal } : {}) },
      } : {}),
    }), environment) });
}

for (const [widget, kinds] of Object.entries({ password: ["char", "text"], email: ["char"], phone: ["char"], url: ["char"], percentage: ["integer", "float"], progressbar: ["integer", "float"], boolean_checkbox: ["boolean"], boolean_toggle: ["boolean"], boolean_favorite: ["boolean"], boolean_icon: ["boolean"], badge: ["selection", "char", "many2one"], label_selection: ["selection"], badges_selection: ["selection"], filterable_selection: ["selection"], radio: ["selection", "many2one"], priority: ["selection"], color: ["char"], color_picker: ["integer"], image: ["binary"], binary: ["binary"], image_url: ["char"], CopyClipboardChar: ["char"], CopyClipboardText: ["text"], CopyClipboardURL: ["char"], many2one_avatar: ["many2one"], many2many_tags: ["many2many"], many2many_tags_avatar: ["many2many"], many2many_tags_color_dot: ["many2many"] } as const)) {
  registerFieldWidget(widget, { kinds, render: environment => {
    const control = createFieldControl({ viewContext: environment.viewContext, field: { ...environment.field, widget }, value: environment.value, rpc: environment.rpc, context: environment.context, numericLocale: environment.numericLocale, currencies: environment.currencies, get values() { return environment.values; }, ...(environment.model === undefined ? {} : { model: environment.model }), fields: environment.fields, changeValues: environment.changeValues, change: environment.change, run: environment.run, openRecord: environment.openRecord, changed: environment.changed, ...(environment.messages ? { editor: { messages: environment.messages, report: environment.report, signal: environment.signal } } : {}) });
    return widget === "many2one_avatar" ? withRelationPicker(control, environment) : control;
  } });
}

registerFieldWidget("list.one2many", { kinds: ["one2many"], render: environment => {
  const node = el("span", displayValue(environment.field, environment.value, environment.editorLocale?.lang.replaceAll("_", "-") ?? "en-US"), "field-read-value");
  node.setAttribute("aria-label", environment.field.label); return { node, dispose: () => {} };
} });

registerFieldWidget("daterange", { kinds: ["date", "datetime"], render: environment => createFieldControl({
  viewContext: environment.viewContext, field: { ...environment.field, widget: "daterange" }, value: environment.value, get values() { return environment.values; }, fields: environment.fields,
  change: environment.change, changeValues: environment.changeValues, rpc: environment.rpc, context: environment.context, run: environment.run,
  ...(environment.messages && environment.editorLocale ? { editor: { locale: environment.editorLocale, popovers: environment.messages.popovers, signal: environment.signal, report: environment.report } } : {}),
}) });

// Additive registration: code editing is available only for text fields.
registerFieldWidget("code", { kinds: ["text"], render: renderCodeField });
// List cells have no RecordForm draft lifecycle: they show the source as read-only text (lead r1 delta MUST-1).
registerFieldWidget("list.code", { kinds: ["text"], render: environment => {
  const value = environment.value;
  if (value !== false && value !== null && value !== undefined && typeof value !== "string") throw new ClientError("server", `Code field ${environment.field.label} must contain text.`);
  const node = el("span", typeof value === "string" ? value : "", "field-read-value list-code");
  node.setAttribute("aria-label", environment.field.label); return { node, dispose: () => {} };
} });

// Additive registration: html rich-text editing is available for html fields (W-29).
registerFieldWidget("html", { kinds: ["html"], render: renderHtmlField });
// List cells have no RecordForm draft lifecycle: they display safe read-only plain text.
registerFieldWidget("list.html", { kinds: ["html"], render: renderListHtmlField });
