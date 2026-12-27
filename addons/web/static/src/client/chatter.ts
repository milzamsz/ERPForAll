/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { RegistryHub, type Translate } from "@erpforall/elang";
import { MessagingStore, type ThreadRef } from "@erpforall/mail-store";
import {
  Composer,
  Thread,
  applyStorePayload,
  checkPostAnswer,
  defineThreadViewRegistries,
  glyphNode,
  formatBytes,
  initialsAvatar,
  registerBuiltins,
  type AttachmentUploadResult,
  type ThreadPager,
  type ThreadPostAnswer,
  type ThreadPostDto,
  type ThreadTransport,
  type ThreadViewBaseOptions,
} from "@erpforall/mail-thread-view";
import { bindScreenActions } from "./screen-actions.js";
import { localToday } from "./datetime-values.js";
import { Activities } from "./chatter-activities.js";
import { icon } from "./icons.js";
import { Followers } from "./chatter-followers.js";
import { el } from "./dom.js";
import { ClientError, type RpcClient } from "./transport.js";
import { attachmentLimitHint, attachmentUploadCsrf, checkAttachmentFile, checkAttachmentRequest } from "./attachment-policy.js";
import { attachmentViewerFile, type ViewerFile } from "./document-viewer.js";

import { watchChatterThread } from "./chatter-realtime.js";

let nextAttachHint = 0;

/** Configuration options for mounting a chatter component. */
export interface ChatterOptions {
  /** The container slot element (e.g. .form-chatter-slot). */
  readonly host: HTMLElement;
  /** The model of the record (e.g. "res.partner"). */
  readonly model: string;
  /** The record id, or undefined if unsaved. */
  readonly recordId?: number;
  readonly threadSocket?: { company: number; companies?: readonly number[]; csrf: string; retry: readonly [number, number] };
  /** The RPC client to fetch store topics and post messages. */
  readonly rpc: RpcClient;
  readonly context?: Record<string, unknown>;
  readonly conversation?: {
    markRead(id: number): Promise<void>;
    save(id: number): Promise<string>;
    receipts(id: number): Promise<string>;
  };
  /** Optional shared tab messaging store. If omitted, a scoped store is created. */
  readonly store?: MessagingStore;
  /** Optional translator for labels and aria descriptions. */
  readonly translate?: Translate;
  /**
   * Reporter for the default store created when no shared `store` is given. Chatter-local failures (load, post,
   * followers) render inline inside the chatter and never reach this reporter, so they cannot open a blocking dialog.
   */
  readonly reportError?: (error: unknown) => void;
  /** Reload the parent form when a message is posted (from the reload_on_post node attribute). */
  readonly reloadOnPost?: boolean;
  /** Open an explicit external email draft for this saved record. */
  readonly composeEmail?: () => void;
  /** Whether the model has activities (the `has_activities` flag of the node); only then the card and button exist. */
  readonly hasActivities?: boolean;
  /** Reload the parent form after an activity change (the `reload_on_activity` node attribute). */
  readonly reloadOnActivity?: boolean;
  /** Callback to reload the parent form when reloadOnPost is true. */
  readonly reloadForm?: () => Promise<void>;
  /** Optional document owner. */
  readonly document?: Document;
  /** Timezone for formatting timestamps. */
  readonly timeZone?: string;
  /** BCP-47 language of the record, such as `id-ID`; relative dates follow it. */
  readonly locale?: string;
  /** Reload the parent form after a follower change (the `reload_on_follower` node attribute). */
  readonly reloadOnFollower?: boolean;
  /** Signed-in user id; lets the followers control find the user's own partner. */
  readonly uid?: number;
  /** Current viewer partner id. */
  readonly selfPartnerId?: number | null;
  /** Display name of the signed-in user; the composer shows its initials as the avatar. Without it the composer has no avatar. */
  readonly userName?: string;
  /** Asks the user to confirm a deletion; resolves true to go on. Deleting attachments fails loudly without it. */
  readonly confirm?: (message: string) => Promise<boolean>;
  /**
   * Shows the record's PDF documents and pictures in the document viewer, starting with `files[index]`. Without it
   * a file name downloads the file, as every other file type does.
   */
  readonly openFiles?: (files: readonly ViewerFile[], index: number) => void;
}

/** Fills `%s` placeholders in order; the host's translator does this when one is passed, this one only when none is. */
const defaultTranslate: Translate = (source: string, ...values: unknown[]): string => {
  let next = 0;
  return source.replace(/%s/g, () => String(values[next++] ?? ""));
};

/** Per-host default store cache when host doesn't provide one. */
interface HostStoreEntry {
  readonly store: MessagingStore;
  setReporter: (reportError: (err: unknown) => void) => void;
}

const hostStores = new WeakMap<HTMLElement, HostStoreEntry>();

