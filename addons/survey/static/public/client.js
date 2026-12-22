// SPDX-License-Identifier: MIT OR Apache-2.0
const $ = id => document.getElementById(id);
const form = $("survey");
const language = $("language");
const messages = {
  en: {
    language: "Language", title: "Survey", loading: "Opening survey…",
    threshold: "Pass mark", certification: "Pass to earn a certificate.",
    required: "(required)", select: "Choose an option", choose: "Select at least one option.",
    empty: "Answer at least one question before submitting.",
    text: "Enter an answer.", length: "Shorten your answer to 8,192 bytes or less.",
    files: "PDF, PNG or JPEG. All files together must be 512 KiB or less.",
    invalidFile: "Choose a non-empty PDF, PNG or JPEG file with a valid filename.",
    limit: "Choose smaller files. The combined limit is 512 KiB.",
    submit: "Submit answers", sending: "Submitting answers…", done: "Thank you for your response.",
    score: "Score", passed: "Passed", failed: "Did not pass", certificate: "Certificate",
    unavailable: "This survey link is unavailable. It may have expired or already been used.",
    invalid: "Check your answers and file formats before submitting again.",
    large: "The response is too large. Shorten your answers or choose smaller files.",
    loadError: "Could not load the survey. Open the original link again.",
    sendError: "We could not confirm your submission. Check with the organizer before trying again.",
  },
  id: {
    language: "Bahasa", title: "Survei", loading: "Membuka survei…",
    threshold: "Nilai kelulusan", certification: "Peserta yang lulus mendapat sertifikat.",
    required: "(wajib)", select: "Pilih jawaban", choose: "Pilih setidaknya satu jawaban.",
    empty: "Jawab setidaknya satu pertanyaan sebelum mengirim.",
    text: "Isi jawaban Anda.", length: "Persingkat jawaban hingga maksimal 8.192 byte.",
    files: "PDF, PNG atau JPEG. Ukuran total semua berkas maksimal 512 KiB.",
    invalidFile: "Pilih berkas PDF, PNG atau JPEG yang tidak kosong dan namanya valid.",
    limit: "Pilih berkas yang lebih kecil. Batas total berkas 512 KiB.",
    submit: "Kirim jawaban", sending: "Mengirim jawaban…", done: "Terima kasih atas jawaban Anda.",
    score: "Nilai", passed: "Lulus", failed: "Tidak lulus", certificate: "Sertifikat",
    unavailable: "Tautan survei ini tidak tersedia. Tautan mungkin kedaluwarsa atau sudah digunakan.",
    invalid: "Periksa jawaban dan format berkas sebelum mengirim ulang.",
    large: "Ukuran jawaban terlalu besar. Persingkat jawaban atau pilih berkas yang lebih kecil.",
    loadError: "Survei gagal dimuat. Buka kembali tautan asli.",
    sendError: "Pengiriman belum dapat dikonfirmasi. Hubungi penyelenggara sebelum mencoba kembali.",
  },
};
language.value = navigator.languages.find(tag => /^(en|id)(-|$)/i.test(tag))?.slice(0, 2).toLowerCase() || "en";
const t = key => messages[language.value][key];
function label(element, key) {
  element.dataset.label = key;
  element.textContent = key ? t(key) : "";
  return element;
}
function translate() {
  document.documentElement.lang = language.value;
  for (const element of document.querySelectorAll("[data-label]")) label(element, element.dataset.label);
  document.title = $("title").textContent + " · ERPForAll";
}
language.addEventListener("change", translate);

let token = location.hash.slice(1);
if (location.hash) history.replaceState(null, "", location.pathname);
const lifecycle = new AbortController();
async function action(payload) {
  const response = await fetch("/erp/survey/action", {
    method: "POST", credentials: "omit", mode: "same-origin", cache: "no-store",
    referrerPolicy: "no-referrer", redirect: "error", signal: lifecycle.signal,
    headers: { Authorization: "Bearer " + token, "Content-Type": "application/json" },
    body: JSON.stringify(payload),
  });
  if (!response.ok) throw response;
  return response.json();
}

function clearForm() {
  token = "";
  form.hidden = true;
  $("questions").replaceChildren();
  readers = [];
}
function problem(key) {
  if (key === "unavailable") clearForm();
  label($("status"), "");
  label($("error"), key).focus();
}

function node(tag, properties = {}) {
  return Object.assign(document.createElement(tag), properties);
}
function invalid(control, key) {
  control.setCustomValidity(t(key));
  control.reportValidity();
  control.setCustomValidity("");
  return false;
}

