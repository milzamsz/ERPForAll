// SPDX-License-Identifier: MIT OR Apache-2.0
"use strict";

function takeInvitation() {
  const token = location.hash.slice(1);
  if (location.hash) history.replaceState(history.state, "", location.pathname);
  return /^[1-9]\d{0,18}\.[A-Za-z0-9_-]{43}$/.test(token) ? token : "";
}
let invitation = takeInvitation();
let lifecycle = new AbortController();
const MAX_MARK_VALUES_BYTES = 2 * 1024 * 1024;
const PNG_PREFIX = "data:image/png;base64,";

const messages = {
  en: {
    language: "Language", title: "Sign documents", verifyTitle: "Verify your identity",
    verifyIntro: "Request a six-digit code sent to the invited email address.",
    sendCode: "Send code", resend: "Resend code", code: "Verification code",
    verifyCode: "Verify code", documents: "Documents", consent: "I agree to sign these documents electronically.",
    submit: "Sign and submit", refresh: "Check status", decline: "Decline request",
    declineReason: "Reason for declining", confirmDecline: "Confirm decline",
    loading: "Checking your signing link…", sending: "Requesting a verification code…",
    verifying: "Verifying the code…", codeSent: "Code requested. Check your email.",
    badCode: "That code is incorrect. Check the email and try again.",
    expired: "That code expired. Request a new code.",
    invalidLink: "This signing link is unavailable. Open the original invitation or ask the sender for a new link.",
    failed: "The request could not be completed. Try again.",
    invalid: "Check your entries and try again.",
    signed: "Your signature was submitted. The signed documents will appear here when the request is complete.",
    completed: "The signing request is complete. Download the signed documents below.",
    declined: "The signing request was declined.",
    review: "Review each PDF and complete your fields before submitting.",
    preview: "Review PDF", hidePdf: "Hide PDF", savePdf: "Download PDF", saveSigned: "Download signed PDF",
    previewFallback: "If your browser cannot display the PDF, download it to review.",
    noDocuments: "This request has no documents.", sign: "Submitting your signature…",
    declineProgress: "Declining the request…", checking: "Checking document status…",
    page: "Page", required: "Required", optional: "Optional", choose: "Choose an option",
    signature: "Signature", initials: "Initials", stamp: "Stamp", text: "Text",
    date: "Date", checkbox: "Checkbox", selection: "Selection", radio: "Choice",
    method: "Mark method", typeMark: "Type", draw: "Draw", upload: "Upload PNG",
    typed: "Text for the mark", drawHint: "Draw with a finger, stylus, or mouse. You can also type or upload a PNG.",
    png: "PNG file", clear: "Clear drawing", missingMark: "Enter a mark or choose a different method.",
    badMark: "Choose a PNG file.", tooLarge: "The total size of the signing marks exceeds 2 MiB.",
    refused: "Nothing was submitted: an entry does not fit in its place on the PDF. Shorten long texts and submit again. If that does not help, contact the sender.",
  },
  id: {
    language: "Bahasa", title: "Tanda tangani dokumen", verifyTitle: "Verifikasi identitas",
    verifyIntro: "Minta kode enam digit yang akan dikirim ke alamat email undangan.",
    sendCode: "Kirim kode", resend: "Kirim ulang kode", code: "Kode verifikasi",
    verifyCode: "Verifikasi kode", documents: "Dokumen", consent: "Saya setuju menandatangani dokumen ini secara elektronik.",
    submit: "Tanda tangani dan kirim", refresh: "Periksa status", decline: "Tolak permintaan",
    declineReason: "Alasan penolakan", confirmDecline: "Konfirmasi penolakan",
    loading: "Memeriksa tautan tanda tangan…", sending: "Meminta kode verifikasi…",
    verifying: "Memverifikasi kode…", codeSent: "Kode telah diminta. Periksa email Anda.",
    badCode: "Kode salah. Periksa email dan coba lagi.",
    expired: "Kode sudah kedaluwarsa. Minta kode baru.",
    invalidLink: "Tautan ini tidak tersedia. Buka undangan asli atau minta tautan baru kepada pengirim.",
    failed: "Permintaan gagal diproses. Coba lagi.",
    invalid: "Periksa isian Anda dan coba lagi.",
    signed: "Tanda tangan Anda telah dikirim. Dokumen bertanda tangan akan tersedia di sini setelah permintaan selesai.",
    completed: "Permintaan tanda tangan telah selesai. Unduh dokumen bertanda tangan di bawah ini.",
    declined: "Permintaan tanda tangan telah ditolak.",
    review: "Tinjau setiap PDF dan isi kolom Anda sebelum mengirim.",
    preview: "Tinjau PDF", hidePdf: "Sembunyikan PDF", savePdf: "Unduh PDF", saveSigned: "Unduh PDF bertanda tangan",
    previewFallback: "Jika peramban tidak dapat menampilkan PDF, unduh untuk meninjaunya.",
    noDocuments: "Permintaan ini tidak memiliki dokumen.", sign: "Mengirim tanda tangan…",
    declineProgress: "Menolak permintaan…", checking: "Memeriksa status dokumen…",
    page: "Halaman", required: "Wajib", optional: "Opsional", choose: "Pilih opsi",
    signature: "Tanda tangan", initials: "Paraf", stamp: "Stempel", text: "Teks",
    date: "Tanggal", checkbox: "Kotak centang", selection: "Pilihan", radio: "Opsi",
    method: "Cara mengisi tanda", typeMark: "Ketik", draw: "Gambar", upload: "Unggah PNG",
    typed: "Teks tanda", drawHint: "Gambar dengan jari, pena, atau tetikus. Anda juga dapat mengetik atau mengunggah PNG.",
    png: "Berkas PNG", clear: "Hapus gambar", missingMark: "Isi tanda atau pilih cara lain.",
    badMark: "Pilih berkas PNG.", tooLarge: "Ukuran total tanda melebihi 2 MiB.",
    refused: "Belum ada yang dikirim: salah satu isian tidak muat pada tempatnya di PDF. Persingkat teks yang panjang lalu kirim lagi. Jika tetap gagal, hubungi pengirim.",
  },
};

