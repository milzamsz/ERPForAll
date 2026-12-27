/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { notificationClasses } from './notification-classes.js';
import { combineFields, array, integer, object, text, type Field, type Subview } from "./metadata.js";
import { effectiveNodes, occurrenceFields } from "./field-modifiers.js";
import { constantRelationContext } from "./field-relations.js";
import { passwordModels } from "./password-flow.js";
import { ClientError, RpcClient } from "./transport.js";
import { BIN_SIZE_CONTEXT, forgetBinaryContent, isBinarySize } from "./binary-content.js";

export function specification(fields: readonly Field[], seen: ReadonlySet<Subview> = new Set()): Record<string, unknown> {
  return Object.fromEntries(fields.map(field => [field.name, fieldSpecification(field, seen)]));
}
function fieldSpecification(field: Field, seen: ReadonlySet<Subview>): Record<string, unknown> {
  // A one2many reads every field its embedded list and line form show, so a line opens without
  // another round trip; without a subview (or on a cyclic subview reference) it reads only names.
  if (field.kind === "one2many" && field.subview && !seen.has(field.subview)) {
    const next = new Set(seen);
    next.add(field.subview);
    return { fields: { display_name: {}, ...specification(lineFields(field.subview), next) } };
  }
  if (!field.relation) return {};
  const context = constantRelationContext(field);
  return { fields: { display_name: {}, ...(field.options?.color_field && field.options.color_field.model === field.relation ? { [field.options.color_field.name]: {} } : {}) }, ...(context ? { context } : {}) };
}
/** The fields of a one2many line: its list columns, then the line form's fields. */
export function lineFields(subview: Subview): Field[] {
  // Form policy governs line editing/writes; list-only fields retain their list policy.
  const form = subview.form?.fields ?? [];
  const formNames = new Set(form.map(field => field.name));
  return combineFields([...subview.list.filter(field => !formNames.has(field.name)), ...form]);
}

/** A one2many line as the form holds it: the line record's values (with `id` once it is stored),
 *  plus `__key` for a line not created yet and `__changed` for the fields edited on a stored line. */
export type Line = Record<string, unknown>;
let nextLine = 0;
export function newLineKey(): string { return `line_${++nextLine}`; }
function lines(value: unknown, label: string): Line[] {
  return value === undefined || value === false ? [] : array(value, label).map(line => object(line, "one2many line"));
}
/**
 *  With `refs` (an onchange) a new line carries its `__key` (`[0, key,
 *  vals]`) so the server's later commands can name it. Nested one2many lines are never written
 *  from a line. 
 */
export function lineCommands(field: Field, value: unknown, initial: unknown, refs = false): unknown[] {
  const subview = field.subview, commands: unknown[] = [], kept = new Set<number>();
  // During onchange (`refs = true`), lines may still be mid-edit or waiting for server onchange
  // to populate derived required fields (e.g. account.move.line currency_id); validate required
  // fields strictly on save (`refs = false`).
  const validate = !refs;
  for (const line of lines(value, "one2many lines")) {
    if (line["id"] === undefined) {
      if (!subview) throw new ClientError("unsupported", `${field.label}: lines cannot be created without the line views.`);
      commands.push([0, refs && typeof line["__key"] === "string" && line["__key"] ? line["__key"] : 0, lineVals(subview, field.relationField, line, null, validate)]);
      continue;
    }
    const id = integer(line["id"], "line id");
    kept.add(id);
    if (line["__changed"] === undefined) continue;
    if (!subview) throw new ClientError("unsupported", `${field.label}: lines cannot be edited without the line views.`);
    const changed = array(line["__changed"], "changed line fields").map(name => text(name, "changed line field"));
    if (changed.length) commands.push([1, id, lineVals(subview, field.relationField, line, changed, validate)]);
  }
  for (const line of lines(initial, "stored one2many lines")) {
    // a new form's default lines were never stored: nothing to delete
    if (line["id"] === undefined) continue;
    const id = integer(line["id"], "line id");
    if (!kept.has(id)) commands.push([2, id, 0]);
  }
  return commands;
}
/** Apply occurrence modifiers in the line's own value scope before validation or parent writes. */
export function linePolicy(subview: Subview, line: Line): Field[] {
  if (!subview.form) return lineFields(subview);
  const occurrences = occurrenceFields(effectiveNodes(subview.form.nodes, lineFields(subview), line));
  const present = new Set(occurrences.map(field => field.name));
  return combineFields([...occurrences, ...lineFields(subview).filter(field => !present.has(field.name))]);
}
/** The fields a user edited on a line that is not created yet, by line key. A new line's many2many that is empty and was
 *  never edited is not sent, so the server fills it (a product's taxes on an order or invoice line); one the user emptied is
 *  sent as the empty set and stays empty. Without this the server could not tell the two apart (review 2026-11-17: a
 *  server-side guess taxed duplicated lines again). */
