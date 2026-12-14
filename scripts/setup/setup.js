// SPDX-License-Identifier: MIT OR Apache-2.0
"use strict";
const $ = (s) => document.querySelector(s);
const escapeHTML = (s) =>
  String(s).replace(
    /[&<>"']/g,
    (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c],
  );
const key = location.hash.slice(1) || sessionStorage.getItem("setupKey");
if (key) sessionStorage.setItem("setupKey", key);
history.replaceState(null, "", "/");
const screen = $("#screen"),
  job = $("#job"),
  notice = $("#notice"),
  dialog = $("dialog");
let state,
  draft,
  step = 0;
const art = {
  services: "M3 7h18v14H3z M8 7V3h8v4 M3 12q9 4 18 0 M12 12v4",
  retail: "M3 10l2-7h14l2 7 M3 10q3 5 6 0q3 5 6 0q3 5 6 0 M5 12v9h14v-9 M10 21v-6h4v6",
  distribution:
    "M2 5h13v13H8m-4 0H2V5 M15 9h4l3 5v4h-2m-4 0h-1 M8 18a2 2 0 1 1-4 0 2 2 0 1 1 4 0 M20 18a2 2 0 1 1-4 0 2 2 0 1 1 4 0",
  manufacturing: "M3 21V3h4l1 9 6-4v4l7-4v13z M7 17h1m3 0h1m3 0h1",
  hospitality: "M4 3v6a3 3 0 0 0 6 0V3M7 3v18 M19 3q-5 1-5 11h5m0-11v18",
  custom: "M3 3h7v7H3zM14 3h7v7h-7zM3 14h7v7H3zM14 17h7m-3.5-3.5v7",
};
function icon(id) {
  return `<svg viewBox="0 0 24 24" aria-hidden="true" fill="none" stroke="currentColor" stroke-width="1.65" stroke-linecap="round" stroke-linejoin="round"><path d="${art[id]}"/></svg>`;
}
async function request(body) {
  const response = await fetch("/manage", {
    method: "POST",
    headers: { "Content-Type": "application/json", "X-Setup-Key": key || "" },
    body: JSON.stringify(body),
  });
  if (!response.ok) throw Error("Open the private launch file from the setup command to reconnect.");
  let result,
    buffer = "";
  const reader = response.body.pipeThrough(new TextDecoderStream()).getReader();
  for (;;) {
    const { value, done } = await reader.read();
    if (done) break;
    const lines = (buffer + value).split("\n");
    buffer = lines.pop();
    for (const line of lines) {
      const item = JSON.parse(line);
      if (item.error) throw Error(item.error);
      if (item.progress) {
        const li = document.createElement("li");
        li.textContent = item.progress;
        $("#job ol").append(li);
      } else result = item;
    }
  }
  if (!result) throw Error("Connection lost. Check Databases before retrying.");
  return result;
}
function tell(message, success = false) {
  notice.classList.toggle("success", success);
  notice.textContent = message;
  notice.hidden = !message;
}
function nextPort() {
  let port = 8069;
  while (state.entries.some((x) => x.port === port) || Number(location.port) === port) port++;
  return port;
}
async function refresh() {
  state = (await request({ action: "status" })).state;
}
async function change(payload) {
  screen.hidden = true;
  $("nav").inert = true;
  job.hidden = false;
  $("#job h2").textContent =
    payload.action === "create" ? "Building your workspace" : "Updating your databases";
  $("#job ol").replaceChildren();
  tell("");
  window.scrollTo(0, 0);
  try {
    const result = await request(payload);
    tell(result.message, true);
  } catch (error) {
    tell(error.message);
  } finally {
    job.hidden = true;
    screen.hidden = false;
    $("nav").inert = false;
    await databases();
  }
}
function tab(id) {
  for (const button of document.querySelectorAll("nav button")) {
    if (button.id === id) button.setAttribute("aria-current", "page");
    else button.removeAttribute("aria-current");
  }
}
function databaseInput(name, port) {
  return `<div class="grid">
 <label>Database ID<input name="name" value="${escapeHTML(name)}" required pattern="[a-z][a-z0-9_\\-]{1,39}" title="2–40 lowercase letters, digits, hyphens or underscores" maxlength="40"></label>
 <label>Local port<input name="port" type="number" value="${port}" min="1024" max="65535" required></label></div>`;
}
function promptAction(action, id) {
  const restore = action === "restore";
  const remove = action === "remove";
  const backup = state.backups.find((x) => x.key === id);
  const label = {
    restore: "Restore as new",
    remove: "Remove database",
    stop: "Stop database",
    start: "Start copy",
  }[action];
  $("#dialog h2").textContent = label;
  $("#dialog p").textContent = restore
    ? "This creates a stopped copy with its original users, passwords and connections. Choose a new ID and port."
    : remove
      ? "This removes the local database and files after a backup. Type " + id + " to confirm."
      : action === "start"
        ? "This copy has the original integration settings. Start it only if external actions are safe."
        : "This will disconnect users from " + id + ". You can restart it here.";
  $("#dialog div").innerHTML = restore
    ? databaseInput(backup.source.slice(0, 31) + "-copy", nextPort())
    : remove
      ? '<label>Database ID<input name="confirm" required autocomplete="off"></label>'
      : "";
  $("#dialog .primary").textContent = label;
  $("#dialog .primary").classList.toggle("danger", remove);
  $("#dialog").onsubmit = (ev) => {
    ev.preventDefault();
    const data = Object.fromEntries(new FormData(ev.target));
    if (restore) data.port = Number(data.port);
    dialog.close();
    change({ action, ...(restore ? { backup: id } : { name: id }), ...data });
  };
  dialog.showModal();
}
$("#cancel").onclick = () => dialog.close();
function tags(modules) {
  return `<div class="tags">${modules.map((m) => `<span>${escapeHTML(state.apps[m])}</span>`).join("")}</div>`;
}
function starting() {
  tell("");
  tab("new");
  const zone = Intl.DateTimeFormat().resolvedOptions().timeZone;
  draft = {
    company: "",
    name: "",
    port: nextPort(),
    zone: state.zones.includes(zone) ? zone : "UTC",
    mode: "simple",
    industry: "services",
    modules: ["contacts", ...state.presets.services[1]],
    demo: false,
    postgres: 18,
  };
  step = 0;
  wizard();
}
const idFor = (value) =>
  value
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^[^a-z]+|[-]+$/g, "")
    .slice(0, 40);