const $ = (id) => document.getElementById(id);
const node = (tag, properties = {}) => Object.assign(document.createElement(tag), properties);
const language = $("language");
const preferred = navigator.languages.find((value) => /^(id|en)(-|$)/i.test(value));
language.value = preferred?.slice(0, 2).toLowerCase() || "en";
const t = (key) => messages[language.value][key];
const label = (element, key) => {
  element.dataset.label = key;
  element.textContent = t(key);
  return element;
};
const named = (tag, key, properties) => label(node(tag, properties), key);
const action = (key, className = "secondary") => named("button", key, { type: "button", className });

let session = "";
let detail;
let isDeclined = false;
let working = false;
let controls = [];
const previews = new Map();

function updateTitle() {
  $("title").textContent = detail?.request || t("title");
  document.title = `${$("title").textContent} · ERPForAll`;
  $("intro").textContent = detail?.status === "ready" && !isDeclined
    ? [detail.recipient, t("review")].filter(Boolean).join(" · ") : (detail?.recipient || "");
}

function applyLanguage() {
  document.documentElement.lang = language.value;
  for (const element of document.querySelectorAll("[data-label]")) label(element, element.dataset.label);
  for (const element of document.querySelectorAll("[data-page]")) {
    element.textContent = `${t("page")} ${element.dataset.page} · ${t(element.dataset.required)}`;
  }
  updateTitle();
}

function message(kind, key) {
  const element = $(kind);
  if (key) label(element, key);
  else {
    delete element.dataset.label;
    element.textContent = "";
  }
}

function problem(key) {
  message("status");
  message("error", key);
}

class RequestError extends Error {
  constructor(status) {
    super("Signing request failed");
    this.status = status;
  }
}

async function call(action, token = session) {
  const response = await fetch("/erp/sign/action", {
    method: "POST", credentials: "omit", cache: "no-store", redirect: "error",
    mode: "same-origin", referrerPolicy: "no-referrer",
    headers: { "Content-Type": "application/json", Authorization: `Bearer ${token}` },
    signal: lifecycle.signal,
    body: JSON.stringify(action),
  });
  if (!response.ok) throw new RequestError(response.status);
  return response;
}

async function request(action, token) {
  return (await call(action, token)).json();
}

function failure(error) {
  problem(error.status === 404 ? "invalidLink" : error.status === 422 ? "invalid" : "failed");
}

async function run(button, status, execute) {
  if (working) return;
  const current = lifecycle;
  working = true;
  button.disabled = true;
  message("error");
  if (status) message("status", status);
  try { await execute(current.signal); }
  catch (error) { if (!current.signal.aborted) failure(error); }
  finally {
    if (!current.signal.aborted) {
      working = false;
      button.disabled = false;
    }
  }
}