const touchedNewLines = new Map<string, Set<string>>();
export function touchNewLine(key: string, fields: Iterable<string>): void {
  const touched = touchedNewLines.get(key) ?? new Set<string>();
  for (const name of fields) touched.add(name);
  touchedNewLines.set(key, touched);
}
function untouchedEmptyRelation(field: Field, line: Line): boolean {
  const value = line[field.name], key = line["__key"];
  return field.kind === "many2many" && (value === false || Array.isArray(value) && value.length === 0)
    && !(typeof key === "string" && touchedNewLines.get(key)?.has(field.name));
}
function lineVals(subview: Subview, inverse: string | null, line: Line, changed: readonly string[] | null, validate: boolean): Record<string, unknown> {
  const vals: Record<string, unknown> = {};
  for (const field of linePolicy(subview, line)) {
    // The parent one2many command assigns this relation, including when the parent is new.
    if (field.name === inverse) continue;
    if (validate && field.required && !field.readonly && !field.invisible && field.kind !== "boolean" && (line[field.name] === false || line[field.name] === null || line[field.name] === undefined || line[field.name] === "" || Array.isArray(line[field.name]) && (line[field.name] as unknown[]).length === 0)) throw new ClientError("validation", `${field.label} is required.`);
    if (field.name === "id" || field.readonly && !field.forceSave || field.kind === "one2many" || !Object.hasOwn(line, field.name)) continue;
    if (changed && !changed.includes(field.name)) continue;
    if (!changed && untouchedEmptyRelation(field, line)) continue;
    // a size read with `bin_size` is not content: the stored file stays as it is
    if (field.kind === "binary" && isBinarySize(line[field.name])) continue;
    vals[field.name] = writableValue(field, line[field.name]);
  }
  return vals;
}
/** Decode nested many2many command arrays inside a parent onchange's one2many line payload. */
function applyLinePayload(subview: Subview | undefined, previous: Line | undefined, patch: Record<string, unknown>, isNew: boolean): Line {
  const base: Line = previous ? { ...previous } : {};
  const fields = subview ? lineFields(subview) : undefined;
  for (const [key, raw] of Object.entries(patch)) {
    const field = fields?.find(candidate => candidate.name === key);
    if (field?.kind === "many2many" && Array.isArray(raw) && raw.some(Array.isArray)) {
      base[key] = relationDiff(isNew ? undefined : base[key], raw);
    } else {
      base[key] = raw;
    }
  }
  return base;
}
/** Apply an onchange's one2many commands to the lines the form holds. */
function lineDiff(previous: unknown, update: unknown, subview?: Subview): Line[] {
  let values = lines(previous, "previous lines");
  const commands = array(update, "line commands");
  // Bulk onchange responses can link or update every row. Keep a first-match index for this
  // response only; a single command can use a scan without allocating a map.
  let stored: Map<number, number> | undefined;
  function storedIndex(id: number): number {
    if (commands.length === 1) return values.findIndex(line => line["id"] === id);
    if (!stored) {
      stored = new Map();
      for (const [index, line] of values.entries()) {
        const key = line["id"];
        if (typeof key === "number" && !stored.has(key)) stored.set(key, index);
      }
    }
    return stored.get(id) ?? -1;
  }
  for (const raw of commands) {
    const command = array(raw, "line command"), code = command[0];
    if (code === 5) { values = []; stored?.clear(); continue; }
    if (code === 0) {
      const line = { ...applyLinePayload(subview, undefined, object(command[2], "new line"), true), __key: newLineKey() };
      values.push(line);
      // A server-supplied projection can already carry its stored ID.
      if ("id" in line && typeof line.id === "number" && stored && !stored.has(line.id)) stored.set(line.id, values.length - 1);
      continue;
    }
    const ref = command[1];
    if (typeof ref === "string" && ref) {
      // a line not stored yet, named by the `__key` the client sent with it
      const unsaved = (line: Line): boolean => line["id"] === undefined && line["__key"] === ref;
      if (code === 2 || code === 3) { values = values.filter(line => !unsaved(line)); stored = undefined; continue; }
      if (code !== 1) throw new ClientError("unsupported", "Onchange returned a line command for a line that is not stored yet.");
      const index = values.findIndex(unsaved);
      if (index < 0) throw new ClientError("server", "Onchange updated an unknown line.");
      values[index] = applyLinePayload(subview, values[index], object(command[2], "line update"), false);
      if (values[index]!["id"] !== undefined) stored = undefined;
      continue;
    }
    if (typeof ref !== "number") throw new ClientError("unsupported", "Onchange returned a line command for a line that is not stored yet.");
    const id = integer(ref, "line id");
    if (id === 0) throw new ClientError("server", "Onchange returned a line command for a line it cannot name.");
    if (code === 2 || code === 3) {
      values = values.filter(line => line["id"] !== id);
      stored = undefined;
    } else if (code === 4) {
      if (storedIndex(id) < 0) {
        values.push({ ...(command[2] && typeof command[2] === "object" ? applyLinePayload(subview, undefined, object(command[2], "linked line"), true) : {}), id });
        stored?.set(id, values.length - 1);
      }
    } else if (code === 1) {
      const index = storedIndex(id);
      if (index < 0) throw new ClientError("server", "Onchange updated an unknown line.");
      values[index] = { ...applyLinePayload(subview, values[index], object(command[2], "line update"), false), id };
    } else throw new ClientError("unsupported", "Unsupported line command.");
  }
  return values;
}
/** Two versions of one set of lines, both made from `base`: `ours` holds the edits made here while the server computed
 *  `theirs`. Of two changes to the same entry of a line, the edit made here stays. */