function getOrCreateStore(host: HTMLElement, reportError: (err: unknown) => void): MessagingStore {
  let entry = hostStores.get(host);
  if (!entry) {
    let currentReporter = reportError;
    const store = new MessagingStore({
      reportError: (err) => currentReporter(err),
    });
    entry = {
      store,
      setReporter: (next) => { currentReporter = next; },
    };
    hostStores.set(host, entry);
  } else {
    entry.setReporter(reportError);
  }
  return entry.store;
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

function requireRecord(value: unknown, what: string): Record<string, unknown> {
  if (!isRecord(value)) throw new ClientError("server", `${what} returned an invalid response`);
  return value;
}

/** The store payload of an answer; a missing one is a server fault, never an empty store. */
function storePayloadOf(raw: unknown, what: string): string | Uint8Array {
  if (typeof raw === "string" || raw instanceof Uint8Array) return raw;
  if (isRecord(raw)) return JSON.stringify(raw);
  throw new ClientError("server", `${what} answered no store payload`);
}

/** The schema generation a store payload names, when it can be read without decoding (JSON text or object). */
function payloadGeneration(raw: unknown): string | undefined {
  let doc: unknown = raw;
  if (typeof raw === "string") {
    try {
      doc = JSON.parse(raw);
    } catch {
      return undefined; // the decoder refuses it when the payload is applied
    }
  }
  return isRecord(doc) && typeof doc["schema"] === "string" ? doc["schema"] : undefined;
}

/** The `topics` list of a `store_fetch` answer, and a finder for one named topic. */
function topicsOf(res: Record<string, unknown>): (name: string) => Record<string, unknown> | undefined {
  const topics = res["topics"];
  if (!Array.isArray(topics)) throw new ClientError("server", "store_fetch answered no topics list");
  return (name) => {
    const found = topics.find((t) => isRecord(t) && t["topic"] === name);
    return found as Record<string, unknown> | undefined;
  };
}

/** The message ids a `messages` document names; a document without them is a server fault. */
function messageIdsOf(doc: unknown, what: string): { ids: number[]; hasOlder: boolean } {
  const messages = isRecord(doc) ? doc : undefined;
  const ids = messages?.["message_ids"];
  if (!Array.isArray(ids)) throw new ClientError("server", `store_fetch answered no message ids for ${what}`);
  return { ids: [...(ids as number[])].sort((a, b) => a - b), hasOlder: Boolean(messages?.["has_more_before"]) };
}

async function readFileAsBase64(file: File): Promise<string> {
  if (typeof FileReader !== "undefined") {
    return new Promise((resolve, reject) => {
      const reader = new FileReader();
      reader.onload = () => {
        const result = reader.result as string;
        const base64 = result.includes(",") ? result.split(",")[1]! : result;
        resolve(base64);
      };
      reader.onerror = () => reject(reader.error);
      reader.readAsDataURL(file);
    });
  }
  // no FileReader (a non-browser host): encode with the platform's own base64, never a Node-only API
  let binary = "";
  for (const byte of new Uint8Array(await file.arrayBuffer())) binary += String.fromCharCode(byte);
  return btoa(binary);
}

/** What `thread_upload` and `thread_attach` answer for the file they stored. */
interface UploadedFile {
  readonly id: number;
  readonly name: string;
  readonly mimetype: string;
  readonly size: number;
}

/**
 * Send one file to the server: streams through `/erp/attachments/upload` and links the staged
 * `upload_id` when a session CSRF token is configured, or falls back to bounded inline base64
 * in standalone test harnesses without an HTTP upload token.
 */
async function uploadFile(
  rpc: RpcClient,
  ref: ThreadRef,
  method: "thread_upload" | "thread_attach",
  file: File,
  active: () => boolean,
  context?: Record<string, unknown>,
  signal?: AbortSignal
): Promise<UploadedFile> {
  await checkAttachmentFile(rpc, file);
  if (!active()) throw new DOMException("The attachment upload was cancelled.", "AbortError");
  const csrf = attachmentUploadCsrf(rpc);
  let args: Record<string, unknown>;
  if (csrf !== undefined) {
    const staged = await rpc.postAttachmentUpload(file, csrf, signal);
    if (!active()) throw new DOMException("The attachment upload was cancelled.", "AbortError");
    args = {
      ids: [ref.id], name: file.name, ...(context ? { context } : {}),
      ...(file.type === "" ? {} : { mimetype: file.type }),
      upload_id: staged.upload_id,
    };
  } else {
    args = {
      ids: [ref.id], name: file.name, ...(context ? { context } : {}),
      ...(file.type === "" ? {} : { mimetype: file.type }),
      data: await readFileAsBase64(file),
    };
    if (!active()) throw new DOMException("The attachment upload was cancelled.", "AbortError");
    checkAttachmentRequest(rpc, args);
  }
  const answer = (await rpc.call(
    ref.model,
    method,
    args,
    { write: true }
  )) as Record<string, unknown> | null;
  const id = answer?.["attachment_id"];
  const name = answer?.["name"];
  const mimetype = answer?.["mimetype"];
  const size = answer?.["file_size"];
  if (
    typeof id !== "number" ||
    typeof name !== "string" ||
    typeof mimetype !== "string" ||
    typeof size !== "number"
  ) {
    throw new ClientError("server", `${method} returned an unexpected answer`);
  }
  return { id, name, mimetype, size };
}

/**
 * Chatter component rendering the <chatter/> node on a record form.
 *
 * Hosts a message feed (newest first, author, date, body, tracking lines),
 * a composer (Log note, Send message), and an attachments panel (AT-01..03)
 * backed by the messaging store and RPCs.
 */
export class Chatter {
  /** The chatter container element. */
  readonly element: HTMLElement;
  /** The messaging store used by this chatter. */
  readonly store?: MessagingStore;
  /** The mounted thread component, once schema is loaded. */
  thread?: Thread;
  /** The mounted composer component, once schema is loaded. */
  composer?: Composer;
  /** The activities card and button (only when the model has activities and the record is saved). */
  activities?: Activities;
  /** The followers control of the header (absent on an unsaved record). */
  followers?: Followers;
  #pager?: ThreadPager;
  #ref?: ThreadRef;
  #locate?: (id: number) => Promise<void>;
  private statusArea?: HTMLElement;
  private disposed = false;
  readonly #uploads = new AbortController();
  private stopRealtime?: () => void;
  private stopWatch?: () => void;

  constructor(options: ChatterOptions) {
    const doc = options.document ?? (typeof document !== "undefined" ? document : options.host.ownerDocument);
    this.element = el("div", undefined, "erp-chatter erp-mail-chatter");

    if (options.recordId === undefined || options.recordId === null || options.recordId < 1) {
      // Unsaved record placeholder (CH-07)
      const placeholder = el(
        "div",
        "Save the record to start discussion.",
        "erp-mail-chatter-empty form-chatter-unsaved"
      );
      this.element.append(placeholder);
      options.host.append(this.element);
      return;
    }

    const ref: ThreadRef = { model: options.model, id: options.recordId };
    const scoped = options.context ? { context: options.context } : {};
    const chat = options.conversation;
    const reportError = options.reportError ?? ((err: unknown) => console.error(err));
    const store = options.store ?? getOrCreateStore(options.host, reportError);
    this.store = store;

    const hub = new RegistryHub();
    const registries = defineThreadViewRegistries(hub);
    registerBuiltins(registries);

    let attachmentCount = 0;
    let recordAttachmentIds: number[] = [];
    type AttachmentItem = { id: number; name: string; fileSize?: number; mimetype?: string; checksum?: string };
    let recordAttachmentItems: AttachmentItem[] = [];
    let selectionMode = false;
    const selectedIds = new Set<number>();

    const topbarArea = el("div", undefined, "erp-mail-chatter-topbar erp-chatter-topbar");
    const paperclipBtn = el("button", undefined, "erp-mail-chatter-attachment-btn erp-chatter-btn");
    paperclipBtn.type = "button";
    paperclipBtn.setAttribute("aria-label", "Attachments");
    const paperclipIcon = glyphNode(doc, "paperclip", 18);
    const countBadge = el("span", "0", "erp-mail-chatter-attachment-count");
    paperclipBtn.append(paperclipIcon, countBadge);
    topbarArea.append(paperclipBtn);

    const recordFileInput = el("input", undefined, "erp-mail-chatter-file-input") as HTMLInputElement;
    recordFileInput.type = "file";
    recordFileInput.multiple = true;
    recordFileInput.hidden = true;

    const filesPanel = el("div", undefined, "erp-mail-chatter-files-panel");
    filesPanel.hidden = true;

    const filesToolbar = el("div", undefined, "erp-mail-chatter-files-toolbar");
    const attachFilesBtn = el("button", "Attach files", "erp-mail-chatter-attach-files-btn erp-chatter-btn");
    const uploadHint = attachmentLimitHint(options.rpc);
    let uploadNote: HTMLElement | undefined;
    if (uploadHint !== undefined) {
      // A sibling of the button, not a child: inside it the hint would be part of the button's name and be read twice.
      uploadNote = el("span", uploadHint, "visually-hidden");
      uploadNote.id = `erp-chatter-attach-hint-${++nextAttachHint}`;
      attachFilesBtn.title = uploadHint;
      attachFilesBtn.setAttribute("aria-describedby", uploadNote.id);
    }
    attachFilesBtn.type = "button";
    const selectFilesBtn = el("button", "Select files", "erp-mail-chatter-select-files-btn erp-chatter-btn");
    selectFilesBtn.type = "button";
    selectFilesBtn.hidden = true;

    const selectionActions = el("div", undefined, "erp-mail-chatter-selection-actions");
    selectionActions.hidden = true;
    const deleteSelectedBtn = el("button", "Delete (0)", "erp-mail-chatter-delete-selected erp-chatter-btn");
    deleteSelectedBtn.type = "button";
    const discardSelectionBtn = el("button", "Discard selection", "erp-mail-chatter-discard-selection erp-chatter-btn");
    discardSelectionBtn.type = "button";
    selectionActions.append(deleteSelectedBtn, discardSelectionBtn);

    filesToolbar.append(attachFilesBtn, ...(uploadNote ? [uploadNote] : []), selectFilesBtn, selectionActions);
    const filesList = el("div", undefined, "erp-mail-chatter-files-list");
    filesPanel.append(filesToolbar, filesList);

    const statusArea = el("div", undefined, "erp-mail-chatter-status");
    this.statusArea = statusArea;
    const bodyArea = el("div", undefined, "erp-mail-chatter-body");
    // The composer sits right under the button row, above the planned activities, files and thread (as in the reference).
    const composerSlot = el("div", undefined, "erp-mail-chatter-composer");
    // The error line sits directly after the composer, before the activities, the files and the thread, next to the control that failed.
    composerSlot.append(statusArea);
    const header = el("div", undefined, "erp-mail-chatter-header");
    const tools = el("div", undefined, "erp-mail-chatter-tools");
    if (options.composeEmail && options.recordId !== undefined) {
      const email = el("button", String((options.translate ?? defaultTranslate)("Email…")), "erp-chatter-btn");
      email.type = "button";
      email.setAttribute("aria-label", String((options.translate ?? defaultTranslate)("Compose external email")));
      email.addEventListener("click", options.composeEmail);
      tools.append(email);
    }
    // Reserved for the planned-activities card: rendered only once the client pieces for activities exist.
    const activitiesSlot = el("div", undefined, "erp-mail-chatter-activities");
    activitiesSlot.hidden = true;
    // Placeholder rows while the schema and the first page load; a failure or the mounted thread replaces them.
    const skeleton = el("div", undefined, "erp-mail-skeleton");
    skeleton.setAttribute("aria-hidden", "true");
    for (let i = 0; i < 3; i++) skeleton.append(el("div", undefined, "erp-mail-skeleton-row"));
    bodyArea.append(skeleton);
    if (!chat) this.followers = new Followers({
      rpc: options.rpc,
      store,
      model: options.model,
      recordId: options.recordId,
      ...(options.uid !== undefined ? { uid: options.uid } : {}),
      ...(options.reloadOnFollower && options.reloadForm ? { onChange: options.reloadForm } : {}),
      ...(options.translate ? { translate: options.translate } : {}),
    });
    if (options.hasActivities) {
      const tz = options.timeZone;
      this.activities = new Activities({
        rpc: options.rpc, model: options.model, recordId: options.recordId,
        ...(options.uid !== undefined ? { uid: options.uid } : {}),
        ...(options.reloadOnActivity && options.reloadForm ? { onChange: options.reloadForm } : {}),
        ...(options.translate ? { translate: options.translate } : {}),
        ...(options.locale ? { locale: options.locale } : {}),
        ...(tz ? { now: () => {
          const { year, month, day } = localToday({ tz });
          return new Date(year, month - 1, day);
        } } : {}),
        onLogged: () => pager.loadLatest(ref),
      });
      activitiesSlot.hidden = false;
      activitiesSlot.append(this.activities.element);
      tools.append(this.activities.button);
    }
    tools.append(topbarArea);
    if (this.followers) tools.append(this.followers.element);
    header.append(tools);
    const jumpLatest = el("button", "Return to latest messages", "erp-mail-jump-latest");
    jumpLatest.type = "button";
    jumpLatest.hidden = true;
    if (chat) {
      this.element.classList.add("discuss-chatter");
      this.element.append(bodyArea, jumpLatest, composerSlot);
      statusArea.setAttribute("role", "status");
      const feedback = async (action: Promise<string>) => {
        const text = await action;
        if (!this.disposed) statusArea.textContent = text;
      };
      const actions = registries.messageActions;
      actions.remove("bookmark");
      actions.add("discuss-save", { label: () => "Save message", glyph: "*", run: ({ message }) => feedback(chat.save(message.id)) }, { sequence: 80 });
      actions.add("discuss-read", { label: () => "Mark read", glyph: "✓", run: ({ message }) => feedback(chat.markRead(message.id).then(() => "Marked as read.")) }, { sequence: 81 });
      actions.add("discuss-receipts", { label: () => "Read receipts", glyph: "✓✓", run: ({ message }) => feedback(chat.receipts(message.id)) }, { sequence: 82 });
    } else this.element.append(header, composerSlot, activitiesSlot, filesPanel, bodyArea, recordFileInput);
    options.host.append(this.element);

    const clearInline = (): void => {
      if (!this.disposed) statusArea.replaceChildren();
    };

    let threadLoadAlert: HTMLElement | undefined;
    const clearThreadLoadAlert = (): void => {
      if (threadLoadAlert && threadLoadAlert.parentElement === statusArea) {
        threadLoadAlert.remove();
      }
      threadLoadAlert = undefined;
    };

    // Chatter-local failures stay in the chatter: an inline alert, never the global error dialog.
    const showInline = (err: unknown, retry?: () => void): HTMLElement | undefined => {
      if (this.disposed) return undefined;
      statusArea.replaceChildren();
      skeleton.remove();
      const alert = el("div", undefined, "erp-mail-thread-error erp-mail-chatter-error");
      alert.setAttribute("role", "alert");
      alert.append(el("span", err instanceof Error ? err.message : String(err), "erp-mail-error-message"));
      if (retry) {
        const button = el("button", "Retry", "erp-mail-retry");
        button.type = "button";
        button.addEventListener("click", () => {
          alert.remove();
          retry();
        });
        alert.append(button);
      }
      statusArea.append(alert);
      return alert;
    };

    paperclipBtn.addEventListener("click", () => {
      if (attachmentCount === 0) {
        recordFileInput.click();
      } else {
        filesPanel.hidden = !filesPanel.hidden;
        paperclipBtn.setAttribute("aria-expanded", filesPanel.hidden ? "false" : "true");
      }
    });

    attachFilesBtn.addEventListener("click", () => {
      recordFileInput.click();
    });

    recordFileInput.addEventListener("change", async () => {
      const files = Array.from(recordFileInput.files ?? []);
      recordFileInput.value = "";
      if (files.length === 0) return;
      attachFilesBtn.disabled = true;
      // Files that went through are shown even when a later one failed, or the user would upload them again.
      let attached = 0;
      const failures: unknown[] = [];
      try {
        for (const file of files) {
          await uploadFile(options.rpc, ref, "thread_attach", file, () => !this.disposed, options.context, this.#uploads.signal);
          attached++;
        }
      } catch (err) {
        failures.push(err);
      }
      if (this.disposed) return;
      if (attached > 0) {
        try { await pager.loadLatest(ref); } catch (err) { failures.push(err); }
      }
      if (this.disposed) return;
      if (failures.length) {
        showInline(failures[0]);
      } else {
        clearInline();
      }
      attachFilesBtn.disabled = false;
    });

    // One delete at a time; the buttons lock only once the user confirmed, so the keyboard focus stays on the one pressed.
    let deleting = false;
    const lockDeletes = (value: boolean): void => {
      for (const button of filesPanel.querySelectorAll<HTMLButtonElement>(".erp-mail-chatter-file-delete")) button.disabled = value;
      deleteSelectedBtn.disabled = value || selectedIds.size === 0;
    };
    const deleteAttachments = async (ids: number[], message: string, focusIndex: number, afterUnlink?: () => void): Promise<void> => {
      if (deleting) return;
      deleting = true;
      try {
        if (!options.confirm) throw new ClientError("unsupported", "Deleting attachments needs a confirmation dialog from the host");
        if (!(await options.confirm(message))) return;
        lockDeletes(true);
        await options.rpc.call("ir.attachment", "unlink", { ids }, { write: true });
        afterUnlink?.();
        await pager.loadLatest(ref);
        clearInline();
        // The list was rebuilt: focus goes to the next file's delete button, or the paperclip when none is left.
        const remaining = filesPanel.querySelectorAll<HTMLButtonElement>(".erp-mail-chatter-file-delete");
        (remaining[Math.min(focusIndex, remaining.length - 1)] ?? paperclipBtn).focus();
      } catch (err) {
        showInline(err);
      } finally {
        deleting = false;
        lockDeletes(false);
      }
    };

    const renderFilesPanel = (): void => {
      filesList.replaceChildren();
      countBadge.textContent = String(attachmentCount);
      paperclipBtn.setAttribute("aria-label", `Attachments: ${attachmentCount}`);

      const groupMap = new Map<string, AttachmentItem[]>();
      for (const item of recordAttachmentItems) {
        // Only a real checksum merges files; URL attachments have none and never group by a shared name.
        const key = item.checksum ? `sum:${item.checksum}` : `id:${item.id}`;
        const list = groupMap.get(key);
        if (list) {
          list.push(item);
        } else {
          groupMap.set(key, [item]);
        }
      }
      const groups = Array.from(groupMap.values());
      selectFilesBtn.hidden = groups.length <= 1;
      // The files the viewer shows (PDF documents and pictures), in the order of the panel: it moves between them.
      const viewable = new Map<number, ViewerFile>();
      // A row without a usable id still lists and downloads; it is only left out of the viewer.
      if (options.openFiles) for (const group of groups) {
        const first = group[0]!;
        const file = Number.isSafeInteger(first.id) && first.id > 0 ? attachmentViewerFile(first) : undefined;
        if (file) viewable.set(first.id, file);
      }
      const view = (id: number) => (event: Event): void => {
        event.preventDefault();
        const files = [...viewable.values()];
        try { options.openFiles!(files, files.indexOf(viewable.get(id)!)); } catch (err) { showInline(err); }
      };

      if (selectionMode) {
        filesToolbar.classList.add("is-selection-mode");
        selectionActions.hidden = false;
        selectFilesBtn.hidden = true;
        attachFilesBtn.hidden = true;
        deleteSelectedBtn.textContent = `Delete (${selectedIds.size})`;
        deleteSelectedBtn.disabled = selectedIds.size === 0;
      } else {
        filesToolbar.classList.remove("is-selection-mode");
        selectionActions.hidden = true;
        attachFilesBtn.hidden = false;
      }

      for (const group of groups) {
        const primary = group[0]!;
        const groupEl = el("div", undefined, "erp-mail-chatter-file-group");

        if (selectionMode) {
          const checkbox = el("input", undefined, "erp-mail-chatter-file-select") as HTMLInputElement;
          checkbox.type = "checkbox";
          const isSelected = group.some((f) => selectedIds.has(f.id));
          checkbox.checked = isSelected;
          checkbox.setAttribute("aria-label", `Select ${primary.name}`);
          checkbox.addEventListener("change", () => {
            if (checkbox.checked) {
              for (const f of group) selectedIds.add(f.id);
            } else {
              for (const f of group) selectedIds.delete(f.id);
            }
            deleteSelectedBtn.textContent = `Delete (${selectedIds.size})`;
        deleteSelectedBtn.disabled = selectedIds.size === 0;
          });
          groupEl.append(checkbox);
        }

        // A file-type icon stands in for a file without a preview and for an image that fails to load: never a broken image.
        const fileIcon = (name: "file-text" | "image"): HTMLElement => {
          const holder = el("span", undefined, "erp-mail-chatter-file-icon"); holder.setAttribute("aria-hidden", "true");
          holder.append(icon(name)); return holder;
        };
        if (primary.mimetype?.startsWith("image/")) {
          const img = el("img", undefined, "erp-mail-chatter-file-thumbnail") as HTMLImageElement;
          // Only our own content route: an attachment's stored URL may point anywhere and would be a tracking request.
          img.setAttribute("src", `/erp/content/${primary.id}`);
          img.alt = ""; // decorative: the file name link follows
          img.addEventListener("error", () => img.replaceWith(fileIcon("image")), { once: true });
          // The name link beside it is the keyboard way in; the picture is a second place to click.
          if (viewable.has(primary.id)) { img.classList.add("is-viewable"); img.addEventListener("click", view(primary.id)); }
          groupEl.append(img);
        } else groupEl.append(fileIcon("file-text"));

        const link = el("a", primary.name, "erp-mail-chatter-file-name");
        link.setAttribute("href", `/erp/content/${primary.id}?download=true`);
        link.setAttribute("download", primary.name);
        // A PDF or a picture opens in the viewer (which offers the download); the address stays for "open in a new tab".
        if (viewable.has(primary.id)) { link.removeAttribute("download"); link.setAttribute("aria-haspopup", "dialog"); link.addEventListener("click", view(primary.id)); }
        groupEl.append(link);

        if (primary.fileSize !== undefined) {
          const sizeEl = el("span", ` (${formatBytes(primary.fileSize)})`, "erp-mail-chatter-file-size");
          groupEl.append(sizeEl);
        }

        if (group.length > 1) {
          const dupBadge = el("span", ` (${group.length})`, "erp-mail-chatter-duplicate-count");
          groupEl.append(dupBadge);
        }

        if (!selectionMode) {
          const deleteBtn = el("button", "×", "erp-mail-chatter-file-delete erp-chatter-btn");
          deleteBtn.type = "button";
          deleteBtn.setAttribute("aria-label", `Delete ${primary.name}`);
          deleteBtn.addEventListener("click", () => {
            deleteAttachments(group.map((f) => f.id), `Delete "${primary.name}"?`, groups.indexOf(group)).catch((err) => showInline(err));
          });
          groupEl.append(deleteBtn);
        }

        filesList.append(groupEl);
      }
    };

    selectFilesBtn.addEventListener("click", () => {
      selectionMode = true;
      selectedIds.clear();
      renderFilesPanel();
    });

    discardSelectionBtn.addEventListener("click", () => {
      selectionMode = false;
      selectedIds.clear();
      renderFilesPanel();
    });

    deleteSelectedBtn.addEventListener("click", () => {
      if (selectedIds.size === 0) return;
      const ids = Array.from(selectedIds);
      deleteAttachments(ids, `Delete ${ids.length} selected file${ids.length === 1 ? "" : "s"}?`, 0, () => {
        selectionMode = false;
        selectedIds.clear();
      }).catch((err) => showInline(err));
    });
    const mountComponents = (): void => {
      if (this.disposed || this.composer || this.thread) return;
      const baseOptions: ThreadViewBaseOptions = {
        store,
        ref,
        registries,
        transport,
        pager,
        self: { partnerId: options.selfPartnerId ?? null },
        translate: options.translate ?? defaultTranslate,
        reportError: showInline,
        services: {
          now: () => new Date(),
          locale: "en-US",
          ...(options.timeZone ? { timeZone: options.timeZone } : {}),
          uploadLimitHint: () => attachmentLimitHint(options.rpc),
          uploadAttachment: async (file: File): Promise<AttachmentUploadResult> => {
            const uploaded = await uploadFile(options.rpc, ref, "thread_upload", file, () => !this.disposed, options.context, this.#uploads.signal);
            return {
              id: uploaded.id,
              name: uploaded.name,
              size: uploaded.size,
              mimetype: uploaded.mimetype,
            };
          },
        },
        document: doc,
      };

      this.composer = new Composer({
        ...baseOptions,
        reportError: (err) => {
          // Composer already renders its own visible alert in `.erp-mail-composer-error`; avoid
          // duplicating the same message in the chatter status area below it.
          const msg = err instanceof Error ? err.message : String(err);
          const shown = this.composer?.element.querySelector(".erp-mail-composer-error");
          if (shown && !shown.hasAttribute("hidden") && shown.textContent === msg) return;
          showInline(err);
        },
        platform: "other",
        sendOnEnter: Boolean(chat),
      });
      this.thread = new Thread({ ...baseOptions, order: chat ? "asc" : "desc" });
      skeleton.remove();
      if (chat) {
        this.composer.setKind("message");
        this.composer.field.placeholder = "Write a message…";
        composerSlot.prepend(this.composer.element);
      } else this.mountComposerChrome(header, composerSlot, this.composer, options.userName, doc);
      bodyArea.append(this.thread.element);
    };

    // Answers of overlapping loads arrive in any order: only the latest request may replace the thread state. One that
    // was overtaken settles with the newest, so whoever waited for it goes on with a thread that was read.
    let latestLoad = 0;
    let newestLoad = Promise.resolve();
    let reloadLatest = false;
    jumpLatest.addEventListener("click", () => {
      reloadLatest = true;
      void pager.loadLatest(ref).catch(error => showInline(error));
    });
    const pager: ThreadPager = {
      loadLatest: (threadRef) => (newestLoad = (async () => {
        const request = ++latestLoad;
        const fetchLatest = async (withSchema: boolean): Promise<Record<string, unknown>> => {
          const topics: Array<{ name: string; params?: Record<string, unknown> }> = [];
          if (withSchema) topics.push({ name: "schema" });
          topics.push({
            name: "thread",
            params: { model: threadRef.model, id: threadRef.id, messages: true, attachments: !chat, limit: 30 },
          });
          return requireRecord(
            await options.rpc.call("mail.store", "store_fetch", { wire: 1, topics, ...scoped }).catch((error: unknown) => {
              if (request === latestLoad) throw error;
              return {};
            }),
            "store_fetch"
          );
        };

        let res = await fetchLatest(store.generation === null);
        if (this.disposed) return;
        if (request !== latestLoad) return newestLoad;
        // An install, upgrade or uninstall that changes the threaded models gives the server a new schema
        // generation: renew the schema once; a second mismatch is refused when the payload is applied.
        let renew = false;
        const answered = payloadGeneration(res["store"]);
        if (store.generation !== null && answered !== undefined && answered !== store.generation) {
          renew = true;
          res = await fetchLatest(true);
          if (this.disposed) return;
          if (request !== latestLoad) return newestLoad;
        }
        const topicNamed = topicsOf(res);

        if (store.generation === null || renew) {
          const schemaTopic = topicNamed("schema");
          if (!schemaTopic || schemaTopic["ok"] === false || !schemaTopic["data"]) {
            throw new ClientError("server", "store_fetch answered no schema for the messaging store");
          }
          store.setSchema(typeof schemaTopic["data"] === "string" ? schemaTopic["data"] : JSON.stringify(schemaTopic["data"]));
        }

        const threadTopic = topicNamed("thread");
        if (!threadTopic) throw new ClientError("server", "store_fetch answered no thread topic");
        if (threadTopic["ok"] === false) {
          const err = threadTopic["error"] as { message?: string } | undefined;
          throw new ClientError("permission", err?.message ?? "You are not allowed to read this thread: it does not exist or you may not read it.");
        }

        // Once schema is loaded, components can safely mount
        if (store.generation !== null && (!this.composer || !this.thread)) {
          mountComponents();
        }

        const threadData = requireRecord(threadTopic["data"], "the thread topic");
        const { ids: ascending, hasOlder } = messageIdsOf(threadData["messages"], "the thread");
        const threadFacts = threadData["thread"] as Record<string, unknown> | undefined;
        const attachmentsDoc = threadData["attachments"] as Record<string, unknown> | undefined;

        const result = applyStorePayload(store, storePayloadOf(res["store"], "store_fetch"), () => {
          const held = store.windows.get(threadRef);
          if (chat && !reloadLatest && held?.ids.length && held.hasNewer) {
            jumpLatest.hidden = false;
          } else {
            // Keep the earlier, contiguous pages while reconciling deletions inside the latest page.
            const first = ascending[0];
            const keep = chat && !reloadLatest && first !== undefined && held?.ids.includes(first) && hasOlder
              ? held.ids.filter(id => id < first) : [];
            store.windows.replace(threadRef, [...keep, ...ascending], keep.length ? held!.hasOlder : hasOlder);
            jumpLatest.hidden = true;
            reloadLatest = false;
          }

          if (typeof threadFacts?.["attachment_count"] === "number") {
            attachmentCount = threadFacts["attachment_count"];
          } else if (Array.isArray(attachmentsDoc?.["attachment_ids"])) {
            attachmentCount = (attachmentsDoc["attachment_ids"] as number[]).length;
          } else {
            attachmentCount = 0;
          }

          if (Array.isArray(attachmentsDoc?.["attachment_ids"])) {
            recordAttachmentIds = attachmentsDoc["attachment_ids"] as number[];
          } else {
            recordAttachmentIds = [];
          }

          const items: AttachmentItem[] = [];
          for (const id of recordAttachmentIds) {
            const rec = store.record("ir.attachment", id) as { get(name: string): unknown };
            const name = String(rec.get("name") ?? `File #${id}`);
            const sizeVal = rec.get("file_size");
            const fileSize = typeof sizeVal === "number" ? sizeVal : undefined;
            const mimetype = String(rec.get("mimetype") ?? "");
            const checksum = String(rec.get("checksum") ?? "");
            items.push({ id, name, fileSize, mimetype, checksum });
          }
          recordAttachmentItems = items;

          renderFilesPanel();
        });
        if (result.status !== "applied") {
          throw new ClientError("server", `The thread could not be updated: the store answer was ${result.status}.`);
        }
      })()),

      loadOlder: (threadRef, before) => loadPage(threadRef, before, false),
    };
    const loadPage = async (threadRef: ThreadRef, before: number, locate: boolean): Promise<void> => {
      const res = requireRecord(
        await options.rpc.call("mail.store", "store_fetch", {
          wire: 1, ...scoped,
          topics: [
            {
              name: "thread.messages",
              params: { model: threadRef.model, id: threadRef.id, before, limit: 30 },
            },
          ],
        }),
        "store_fetch"
      );

      if (this.disposed) return;
      const messagesTopic = topicsOf(res)("thread.messages");
      if (!messagesTopic) throw new ClientError("server", "store_fetch answered no thread.messages topic");
      if (messagesTopic["ok"] === false) {
        const err = messagesTopic["error"] as { message?: string } | undefined;
        throw new ClientError("permission", err?.message ?? "You are not allowed to read this thread: it does not exist or you may not read it.");
      }

      const { ids: ascending, hasOlder } = messageIdsOf(messagesTopic["data"], "the older messages");
      const result = applyStorePayload(store, storePayloadOf(res["store"], "store_fetch"), () => {
        if (locate) {
          if (!ascending.includes(before - 1)) throw new ClientError("validation", "This message is no longer available.");
          store.windows.replace(threadRef, ascending, hasOlder, true);
        } else if (store.windows.get(threadRef)?.ids[0] === before) {
          store.windows.prependOlder(threadRef, ascending, hasOlder);
        }
        jumpLatest.hidden = !chat || !store.windows.get(threadRef)?.hasNewer;
      });
      if (result.status !== "applied") {
        throw new ClientError("server", `The older messages could not be added: the store answer was ${result.status}.`);
      }
    };
    this.#locate = async id => {
      if (!this.thread) await pager.loadLatest(ref);
      if (this.disposed) return;
      if (!this.thread?.message(id)) await loadPage(ref, id + 1, true);
      if (!this.disposed) this.thread?.focusMessage(id);
    };

    const transport: ThreadTransport = {
      post: async (threadRef: ThreadRef, postDto: ThreadPostDto): Promise<ThreadPostAnswer> => {
        const response = requireRecord(
          await options.rpc.call(
            threadRef.model,
            "thread_post",
            {
              ids: [threadRef.id],
              post: postDto, ...scoped,
            },
            { write: true }
          ),
          "thread_post"
        );

        const storePayload = storePayloadOf(response["store"], "thread_post");

        const answer = checkPostAnswer({
          message_id: Number(response["message_id"]),
          replayed: Boolean(response["replayed"]),
          store: storePayload,
        });

        // After post succeeds, reload the list (and the form if reloadOnPost is true)
        queueMicrotask(() => {
          pager.loadLatest(threadRef)
            .then(() => clearThreadLoadAlert())
            .catch((err) => { threadLoadAlert = showInline(err); });
          if (options.reloadOnPost && options.reloadForm) {
            options.reloadForm().catch((err) => showInline(err));
          }
        });

        return answer;
      },
    };

    const runInit = (): void => {
      this.activities?.load().catch((err) => showInline(err));
      pager.loadLatest(ref).then(
        () => {
          clearThreadLoadAlert();
          return this.followers?.load();
        },
        (err) => { threadLoadAlert = showInline(err, runInit); },
      );
    };

    this.#ref = ref;
    this.#pager = pager;
    runInit();
    if (options.threadSocket && typeof WebSocket === "function") {
      this.stopRealtime = watchChatterThread(ref, options.threadSocket, () => pager.loadLatest(ref), error => showInline(error));
    }
  }

  /** Focus a saved or notified message, loading one bounded historical page when necessary. */
  async focusMessage(id: number): Promise<void> {
    await this.#locate?.(id);
  }

  /** Reload the thread and attachments from the server. */
  async refresh(): Promise<void> {
    if (this.disposed || !this.#pager || !this.#ref) return;
    await this.#pager.loadLatest(this.#ref);
    await this.activities?.load();
    this.statusArea?.replaceChildren();
  }

  /**
   * Lays the composer out as the chatter's card: the post-type switch moves up into the header row, the composer
   * collapses to a one-line prompt until it is focused or a type is chosen, and `data-kind` on the chatter says
   * whether an internal note or a message to followers is being written (the note styling hangs on it).
   */
  private mountComposerChrome(header: HTMLElement, composerSlot: HTMLElement, composer: Composer, userName: string | undefined, doc: Document): void {
    const wrap = el("div", undefined, "erp-chatter-composer is-collapsed");
    const name = userName?.trim();
    if (name) {
      wrap.classList.add("has-avatar");
      wrap.append(initialsAvatar(doc, name));
    }
    wrap.append(composer.element);
    composerSlot.prepend(wrap);
    const kinds = composer.element.querySelector<HTMLElement>(".erp-mail-kinds");
    const reply = composer.element.querySelector<HTMLElement>(".erp-mail-reply");
    const field = composer.element.querySelector<HTMLTextAreaElement>("textarea");
    if (field) bindScreenActions(field, [{ id: "focus_chatter", label: "Open message composer", run: () => field.focus() }]);
    if (kinds) header.prepend(kinds);
    const expand = (on: boolean): void => { wrap.classList.toggle("is-collapsed", !on); };
    wrap.addEventListener("focusin", () => expand(true));
    kinds?.addEventListener("click", () => { expand(true); field?.focus(); });
    const maybeCollapse = (event: FocusEvent): void => {
      const to = event.relatedTarget as Node | null;
      if (to && (wrap.contains(to) || kinds?.contains(to))) return;
      if (!composer.canSend() && reply?.hidden !== false) expand(false);
    };
    wrap.addEventListener("focusout", maybeCollapse);
    kinds?.addEventListener("focusout", maybeCollapse);
    const syncKind = (): void => {
      const note = kinds?.querySelector('[data-kind="note"]')?.getAttribute("aria-pressed") === "true";
      this.element.dataset["kind"] = note ? "note" : "message";
    };
    syncKind();
    if (kinds) {
      const watch = new MutationObserver(syncKind);
      watch.observe(kinds, { attributes: true, attributeFilter: ["aria-pressed"], subtree: true });
      this.stopWatch = () => watch.disconnect();
    }
  }

  /** Dispose all components and event listeners. */
  dispose(): void {
    if (this.disposed) return;
    this.disposed = true;
    this.#uploads.abort();
    this.stopRealtime?.();
    this.stopWatch?.();
    this.followers?.dispose();
    this.activities?.dispose();
    this.composer?.dispose();
    this.thread?.dispose();
    this.element.remove();
  }
}