function saveBlob(url, filename) {
  const link = node("a", { href: url, download: filename });
  document.body.append(link);
  link.click();
  link.remove();
}

async function pdfUrl(file, kind) {
  const response = await call({ action: kind, document_id: file.id });
  if (response.headers.get("content-type")?.split(";")[0] !== "application/pdf") {
    throw new Error("Expected a PDF response");
  }
  return URL.createObjectURL(await response.blob());
}

function clearPreviews() {
  for (const url of previews.values()) URL.revokeObjectURL(url);
  previews.clear();
}

function documentPanel(file, ready, completed) {
  const article = node("article", { className: "document" });
  const header = node("div", { className: "document-head" });
  header.append(node("h3", { textContent: file.name }));
  article.append(header);
  if (completed) {
    const button = action("saveSigned");
    button.addEventListener("click", () => run(button, null, async () => {
      const url = await pdfUrl(file, "download");
      saveBlob(url, file.name);
      setTimeout(() => URL.revokeObjectURL(url), 30_000);
    }));
    header.append(button);
  }
  if (!ready) return article;
  const button = action("preview");
  const preview = node("div", { className: "preview", hidden: true, id: `preview-${file.id}` });
  button.setAttribute("aria-expanded", "false");
  button.setAttribute("aria-controls", preview.id);
  header.append(button);
  article.append(preview);
  button.addEventListener("click", () => run(button, null, async () => {
    if (preview.hidden && !previews.has(file.id)) {
      const url = await pdfUrl(file, "source");
      previews.set(file.id, url);
      const download = named("a", "savePdf", { className: "action secondary", href: url, download: file.name });
      const frame = node("iframe", { title: file.name, src: url, referrerPolicy: "no-referrer" });
      preview.append(frame, named("p", "previewFallback", { className: "hint" }), download);
    }
    preview.hidden = !preview.hidden;
    button.setAttribute("aria-expanded", String(!preview.hidden));
    label(button, preview.hidden ? "preview" : "hidePdf");
  }));
  if (Array.isArray(file.fields) && file.fields.length) {
    const fields = node("div", { className: "fields" });
    for (const field of file.fields) fields.append(signingField(field));
    article.append(fields);
  }
  return article;
}

function renderDetail(next, focus = false) {
  if (!["ready", "signed", "completed"].includes(next.status) || !Array.isArray(next.documents)) {
    throw new Error("Invalid signing details");
  }
  detail = next;
  clearPreviews();
  controls = [];
  const ready = detail.status === "ready";
  const documents = $("documents");
  documents.replaceChildren(...detail.documents.map((file) => documentPanel(file, ready, detail.status === "completed")));
  if (!detail.documents.length) documents.append(named("p", "noDocuments"));
  $("verification").hidden = true;
  $("work").hidden = false;
  $("submit-section").hidden = !ready || !detail.documents.length;
  $("decline").hidden = !ready;
  $("refresh").hidden = detail.status !== "signed";
  message("status", ready ? null : detail.status);
  $("consent").checked = false;
  updateTitle();
  if (focus) $("work-title").focus();
}

function option(value, title) {
  return node("option", { value, textContent: title });
}

function pageInfo(field) {
  const info = node("p", { className: "page-info" });
  info.dataset.page = String(field.page);
  info.dataset.required = field.required ? "required" : "optional";
  info.textContent = `${t("page")} ${field.page} · ${t(info.dataset.required)}`;
  return info;
}

function signingField(field) {
  const section = node("fieldset", { className: "field" });
  const id = `field-${controls.length}`;
  const legend = named("legend", field.kind);
  const info = pageInfo(field);
  info.id = `${id}-page`;
  section.setAttribute("aria-describedby", info.id);
  section.append(legend, info);

  let read;
  if (["signature", "initials", "stamp"].includes(field.kind)) {
    read = markField(section, id, field);
  } else if (field.kind === "radio") {
    const options = (field.options || []).map((value) => {
      const input = node("input", { type: "radio", name: id, value, required: field.required });
      const choice = node("label", { className: "choice" });
      choice.append(input, node("span", { textContent: value }));
      section.append(choice);
      return input;
    });
    read = () => options.find((input) => input.checked)?.value;
  } else if (field.kind === "checkbox") {
    const input = node("input", { type: "checkbox", id, required: field.required });
    const choice = node("label", { className: "choice", htmlFor: id });
    choice.append(input, named("span", field.required ? "required" : "optional"));
    section.append(choice);
    read = () => input.checked ? "true" : undefined;
  } else {
    const input = field.kind === "selection"
      ? node("select", { id, required: field.required })
      : field.kind === "date"
        ? node("input", { id, type: "date", required: field.required })
        : node("textarea", { id, required: field.required, maxLength: 4096, rows: 2 });
    if (field.kind === "selection") {
      input.append(named("option", "choose", { value: "" }));
      for (const value of field.options || []) input.append(option(value, value));
    }
    legend.replaceChildren(named("label", field.kind, { htmlFor: id }));
    delete legend.dataset.label;
    section.append(input);
    read = () => input.value.trim() || undefined;
  }
  controls.push({ key: field.key, read });
  return section;
}

