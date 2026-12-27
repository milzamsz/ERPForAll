/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import type { MessageServices } from "./messages.js";
import type { EditorLocale } from "./datetime-values.js";
import type { DialogHandle } from "./dialog-service.js";
import type { ActionResult } from "../generated/human-ui.js";
import { buttonHidden, runObjectButton } from "./buttons.js";
import { askButtonPrompt } from "./button-prompt.js";
import { actionButton, confirmChoice, dialogCloseButton, el } from "./dom.js";
import type { ButtonNode, ButtonPrompt, CancelNode, View } from "./metadata.js";
import { passwordFormValues } from "./password-editor.js";
import { t } from "./translate.js";
import { IDENTITY_MODEL, IDENTITY_METHOD, passwordArguments, passwordModels, passwordSubmission, type Resubmission } from "./password-flow.js";
import { FormChanges } from "./form-changes.js";
import { RecordForm, formFocus } from "./record-form.js";
import type { RecordState } from "./record.js";
import { ClientError, type RpcClient } from "./transport.js";
import { viewButton, ButtonDebouncer, ButtonHotkeys } from "./view-button.js";
import type { ViewLoader } from "./registry.js";

type FormElement = HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement | HTMLButtonElement;

/** One disposable action scope, independent of the caller's route and record. */
export class WizardDialog {
  readonly dialog = el("dialog", undefined, "wizard-dialog");
  private readonly form = el("form", undefined, "record-form");
  private readonly status = el("p", undefined, "wizard-status");
  private readonly statusRow = el("div", undefined, "wizard-status-row");
  private readonly notification = el("p", undefined, "wizard-notice");
  private readonly surface: RecordForm;
  private readonly abort = new AbortController();
  private modal: DialogHandle | undefined;
  private pending = false;
  private readonly changes: FormChanges;
  private uncertain = false;
  private saveUncertain = false;
  private validationFocus: HTMLElement | undefined;
  private dead = false;
  private finish!: (completed: boolean) => void;
  readonly completion = new Promise<boolean>(resolve => { this.finish = resolve; });
  private readonly debounce=new ButtonDebouncer();
  private readonly hotkeys:ButtonHotkeys;
  private disabled = new Map<FormElement, boolean>();
  private readonly prior = document.activeElement;
  constructor(private readonly env: {
    /** The My Preferences presentation of the title block (avatar initial, row icons). */
    editLayout?: () => void;
    actorName?: string; profileTitle?: boolean; messages?: MessageServices; editorLocale?: EditorLocale; numericLocale?: import("./numeric-values.js").NumericLocale;debug?:boolean;uid?:number;action?(id:number,context:Record<string,unknown>):Promise<void>;url?(href:string):Promise<void>; name: string; state: RecordState; view: View; rpc: RpcClient; context: Record<string, unknown>;
    report(error: unknown): void; notice(message: string): void;
    openRecord(model: string, id: number): Promise<void>;
    /** The page's cached view loader for the dialog's field widgets. */
    views?: ViewLoader;
    result(value: unknown, context?:Record<string,unknown>, button?:string, resubmit?:Resubmission): Promise<void>; closed(): Promise<void>;
  }) {
    const heading = el("h2", env.name); heading.id = "wizard-dialog-heading";
    this.dialog.setAttribute("aria-labelledby", heading.id);
    // Reload is a recovery step, so it is shown
    // only next to an uncertain outcome (see disable()).
    const close = dialogCloseButton(() => this.run(async () => { if (await this.canLeave(true)) await this.close(); }), "wizard-close");
    const reload = actionButton("Reload", () => this.reload(), "wizard-reload");
    reload.setAttribute("aria-label", "Reload wizard");
    const head = el("div", undefined, "wizard-heading"); head.append(heading);
    if (env.editLayout && !passwordModels.has(env.state.model)) {
      const edit = actionButton("Edit layout", env.editLayout, "edit-layout-btn");
      edit.style.marginInlineStart = "auto";
      head.append(edit);
    }
    head.append(close);
    const sheet = el("div", undefined, "content-sheet"); sheet.append(this.form);
    if (passwordModels.has(env.state.model)) {
      this.dialog.classList.add("password-dialog");
      if (env.state.model === IDENTITY_MODEL) {
        const hint = el("p", env.actorName ? t("Enter your current password to continue as {name}.", { name: env.actorName }) : t("Enter the current password for your signed-in account."), "password-identity-hint");
        hint.id = "password-identity-hint";
        this.dialog.setAttribute("aria-describedby", hint.id);
        sheet.prepend(hint);
      }
      this.form.addEventListener("keydown", event => {
        if (event.key === "Enter" && !event.isComposing && event.target instanceof HTMLInputElement) {
          event.preventDefault();
          this.pressSubmission();
        }
      });
    }
    const footer = el("div", undefined, "wizard-footer");
    footer.setAttribute("role", "toolbar"); footer.setAttribute("aria-label", "Wizard actions");
    this.status.setAttribute("role", "status");
    this.statusRow.append(this.status, reload);
    this.statusRow.hidden = true;
    this.notification.hidden = true;
    this.notification.setAttribute("data-wizard-notice", "");
    this.dialog.append(head, this.statusRow, this.notification, sheet, footer);
    this.changes = new FormChanges({
      state: env.state, surface: () => this.surface, act: job => this.perform(job), report: error => env.report(error),
      run: job => { if (!this.dead && !this.pending && !this.uncertain && !this.saveUncertain) void job().catch(error => env.report(error)); },
      render: focus => { this.surface.render(focus); this.disable(); }, changed: () => this.disable(),
      warn: details => { if (env.messages) env.messages.warning(details); else env.notice(details.message); },
    });
    this.surface = new RecordForm({ debug: env.debug, ...(env.profileTitle ? { profileTitle: true } : {}), ...(env.messages ? { messages: env.messages } : {}), editorLocale: env.editorLocale, numericLocale: env.numericLocale, notify: message => env.messages ? env.messages.notifications.add(message, { level: "danger" }) : env.notice(message), signal: this.abort.signal, form: this.form, state: env.state, view: env.view, rpc: env.rpc, context: env.context, ...(env.views ? { views: env.views } : {}),
      run: job => this.changes.run(job), hold: work => this.changes.hold(work), report: error => env.report(error),
      openRecord: async (model, id) => {
        if (!await this.changes.settled() || !await this.canLeave(true)) return;
        await this.close();
        await env.openRecord(model, id);
      },
      changeValues: (changes, focus) => this.changes.change(changes, focus),
      stage: (name, value) => {
        if (this.dead || this.uncertain || this.saveUncertain) throw new ClientError("validation", "The wizard cannot be edited during this operation.");
        env.state.change(name, value);
      },
      commit: async (name, focus) => {
        if (this.dead || this.uncertain || this.saveUncertain) throw new ClientError("validation", "The wizard cannot commit this draft.");
        await this.changes.commit(name, focus);
      },
      change: (name, value, focus) => {
        if (!passwordModels.has(env.state.model)) { this.changes.change({ [name]: value }, focus); return; }
        // A password form has no server onchange (item 7) and is never drawn again for an edit: that would clear what was typed.
        if (this.dead || this.pending || this.uncertain || this.saveUncertain) throw new ClientError("validation", "The wizard cannot be edited during this operation.");
        env.state.change(name, value);
      },
      button: (node, parent) => this.renderButton(node, parent),
      footerHost: footer,
      footer: (node, parent) => this.renderButton(node, parent)
    });
    this.hotkeys = new ButtonHotkeys(() => [...this.dialog.querySelectorAll<HTMLButtonElement>("button")], {
      allowEditable: true, blocked: () => this.pending || this.changes.queued || this.uncertain || this.saveUncertain || this.env.messages?.block.blocked === true,
      report: error => this.env.report(error),
    });
    this.form.addEventListener("submit", event => {
      event.preventDefault();
      // Enter in a password form presses its submission button: a password form is never saved.
      if (passwordModels.has(env.state.model)) { this.pressSubmission(); return; }
      this.run(async () => { await this.save(); });
    });
    this.dialog.addEventListener("cancel", event => {
      event.preventDefault(); this.run(async () => { if (await this.canLeave(true)) await this.close(); });
    });
    this.surface.render();
  }
  mount(): void {
    if (this.dead) throw new ClientError("validation", "The wizard is closed.");
    if (this.env.messages) this.modal = this.env.messages.dialogs.attach(this.dialog, {
      dismiss: async () => { if (await this.canLeave()) await this.close(); return false; }
    });
    else { document.body.append(this.dialog); this.dialog.showModal(); }
    if (this.env.messages) this.env.messages.warning(this.env.state.warningDetails);
    // A profile header opens on its notebook tab: the name, e-mail and phone fields come before it in tab order, so the name shows no focus rule at first sight.
    // A password dialog opens on its first password, past the reset wizard's own buttons.
    ((this.env.profileTitle ? this.form.querySelector<HTMLElement>("[role=tab][aria-selected=true]") : null) ?? (passwordModels.has(this.env.state.model) ? this.form.querySelector("input") : null) ?? this.form.querySelector<HTMLElement>("input,select,textarea,button"))?.focus();
  }
  /** Text-only announcement in the active native modal, never its inert background. */
  notify(result: Extract<ActionResult, {kind: "notification"}>): void {
    if (this.dead) return;
    this.notification.textContent = result.title ? `${result.title}: ${result.message}` : result.message;
    this.notification.dataset["level"] = result.level;
    this.notification.setAttribute("role", result.level === "warning" || result.level === "danger" ? "alert" : "status");
    this.notification.hidden = false;
  }
  get dirty(): boolean { return this.uncertain || this.saveUncertain || this.env.state.dirty || this.env.state.id === undefined; }
  get busy(): boolean { return this.pending || this.changes.travelling || this.env.state.busy; }
  private run(job: () => Promise<void>): void { this.changes.act(job); }
  private perform(job: () => Promise<void>): void {
    if (this.dead || this.uncertain || this.saveUncertain || this.pending) return;
    const focus = formFocus(this.dialog);
    this.pending = true; this.disable();
    void job().catch(error => {
      if (!this.passwordError(error)) this.env.report(error);
    }).finally(() => {
      this.pending = false;
      if (!this.dead) {
        for (const [input, disabled] of this.disabled) input.disabled = disabled;
        this.disabled.clear();
        // Keep inline validation, the revealed tab, and any browser-owned password values.
        if (!this.validationFocus && !passwordModels.has(this.env.state.model)) this.surface.render(focus);
        this.disable();
        if (this.validationFocus) {
          this.validationFocus.focus();
          this.validationFocus = undefined;
        } else if (focus) {
          for (const control of this.dialog.querySelectorAll<HTMLElement>("[data-focus-key]")) {
            if (control.dataset["focusKey"] === focus) control.focus();
          }
        }
      }
    }).catch(error => { this.env.report(error); });
  }
  private passwordError(error: unknown): boolean {
    if (!(error instanceof ClientError) || !passwordModels.has(this.env.state.model)) return false;
    const method = error.diagnostics?.endpoint.split("/").pop();
    if (!method || !passwordSubmission(this.env.state.model, method)) return false;
    const refused = method === IDENTITY_METHOD && error.status === 403 && error.diagnostics?.name === "erp.exceptions.AccessDenied";
    if (!refused && error.status !== 429 && !(error.kind === "validation" && error.status === 422)) return false;
    const message = refused && error.message === "Access Denied" ? t("Could not confirm your identity. Enter the current password for your signed-in account.") : error.message;
    this.notify({ kind: "notification", title: null, level: "danger", message, then_close: false });
    if (refused) {
      const field = this.form.querySelector<HTMLInputElement>("input[name=password]");
      if (field) {
        field.value = "";
        field.type = "password";
        this.env.state.change("password", false);
        field.closest(".managed-password-control")?.querySelector("button")?.setAttribute("aria-pressed", "false");
        field.setAttribute("aria-invalid", "true");
        this.notification.id = "password-operation-error";
        field.setAttribute("aria-describedby", this.notification.id);
        this.validationFocus = field;
      }
    }
    return true;
  }
  private disable(): void {
    const isAction = this.pending || this.uncertain || this.saveUncertain;
    this.surface.setDisabled(isAction);
    for (const input of this.dialog.querySelectorAll<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement | HTMLButtonElement>("input,select,textarea,button")) {
      if (input.closest(".code-field")) continue; // Its engine/history are owned by RecordForm.
      if (isAction) {
        if (!this.disabled.has(input)) this.disabled.set(input, input.disabled);
        input.disabled = true;
      } else if (this.disabled.has(input)) {
        input.disabled = this.disabled.get(input)!;
        this.disabled.delete(input);
      }
    }
    const reload = this.dialog.querySelector<HTMLButtonElement>(".wizard-reload");
    if (reload) reload.disabled = this.pending;
    this.statusRow.hidden = !this.uncertain && !this.saveUncertain;
    this.status.textContent = this.uncertain
      ? "The action may have completed. This dialog is read-only; reloading cannot authorize another attempt."
      : this.saveUncertain ? "The save outcome is unknown. Reload the record to check it before continuing." : "";
    this.dialog.setAttribute("aria-busy", String(isAction || this.changes.travelling));
  }
  /** The enabled button of this dialog that submits its password operation, if any. */
  private submissionButton(): HTMLButtonElement | undefined {
    return [...this.dialog.querySelectorAll<HTMLButtonElement>("button[data-focus-key]")].find(control => {
      const name = control.dataset["focusKey"]?.replace(/^button:/, "");
      return !control.disabled && name !== undefined && passwordSubmission(this.env.state.model, name) !== undefined;
    });
  }
  /** The focus goes to the button first, as with a click: a field that is still being typed in tells its change when the submission
   *  disables it, and is refused there. */
  private pressSubmission(): void { const control = this.submissionButton(); control?.focus(); control?.click(); }
  /** Commit the open draft and run the form's own validation, focusing the first invalid control. */
  private async validated(): Promise<boolean> {
    await this.surface.commit(); this.changes.flush();
    for (const [input, disabled] of this.disabled) input.disabled = disabled;
    const valid = this.surface.valid();
    if (!valid && document.activeElement instanceof HTMLElement && this.dialog.contains(document.activeElement)) {
      this.validationFocus = document.activeElement;
    }
    this.disable();
    return valid;
  }
  private async save(): Promise<boolean> {
    if (!await this.validated()) return false;
    try { await this.env.state.save(); }
    catch (error) {
      // RecordState retains ambiguous web_save recovery; no mutation is replayed here.
      if (error instanceof ClientError && error.kind === "ambiguous") this.saveUncertain = true;
      throw error;
    }
    return true;
  }
  private renderButton(node: ButtonNode | CancelNode, parent: HTMLElement): HTMLButtonElement | undefined {
    if (buttonHidden(node, this.env.view.fields, this.env.state.values)) return;
    const control = viewButton(node,{model:this.env.state.model,debug:this.env.debug,...(this.env.messages?{messages:this.env.messages}:{}),report:error=>this.env.report(error),activate:()=>this.debounce.run(node,node.details?.debounce_ms??0,()=>this.run(async () => {
      if (buttonHidden(node, this.env.view.fields, this.env.state.values)) return;
      if (node.kind === "cancel_button") {
        if(node.details?.block_ui && !this.env.messages)throw new ClientError("unsupported","This button owner does not supply UI blocking.");
        const release=node.details?.block_ui?this.env.messages!.block.begin():undefined;
        try{await this.close();}finally{release?.();}return;
      }
      await runObjectButton(node, {
        model: this.env.state.model, context: this.env.context,...(this.env.uid===undefined?{}:{uid:this.env.uid}), fields:this.env.view.fields,values:()=>this.env.state.values,id: () => this.env.state.id,
        ...(this.env.action?{action:this.env.action}:{}),...(this.env.url?{url:this.env.url}:{}),...(this.env.messages?{block:()=>this.env.messages!.block.begin()}:{}),
        dirty: () => this.env.state.dirty || this.surface.hasLocalEdits(), save: () => this.save(),
        // A password submission sends its typed secrets as parameters of the managed operation and is never
        // saved first: the server refuses a saved secret.
        secretArguments: async (method, context) => {
          const kind = passwordSubmission(this.env.state.model, method);
          if (kind === undefined) return undefined;
          if (!await this.validated()) return null;
          return passwordArguments(kind, passwordFormValues(kind, this.form, this.env.state.values), this.env.state.id, context());
        },
        // The confirmation that answers a submission replaces this wizard, so the kept operation is sent again
        // without this wizard's closed-state guard.
        resubmitCall: (model, method, args) => this.env.rpc.call(model, method, args, { write: true }),
        confirm: async (title, message, accept, cancel="Cancel") => await confirmChoice({title,message,accept,cancel,signal:this.abort.signal,...(this.env.messages?{service:this.env.messages.dialogs}:{})}) && !this.dead,
        ...(this.env.messages?{prompt:async (prompt:ButtonPrompt,title:string)=>{const answer=await askButtonPrompt({title,prompt,service:this.env.messages!.dialogs,signal:this.abort.signal});return this.dead?undefined:answer;}}:{}),
        call: async (model, method, args) => {
          if (this.dead) throw new ClientError("validation", "The wizard is closed.");
          try { return await this.env.rpc.call(model, method, args, { write: true }); }
          catch (error) { if (error instanceof ClientError && error.kind === "ambiguous") this.uncertain = true; throw error; }
        },
        reload: async () => { throw new ClientError("server", "Wizard result handler is required."); },
        result: async (value,effective,resubmit) => {
          if (this.dead) return;
          try { await this.env.result(value,effective,node.name,resubmit); }
          catch (error) { this.uncertain = true; throw error; }
        }
      });
    })), className: `form-header-btn ${node.variant}` });
    if (node.kind !== "cancel_button") control.dataset["focusKey"] = `button:${node.name}`;
    parent.append(control); return control;
  }
  /** Read-only recovery, offered only while an outcome is uncertain; it clears save uncertainty only and
   * a method operation can never be replayed. */
  private reload(): void {
    if (this.dead || this.pending || this.changes.travelling) return;
    this.pending = true; this.disable();
    void (async () => {
      if (this.dead) return;
      await this.env.state.load(this.env.state.id);
      if (!this.dead) this.saveUncertain = false;
    })().catch(error => { this.env.report(error); }).finally(() => {
      this.pending = false;
      if (!this.dead) {
        for (const [input, disabled] of this.disabled) input.disabled = disabled;
        this.disabled.clear(); this.surface.render(); this.disable();
      }
    }).catch(error => { this.env.report(error); });
  }
  async canLeave(insideOperation = false): Promise<boolean> {
    return !(this.dead || (this.pending || this.changes.travelling) && !insideOperation || this.uncertain || this.saveUncertain || this.env.state.busy);
  }
  async close(completed = false): Promise<void> {
    if (this.dead || this.uncertain || this.saveUncertain) return;
    this.dispose(completed);
    await this.env.closed();
  }
  dispose(completed = false): void {
    if (this.dead) return;
    this.finish(completed);
    this.dead = true; this.changes.dispose();
    this.hotkeys.dispose(); this.debounce.dispose(); this.abort.abort(); this.surface.dispose();
    if (this.modal) { this.modal.dispose(); this.modal = undefined; } else { this.dialog.close(); this.dialog.remove(); }
    if (this.prior instanceof HTMLElement && this.prior.isConnected) this.prior.focus();
  }
}