// Each reader returns the wire value, undefined for an omitted answer, or false
// after directing the respondent to a field that needs attention.
const encoder = new TextEncoder();
function question(q, index) {
  const group = node("fieldset", { className: "question" });
  const legend = node("legend", { id: "question-" + index });
  legend.append(node("span", { className: "number", textContent: (index + 1) + ". " }), q.title);
  if (q.required) legend.append(" ", label(node("span", { className: "required" }), "required"));
  group.append(legend);
  $("questions").append(group);

  if (q.kind === "single" || q.kind === "multiple") {
    const single = q.kind === "single";
    const options = q.options.map(option => {
      const input = node("input", {
        name: legend.id, type: single ? "radio" : "checkbox", value: option.id, required: single && q.required,
      });
      const choice = node("label", { className: "choice" });
      choice.append(input, option.label);
      group.append(choice);
      return input;
    });
    return () => {
      const ids = options.filter(option => option.checked).map(option => Number(option.value));
      if (!ids.length) return q.required ? invalid(options[0], "choose") : undefined;
      return single ? ids[0] : ids;
    };
  }
  if (q.kind === "matrix") {
    const rows = q.rows.map(row => {
      const select = node("select", { required: q.required });
      select.append(label(node("option", { value: "" }), "select"));
      for (const option of q.options) select.append(new Option(option.label, option.id));
      const line = node("label", { className: "row" });
      line.append(node("span", { textContent: row.label }), select);
      group.append(line);
      return { id: row.id, select };
    });
    return () => {
      const values = rows.filter(row => row.select.value)
        .map(row => ({ row_id: row.id, option_id: Number(row.select.value) }));
      return values.length ? values : undefined;
    };
  }

  const input = q.kind === "text" ? node("textarea", { rows: 3 }) : node("input", { type: q.kind });
  input.setAttribute("aria-labelledby", legend.id);
  input.required = q.required;
  if (q.kind === "file") {
    const hint = label(node("p", { className: "hint", id: "hint-" + index }), "files");
    input.setAttribute("aria-describedby", hint.id);
    input.accept = ".pdf,.png,.jpg,.jpeg";
    group.append(hint);
  } else if (q.kind === "number") {
    input.step = "any";
  } else if (q.kind !== "text") {
    throw new Error("Unknown survey question");
  }
  group.append(input);
  return () => {
    if (q.kind === "number") return input.value ? input.valueAsNumber : undefined;
    if (q.kind === "file") {
      const file = input.files[0];
      if (!file) return undefined;
      if (!file.size || !/^.*\S.*\.(pdf|png|jpe?g)$/i.test(file.name) ||
          encoder.encode(file.name).length > 255 || /[\p{Cc}/\\]/u.test(file.name)) {
        return invalid(input, "invalidFile");
      }
      return file;
    }
    if (!input.value.trim()) return q.required ? invalid(input, "text") : undefined;
    return encoder.encode(input.value).length <= 8192 ? input.value : invalid(input, "length");
  };
}

function encodeFile(file) {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve({ name: file.name, data: reader.result.split(",")[1] });
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(file);
  });
}

let readers = [];
function collect() {
  let size = 0;
  const answers = [];
  for (const { id, read } of readers) {
    const value = read();
    if (value === false) return;
    if (value === undefined) continue;
    if (value instanceof File) size += value.size;
    if (size > 512 * 1024) return problem("limit");
    answers.push({ question_id: id, value });
  }
  return answers;
}

function complete(result) {
  if (result.state !== "done") throw new Error("Unexpected survey response");
  clearForm();
  label($("status"), "");
  if (result.scored) {
    label($("decision"), result.passed ? "passed" : "failed");
    $("score").textContent = result.score + "%";
    $("outcome").hidden = false;
  }
  if (result.certified && result.certificate) {
    $("reference").textContent = result.certificate;
    $("certificate").hidden = false;
  }
  $("result").hidden = false;
  $("result").focus();
}

form.addEventListener("submit", async event => {
  event.preventDefault();
  if ($("submit").disabled || !token) return;
  label($("error"), "");
  const answers = collect();
  if (!answers) return;
  if (!answers.length) return problem("empty");
  $("questions").disabled = $("submit").disabled = true;
  label($("status"), "sending");
  try {
    for (const answer of answers) {
      if (answer.value instanceof File) answer.value = await encodeFile(answer.value);
    }
    const result = await action({ action: "submit", answers });
    if (!lifecycle.signal.aborted) complete(result);
  } catch (error) {
    if (lifecycle.signal.aborted) return;
    const key = { 403: "unavailable", 404: "unavailable", 413: "large", 422: "invalid" }[error.status];
    problem(key || "sendError");
  } finally {
    $("questions").disabled = $("submit").disabled = false;
  }
});

async function start() {
  translate();
  if (!/^[\w-]{43}$/.test(token)) return problem("unavailable");
  label($("status"), "loading");
  try {
    const survey = await action({ action: "preview" });
    if (lifecycle.signal.aborted) return;
    readers = survey.questions.map((q, index) => ({ id: q.id, read: question(q, index) }));
    delete $("title").dataset.label;
    $("title").textContent = survey.title;
    if (survey.scored) {
      $("threshold").textContent = survey.pass_mark + "%";
      $("grading").hidden = false;
      $("certification").hidden = !survey.certification;
    }
    translate();
    label($("status"), "");
    form.hidden = false;
  } catch (error) {
    if (!lifecycle.signal.aborted) problem([403, 404].includes(error.status) ? "unavailable" : "loadError");
  }
}
window.addEventListener("pagehide", () => {
  lifecycle.abort();
  clearForm();
});
window.addEventListener("pageshow", event => {
  if (event.persisted) location.reload();
});
window.addEventListener("hashchange", () => location.reload());
start();