function typedMark(value) {
  const canvas = node("canvas", { width: 640, height: 160 });
  const context = canvas.getContext("2d");
  context.fillStyle = "#172727";
  context.font = "italic 80px Georgia, serif";
  context.textBaseline = "middle";
  context.fillText(value, 18, 80, 604);
  return canvas.toDataURL("image/png");
}

function drawingPad(canvas) {
  const context = canvas.getContext("2d");
  context.lineWidth = 4;
  context.lineCap = "round";
  context.lineJoin = "round";
  context.strokeStyle = "#172727";
  let pointer;
  let previous;
  let ink = false;
  function position(event) {
    const rect = canvas.getBoundingClientRect();
    return [(event.clientX - rect.left) * canvas.width / rect.width,
      (event.clientY - rect.top) * canvas.height / rect.height];
  }
  function draw(event) {
    if (event.pointerId !== pointer) return;
    const current = position(event);
    context.beginPath();
    context.moveTo(...previous);
    context.lineTo(current[0] + .01, current[1]);
    context.stroke();
    previous = current;
    ink = true;
  }
  canvas.addEventListener("pointerdown", (event) => {
    if (pointer !== undefined || event.button !== 0) return;
    pointer = event.pointerId;
    previous = position(event);
    canvas.setPointerCapture(pointer);
    draw(event);
  });
  canvas.addEventListener("pointermove", draw);
  for (const type of ["pointerup", "pointercancel", "lostpointercapture"]) {
    canvas.addEventListener(type, (event) => {
      if (event.pointerId === pointer) pointer = undefined;
    });
  }
  return {
    clear() { context.clearRect(0, 0, canvas.width, canvas.height); ink = false; },
    value() { return ink ? canvas.toDataURL("image/png") : undefined; },
  };
}

async function pngValue(file) {
  const bytes = new Uint8Array(await file.arrayBuffer());
  const png = [137, 80, 78, 71, 13, 10, 26, 10];
  if (bytes.length < 33 || !png.every((byte, index) => bytes[index] === byte)) throw new Error("badMark");
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(reader.result);
    reader.onerror = reject;
    reader.readAsDataURL(new Blob([bytes], { type: "image/png" }));
  });
}

function markField(section, id, field) {
  const mode = node("select", { id: `${id}-mode` });
  mode.append(named("option", "typeMark", { value: "type" }),
    named("option", "draw", { value: "draw" }), named("option", "upload", { value: "upload" }));
  section.append(named("label", "method", { htmlFor: mode.id }), mode);

  const typePanel = node("div", { className: "mark-input" });
  const typed = node("input", { id, type: "text", maxLength: 80, autocomplete: "off" });
  typePanel.append(named("label", "typed", { htmlFor: typed.id }), typed);

  const drawPanel = node("div", { className: "mark-input" });
  const canvas = node("canvas", { className: "mark-pad", width: 480, height: 150 });
  canvas.setAttribute("aria-hidden", "true");
  const clear = action("clear");
  const pad = drawingPad(canvas);
  clear.addEventListener("click", () => pad.clear());
  drawPanel.append(named("p", "drawHint", { className: "hint" }), canvas, clear);

  const uploadPanel = node("div", { className: "mark-input" });
  const upload = node("input", { id: `${id}-file`, type: "file", accept: "image/png,.png" });
  uploadPanel.append(named("label", "png", { htmlFor: upload.id }), upload);
  section.append(typePanel, drawPanel, uploadPanel);

  function selectMode() {
    typePanel.hidden = mode.value !== "type";
    drawPanel.hidden = mode.value !== "draw";
    uploadPanel.hidden = mode.value !== "upload";
    typed.required = field.required && !typePanel.hidden;
    upload.required = field.required && !uploadPanel.hidden;
  }
  if (field.kind === "stamp") mode.value = "upload";
  mode.addEventListener("change", selectMode);
  selectMode();

  return async () => {
    if (mode.value === "type") return typed.value.trim() ? typedMark(typed.value.trim()) : undefined;
    if (mode.value === "draw") {
      const value = pad.value();
      if (!value && field.required) {
        mode.focus();
        throw new Error("missingMark");
      }
      return value;
    }
    const file = upload.files[0];
    if (!file) return undefined;
    if (PNG_PREFIX.length + Math.ceil(file.size / 3) * 4 > MAX_MARK_VALUES_BYTES) {
      upload.focus();
      throw new Error("tooLarge");
    }
    return pngValue(file);
  };
}

