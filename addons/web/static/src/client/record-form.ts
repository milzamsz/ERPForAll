/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import type { MessageServices } from "./messages.js";
import type { EditorLocale } from "./datetime-values.js";
import { CurrencyDisplayCache } from "./field-currency.js";
import { effectiveNodes, occurrenceFields } from "./field-modifiers.js";
import { combineFields } from "./metadata.js";
import { disposeViewButton } from "./view-button.js";
import { renderRibbon, notificationPermissionWidget } from "./message-widgets.js";
import { el } from "./dom.js";
import { controlDraft, fieldTooltip } from "./field-shell.js";
import { keepFocus } from "./form-changes.js";
import { relationCount } from "./relation-count.js";
import { renderFormLayout } from "./form-layout.js";
import { Chatter } from "./chatter.js";
import { openDocumentViewer, type ViewerFile } from "./document-viewer.js";
import type { MessagingStore } from "@erpforall/mail-store";
import type { ButtonNode, CancelNode, Node, View } from "./metadata.js";
import { resolveFieldWidget, type RecordEvent, type ShellNavigation, type ViewLoader, type WidgetHandle } from "./registry.js";
import type { RecordState } from "./record.js";
import { ClientError, type RpcClient } from "./transport.js";

let nextRecordForm = 0;
let nextFieldInfo = 0;
let nextFieldNote = 0;

/** Node-keyed state that survives re-rendering from per-render effective node copies.
 * Effective modifiers copy field and container nodes on every render; keys resolve back to the
 * declared view node so retained draft editors and selected notebook pages keep their identity. */
class SourceKeyed<V> extends Map<Node, V> {
  origin = new Map<Node, Node>();
  private source(key: Node): Node { return this.origin.get(key) ?? key; }
  override get(key: Node): V | undefined { return super.get(this.source(key)); }
  override set(key: Node, value: V): this { return super.set(this.source(key), value); }
  override has(key: Node): boolean { return super.has(this.source(key)); }
  override delete(key: Node): boolean { return super.delete(this.source(key)); }
}