function aside() {
  $("aside").innerHTML = `<img src="/city.svg" alt="" width="480" height="300">
 <div class="eyebrow">Your workspace</div>
 <h2 id="company">${escapeHTML(draft.company || "Your company")}</h2>
 <p>${state.presets[draft.industry][0]} · ${draft.modules.length} ${draft.modules.length === 1 ? "application" : "applications"}</p>
 ${tags(draft.modules)}
 <small>PostgreSQL ${draft.postgres} · Docker Compose<br>Private database and attachment storage</small>`;
}
function first() {
  return `<h1>Set up your workspace</h1>
 <p>Tell us how you work. We’ll suggest the applications to start with.</p>
 <label>Company name<input name="company" value="${escapeHTML(draft.company)}" placeholder="e.g. Contoh Studio" maxlength="100" autocomplete="organization" required></label>
 <div class="switch" role="group" aria-label="Setup mode">${["simple", "advanced"].map((m) => `<button type="button" data-mode="${m}" aria-pressed="${draft.mode === m}">${m === "simple" ? "Simple" : "Advanced"}</button>`).join("")}</div>
 <small>${draft.mode === "simple" ? "Use the recommended apps for your industry." : "Choose individual apps and review their settings."}</small>
 <div class="label">What does your business do?</div><div class="choices">
 ${Object.entries(state.presets)
   .map(
     ([id, [name]]) =>
       `<button type="button" class="choice" data-industry="${id}" aria-pressed="${id === draft.industry}">${icon(id)}${name}</button>`,
   )
   .join("")}</div>`;
}
function details() {
  const advanced = draft.mode === "advanced";
  return `<h1>${advanced ? "Choose your applications" : "A few final details"}</h1>
 <p>${advanced ? "Contacts is included. ERPForAll installs the dependencies for the apps you select." : "Keep these defaults or adjust them for this computer."}</p>
 ${
   advanced
     ? `<div class="choices">${Object.entries(state.apps)
         .map(
           ([id, name]) =>
             `<label class="app"><input type="checkbox" name="app" value="${id}" ${draft.modules.includes(id) ? "checked" : ""} ${id === "contacts" ? "disabled" : ""}>${name}</label>`,
         )
         .join("")}</div>`
     : ""
 }
 ${databaseInput(draft.name, draft.port)}
 ${advanced ? `<label>PostgreSQL<select name="postgres"><option value="18">18 · Default</option><option value="19" ${draft.postgres === 19 ? "selected" : ""}>19</option></select></label>` : ""}
 <label>Business time zone<select name="zone">${state.zones.map((z) => `<option ${z === draft.zone ? "selected" : ""}>${escapeHTML(z)}</option>`).join("")}</select></label>
 <label class="check"><input type="checkbox" name="demo" ${draft.demo ? "checked" : ""}><span>Include sample data<small>For exploration only. Sample records stay in this database.</small></span></label>`;
}
function review() {
  const fields = [
    ["Company", draft.company],
    ["Database", draft.name],
    ["PostgreSQL", draft.postgres],
    ["Time zone", draft.zone],
    ["Application URL", "http://127.0.0.1:" + draft.port + "/erp"],
    ["Starting data", draft.demo ? "Sample records included" : "No demo transactions"],
    ["Administrator", "admin"],
  ];
  return `<h1>Ready to install?</h1><p>Check your choices before we create a new database.</p>
 <dl>${fields.map(([k, v]) => `<div class="row"><dt>${k}</dt><dd>${escapeHTML(v)}</dd></div>`).join("")}</dl>
 <p>Installation downloads the public Linux image and starts it on this computer. Your initial password is saved in a private local file.</p>
 ${draft.modules.includes("ai_base") ? "<small>AI Assistant requires a provider and budget in Settings.</small>" : ""}
 ${state.docker ? "" : '<p role="alert">Start Docker with Compose v2, then refresh Databases.</p>'}`;
}
function wizard() {
  screen.innerHTML = `<div class="wizard"><form class="work">
 <div class="steps">${["Business", "Setup", "Review"].map((n, i) => `<span class="${i === step ? "active" : i < step ? "done" : ""}"><b>${i < step ? "✓" : i + 1}</b>${n}</span>`).join("")}</div>
 ${[first, details, review][step]()}
 <footer>${step ? '<button type="button" id="back">← Back</button>' : ""}
 <button class="primary" ${step === 2 && !state.docker ? "disabled" : ""}>${["Continue →", "Review setup →", "Install workspace"][step]}</button></footer>
 </form><aside></aside></div>`;
  aside();
  const form = $(".work");
  form.oninput = (ev) => {
    const f = ev.target;
    if (f.name === "app") {
      draft.modules = ["contacts", ...new FormData(form).getAll("app")];
      aside();
    } else if (f.name === "company") {
      if (!draft.name || draft.name === idFor(draft.company)) draft.name = idFor(f.value);
      draft.company = f.value;
      $("#company").textContent = f.value || "Your company";
    } else
      draft[f.name] =
        f.name === "demo" ? f.checked : ["port", "postgres"].includes(f.name) ? Number(f.value) : f.value;
  };
  form.onclick = (ev) => {
    const button = ev.target.closest("button");
    if (!button || button.type !== "button") return;
    if (button.id === "back") {
      step--;
      wizard();
      window.scrollTo(0, 0);
      return;
    }
    const { mode, industry } = button.dataset;
    if (mode) draft.mode = mode;
    if (mode === "simple") draft.postgres = 18;
    if (industry) draft.industry = industry;
    if (industry || draft.mode === "simple") draft.modules = ["contacts", ...state.presets[draft.industry][1]];
    wizard();
    $(mode ? '[data-mode="' + mode + '"]' : '[data-industry="' + industry + '"]').focus({
      preventScroll: true,
    });
  };
  form.onsubmit = (ev) => {
    ev.preventDefault();
    if (step === 2) {
      change({ action: "create", ...draft });
      return;
    }
    if (!step) {
      draft.company = form.elements.company.value.trim();
      if (!draft.company) {
        tell("Enter your company name.");
        form.elements.company.focus();
        return;
      }
      if (draft.name.length < 2) draft.name = "workspace";
    } else {
      if (draft.modules.includes("pos_restaurant") && !draft.modules.includes("point_of_sale"))
        draft.modules.push("point_of_sale");
      if (state.entries.some((x) => x.port === draft.port || x.name === draft.name)) {
        tell("That database ID or port is in use. Choose a different one.");
        window.scrollTo(0, 0);
        return;
      }
    }
    tell("");
    step++;
    wizard();
    window.scrollTo(0, 0);
  };
}
function entry(x) {
  const button = (action, label, style = "") =>
    `<button class="${style}" data-command="${action}" data-id="${escapeHTML(x.name)}">${label}</button>`;
  const open = `<a class="primary" target="_blank" rel="noopener noreferrer" href="http://127.0.0.1:${x.port}/erp">Open ERP ↗</a>`;
  return `<article class="item"><div class="heading"><h2>${escapeHTML(x.company)}</h2>
 <span class="stamp ${x.running && x.ready ? "up" : ""}">${!state.docker ? "Offline" : !x.ready ? "Setup incomplete" : x.running ? "Running" : "Stopped"}</span></div>
 <p>${escapeHTML(x.name)} · PostgreSQL ${x.postgres || 18} · Port ${x.port} · ${escapeHTML(x.zone)} · ${x.demo ? "Sample data" : "Clean start"}</p>
 <details><summary>Applications and sign-in</summary>${tags(x.modules)}
 <small>Login as <b>admin</b>. Initial password file<br><code>${escapeHTML(state.directory)}/databases/${escapeHTML(x.name)}/instance/private/admin-password</code></small></details>
 <div class="actions">${!state.docker ? "" : !x.ready ? (x.restored ? "Check the backup before restoring to another ID." : button("start", "Retry setup", "primary")) : x.running ? open + button("stop", "Stop") : button("start", "Start", "primary") + button("backup", "Back up") + button("remove", "Remove", "danger")}</div></article>`;
}
async function databases(fetchState = true) {
  tab("manage");
  try {
    if (fetchState) await refresh();
  } catch (e) {
    tell(e.message);
    return;
  }
  screen.innerHTML = `<div><div class="head"><div><h1>Databases</h1><p>Each workspace has its own database, files and application port.</p></div>
 <div><button id="refresh">Refresh</button><button id="create" class="primary">+ New workspace</button></div></div>
 ${!state.docker ? "<p>Start Docker with Compose v2 to manage these databases.</p>" : ""}
 ${state.busy ? "<p>An operation is in progress. Refresh to see the result.</p>" : ""}
 ${state.entries.map(entry).join("") || '<p class="empty">Create your first workspace to get started.</p>'}
 <div class="head"><div><h2>Private backups</h2><p>Stop a database to back up its data and attachments. Restore to a new ID to duplicate it.</p></div></div>
 ${state.backups
   .map(
     (b) => `<article class="item"><div class="heading"><h3>${escapeHTML(b.source)}</h3>
 <small>${escapeHTML(b.key.slice(0, 8).replace(/(....)(..)(..)/, "$1-$2-$3"))} · ${escapeHTML(b.key.slice(9, 15).replace(/(..)(..)(..)/, "$1:$2:$3"))} UTC · ${(b.size / 1048576).toFixed(1)} MB</small>
 <button class="primary stamp" data-command="restore" data-id="${escapeHTML(b.key)}">Restore as new</button></div></article>`,
   )
   .join("")}
 <small>Backups include credentials. Keep <code>${escapeHTML(state.directory)}/backups</code> private.</small></div>`;
  $("#refresh").onclick = databases;
  $("#create").onclick = starting;
  for (const b of screen.querySelectorAll("[data-command]")) {
    b.disabled = state.busy || !state.docker;
    b.onclick = () => {
      const { command: action, id: name } = b.dataset;
      if (
        ["restore", "remove", "stop"].includes(action) ||
        (action === "start" && state.entries.find((e) => e.name === name)?.restored)
      )
        promptAction(action, name);
      else change({ action, name });
    };
  }
}
$("#new").onclick = () => state && starting();
$("#manage").onclick = () => {
  tell("");
  databases();
};
refresh()
  .then(() => (state.entries.length || state.backups.length ? databases(false) : starting()))
  .catch((e) => {
    screen.replaceChildren();
    tell(e.message);
  });
