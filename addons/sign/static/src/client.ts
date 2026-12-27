/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import {
  button,
  createPageFieldLayer,
  el,
  errorMessage,
  icon,
  openWorkspacePdf,
  recordFormAction,
  registerClientAction,
  relatedId,
  workspacePage,
  type ClientActionEnvironment,
  type ClientActionHandle,
  type IconName,
  type PageFieldBox,
  type PdfDocument,
} from "@erpforall/client";

import { batchFromRows } from "./batch.js";
import "./upload-request.js";

interface Field extends PageFieldBox {
  page: number;
  role: string;
  kind: string;
  required: boolean;
  options?: string[];
}
interface Recipient {
  name: string;
  email: string;
  role: string;
  sequence: number;
}
interface Source {
  id: number;
  name: string;
  attachment: number;
  fields: Field[];
}
const kinds = ["signature", "initials", "text", "date", "checkbox", "selection", "radio", "stamp"] as const;
export async function editor(env: ClientActionEnvironment): Promise<ClientActionHandle> {
  const tr = (en: string, id: string) => (env.editorLocale.lang.startsWith("id") ? id : en);
  const template = env.action.params["template"] !== undefined;
  const owner = relatedId(env.action.params[template ? "template" : "request"]),
    company = env.currentCompanyId;
  if (!owner || !company)
    throw Error(
      tr(
        "Select a saved request or template and a company.",
        "Pilih permintaan atau templat tersimpan serta perusahaan.",
      ),
    );
  // A draft can belong to any of the selected companies, not only to the first one.
  const context = { allowed_company_ids: env.activeCompanyIds ?? [company] },
    model = template ? "sign.template" : "sign.request";
  const controller = new AbortController(),
    sources: Source[] = [],
    recipients: Recipient[] = [];
  const changed = new Set<number>();
  let recipientChanged = false,
    busy = false,
    disposed = false,
    serial = 0,
    drawing: AbortController | undefined,
    pdf: PdfDocument | undefined;
  let source: Source | undefined,
    page = 1,
    zoom = 1,
    active = "",
    pendingPdf = false,
    pageReady = false,
    loading = true,
    loaded = false;
  let retryPreview: () => Promise<void>;
  const text = (label: string, value = "") => {
    const input = el("input");
    input.value = value;
    input.setAttribute("aria-label", label);
    return input;
  };
  const labelled = (label: string, control: HTMLElement) => {
    const field = el("label", undefined, "sign-control");
    field.append(el("span", label), control);
    return field;
  };
  const call = (method: string, args: Record<string, unknown>) =>
    env.rpc.call(model, method, { ids: [owner], context, ...args }, { write: true });
  const root = el("section", undefined, "sign-editor"),
    header = el("header", undefined, "sign-editor-header"),
    side = el("aside", undefined, "sign-editor-inspector"),
    viewer = el("section", undefined, "sign-editor-viewer");
  const select = el("select"),
    kind = el("select"),
    role = text(tr("Field role", "Peran bidang"), "signer"),
    choices = text(tr("Choices, comma-separated", "Pilihan, pisahkan dengan koma"));
  select.setAttribute("aria-label", tr("PDF document", "Dokumen PDF"));
  kind.setAttribute("aria-label", tr("Field type", "Jenis bidang"));
  const names: Record<string, string> = {
    signature: tr("Signature", "Tanda tangan"),
    initials: tr("Initials", "Paraf"),
    text: tr("Text", "Teks"),
    date: tr("Date", "Tanggal"),
    checkbox: tr("Checkbox", "Kotak centang"),
    selection: tr("Selection", "Pilihan"),
    radio: tr("Radio group", "Pilihan tunggal"),
    stamp: tr("Stamp", "Stempel"),
  };
  for (const k of kinds) kind.add(new Option(names[k], k));
  const required = el("input");
  required.type = "checkbox";
  required.checked = true;
  const requiredLabel = el("label", tr("Required", "Wajib"), "sign-required");
  requiredLabel.prepend(required);
  const pageLabel = el("span", undefined, "sign-page-count"),
    zoomLabel = el("span", undefined, "sign-zoom-value"),
    status = el("p", undefined, "sign-editor-status");
  status.setAttribute("role", "status");
  pageLabel.setAttribute("aria-live", "polite");
  const surface = el("div", undefined, "sign-pdf-surface"),
    canvas = el("canvas"),
    reader = el("div", undefined, "sign-pdf-scroll");
  const roleList = el("div", undefined, "sign-recipients"),
    fieldsList = el("div", undefined, "sign-field-list");
  const fieldEmpty = el("p", undefined, "sign-inspector-empty");
  const recipientsEmpty = el("p", tr("No recipients yet.", "Belum ada penerima."), "sign-inspector-empty");
  const empty = el("div", undefined, "sign-pdf-empty");
  const emptyIcon = el("span", undefined, "sign-pdf-empty-icon");
  emptyIcon.append(icon("file-text"));
  const emptyHeading = el("h2"), emptyMessage = el("p");
  empty.append(emptyIcon, emptyHeading, emptyMessage);

  const updateStatus = (message: string, failed = false) => {
    if (disposed) return;
    status.textContent = message;
    status.dataset["tone"] = failed ? "error" : "neutral";
  };

  function control(label: string, action: () => void, symbol?: IconName, options: { primary?: boolean; iconOnly?: boolean } = {}) {
    const node = button(options.iconOnly ? "" : label, action, options.primary ? "erp-button erp-button-primary" : "erp-button");
    if (symbol) node.prepend(icon(symbol));
    if (options.iconOnly) {
      node.setAttribute("aria-label", label);
      node.title = label;
      node.classList.add("sign-icon-button");
    }
    return node;
  }

  function generic(label: string, action: () => Promise<void>, symbol?: IconName, primary = false) {
    return control(label, () => env.run(async () => {
      if (busy || loading) return;
      busy = true;
      syncControls();
      try {
        await action();
      } catch (error) {
        updateStatus(errorMessage(error), true);
      } finally {
        busy = false;
        if (!disposed) syncControls();
      }
    }), symbol, { primary });
  }

  function paint() {
    const fields = source?.fields.filter((f) => f.page === page) ?? [];
    const focused = document.activeElement as HTMLElement | null;
    const focusedField = focused && fieldsList.contains(focused) ? focused.dataset["field"] : undefined;
    const canvasField = focused && layer.element.contains(focused) ? focused.dataset["field"] : undefined;
    layer.paint(fields, active);
    if (canvasField) [...layer.element.querySelectorAll<HTMLButtonElement>("button")].find((item) => item.dataset["field"] === canvasField)?.focus();
    fieldsList.replaceChildren();
    for (const f of fields) {
      const item = control("", () => selectField(f.key), "pen-tool");
      item.classList.add("sign-field-row");
      item.dataset["field"] = f.key;
      item.setAttribute("aria-pressed", String(active === f.key));
      item.append(
        el("span", names[f.kind] ?? f.kind, "sign-field-row-type"),
        el("span", f.role, "sign-field-row-role"),
      );
      fieldsList.append(item);
      if (focusedField === f.key) item.focus();
    }
    fieldEmpty.hidden = fields.length > 0;
    fieldEmpty.textContent = source
      ? tr("No fields on this page.", "Belum ada bidang di halaman ini.")
      : tr("Add a PDF before placing fields.", "Tambahkan PDF sebelum menempatkan bidang.");
    syncControls();
  }
  function selectField(key: string) {
    const value = source?.fields.find((f) => f.key === key);
    if (!value) return;
    active = key;
    kind.value = value.kind;
    role.value = value.role;
    required.checked = value.required;
    choices.value = value.options?.join(", ") ?? "";
    toggleOptions();
    paint();
  }
  function toggleOptions() {
    choicesControl.hidden = choices.hidden = !(kind.value === "selection" || kind.value === "radio");
  }
  function properties() {
    const r = role.value.trim();
    if (!/^[a-zA-Z0-9_-]{1,48}$/.test(r))
      throw Error(
        tr(
          "Enter a role using letters, numbers, dash or underscore.",
          "Isi peran dengan huruf, angka, tanda hubung, atau garis bawah.",
        ),
      );
    const options = choices.hidden ? [] : choices.value.split(",").map((x) => x.trim());
    if (
      !choices.hidden &&
      (options.length < 2 || options.some((v) => !v) || new Set(options).size !== options.length)
    )
      throw Error(tr("Enter at least two distinct choices.", "Masukkan minimal dua pilihan berbeda."));
    return { role: r, required: required.checked, kind: kind.value, options };
  }
  function add(x: number, y: number) {
    if (!source || !pageReady || pendingPdf || disposed) return;
    const f: Field = {
      ...properties(),
      key: "field_" + crypto.randomUUID().slice(0, 8),
      page,
      x: Math.max(0, Math.min(0.77, x)),
      y: Math.max(0, Math.min(0.94, y)),
      width: 0.23,
      height: 0.06,
    };
    source.fields.push(f);
    changed.add(source.id);
    active = f.key;
    paint();
  }
  const layer = createPageFieldLayer({
    label: tr("PDF fields", "Bidang PDF"),
    add(x, y) {
      try {
        add(x, y);
      } catch (error) {
        updateStatus(errorMessage(error), true);
      }
    },
    select: selectField,
    title(box) {
      const f = source?.fields.find((f) => f.key === box.key);
      return f ? (names[f.kind] ?? f.kind) + " · " + f.role : box.key;
    },
    update(key, box) {
      if (!source) return;
      const f = source.fields.find((f) => f.key === key);
      if (!f) return;
      Object.assign(f, box);
      changed.add(source.id);
      active = key;
      paint();
    },
  });
  function changeProperties() {
    if (!source || !active) return;
    const f = source.fields.find((f) => f.key === active);
    if (!f) return;
    Object.assign(f, properties());
    changed.add(source.id);
    paint();
  }
  kind.onchange = toggleOptions;
  const kindControl = labelled(tr("Field type", "Jenis bidang"), kind);
  const roleControl = labelled(tr("Field role", "Peran bidang"), role);
  const choicesControl = labelled(tr("Choices, comma-separated", "Pilihan, pisahkan dengan koma"), choices);
  choicesControl.classList.add("sign-field-options");
  toggleOptions();

  function syncControls() {
    const available = Boolean(pdf) && !pendingPdf && !loading && !busy;
    const fieldTools = available && pageReady;
    const selected = fieldTools && !!active;
    const ready = loaded && !loading && !busy;
    select.disabled = !ready || !sources.length;
    uploadButton.disabled = !ready;
    removePdfButton.disabled = !ready || !source || sources.length < 2;
    saveButton.disabled = !ready;
    if (sendButton) sendButton.disabled = !ready;
    side.inert = !ready;
    layer.element.inert = !fieldTools;
    for (const input of [kind, role, choices, required]) input.disabled = !fieldTools;
    addFieldButton.disabled = !fieldTools;
    propertyActions.hidden = !active;
    applyFieldButton.disabled = removeFieldButton.disabled = !selected;
    previousButton.disabled = !available || page <= 1;
    nextButton.disabled = !available || page >= (pdf?.pages ?? 0);
    zoomOutButton.disabled = !available || zoom <= 0.5;
    zoomInButton.disabled = !available || zoom >= 2;
    pageLabel.textContent = pdf ? page + " / " + pdf.pages : "– / –";
    zoomLabel.textContent = pdf ? Math.round(zoom * 100) + "%" : "–";
  }

  function previewState(message: string, detail = "", failed = false) {
    empty.hidden = !message;
    surface.hidden = !!message;
    emptyHeading.textContent = message;
    emptyMessage.textContent = detail;
    emptyMessage.hidden = !detail;
    retryButton.hidden = !failed;
  }

  async function draw() {
    const doc = pdf;
    if (!doc || disposed) return;
    drawing?.abort();
    const token = new AbortController();
    drawing = token;
    pendingPdf = true;
    pageReady = false;
    layer.element.hidden = true;
    syncControls();
    try {
      const target = page,
        size = await doc.size(target);
      if (token.signal.aborted || disposed) return;
      const viewport = reader.clientWidth || 720;
      const width = Math.min(820, Math.max(1, viewport - 32)) * zoom;
      const next = el("canvas");
      await doc.draw(target, next, (width / size.width) * (window.devicePixelRatio || 1), 0, token.signal);
      if (token.signal.aborted || disposed) return;
      canvas.width = next.width;
      canvas.height = next.height;
      canvas.getContext("2d")?.drawImage(next, 0, 0);
      surface.style.width = width + "px";
      surface.style.aspectRatio = size.width + "/" + size.height;
      previewState("");
      pageReady = true;
      layer.element.hidden = false;
      paint();
    } catch (error) {
      if (!token.signal.aborted && !disposed) {
        retryPreview = draw;
        previewState(tr("PDF preview unavailable", "Pratinjau PDF tidak tersedia"), errorMessage(error), true);
      }
    } finally {
      if (drawing === token) {
        pendingPdf = false;
        if (!disposed) syncControls();
      }
    }
  }

  async function view(id: number) {
    const ticket = ++serial;
    drawing?.abort();
    const old = pdf;
    pdf = undefined;
    pendingPdf = pageReady = false;
    if (old) await old.close();
    if (ticket !== serial || disposed) return;
    source = sources.find((document) => document.id === id);
    downloadLink.hidden = !source;
    if (source) downloadLink.href = "/erp/content/" + source.attachment;
    else downloadLink.removeAttribute("href");
    page = 1;
    zoom = 1;
    active = "";
    paint();
    if (!source) {
      previewState(
        tr("Add a PDF to get started", "Tambahkan PDF untuk memulai"),
        tr("Choose Add PDF to upload a document and place its signing fields.", "Pilih Tambah PDF untuk mengunggah dokumen dan menempatkan bidang tanda tangan."),
      );
      return;
    }
    previewState(tr("Opening PDF…", "Membuka PDF…"));
    try {
      const { blob } = await env.rpc.getFile("/erp/content/" + source.attachment, "application/pdf");
      if (ticket !== serial || disposed) return;
      const opened = await openWorkspacePdf(await blob.arrayBuffer());
      if (ticket !== serial || disposed) {
        await opened.close();
        return;
      }
      if (opened.pages > 1000) {
        await opened.close();
        throw Error(tr("PDF exceeds 1,000 pages.", "PDF melebihi 1.000 halaman."));
      }
      pdf = opened;
      await draw();
    } catch (error) {
      if (ticket === serial && !disposed) {
        retryPreview = () => view(id);
        previewState(tr("PDF preview unavailable", "Pratinjau PDF tidak tersedia"), errorMessage(error), true);
      }
    }
  }
  function recipientRows() {
    roleList.replaceChildren();
    recipientsEmpty.hidden = recipients.length > 0;
    recipients.forEach((r, i) => {
      const row = el("fieldset", undefined, "sign-recipient-card"),
        legend = el("legend", tr("Recipient", "Penerima") + " " + (i + 1));
      const inputs = el("div", undefined, "sign-recipient-inputs");
      row.append(legend, inputs);
      for (const [key, label] of [
        ["name", tr("Full name", "Nama lengkap")],
        ["email", tr("Email", "Email")],
        ["role", tr("Role", "Peran")],
        ["sequence", tr("Signing order", "Urutan tanda tangan")],
      ] as const) {
        const input = text(label, String(r[key]));
        input.type = key === "email" ? "email" : key === "sequence" ? "number" : "text";
        if (key === "sequence") {
          input.min = "1";
          input.max = "32";
        }
        input.oninput = () => {
          recipientChanged = true;
          if (key === "sequence") r.sequence = Number(input.value);
          else r[key] = input.value;
        };
        const wrapper = labelled(label, input);
        if (key === "name" || key === "email") wrapper.classList.add("sign-recipient-wide");
        inputs.append(wrapper);
      }
      row.append(
        control(tr("Remove recipient", "Hapus penerima"), () => {
          recipients.splice(i, 1);
          recipientChanged = true;
          recipientRows();
          const adjacent = roleList.children[Math.min(i, recipients.length - 1)];
          (adjacent?.querySelector("input") ?? addRecipientButton).focus();
        }, "trash"),
      );
      roleList.append(row);
    });
  }
  async function save(announce = true) {
    if (recipientChanged) {
      await call("erp_set_recipients", { recipients });
      recipientChanged = false;
    }
    for (const id of Array.from(changed)) {
      const doc = sources.find((s) => s.id === id);
      if (!doc) throw Error(tr("Missing draft PDF.", "PDF draf tidak ditemukan."));
      await call("erp_set_fields", { document_id: id, fields: doc.fields });
      changed.delete(id);
    }
    if (announce) updateStatus(tr("Draft saved.", "Draf tersimpan."));
  }
  const read = (m: string, domain: unknown[], fields: string[], limit: number) =>
    workspacePage(env.rpc, {
      model: m,
      domain,
      fields,
      limit,
      context,
      order: "id asc",
      signal: controller.signal,
    });
  async function load(preferred?: number) {
    const [docs, people] = await Promise.all([
      read(
        "sign.document",
        [[template ? "template_id" : "request_id", "=", owner]],
        ["name", "source_attachment_id", "fields"],
        12,
      ),
      template
        ? Promise.resolve({ records: [] })
        : read("sign.recipient", [["request_id", "=", owner]], ["name", "email", "role", "sequence"], 32),
    ]);
    if (disposed) return;
    sources.splice(0);
    select.replaceChildren();
    for (const row of docs.records) {
      const a = relatedId(row["source_attachment_id"]);
      const values = row["fields"];
      if (!a || !Array.isArray(values)) throw Error(tr("Invalid signing document.", "Dokumen tanda tangan tidak valid."));
      sources.push({
        id: row.id,
        name: String(row["name"]),
        attachment: a,
        fields: structuredClone(values) as Field[],
      });
      select.add(new Option(String(row["name"]), String(row.id)));
    }
    recipients.splice(0);
    for (const r of people.records)
      recipients.push({
        name: String(r["name"]),
        email: String(r["email"]),
        role: String(r["role"]),
        sequence: Number(r["sequence"]),
      });
    recipientRows();
    const id = preferred ?? sources[0]?.id ?? 0;
    if (!sources.length) select.add(new Option(tr("No PDFs", "Belum ada PDF"), ""));
    else select.value = String(id);
    await view(id);
  }
  select.onchange = () => env.run(() => view(Number(select.value)));
  const file = el("input");
  file.type = "file";
  file.accept = "application/pdf,.pdf";
  file.hidden = true;
  file.onchange = () =>
    env.run(async () => {
      const selected = file.files?.[0];
      if (!selected || busy || loading) return;
      busy = true;
      syncControls();
      updateStatus(tr("Uploading PDF…", "Mengunggah PDF…"));
      try {
        if (!env.csrfToken) throw Error(tr("Missing upload session.", "Sesi unggah tidak tersedia."));
        await save(false);
        const staged = await env.rpc.postAttachmentUpload(selected, env.csrfToken, controller.signal);
        const id = await call("erp_add_document", { name: selected.name, upload_id: staged.upload_id });
        await load(relatedId(id));
        updateStatus(tr("PDF added.", "PDF ditambahkan."));
      } catch (error) {
        updateStatus(errorMessage(error), true);
      } finally {
        file.value = "";
        busy = false;
        if (!disposed) syncControls();
      }
    });
  const uploadButton = control(tr("Add PDF", "Tambah PDF"), () => file.click(), "plus");
  const removePdfButton = generic(tr("Remove PDF", "Hapus PDF"), async () => {
    const removed = source;
    if (!removed) return;
    const answer = await env.messages.dialogs.confirm({
      title: tr("Remove PDF", "Hapus PDF"),
      message: tr(
        `Remove “${removed.name}” and the fields placed on it?`,
        `Hapus “${removed.name}” beserta bidang yang ditempatkan di dalamnya?`,
      ),
      confirmLabel: tr("Remove", "Hapus"),
      cancelLabel: tr("Keep", "Batal"),
      destructive: true,
    }).result;
    if (answer !== "confirm" || disposed) return;
    await save(false);
    await call("erp_remove_document", { document_id: removed.id });
    await load();
    updateStatus(tr("PDF removed.", "PDF dihapus."));
  }, "trash");
  const saveButton = generic(tr("Save draft", "Simpan draf"), () => save(), "save", template);
  const sendButton = template ? undefined : generic(
    tr("Send for signature", "Kirim untuk ditandatangani"),
    async () => {
      updateStatus(tr("Sending for signature…", "Mengirim untuk ditandatangani…"));
      await save(false);
      await call("action_send", {});
      await env.open(recordFormAction(model, owner, tr("Signing request", "Permintaan tanda tangan")));
    },
    "send",
    true,
  );
  const documentControls = el("div", undefined, "sign-document-controls");
  documentControls.append(labelled(tr("PDF document", "Dokumen PDF"), select), file, uploadButton, removePdfButton);
  const draftActions = el("div", undefined, "sign-draft-actions");
  draftActions.append(saveButton);
  if (sendButton) draftActions.append(sendButton);
  header.append(documentControls, draftActions);

  const tools = el("div", undefined, "sign-viewer-tools");
  const downloadLabel = tr("Download PDF", "Unduh PDF");
  const downloadLink = el("a", undefined, "erp-button sign-icon-button");
  downloadLink.append(icon("download"));
  downloadLink.setAttribute("aria-label", downloadLabel);
  downloadLink.title = downloadLabel;
  downloadLink.download = "";
  downloadLink.hidden = true;
  const pages = el("div", undefined, "sign-toolbar-group"), magnification = el("div", undefined, "sign-toolbar-group");
  pages.setAttribute("role", "group");
  pages.setAttribute("aria-label", tr("Page navigation", "Navigasi halaman"));
  magnification.setAttribute("role", "group");
  magnification.setAttribute("aria-label", tr("Zoom", "Perbesaran"));
  const adjustPage = (delta: number) => {
    if (!pdf || pendingPdf || page + delta < 1 || page + delta > pdf.pages) return;
    page += delta;
    active = "";
    env.run(draw);
  };
  const adjustZoom = (delta: number) => {
    if (!pdf || pendingPdf) return;
    zoom = Math.max(0.5, Math.min(2, zoom + delta));
    env.run(draw);
  };
  const previousButton = control(tr("Previous page", "Halaman sebelumnya"), () => adjustPage(-1), "chevron-left", { iconOnly: true });
  const nextButton = control(tr("Next page", "Halaman berikutnya"), () => adjustPage(1), "chevron-right", { iconOnly: true });
  const zoomOutButton = control(tr("Zoom out", "Perkecil"), () => adjustZoom(-0.25), "zoom-out", { iconOnly: true });
  const zoomInButton = control(tr("Zoom in", "Perbesar"), () => adjustZoom(0.25), "zoom-in", { iconOnly: true });
  pages.append(previousButton, pageLabel, nextButton);
  magnification.append(zoomOutButton, zoomLabel, zoomInButton);
  magnification.append(downloadLink);
  tools.append(pages, magnification);
  const retryButton = control(tr("Retry preview", "Ulangi pratinjau"), () => env.run(() => retryPreview()), "refresh-cw");
  retryButton.hidden = true;
  empty.append(retryButton);
  surface.append(canvas, layer.element);
  reader.tabIndex = 0;
  reader.setAttribute("aria-label", tr("PDF preview", "Pratinjau PDF"));
  reader.setAttribute("role", "region");
  reader.append(surface, empty);
  viewer.append(tools, reader);

  const fieldPanel = el("section", undefined, "sign-inspector-panel");
  const fieldHeader = el("div", undefined, "sign-inspector-header");
  const fieldTitle = el("h2", tr("Fields", "Bidang"));
  const addFieldButton = generic(tr("Add field", "Tambah bidang"), async () => add(0.1, 0.1), "plus");
  fieldHeader.append(fieldTitle, addFieldButton);
  const propertiesPanel = el("div", undefined, "sign-field-properties");
  propertiesPanel.append(kindControl, roleControl, choicesControl, requiredLabel);
  const propertyActions = el("div", undefined, "sign-inspector-actions");
  const applyFieldButton = generic(tr("Update field", "Perbarui bidang"), async () => changeProperties());
  const removeFieldButton = control(tr("Remove field", "Hapus bidang"), () => {
    if (!source || !active) return;
    source.fields = source.fields.filter((field) => field.key !== active);
    active = "";
    changed.add(source.id);
    paint();
    addFieldButton.focus();
  }, "trash", { iconOnly: true });
  propertyActions.append(applyFieldButton, removeFieldButton);
  fieldPanel.append(
    fieldHeader, propertiesPanel, propertyActions, fieldsList, fieldEmpty,
    el(
      "p",
      tr(
        "Click the PDF to place a field. Use arrow keys to move it, or Shift and arrows to resize.",
        "Klik PDF untuk menempatkan bidang. Gunakan panah untuk memindahkan atau Shift dan panah untuk mengubah ukuran.",
      ),
      "sign-inspector-hint",
    ),
  );
  side.append(fieldPanel);

  const addRecipientButton = control(tr("Add recipient", "Tambah penerima"), () => {
    const next = recipients.length + 1;
    const sequence = Math.max(0, ...recipients.map((recipient) => recipient.sequence)) + 1;
    // Share role names with the fields authored for this request before inventing a new role.
    const roles = new Set(recipients.map((recipient) => recipient.role));
    let fallback = next === 1 ? "signer" : "signer_" + next;
    for (let number = next + 1; roles.has(fallback); number++) fallback = "signer_" + number;
    const fieldRole = sources.flatMap((document) => document.fields).find((field) => !roles.has(field.role))?.role;
    recipients.push({ name: "", email: "", role: fieldRole ?? fallback, sequence });
    recipientChanged = true;
    recipientRows();
    roleList.lastElementChild?.querySelector("input")?.focus();
  }, "plus");
  if (!template) {
    const panel = el("section", undefined, "sign-inspector-panel");
    const heading = el("div", undefined, "sign-inspector-header");
    heading.append(el("h2", tr("Recipients", "Penerima")), addRecipientButton);
    panel.append(heading, roleList, recipientsEmpty);
    side.append(panel);
  }
  if (template) {
    const panel = el("details", undefined, "sign-inspector-panel sign-batch-panel"),
      caption = el("summary", tr("Prepare a batch", "Siapkan permintaan massal"));
    const instructions = el(
      "p",
      tr(
        "Paste five spreadsheet columns per recipient in this order — request, name, email, role, signing order. Repeat the request name for additional signers.",
        "Tempel lima kolom per penerima dengan urutan permintaan, nama, email, peran, dan urutan tanda tangan. Ulangi nama permintaan untuk penerima berikutnya.",
      ),
    );
    const rows = el("textarea");
    rows.rows = 6;
    rows.setAttribute("aria-label", tr("Recipient rows", "Baris penerima"));
    const days = text(tr("Validity in days", "Masa berlaku (hari)"), "30");
    days.type = "number";
    days.min = "1";
    days.max = "90";
    const result = el("ul");
    result.setAttribute("aria-live", "polite");
    async function batch(send: boolean) {
      const requests = batchFromRows(rows.value, Number(days.value));
      await save(false);
      const data = await call("erp_prepare_batch", { requests, send });
      if (!Array.isArray(data)) throw Error("Invalid batch response.");
      result.replaceChildren();
      const failed = new Set<string>();
      for (const record of data) {
        const r = requests[Number(record.row) - 1];
        if (!r) throw Error("Invalid batch row.");
        const line = el("li");
        if (record.status === "refused") {
          failed.add(r.name);
          line.textContent = r.name + " · " + String(record.message);
        } else
          line.append(
            control(r.name + " · " + (record.status === "sent" ? tr("Sent", "Terkirim") : tr("Draft", "Draf")), () =>
              env.run(() =>
                env.open(recordFormAction("sign.request", record.request, tr("Signing request", "Permintaan tanda tangan"))),
              ),
            ),
          );
        result.append(line);
      }
      rows.value = rows.value
        .split(/\r?\n/)
        .filter((line) => failed.has(line.split("\t")[0]?.trim() ?? ""))
        .join("\n");
    }
    const batchActions = el("div", undefined, "sign-inspector-actions");
    batchActions.append(
      generic(tr("Create batch drafts", "Buat draf massal"), () => batch(false)),
      generic(tr("Send invitations", "Kirim undangan"), () => batch(true), "send", true),
    );
    panel.append(
      caption, instructions,
      labelled(tr("Recipient rows", "Baris penerima"), rows),
      labelled(tr("Validity in days", "Masa berlaku (hari)"), days),
      batchActions, result,
    );
    side.append(panel);
  }
  root.append(header, status, viewer, side);
  env.host.append(root);
  async function initialLoad() {
    loading = true;
    syncControls();
    previewState(tr("Loading documents…", "Memuat dokumen…"));
    try {
      await load();
      loaded = true;
    } catch (error) {
      retryPreview = initialLoad;
      previewState(tr("Could not load documents", "Dokumen gagal dimuat"), errorMessage(error), true);
    } finally {
      loading = false;
      if (!disposed) syncControls();
    }
  }
  let previousWidth = reader.clientWidth;
  const resize = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(([entry]) => {
    const width = entry?.contentRect.width;
    if (!width || width === previousWidth || disposed) return;
    previousWidth = width;
    if (pdf) env.run(draw);
  });
  resize?.observe(reader);
  await initialLoad();
  return {
    edits: {
      busy: () => busy,
      dirty: () => recipientChanged || !!changed.size,
      save,
      discard() {
        changed.clear();
        recipientChanged = false;
        env.run(initialLoad);
      },
    },
    dispose() {
      disposed = true;
      serial++;
      controller.abort();
      resize?.disconnect();
      drawing?.abort();
      if (pdf) void pdf.close().catch((e) => env.notice(errorMessage(e)));
      root.remove();
    },
  };
}
registerClientAction("sign.editor", { create: editor });