export function formFocus(form: HTMLElement, element: Element | null = document.activeElement): string | undefined {
  if (!(element instanceof HTMLElement) || !form.contains(element)) return undefined;
  return element.dataset["focusReturn"] ?? element.dataset["focusKey"] ??
    (element instanceof HTMLInputElement || element instanceof HTMLTextAreaElement || element instanceof HTMLSelectElement ? element.name || undefined : undefined);
}
/** Shared record widgets and admitted layout; the owner supplies operation and lifetime policy. */
export class RecordForm {
  private readonly currencies = new CurrencyDisplayCache();
  private stops: (() => void)[] = [];
  /** A read-first form showing its saved record: fields render as read values until the owner switches to edit. */
  private readMode = false;
  private readonly recordListeners = new Set<(event: RecordEvent) => void>();
  private validators: { node: HTMLElement; name: string; validate(): "ok" | "missing" | "invalid" }[] = [];
  private represented: Record<string, unknown> = {};
  private draftVersion = -1;
  private widgetHandles: { name: string; handle: WidgetHandle }[] = [];
  private retained = new Map<Node, WidgetHandle>();
  /** The latest effective occurrence of each declared field node; retained draft callbacks read it, not their first render. */
  private effective = new Map<Node, Extract<Node, { kind: "field" }>>();
  private committed = new Map<string, unknown>();
  private pending = new Set<string>();
  private readonly lineChecks = new Map<string, () => boolean>();
  private committing: Promise<void> | undefined;
  private dead = false;
  private rendering = false;
  private disabled = false;
  private saving = false;
  private epoch = 0;
  private revision = {};
  private unbind: () => void;
  private readonly onAbort = (): void => this.dispose();
  private readonly pages = new SourceKeyed<number>();
  private layout: ReturnType<typeof renderFormLayout> | undefined;
  /** The chatter lives across re-renders of the form and is replaced only when the record id changes or the view drops it. */
  private chatterMount: { id: number | undefined; chatter: Chatter; slot: HTMLElement } | undefined;
  private chatterSeen = false;
  /** True while the chatter itself reloads the form, so the reset that follows does not fetch the chatter twice. */
  private chatterReloading = false;
  constructor(private readonly env: {
    signal?: AbortSignal;
    notify?(message: string): void;
    messages?: MessageServices;
    debug?: boolean;
    editorLocale?: EditorLocale;
    numericLocale?: import("./numeric-values.js").NumericLocale;
    canEdit?: boolean;
    /** The owner tells widgets about saves, discards and mode changes (`emitRecordEvent`); widgets get `onRecordEvent`. */
    recordEvents?: boolean;
    form: HTMLFormElement; state: RecordState; view: View; rpc: RpcClient; context: Record<string, unknown>;
    messagingStore?: MessagingStore;
    threadSocket?: { company: number; companies?: readonly number[]; csrf: string; retry: readonly [number, number] };
    /** Signed-in user id (chatter followers). */
    uid?: number;
    userName?: string;
    composeEmail?: () => void;
    run(job: () => Promise<void>): void; report(error: unknown): void;
    /** Handed to the field widgets (`hold` of the widget environment). */
    hold?(work: Promise<void>): void;
    openRecord(model: string, id: number): Promise<void>;
    /** The page's cached view loader, handed to the field widgets (a relation dialog, the lines of a one2many). */
    views?: ViewLoader;
    /** Shell navigation handed to the form's field widgets (`navigate`, `openAction`). */
    navigation?: ShellNavigation;
    change(name: string, value: unknown, focus: string | undefined): void;
    changeValues?(changes: Readonly<Record<string, unknown>>, focus: string | undefined): void;
    /** Stage immediately without RPC or replacing an editing surface. */
    stage?(name: string, value: unknown): void;
    /** Commit a staged field through the owner's existing onchange path. */
    commit?(name: string, focus: string | undefined): Promise<void>;
    button(node: ButtonNode, parent: HTMLElement): HTMLElement | void;
    headerHost?: HTMLElement; smartHost?: HTMLElement; headerActionsHost?: HTMLElement; titleHost?: HTMLElement; notebookTabsHost?: HTMLElement; asideHost?: HTMLElement; chatterHost?: HTMLElement;
    footerHost?: HTMLElement;
    /** Title block drawn as a profile header: the record's initial in a circle, an icon on each e-mail and phone row. */
    profileTitle?: boolean;
    footer?(node: ButtonNode | CancelNode, parent: HTMLElement): HTMLElement | void;
  }) {
    this.unbind = env.state.bindEditorOwner({
      admit: values => { for (const [node, handle] of this.retained) if (node.kind === "field") handle.draft?.admit(values[node.field.name]); },
      onchangeAccepted: values => {
        for (const [node] of this.retained) if (node.kind === "field") this.committed.set(node.field.name, values[node.field.name]);
      },
      beforeSave: () => {
        for (const [key, stillPresent] of this.lineChecks) {
          if (stillPresent()) throw new ClientError("validation", "Finish or correct the edited line before saving.");
          this.lineChecks.delete(key);
        }
        // Ordinary forms keep their existing validation/admission path.
        if (!this.retained.size && !this.pending.size && !this.committing) return undefined;
        return this.commit().then(() => { if (!this.valid()) throw new ClientError("validation", "Complete the required fields before saving."); });
      },
      setSaving: value => { this.saving = value; this.applyDisabled(); },
      reset: () => this.reset(),
    });
    env.signal?.addEventListener("abort", this.onAbort, { once: true });
    if (env.signal?.aborted) this.dispose();
    env.form.noValidate = true;
    if ((env.titleHost || env.asideHost) && !env.form.id) env.form.id = `record-form-${++nextRecordForm}`;
  }
  hosts(): HTMLElement[] { return [this.env.form, this.env.headerHost, this.env.smartHost, this.env.headerActionsHost, this.env.titleHost, this.env.notebookTabsHost, this.env.asideHost, this.env.footerHost].filter((host): host is HTMLElement => host !== undefined); }
  focus(): string | undefined { return this.hosts().map(host => formFocus(host)).find(key => key !== undefined); }
  /** Invalid text can live in a widget before its onchange ever updates the record. */
  hasLocalEdits(): boolean { return this.controls().some(control => control.closest(".field-dirty,.field-invalid") !== null); }
  controls(): (HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement | HTMLButtonElement)[] {
    // Draft engines own their internal input/history policy through setDisabled, not native snapshots.
    return this.hosts().flatMap(host => [...host.querySelectorAll<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement | HTMLButtonElement>("input,select,textarea,button")])
      .filter(control => ![...this.retained.values()].some(handle => handle.node.contains(control)));
  }
  private clearLayout(): void { this.layout?.dispose(); this.layout = undefined; this.stops.forEach(stop => stop()); this.stops = []; this.validators = []; this.widgetHandles = []; }
  dispose(): void {
    if (this.dead) return;
    this.dead = true; this.epoch++; this.unbind(); this.env.signal?.removeEventListener("abort", this.onAbort); this.clearLayout();
    this.releaseChatter();
    this.retained.forEach(handle => handle.dispose()); this.retained.clear(); this.effective.clear(); this.pending.clear();
    this.recordListeners.clear();
  }
  private releaseChatter(): void {
    this.chatterMount?.chatter.dispose(); this.chatterMount?.slot.remove(); this.chatterMount = undefined;
  }
  /** The record came from the server again (reload, save, discard): the kept chatter shows the server state again too. */
  private refreshChatter(): void {
    const mount = this.chatterMount;
    if (!mount || this.chatterReloading || mount.id !== this.env.state.id) return;
    mount.chatter.refresh().catch(error => { if (!this.dead) this.env.report(error); });
  }
  /** Whether the form shows its saved record read-first; the owner renders again after a change. */
  get mode(): "read" | "edit" { return this.readMode ? "read" : "edit"; }
  /** Switch between read and edit mode. Retained editors start again so they take the new policy. */
  setReadMode(value: boolean): void {
    if (this.dead) throw new ClientError("validation", "The record form is disposed.");
    if (value === this.readMode) return;
    if (value && (this.env.state.dirty || this.env.state.id === undefined)) throw new ClientError("validation", "Save or discard the changes before reading the record.");
    this.readMode = value;
    this.env.form.classList.toggle("record-form-read", value);
    this.reset();
  }
  /** Tell the widgets' listeners what happened to the record. A throwing listener is reported; the others still run. */
  emitRecordEvent(event: RecordEvent): void {
    if (this.dead) return;
    if (!this.env.recordEvents) throw new ClientError("unsupported", "This record form does not publish record events.");
    for (const listener of [...this.recordListeners]) {
      try { listener(event); } catch (error) { this.env.report(error); }
    }
  }
  /** Subscribe for the widget whose subscriptions `owned` collects; they end when that widget is disposed. */
  private recordEventsFor(owner: { stops: (() => void)[]; closed: boolean }): { mode: "read" | "edit"; onRecordEvent?(listener: (event: RecordEvent) => void): () => void } {
    if (!this.env.recordEvents) return { mode: this.mode };
    return { mode: this.mode, onRecordEvent: listener => {
      if (typeof listener !== "function") throw new ClientError("validation", "A record event listener must be a function.");
      if (owner.closed || this.dead) throw new ClientError("validation", "A disposed widget cannot listen to record events.");
      const entry = (event: RecordEvent): void => listener(event);
      this.recordListeners.add(entry);
      const stop = (): void => { this.recordListeners.delete(entry); };
      owner.stops.push(stop);
      return stop;
    } };
  }
  /** Authoritative load/save/discard starts a fresh editor baseline, even for identical source. */
  reset(): void {
    if (this.dead) return;
    this.revision = {};
    this.lineChecks.clear();
    this.refreshChatter();
    if (!this.retained.size) { this.epoch++; this.pending.clear(); this.committed.clear(); return; }
    this.rendering = true; this.epoch++;
    try { this.retained.forEach(handle => handle.dispose()); this.retained.clear(); this.effective.clear(); this.pending.clear(); this.committed.clear(); }
    finally { this.rendering = false; }
    this.render();
  }
  /** Owner operation policy for retained engines; ordinary controls keep their existing owner policy. */
  setDisabled(value: boolean): void {
    if (value && !this.disabled && !this.dead) for (const handle of this.retained.values()) handle.draft?.flush();
    this.disabled = value; this.applyDisabled();
  }
  private applyDisabled(): void {
    if (this.dead) return;
    const disabled = this.disabled || this.saving || this.env.state.writeUncertain;
    for (const handle of this.retained.values()) handle.draft?.setDisabled(disabled);
  }
  /** Preserve the synchronous ordinary-field path when there are no draft commits. */
  needsCommit(): boolean {
    if (this.committing) return true;
    for (const handle of this.retained.values()) handle.draft?.flush();
    return this.pending.size !== 0;
  }
  /** Flush synchronous editor batches and serialize pending onchange before every Save path. The editors stay open meanwhile:
   *  text staged while a commit runs goes with the next one. */
  commit(): Promise<void> {
    if (this.dead) return Promise.reject(new ClientError("validation", "The record form is disposed."));
    if (this.committing) return this.committing.catch(() => {}).then(() => this.commit());
    for (const handle of this.retained.values()) handle.draft?.flush();
    if (!this.pending.size) return Promise.resolve();
    const epoch = this.epoch;
    // Start in a microtask so the shared promise exists before owner callbacks can reenter.
    const operation = Promise.resolve().then(async () => {
      for (const name of [...this.pending]) {
        if (this.dead || epoch !== this.epoch) throw new ClientError("validation", "The record form commit was superseded.");
        if (!this.env.commit) throw new ClientError("validation", "Draft fields require an owner commit callback.");
        const before = this.committed.get(name);
        this.pending.delete(name); this.committed.set(name, this.env.state.values[name]);
        try { await this.env.commit(name, this.focus()); }
        catch (error) { if (epoch === this.epoch) { this.pending.add(name); this.committed.set(name, before); } throw error; }
        if (this.dead || epoch !== this.epoch) throw new ClientError("validation", "The record form commit was superseded.");
      }
    });
    this.committing = operation.finally(() => { this.committing = undefined; });
    return this.committing;
  }
  /** Hands an edit to the owner. The widget shows it already, so text typed from here on is a draft on top of it. */
  private edit(changes: Readonly<Record<string, unknown>>, send: () => void): void {
    // A control taken off the page while it has the focus still sends its text; `render` keeps that as a draft.
    if (this.dead || this.rendering) return;
    send();
    for (const [name, value] of Object.entries(changes)) if (Object.is(this.env.state.values[name], value)) this.represented[name] = value;
  }
  render(focus = this.focus()): void {
    if (this.dead) throw new ClientError("validation", "The record form is disposed.");
    const { form, state, view } = this.env;
    const canEdit = this.env.canEdit ?? view.canEdit !== false;
    const isReadOnly = (!canEdit || this.readMode) && state.id !== undefined;
    if (this.draftVersion !== state.draftVersion) this.currencies.clear();
    // Capture editor-local text drafts of ordinary controls before the layout is cleared.
    const drafts = new Map<string, { value: string; message: string }>();
    // A widget with its own draft policy decides whether there is anything to restore.
    // Replaying a generic input event on a closed relation would start a fresh lookup.
    const managed = new Set(this.widgetHandles.filter(({ handle }) => handle.captureDraft && handle.restoreDraft).map(({ name }) => name));
    if (!isReadOnly) {
      for (const control of this.controls()) {
        if ((control instanceof HTMLInputElement || control instanceof HTMLTextAreaElement) && control.name && !managed.has(control.name) &&
          (control.closest(".field-dirty,.field-invalid") || !control.validity.valid) && this.draftVersion === state.draftVersion && Object.is(this.represented[control.name], state.values[control.name])) drafts.set(control.name, controlDraft(control));
      }
      if (this.draftVersion === state.draftVersion) for (const { name, handle } of this.widgetHandles) {
        if (!Object.is(this.represented[name], state.values[name])) continue;
        const draft = handle.captureDraft?.();
        if (draft) drafts.set(name, draft);
      }
    }
    const restoreFocus = focus === this.focus() ? keepFocus(() => this.hosts()) : () => false;
    let nodes: Node[];
    try {
      nodes = effectiveNodes(view.nodes, state.fields, state.values);
      if (isReadOnly) {
        const markReadonly = (nodeList: readonly Node[]): Node[] => nodeList.map(node =>
          node.kind === "field" ? { ...node, field: { ...node.field, readonly: true } }
            : "children" in node ? { ...node, children: markReadonly(node.children) }
            : node
        );
        nodes = markReadonly(nodes);
      }
      const occurrences = occurrenceFields(nodes);
      const present = new Set(occurrences.map(field => field.name));
      const fallbackFields = isReadOnly ? view.fields.map(f => ({ ...f, readonly: true })) : view.fields;
      state.updatePolicy(combineFields([...occurrences, ...fallbackFields.filter(field => !present.has(field.name))]));
    } catch (error) { state.updatePolicy(isReadOnly ? view.fields.map(f => ({ ...f, readonly: true })) : view.fields, error instanceof Error ? error : new Error(String(error))); throw error; }
    const origin = new Map<Node, Node>();
    const pair = (effective: readonly Node[], source: readonly Node[]): void => effective.forEach((node, index) => {
      const declared = source[index];
      if (declared === undefined) throw new ClientError("validation", "Effective form nodes changed shape.");
      origin.set(node, declared);
      if ("children" in node && "children" in declared) pair(node.children, declared.children);
    });
    pair(nodes, view.nodes);
    this.pages.origin = origin;
    this.rendering = true;
    const seen = new Set<Node>();
    this.clearLayout();
    try {
    form.replaceChildren();
    this.env.footerHost?.replaceChildren();
    this.env.headerHost?.replaceChildren();
    this.env.smartHost?.replaceChildren();
    this.env.headerActionsHost?.replaceChildren();
    this.env.titleHost?.replaceChildren();
    this.env.notebookTabsHost?.replaceChildren();
    this.env.asideHost?.replaceChildren();
    // Everything but the retained chatter slot is rebuilt; detaching the slot would drop focus inside it.
    const keptSlot = this.chatterMount && this.chatterMount.id === state.id ? this.chatterMount.slot : undefined;
    for (const child of [...(this.env.chatterHost?.children ?? [])]) if (child !== keptSlot) child.remove();
    this.chatterSeen = false;
    const declaredTitle = (nodes: readonly Node[]): boolean => nodes.some(node => node.kind === "title" || (node.kind === "root" || node.kind === "sheet") && declaredTitle(node.children));
    // Legacy fallback remains only for views that have not declared a standard XML title region.
    // Wizard dialogs and transient note/reason/memo forms never promote an arbitrary char field into a label-less heading.
    const nonTitleChar = new Set(["note", "reason", "communication", "memo", "payment_ref", "ref", "description"]);
    const title = declaredTitle(view.nodes)
      ? undefined
      : view.fields.find(f => f.name === "name" && f.kind === "char")
        ?? (this.env.footerHost ? undefined : view.fields.find(f => f.kind === "char" && !nonTitleChar.has(f.name)));
    let titleRendered = false;
    let pendingTips: { anchor: HTMLElement; text: string }[] = [];
    this.layout = renderFormLayout(form, nodes, (node, parent) => {
      if (node.widget === "relation_count") {
        const handle = relationCount({ model: state.model, field: node.field.name, label: node.label,
          id: () => state.id, context: this.env.context, rpc: this.env.rpc,
          signal: this.env.signal, report: this.env.report });
        parent.append(handle.node); this.stops.push(handle.dispose);
        if (state.id === undefined) { const action = parent.closest("button"); if (action) action.disabled = true; }
        return;
      }
      if (node.widget === "statinfo") {
        const value = state.values[node.field.name];
        if (value !== undefined && value !== null && value !== false && (typeof value !== "number" || !Number.isFinite(value))) throw new Error(`Invalid statistic value for ${node.field.name}.`);
        const box = el("span", undefined, "form-stat-field");
        box.append(el("span", typeof value === "number" ? String(value) : "—", "form-stat-value"), document.createTextNode(" "), el("span", node.label, "form-stat-label"));
        parent.append(box); return;
      }
      const source = origin.get(node) ?? node;
      this.effective.set(source, node);
      const widget = resolveFieldWidget(node.widget, "form");
      let handle = this.retained.get(source);
      const subscriptions = { stops: [] as (() => void)[], closed: false };
      if (handle) handle.draft!.update(state.values[node.field.name], { ...node.field, widget: node.widget, label: node.label }, state.values);
      else handle = widget.render({
        ...this.recordEventsFor(subscriptions),
        columnScope: this.env.uid === undefined ? undefined : JSON.stringify([this.env.uid, "form", state.model, this.env.view.id]),
        field: { ...node.field, widget: node.widget, label: node.label }, get value() { return state.values[node.field.name]; }, get values() { return state.values; }, revision: this.revision, model: state.model, changed: state.isChanged(node.field.name), fields: state.currentFields, changeValues: this.env.changeValues ? changes => this.edit(changes, () => this.env.changeValues!(changes, this.focus())) : undefined, numericLocale: this.env.numericLocale, currencies: this.currencies, viewContext: "form",
        rpc: this.env.rpc, context: this.env.context, ...(this.env.messages ? { messages: this.env.messages } : {}), editorLocale: this.env.editorLocale, signal: this.env.signal, run: this.env.run, settled: () => state.settled(), report: this.env.report,
        hold: (work, cell, stillPresent) => {
          const key = `${node.field.name}:${cell}`;
          const check = () => stillPresent(state.values[node.field.name]);
          this.lineChecks.set(key, check);
          // A failed cell stays unsavable until corrected, removed or discarded. An older
          // response must never clear a newer check for the same cell.
          void work.then(() => {
            if (this.lineChecks.get(key) === check) this.lineChecks.delete(key);
          }, () => { /* The widget reports the failure and keeps the draft. */ });
          this.env.hold?.(work);
        },
        openRecord: this.env.openRecord, ...(this.env.views ? { views: this.env.views } : {}),
        ...(this.env.navigation ? { navigate: this.env.navigation.navigate, openAction: this.env.navigation.openAction } : {}),
        draft: {
          stage: value => {
            const current = this.effective.get(source) ?? node;
            if (this.dead || this.rendering || this.disabled || this.saving || current.field.readonly) throw new ClientError("validation", "This field cannot be edited.");
            if (!this.env.stage) throw new ClientError("validation", "Draft fields require an owner stage callback.");
            this.env.stage(node.field.name, value);
            const previous = this.committed.get(node.field.name);
            const empty = (item: unknown): unknown => item === null || item === undefined || item === "" ? false : item;
            if (Object.is(empty(previous), empty(value))) this.pending.delete(node.field.name); else this.pending.add(node.field.name);
            // Other occurrences echo the same field without resetting identical history.
            for (const [other, retained] of this.retained) {
              if (other === source || other.kind !== "field" || other.field.name !== node.field.name) continue;
              const occurrence = this.effective.get(other) ?? other;
              retained.draft?.update(value, { ...occurrence.field, widget: occurrence.widget, label: occurrence.label }, state.values);
            }
          },
          commit: () => {
            if (this.dead || this.rendering) return;
            const epoch = this.epoch;
            queueMicrotask(() => {
              if (this.dead || this.rendering || epoch !== this.epoch) return;
              void this.commit().catch(error => {
                // Discard/reload/disposal intentionally cancels this background read owner.
                // Foreground Save still receives the rejected commit; current-owner failures report.
                if (!this.dead && epoch === this.epoch) this.env.report(error);
              });
            });
          },
        },
        change: value => this.edit({ [node.field.name]: value }, () => this.env.change(node.field.name, value, this.focus()))
      });
      // A widget's record event subscriptions end with it.
      if (this.env.recordEvents && !this.retained.has(source)) {
        const dispose = handle.dispose;
        handle.dispose = () => { subscriptions.closed = true; for (const stop of subscriptions.stops.splice(0)) stop(); dispose(); };
      }
      // Register disposal before anything below can throw (tooltip bounds, emptiness hooks).
      if (!handle.draft) this.stops.push(handle.dispose);
      if (handle.draft) {
        seen.add(source); this.retained.set(source, handle);
        if (!this.committed.has(node.field.name)) this.committed.set(node.field.name, state.values[node.field.name]);
      } else {
        this.widgetHandles.push({ name: node.field.name, handle });
        if (managed.has(node.field.name) && drafts.has(node.field.name)) handle.restoreDraft?.(drafts.get(node.field.name)!);
      }
      if (this.env.asideHost?.contains(parent) || this.env.titleHost?.contains(parent)) {
        if (handle.node.matches("input,select,textarea,button")) handle.node.setAttribute("form", form.id);
        for (const control of handle.node.querySelectorAll("input,select,textarea,button")) control.setAttribute("form", form.id);
      }
      if (!titleRendered && node.widget !== "statusbar" && !parent.closest(".form-aside,.form-title-block") && node.field.name === title?.name) {
        titleRendered = true;
        const box = el("div", undefined, "form-title-field"); box.append(handle.node);
        // Only lift a title from the always-visible sheet; a notebook title must retain its page semantics.
        const titleHost = !parent.closest(".form-tab-panel,.form-header") ? this.env.titleHost : undefined;
        if (titleHost) for (const control of box.querySelectorAll("input,select,textarea,button")) control.setAttribute("form", form.id);
        (titleHost ?? parent).append(box);
      } else parent.append(handle.node);
      const value = state.values[node.field.name];
      const empty = widget.isEmpty ? widget.isEmpty(value) : node.field.kind === "boolean" ? false : value === undefined || value === null || value === false || value === "" || Array.isArray(value) && value.length === 0;
      if (typeof empty !== "boolean") throw new ClientError("validation", "Field emptiness hook must return a boolean.");
      handle.node.classList.toggle("field-empty", empty);
      this.validators.push({ node: handle.node, name: node.field.name, validate: () => {
        const current = state.values[node.field.name];
        const currentEmpty = widget.isEmpty ? widget.isEmpty(current) : node.field.kind === "boolean" ? false : current === undefined || current === null || current === false || current === "" || Array.isArray(current) && current.length === 0;
        if (typeof currentEmpty !== "boolean") throw new ClientError("validation", "Field emptiness hook must return a boolean.");
        const result = widget.isValid ? widget.isValid(current) : true;
        if (typeof result !== "boolean") throw new ClientError("validation", "Field validity hook must return a boolean.");
        // Only widgets that declare emptiness are judged from the record here; native controls are judged by the browser above.
        if (widget.isEmpty && node.field.required && !node.field.readonly && !node.field.invisible && currentEmpty) return "missing";
        return result ? "ok" : "invalid";
      } });
      const debug = this.env.debug ?? (this.env.context["debug"] === true);
      const tooltip = fieldTooltip(node.field, node.widget, debug);
      if (tooltip && this.env.messages) {
        if (new TextEncoder().encode(tooltip).length > 16384) throw new ClientError("validation", "Field tooltip metadata exceeds 16384 bytes.");
        // The handle host survives asynchronous child replacement (e.g. currency metadata).
        const anchor = handle.node;
        pendingTips.push({ anchor, text: tooltip });
        if (debug) {
          anchor.querySelector("label")?.removeAttribute("title");
          const detail = el("span", tooltip, "visually-hidden"); detail.id = `field-info-${++nextFieldInfo}`; handle.node.after(detail);
          if (!anchor.matches("input,select,textarea,button,a[href],[role]")) { anchor.setAttribute("role", "group"); anchor.setAttribute("aria-label", node.field.label); }
          anchor.setAttribute("aria-describedby", [anchor.getAttribute("aria-describedby"), detail.id].filter(Boolean).join(" "));
        }
      }
    }, this.pages, (node,parent)=>{const control=this.env.button(node,parent);if(control)this.stops.push(()=>disposeViewButton(control));return control;}, this.env.footer ? (node, parent) => {const control=this.env.footer!(node, this.env.footerHost ?? parent);if(control)this.stops.push(()=>disposeViewButton(control));} : undefined, { ...(this.env.profileTitle ? { profile: { initial: (typeof state.values["name"] === "string" ? [...state.values["name"].trim()][0]?.toUpperCase() : undefined) ?? "U" } } : {}), headerHost: this.env.headerHost, smartHost: this.env.smartHost, headerActionsHost: this.env.headerActionsHost, notebookTabsHost: this.env.notebookTabsHost, asideHost: this.env.asideHost, chatterHost: this.env.chatterHost, titleHost: this.env.titleHost, displayWidget:(node,parent)=>{
      if(node.kind==="ribbon"){if(node.hidden)return;parent.append(renderRibbon({text:node.text,background:node.background,...(node.tooltip!==undefined?{tooltip:node.tooltip}:{})}));return;}
      const messages=this.env.messages;
      if(!messages)throw new ClientError("unsupported","Notification permission guidance requires the form message owner.");
      const handle=notificationPermissionWidget({open:()=>{messages.dialogs.alert({title:"Browser notification permission",message:"Notifications are blocked for this site. Review the site's notification permission in your browser settings."});},report:this.env.report});
      parent.append(handle.node);this.stops.push(handle.dispose);
    }, renderChatter: (node, slot) => {
      this.chatterSeen = true;
      if (this.chatterMount && this.chatterMount.id === state.id) { slot.remove(); return; }
      this.releaseChatter();
      const chatter = new Chatter({
        ...(this.env.threadSocket && { threadSocket: this.env.threadSocket }),
        host: slot,
        model: state.model,
        recordId: state.id,
        rpc: this.env.rpc,
        ...(this.env.composeEmail && state.model !== "discuss.channel" ? { composeEmail: this.env.composeEmail } : {}),
        store: this.env.messagingStore,
        reportError: this.env.report,
        reloadOnPost: node.reloadOnPost,
        reloadOnFollower: node.reloadOnFollower,
        hasActivities: node.hasActivities,
        reloadOnActivity: node.reloadOnActivity,
        ...(this.env.uid !== undefined ? { uid: this.env.uid } : {}),
        ...(this.env.editorLocale?.lang ? { locale: this.env.editorLocale.lang } : {}),
        ...(this.env.editorLocale?.tz ? { timeZone: this.env.editorLocale.tz } : {}),
        ...(this.env.userName !== undefined ? { userName: this.env.userName } : {}),
        reloadForm: () => {
          if (state.id === undefined) return Promise.resolve();
          // A reload replaces the values and drops unsaved edits, so only a clean record is reloaded.
          const pending = this.needsCommit();
          if (state.dirty || pending) {
            const message = "The form was not reloaded because it has unsaved changes. Save or discard them first.";
            if (!this.env.notify) return Promise.reject(new ClientError("validation", message));
            this.env.notify(message);
            return Promise.resolve();
          }
          this.chatterReloading = true;
          return state.load(state.id).then(() => this.render()).finally(() => { this.chatterReloading = false; });
        },
        ...(this.env.messages ? { confirm: (message: string) => this.env.messages!.dialogs.confirm({ title: "Delete attachment", message, confirmLabel: "Delete", destructive: true }).result.then(decision => decision === "confirm") } : {}),
        ...(this.env.messages ? { openFiles: (files: readonly ViewerFile[], index: number) => { openDocumentViewer({ rpc: this.env.rpc, dialogs: this.env.messages!.dialogs }, files, index); } } : {}),
        document: this.env.form.ownerDocument,
      });
      this.chatterMount = { id: state.id, chatter, slot };
    } });
    if (!this.chatterSeen) this.releaseChatter();
    if (pendingTips.length && this.env.messages) {
      const messages = this.env.messages; let live = true, observer: MutationObserver | undefined;
      const attach = (): void => {
        if (!live) return;
        pendingTips = pendingTips.filter(tip => {
          if (!tip.anchor.isConnected) return true;
          try { this.stops.push(messages.tooltips.attach(tip.anchor, { content: () => el("span", tip.text) })); }
          catch (error) { this.env.report(error); }
          return false;
        });
        if (!pendingTips.length) observer?.disconnect();
      };
      attach();
      if (pendingTips.length) { observer = new MutationObserver(attach); observer.observe(form.ownerDocument.documentElement, { childList: true, subtree: true }); }
      this.stops.push(() => { live = false; observer?.disconnect(); });
    }
    this.represented = { ...state.values }; this.draftVersion = state.draftVersion;
    for (const control of this.controls()) {
      if ((control instanceof HTMLInputElement || control instanceof HTMLTextAreaElement) && !control.disabled && !managed.has(control.name) && drafts.has(control.name)) {
        const draft = drafts.get(control.name)!;
        control.value = draft.value; control.dispatchEvent(new Event("input"));
        if (draft.message && control.validity.valid) {
          control.setCustomValidity(draft.message); control.setAttribute("aria-invalid", "true");
          const error = control.closest(".datetime-editor,.field-shell")?.querySelector<HTMLElement>(".editor-validation,.field-error");
          if (error) { error.textContent = draft.message; error.hidden = false; }
        }
      }
      // The browser tells no change for text it did not see typed.
      if (drafts.has(control.name) && control.closest(".field-dirty")) control.addEventListener("blur", () => {
        if (control.closest(".field-dirty")) control.dispatchEvent(new Event("change", { bubbles: true }));
      }, { once: true });
    }
    if (!restoreFocus() && focus) for (const control of this.hosts().flatMap(host => [...host.querySelectorAll<HTMLElement>("input,textarea,select,[data-focus-key]")])) {
      const name = control instanceof HTMLInputElement || control instanceof HTMLTextAreaElement || control instanceof HTMLSelectElement ? control.name : "";
      if (control.dataset["focusKey"] === focus || name === focus) { control.focus(); break; }
    }
    for (const [node, handle] of this.retained) if (!seen.has(node)) { handle.dispose(); this.retained.delete(node); }
    this.applyDisabled();
    } finally { this.rendering = false; }
  }
  /** Mark one field invalid: danger rule, `aria-invalid` on its control and a short message under it, tied by `aria-describedby`. */
  private flag(root: HTMLElement, message: string): void {
    root.classList.add("field-invalid");
    // A bare control (an addon widget without a field shell) cannot hold a child: its message follows it.
    const host = root.matches("input,select,textarea,button") ? root.parentElement ?? root : root;
    let note = host.querySelector<HTMLElement>(":scope > .field-error");
    if (!note) { note = el("div", undefined, "field-error"); note.setAttribute("role", "status"); if (host === root) root.append(note); else root.after(note); }
    if (!note.id) note.id = `field-note-${++nextFieldNote}`;
    note.textContent = message; note.hidden = false;
    const control = root.matches("input,select,textarea,button") ? root : root.querySelector<HTMLElement>("input,select,textarea,button") ?? root;
    control.setAttribute("aria-invalid", "true");
    const described = (control.getAttribute("aria-describedby") ?? "").split(" ").filter(Boolean);
    if (!described.includes(note.id)) control.setAttribute("aria-describedby", [...described, note.id].join(" "));
  }
  /** Reveal the tab of the first (document order) invalid field, focus it and say once how many need attention. */
  private report(found: { root: HTMLElement; focus(): void; missing: boolean }[], notify: boolean): void {
    found.sort((a, b) => a.root.compareDocumentPosition(b.root) & Node.DOCUMENT_POSITION_FOLLOWING ? -1 : 1);
    this.layout?.revealField(found[0]!.root); found[0]!.focus();
    if (!notify) return;
    const count = found.length, missing = found.every(item => item.missing);
    this.env.notify?.(`${count} ${count === 1 ? "field needs" : "fields need"} ${missing ? "a value" : "attention"}`);
  }
  /** A save the server refused for naming fields (`Missing required field 'name'`) is shown on those fields, not in a dialog. */
  flagServerError(error: unknown): boolean {
    if (this.dead || !(error instanceof ClientError) || error.kind !== "validation" || error.status < 400 || error.status >= 500) return false;
    // The server names the fields in the error context; an older message names them in its text.
    const names = new Set(error.fields.length ? error.fields : [...error.message.matchAll(/\bfields? '([a-z_][a-z0-9_]*)'/g)].map(match => match[1]));
    const found: { root: HTMLElement; focus(): void; missing: boolean }[] = [];
    const missing = /^Missing required field\b/i.test(error.message);
    for (const item of this.validators) {
      if (!names.has(item.name) || found.some(entry => entry.root === item.node)) continue;
      this.flag(item.node, missing ? "This field needs a value." : error.message);
      found.push({ root: item.node, missing, focus: () => item.node.querySelector<HTMLElement>("input,select,textarea,button")?.focus() });
    }
    if (!found.length) return false;
    this.report(found, true);
    return true;
  }
  valid(notify = true): boolean {
    for (const { handle } of this.widgetHandles) handle.prepareValidation?.();
    const found: { root: HTMLElement; focus(): void; missing: boolean }[] = [];
    for (const handle of this.retained.values()) if (handle.draft && !handle.draft.validate()) found.push({ root: handle.node, missing: false, focus: () => handle.draft!.focus() });
    const controls = this.controls().filter(control => !(control instanceof HTMLButtonElement) && !control.closest(".code-field"));
    for (const control of controls) {
      if (control.validity.valid) { control.removeAttribute("aria-invalid"); continue; }
      const root = control.closest<HTMLElement>(".field-shell,.field-label") ?? control;
      this.flag(root, control.validity.valueMissing ? "This field needs a value." : control.validationMessage);
      found.push({ root, missing: control.validity.valueMissing, focus: () => control.focus() });
    }
    for (const item of this.validators) {
      const result = item.validate();
      if (result === "ok" || found.some(entry => entry.root === item.node || entry.root.contains(item.node) || item.node.contains(entry.root))) continue;
      this.flag(item.node, result === "missing" ? "This field needs a value." : "This value is not valid.");
      found.push({ root: item.node, missing: result === "missing", focus: () => item.node.querySelector<HTMLElement>("input,select,textarea,button")?.focus() });
    }
    if (found.length) { this.report(found, notify); return false; }
    // Controls outside the checked set (a code editor) still use the browser's own check.
    return this.env.form.reportValidity();
  }
}