export function mergeLines(base: unknown, ours: unknown, theirs: unknown): Line[] {
  const key = (line: Line): unknown => line["id"] ?? line["__key"] ?? line;
  const answer = lines(theirs, "one2many lines"), computed = new Map(answer.map(line => [key(line), line]));
  const before = new Map(lines(base, "one2many lines").map(line => [key(line), line]));
  const held = lines(ours, "one2many lines").flatMap(line => {
    const old = before.get(key(line)), now = computed.get(key(line));
    if (!now) return old ? [] : [line]; // removed by the server, or added here
    return [line === old ? now : { ...now, ...Object.fromEntries(Object.entries(line).filter(([name, value]) => !Object.is(value, old?.[name]))) }];
  });
  return [...held, ...answer.filter(line => !before.has(key(line)))];
}
function writableValue(field: Field, value: unknown, initial?: unknown, refs = false): unknown {
  if (field.kind === "one2many") return lineCommands(field, value, initial, refs);
  // RPC distinguishes JSON null (the ORM unset sentinel) from a boolean false.
  // Empty widgets/onchange values use false locally; retain it only for Boolean fields.
  if ((value === false || value === null || value === undefined) && field.kind !== "boolean") return field.kind === "many2many" ? [[6, 0, []]] : null;
  if (field.kind === "many2one") {
    if (Array.isArray(value)) return integer(value[0], "relation id");
    return value && typeof value === "object" ? integer(object(value, "relation value")["id"], "relation id") : value;
  }
  if (field.kind === "many2many") {
    const raw = array(value, "relation values");
    const items = raw.some(Array.isArray) ? relationDiff([], raw) : raw;
    return [[6, 0, items.map(item => typeof item === "number" ? integer(item, "relation id") : integer(object(item, "relation value")["id"], "relation id"))]];
  }
  return value;
}
/** Serialize parent record draft fields for a one2many line's virtual inverse many2one. */
export function parentOnchangeValues(fields: readonly Field[], values: Readonly<Record<string, unknown>>): Record<string, unknown> {
  const out: Record<string, unknown> = { id: false };
  for (const field of fields) {
    if (field.name === "id" || field.name === "display_name" || field.kind === "one2many" || !Object.hasOwn(values, field.name)) continue;
    if (field.kind === "binary" && isBinarySize(values[field.name])) continue;
    out[field.name] = writableValue(field, values[field.name]);
  }
  return out;
}
/** Serialize a one2many line's current values (including readonly fields) for `<line_model>/onchange`. */
export function lineOnchangeValues(fields: readonly Field[], line: Line): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const field of fields) {
    if (field.name === "id" || field.kind === "one2many" || !Object.hasOwn(line, field.name)) continue;
    if (line["id"] === undefined && untouchedEmptyRelation(field, line)) continue;
    if (field.kind === "binary" && isBinarySize(line[field.name])) continue;
    out[field.name] = writableValue(field, line[field.name]);
  }
  return out;
}
/** Validate and normalize an optional onchange warning payload. */
export function parseOnchangeWarning(raw: unknown): OnchangeWarning | undefined {
  if (raw === undefined) return undefined;
  const warning = object(raw, "onchange warning");
  for (const key of Object.keys(warning)) if (!["title", "message", "type", "className", "sticky"].includes(key)) throw new ClientError("server", `Unknown onchange warning option: ${key}.`);
  const className = Object.hasOwn(warning, "className") ? notificationClasses(warning["className"], "onchange warning") : undefined;
  if (Object.hasOwn(warning, "sticky") && typeof warning["sticky"] !== "boolean") throw new ClientError("server", "Onchange warning sticky must be boolean.");
  if (typeof warning["message"] !== "string" || warning["title"] !== undefined && typeof warning["title"] !== "string" || warning["type"] !== undefined && typeof warning["type"] !== "string") throw new ClientError("server", "Invalid onchange warning.");
  const title = warning["title"] === undefined ? "Warning" : warning["title"];
  const type = warning["type"] === undefined ? "dialog" : warning["type"];
  // MessageServices forwards the body unchanged to DialogService, whose body cap is 8192 bytes.
  if (new TextEncoder().encode(warning["message"]).length > 8192) throw new ClientError("server", "Onchange warning message must be text of at most 8192 bytes.");
  if (new TextEncoder().encode(title).length > 4096 || type.length > 256) throw new ClientError("server", "Onchange warning exceeds its text limit.");
  return { title, message: warning["message"], type, ...(className === undefined ? {} : { className }), ...(Object.hasOwn(warning, "sticky") ? { sticky: warning["sticky"] as boolean } : {}) };
}
/** Apply an onchange `value` map onto a line or record value dictionary. */
export function applyOnchangeUpdate(fields: readonly Field[], current: Record<string, unknown>, update: Record<string, unknown>, firstCall: boolean): { values: Record<string, unknown>; keys: string[] } {
  let values = { ...current };
  const keys: string[] = [];
  for (const [key, value] of Object.entries(update)) {
    const field = fields.find(candidate => candidate.name === key);
    if (!field) throw new ClientError("server", "Onchange returned an unrequested field.");
    const previous = firstCall ? undefined : values[key];
    const resolved = field.kind === "many2many" ? relationDiff(previous, value) : field.kind === "one2many" ? lineDiff(previous, value, field.subview) : value;
    values = { ...values, [key]: resolved };
    keys.push(key);
  }
  if (firstCall) {
    for (const field of fields) {
      if ((field.kind === "one2many" || field.kind === "many2many") && Object.hasOwn(values, field.name) && !Object.hasOwn(update, field.name)) values = { ...values, [field.name]: [] };
    }
  }
  return { values, keys };
}
// Onchange returns x2many command diffs; web_read returns projected records. Never send
// display labels back as writes, or treat a command tuple as a persisted identifier.
function relationDiff(previous: unknown, update: unknown, defaults = false): unknown[] {
  let values = previous === undefined || previous === false ? [] : [...array(previous, "previous relations")];
  const idOf = (value: unknown): number => typeof value === "number" ? integer(value, "relation id") : integer(object(value)["id"], "relation id");
  for (const raw of array(update, "relation commands")) {
    const command = array(raw, "relation command"), code = command[0];
    if (command.length !== 3) throw new ClientError("server", "Invalid relation command.");
    if (code === 5) { values = []; continue; }
    if (code === 6) { values = array(command[2], "relation IDs").map(id => integer(id, "relation id")); continue; }
    if (code === 0) throw new ClientError("unsupported", "Inline creation of related records requires the relational subform slice.");
    const id = integer(command[1], "relation id");
    if (code === 2 || code === 3) values = values.filter(value => idOf(value) !== id);
    else if (code === 4) { if (!values.some(value => idOf(value) === id)) values.push(defaults && command[2] === 0 ? id : { ...object(command[2], "linked record"), id }); }
    else if (code === 1) {
      const index = values.findIndex(value => idOf(value) === id);
      if (index < 0) throw new ClientError("server", "Onchange updated an unknown related record.");
      const old = values[index]; values[index] = { ...(typeof old === "number" ? { id: old } : object(old)), ...object(command[2], "relation update"), id };
    } else throw new ClientError("unsupported", "Unsupported relation command.");
  }
  return values;
}
export interface OnchangeWarning { readonly title: string; readonly message: string; readonly type: string; readonly className?: string; readonly sticky?: boolean }
/** A single form owner flushes local drafts before any save path and resets them on authoritative changes. */
export interface RecordEditorOwner {
  admit(values: Record<string, unknown>): void;
  /** Reconcile admitted authoritative onchange values without dropping staged field commits. */
  onchangeAccepted(values: Record<string, unknown>): void;
  beforeSave(): void | Promise<void>;
  setSaving(value: boolean): void;
  reset(): void;
}
export class RecordState {
  /** Changes when an explicit discard invalidates editor-local drafts. */
  draftVersion = 0;
  private editorOwner: RecordEditorOwner | undefined;
  private resetIdentity = {};
  /** Attach the mounted form; the returned disposer cannot detach a replacement owner. */
  bindEditorOwner(owner: RecordEditorOwner): () => void {
    if (this.editorOwner) throw new ClientError("validation", "This record already has an editor owner.");
    this.editorOwner = owner;
    return () => { if (this.editorOwner === owner) { this.editorOwner = undefined; this.resetIdentity = {}; } };
  }
  values: Record<string, unknown> = {};
  private initial: Record<string, unknown> = {};
  private changes = new Set<string>();
  private policyFields: readonly Field[] | undefined;
  private policyFailure: Error | undefined;
  private unknownWrite = false;
  private pending = false;
  /** The onchange calls without an answer yet, oldest first: each starts once the one before it is done. */
  private readonly onchanges = new Set<Promise<unknown>>();
  /** What was edited since the last onchange call was sent. */
  private edited = new Set<string>();
  id: number | undefined;
  warning = "";
  warningDetails: OnchangeWarning | undefined;
  private revision?: string;
  constructor(private readonly rpc: RpcClient, readonly model: string, readonly fields: readonly Field[], private readonly context: Record<string, unknown>, private readonly guarded = false) {}
  private acceptRecord(row: Record<string, unknown>): Record<string, unknown> {
    if (!this.guarded) return row;
    const { __revision, ...values } = row;
    if (typeof __revision !== "string" || !__revision) throw new ClientError("unsupported", "Reload the dashboard with a server that supports document revisions.");
    this.revision = __revision;
    return values;
  }
  /** Publish effective occurrence policy atomically before a save; expression failure remains blocking. */
  updatePolicy(fields: readonly Field[], failure?: Error): void {
    if (fields.some(field => !this.fields.some(item => item.name === field.name))) throw new ClientError("server", "Effective policy names an unrequested field.");
    this.policyFields = fields; this.policyFailure = failure;
  }
  private get effectiveFields(): readonly Field[] { return this.policyFields ?? this.fields; }
  /** Effective presentation/save policy from the last successful form evaluation. */
  get currentFields(): readonly Field[] { return this.effectiveFields; }
  get dirty(): boolean { return this.changes.size !== 0; }
  /** Whether `name` differs from the loaded or last saved value. */
  isChanged(name: string): boolean { return this.changes.has(name); }
  get busy(): boolean { return this.pending; }
  /** A sent save requires authoritative readback before another write. */
  get writeUncertain(): boolean { return this.unknownWrite; }
  private args(extra: Record<string, unknown>): Record<string, unknown> { return { ...extra, context: this.context }; }
  /** Arguments of a call whose answer is the record as the form shows it: binary fields answer their size (`bin_size`). */
  private readArgs(extra: Record<string, unknown>): Record<string, unknown> { return { ...extra, context: { ...this.context, ...BIN_SIZE_CONTEXT } }; }
  async load(id?: number): Promise<void> {
    if (this.pending) throw new ClientError("validation", "Wait for the current operation to complete.");
    const previous = {
      id: this.id,
      revision: this.revision,
      values: this.values,
      initial: this.initial,
      changes: this.changes,
      unknownWrite: this.unknownWrite,
      warning: this.warning,
      warningDetails: this.warningDetails,
    };
    this.pending = true;
    try {
      if (this.unknownWrite && this.id !== undefined && id !== this.id) {
        throw new ClientError("ambiguous", "Reload the same record to verify the previous change before navigating away.");
      }
      // A default_get response has no identity and cannot establish whether an uncertain
      // create committed. Preserve the draft and keep the write guard even when it succeeds.
      if (this.unknownWrite && this.id === undefined && id === undefined) {
        object(await this.rpc.call(this.model, "default_get", this.args({ fields: this.fields.map(field => field.name) })), "defaults");
        throw new ClientError("ambiguous", "Defaults cannot verify whether this record was created. Find it before continuing.");
      }
      if (id === undefined) {
        this.id = undefined;
        this.values = object(await this.rpc.call(this.model, "default_get", this.args({ fields: this.fields.map(field => field.name) })), "defaults");
        // default_get uses ORM commands, whereas widgets and vals() use IDs/projected
        // records. Normalize once at this boundary, before initial onchange serializes them.
        for (const field of this.fields) {
          if (field.kind === "one2many" && Object.hasOwn(this.values, field.name)) {
            const value = this.values[field.name];
            const items = value === false ? [] : array(value, "line defaults");
            const normalized = items.some(Array.isArray) ? lineDiff(undefined, items, field.subview) : items.map(id => ({ id: integer(id, "default line id") }));
            this.values = { ...this.values, [field.name]: normalized };
            continue;
          }
          if (field.kind !== "many2many" || !Object.hasOwn(this.values, field.name)) continue;
          const value = this.values[field.name];
          const items = value === false ? [] : array(value, "relation defaults");
          const normalized = items.some(Array.isArray)
            ? relationDiff(undefined, items, true)
            : items.map(id => integer(id, "default relation id"));
          this.values = { ...this.values, [field.name]: normalized };
        }
        await this.applyOnchange("");
      } else {
        forgetBinaryContent(this.rpc);
        const records = array(await this.rpc.call(this.model, "web_read", this.readArgs({ ids: [id], specification: specification(this.fields), ...(this.guarded ? { with_revision: true } : {}) })), "records");
        // again on arrival: a widget still on screen may have read the old file while this read travelled
        forgetBinaryContent(this.rpc);
        // No row: the record was deleted, or the user may no longer read it (a refusal, so its breadcrumb drops out).
        if (records.length === 0) throw new ClientError("validation", "This record no longer exists, or you may no longer open it.");
        if (records.length !== 1 || object(records[0])["id"] !== id) throw new ClientError("server", "The response did not match the requested record.");
        this.id = id;
        this.values = this.acceptRecord(object(records[0]));
      }
      this.editorOwner?.admit(this.values);
      this.resetIdentity = {};
      this.initial = structuredClone(this.values);
      this.changes.clear();
      this.unknownWrite = false;
      this.draftVersion += 1;
      this.editorOwner?.reset();
    } catch (error) {
      this.id = previous.id;
      this.revision = previous.revision;
      this.values = previous.values;
      this.initial = previous.initial;
      this.changes = previous.changes;
      this.unknownWrite = previous.unknownWrite;
      this.warning = previous.warning;
      this.warningDetails = previous.warningDetails;
      throw error;
    } finally { this.pending = false; }
  }
  /** Stage all related endpoint changes after validating the complete set; never publish half a range. */
  changeMany(changes: Readonly<Record<string, unknown>>): void {
    const entries = Object.entries(changes);
    if (!entries.length || entries.length > this.fields.length) throw new ClientError("validation", "Invalid field change set.");
    // The answer of a travelling onchange joins an edit made meanwhile (`applyOnchange`); a load or a save replaces every value.
    if (this.pending && !this.onchanges.size) throw new ClientError("validation", "Wait for the current operation to complete.");
    for (const [name] of entries) {
      const field = this.effectiveFields.find(candidate => candidate.name === name);
      if (!field || field.readonly || name === "id") throw new ClientError("validation", "This field cannot be edited.");
    }
    const values = { ...this.values }, changed = new Set(this.changes);
    for (const [name, value] of entries) {
      values[name] = value; this.edited.add(name);
      if (JSON.stringify(value) === JSON.stringify(this.initial[name])) changed.delete(name); else changed.add(name);
    }
    this.values = values; this.changes = changed;
  }
  change(name: string, value: unknown): void { this.changeMany({ [name]: value }); }
  discard(): void { this.draftVersion += 1; this.resetIdentity = {}; this.values = structuredClone(this.initial); this.changes.clear(); this.warning = ""; this.warningDetails = undefined; this.editorOwner?.reset(); }
  private vals(all: boolean, withReadonly = false, refs = false): Record<string, unknown> {
    // A binary value read with `bin_size` is a size, not content: the record still holds what the server holds, so it is
    // never sent back (the server keeps the stored value of a field a snapshot or a write does not name).
    return Object.fromEntries(this.effectiveFields.filter(field => field.name !== "id" && (withReadonly || !field.readonly || field.forceSave) && (all || this.changes.has(field.name)) && Object.hasOwn(this.values, field.name) && !(field.kind === "binary" && isBinarySize(this.values[field.name]))).map(field => [field.name, writableValue(field, this.values[field.name], this.initial[field.name], refs)]));
  }
  private async applyOnchange(name: string | readonly string[], identity = this.resetIdentity): Promise<OnchangeWarning | undefined> {
    const current = (): void => { if (identity !== this.resetIdentity) throw new ClientError("validation", "Onchange was superseded by a record reset."); };
    current();
    const sent = this.values, firstCall = name.length === 0, edited = this.edited = new Set<string>();
    const response = await this.rpc.call(this.model, "onchange", this.args({ ids: this.id === undefined ? [] : [this.id], values: this.vals(true, true, true), field_names: typeof name === "string" ? name ? [name] : [] : [...name], fields_spec: specification(this.fields) }));
    current();
    const result = object(response, "onchange response");
    const applied = applyOnchangeUpdate(this.fields, sent, object(result["value"], "onchange values"), firstCall);
    const values = { ...applied.values }, computed = new Set(firstCall ? [] : applied.keys);
    // An entry edited since the call was sent is newer than its answer: the edit stays, and its own onchange follows.
    for (const { name: key, kind } of this.fields) {
      if (!edited.has(key)) continue;
      const held = this.values[key];
      if (kind === "one2many" && computed.has(key)) values[key] = mergeLines(sent[key], held, applied.values[key]);
      else { values[key] = held; computed.delete(key); }
    }
    // Draft admission precedes mutation so a malformed source cannot destroy an accepted draft.
    this.editorOwner?.admit(values);
    this.values = values;
    for (const key of computed) this.changes.add(key);
    // What the server has computed with, which an edit made meanwhile is not.
    this.editorOwner?.onchangeAccepted(applied.values);
    if (result["warning"] !== undefined) {
      // Ordinary onchange retains its updated values when warning presentation is refused.
      // Clear older feedback and report the boundary instead of publishing stale or truncated text.
      this.warning = ""; this.warningDetails = undefined;
      const details = parseOnchangeWarning(result["warning"]);
      if (details) { this.warning = details.message; this.warningDetails = details; }
    } else { this.warning = ""; this.warningDetails = undefined; }
    return this.warningDetails;
  }
  /** Computes what follows from the edit of `name` and answers the server's warning. Several edits are computed one after
   *  the other, each with the values the one before it left; a refused one does not stop the next. */
  async onchange(name: string | readonly string[]): Promise<OnchangeWarning | undefined> {
    const prior = [...this.onchanges].at(-1), identity = this.resetIdentity;
    if (this.pending && !prior) throw new ClientError("validation", "Wait for the current operation to complete.");
    // Typed secrets of the managed password forms travel only in their operation (item 7). Those
    // transient models declare no onchange, so an edit stays in the browser.
    if (passwordModels.has(this.model)) return undefined;
    this.pending = true;
    const job = prior ? prior.then(() => {}, () => {}).then(() => this.applyOnchange(name, identity)) : this.applyOnchange(name);
    this.onchanges.add(job);
    try { return await job; }
    finally { this.onchanges.delete(job); this.pending = this.onchanges.size !== 0; }
  }
  /** Waits for the edits that are on their way; the caller of `onchange` reports a refused one. */
  async settled(): Promise<void> { while (this.onchanges.size) await Promise.allSettled(this.onchanges); }
  async save(): Promise<void> {
    if (passwordModels.has(this.model)) throw new ClientError("validation", "A password form is submitted with its button; it is never saved.");
    if (this.policyFailure) throw this.policyFailure;
    if (this.unknownWrite) throw new ClientError("ambiguous", "Reload the record before another write; the previous change may already be saved.");
    if (this.pending && !this.onchanges.size) throw new ClientError("validation", "Wait for the current operation to complete.");
    const owner = this.editorOwner, identity = this.resetIdentity;
    const current = (): void => {
      if (this.editorOwner !== owner) throw new ClientError("validation", "The record editor owner changed before saving.");
      if (this.resetIdentity !== identity) throw new ClientError("validation", "Save was superseded by a record reset.");
    };
    while (this.onchanges.size) { await Promise.all(this.onchanges); current(); }
    if (owner) {
      const admission = owner.beforeSave();
      if (admission !== undefined) await admission;
      current();
    }
    while (this.onchanges.size) { await Promise.all(this.onchanges); current(); }
    // A second save may have entered while an asynchronous draft commit was pending.
    if (this.pending) throw new ClientError("validation", "Wait for the current operation to complete.");
    if (this.unknownWrite) throw new ClientError("ambiguous", "Reload the record before another write; the previous change may already be saved.");
    for (const field of this.effectiveFields) {
      const value = this.values[field.name];
      if (field.required && !field.readonly && !field.invisible && (value === undefined || value === null || value === "" || field.kind !== "boolean" && value === false
        || (field.kind === "one2many" || field.kind === "many2many") && Array.isArray(value) && value.length === 0)) throw new ClientError("validation", `${field.label} is required.`);
    }
    this.pending = true;
    let received = false;
    try {
      owner?.setSaving(true);
      forgetBinaryContent(this.rpc);
      const response = await this.rpc.call(this.model, "web_save", this.readArgs({ ids: this.id === undefined ? [] : [this.id], vals: this.vals(this.id === undefined), specification: specification(this.fields),
        ...(this.guarded ? { with_revision: true, ...(this.id === undefined ? {} : { expected_revision: this.revision }) } : {}) }), { write: true });
      received = true;
      forgetBinaryContent(this.rpc);
      const rows = array(response, "saved records");
      if (rows.length !== 1) { this.unknownWrite = true; throw new ClientError("ambiguous", "Unexpected save response. Check whether the record was saved before continuing."); }
      const saved = this.acceptRecord(object(rows[0])), id = integer(saved["id"], "saved record id");
      if (!id || this.id !== undefined && id !== this.id) { this.unknownWrite = true; throw new ClientError("ambiguous", "Save response did not match the record. Reload before continuing."); }
      this.editorOwner?.admit(saved);
      this.id = id; this.values = saved; this.initial = structuredClone(saved); this.changes.clear(); this.editorOwner?.reset();
    } catch (error) {
      if (received || error instanceof ClientError && (error.kind === "ambiguous" || error.status >= 500)) this.unknownWrite = true;
      if (received && !(error instanceof ClientError && error.kind === "ambiguous")) throw new ClientError("ambiguous", "The save response was invalid. Reload the record before another write.");
      throw error;
    } finally { this.pending = false; owner?.setSaving(false); }
  }
}