async function start() {
  if (!invitation) return problem("invalidLink");
  const current = lifecycle;
  message("status", "loading");
  try {
    const reply = await request({ action: "preview" }, invitation);
    if (current.signal.aborted) return;
    if (reply.status !== "verification_required") throw new Error("Invalid preview");
    message("status");
    $("verification").hidden = false;
  } catch (error) { if (!current.signal.aborted) failure(error); }
}

language.addEventListener("change", applyLanguage);
$("request-code").addEventListener("click", (event) => {
  const button = event.currentTarget;
  return run(button, "sending", async () => {
    const result = await request({ action: "request_code" }, invitation);
    if (result.status !== "code_requested") throw new Error("Invalid code response");
    message("status", "codeSent");
    $("code-form").hidden = false;
    label(button, "resend");
    $("code").focus();
  });
});
$("code-form").addEventListener("submit", (event) => {
  event.preventDefault();
  return run(event.submitter, "verifying", async () => {
    const reply = await request({ action: "verify_code", code: $("code").value }, invitation);
    if (reply.status === "invalid_code" || reply.status === "code_expired") {
      problem(reply.status === "invalid_code" ? "badCode" : "expired");
      if (reply.status === "invalid_code") $("code").select();
      else $("request-code").focus();
      return;
    }
    if (reply.status !== "verified" || !/^[1-9]\d{0,18}\.[A-Za-z0-9_-]{43}$/.test(reply.session)) {
      throw new Error("Invalid verification response");
    }
    session = reply.session;
    $("code").value = "";
    renderDetail(await request({ action: "detail" }), true);
  });
});
$("sign-form").addEventListener("submit", (event) => {
  event.preventDefault();
  return run(event.submitter, "sign", async (signal) => {
    const values = Object.create(null);
    const encoder = new TextEncoder();
    let length = 0;
    for (const control of controls) {
      let value;
      try { value = await control.read(); }
      catch (error) {
        return problem(Object.hasOwn(messages[language.value], error.message) ? error.message : "invalid");
      }
      if (signal.aborted) return;
      if (value === undefined) continue;
      length += encoder.encode(value).length;
      if (length > MAX_MARK_VALUES_BYTES) return problem("tooLarge");
      values[control.key] = value;
    }
    const reply = await request({ action: "submit", consent: $("consent").checked, values });
    if (reply.status === "value_refused") return problem("refused");
    if (reply.status !== "signed") throw new Error("Invalid signing response");
    renderDetail({ ...detail, status: "signed" }, true);
  });
});
$("refresh").addEventListener("click", (event) => run(event.currentTarget, "checking", async () => {
  renderDetail(await request({ action: "detail" }), true);
}));
$("decline-form").addEventListener("submit", (event) => {
  event.preventDefault();
  return run(event.submitter, "declineProgress", async () => {
    const reply = await request({ action: "decline", reason: $("decline-reason").value.trim() });
    if (reply.status !== "declined") throw new Error("Invalid decline response");
    isDeclined = true;
    $("work").hidden = true;
    clearPreviews();
    session = "";
    message("status", "declined");
    updateTitle();
    $("title").focus();
  });
});
window.addEventListener("pagehide", (event) => { if (!event.persisted) clearPreviews(); });
window.addEventListener("hashchange", () => {
  if (!location.hash) return;
  invitation = takeInvitation();
  lifecycle.abort();
  lifecycle = new AbortController();
  session = "";
  detail = undefined;
  isDeclined = false;
  working = false;
  controls = [];
  clearPreviews();
  $("documents").replaceChildren();
  for (const id of ["verification", "code-form", "work"]) $(id).hidden = true;
  for (const button of document.querySelectorAll("button")) button.disabled = false;
  $("code-form").reset();
  $("decline-form").reset();
  $("decline").open = false;
  label($("request-code"), "sendCode");
  message("error");
  updateTitle();
  start();
});
applyLanguage();
start();
