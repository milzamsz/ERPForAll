/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, el, labelled } from "./dom.js";
import type { RpcClient } from "./transport.js";

export const MAX_IMPORT_BYTES = 10 * 1024 * 1024;
interface Mapping { header: string[]; fields: (string | null)[]; separator: string; decimal: string; sheet: string | null }
const states = ["queued", "running", "successful", "failed"] as const;
type State = typeof states[number];
interface Attempt {
  state: State; started_at: string; finished_at: string | null;
  error: string | null; row: number | null; field: string | null;
}
interface Item { name: string; source: string; profile: string; state: State; count: number; attempts: Attempt[] }
interface Snapshot { profiles: { name: string }[]; files: Item[] }

/** Files stay in the picker until submitted. A retry requires corrected files with
 * the original logical names. Nothing from a spreadsheet is kept in web storage. */
export function importBatch(options: { rpc: RpcClient; csrf: string; model: string; context: Record<string, unknown> },
  current: () => Mapping | undefined, writing: (active: boolean) => void) {
  const { rpc, model, context } = options;
  const area = el("details", undefined, "impex-batch");
  const controls = el("fieldset", undefined, "impex-import-controls");
  const name = el("input"); name.maxLength = 80; name.autocomplete = "off";
  const profiles = el("select");
  const picker = el("input"); picker.type = "file"; picker.multiple = true; picker.accept = ".csv,.xlsx";
  const status = el("p", undefined, "impex-field-status"); status.setAttribute("role", "status");
  const error = el("p", undefined, "impex-error"); error.setAttribute("role", "alert");
  const output = el("div", undefined, "impex-table-scroll");
  const refresh = button("Refresh", () => { error.textContent = ""; void read(); });
  const save = button("Save current mapping", () => void submit(async () => {
    const mapping = current(), profile = name.value.trim();
    if (!profile || !mapping) { error.textContent = "Map a sample file above and enter a new profile name."; return; }
    const ok = await rpc.call("web.import.batch", "save_profile", { model, context, name: profile, ...mapping }, { write: true });
    if (ok !== true) throw new Error("Unconfirmed profile.");
    preferred = profile; name.value = "";
  }));
  const upload = button("Queue files", () => void send(false), "primary");
  const retry = button("Retry failed files only", () => void send(true));
  const actions = el("div", undefined, "impex-file-settings"); actions.append(upload, retry, refresh);
  const settings = el("div", undefined, "impex-file-settings");
  settings.append(labelled("New profile name", name), save);
  controls.append(settings, labelled("Saved mapping", profiles), labelled("CSV or Excel files", picker), actions);
  area.append(el("summary", "Batch monitor"), el("p", "Up to 200 files per selection, 10 MiB each. For retries, select corrected files with the same names."), controls, status, error, output);
  const scope = new AbortController();
  let snapshot: Snapshot | undefined, preferred = "", timer: ReturnType<typeof setTimeout> | undefined;
  let reading = false, busy = false;
  const failed = () => new Set(snapshot?.files.filter(row => row.source === "upload" && row.profile === profiles.value && row.state === "failed").map(row => row.name));
  function sync() {
    refresh.disabled = busy || reading;
    save.disabled = busy || reading;
    profiles.disabled = picker.disabled = busy || !snapshot;
    upload.disabled = busy || reading || !profiles.value || !picker.files?.length;
    retry.disabled = upload.disabled || !failed().size;
  }
  profiles.addEventListener("change", () => { preferred = profiles.value; sync(); });
  picker.addEventListener("change", sync);
  function draw(data: Snapshot) {
    if (!Array.isArray(data.profiles) || !Array.isArray(data.files) ||
        data.files.some(file => !states.includes(file.state) || !Array.isArray(file.attempts))) throw new Error("Invalid batch monitor.");
    const table = el("table", undefined, "impex-preview-table"), head = table.createTHead().insertRow();
    for (const label of ["Source", "Profile", "File", "State", "Rows", "Attempts (UTC)"]) head.append(el("th", label));
    const body = table.createTBody();
    for (const item of data.files) {
      const row = body.insertRow();
      for (const cell of [item.source, item.profile, item.name, item.state, String(item.count)]) row.append(el("td", cell));
      const history = el("details");
      history.append(el("summary", String(item.attempts.length)));
      for (const attempt of item.attempts) history.append(el("p", [attempt.state, attempt.started_at, attempt.finished_at,
        attempt.row !== null && "Row " + attempt.row, attempt.field, attempt.error].filter(Boolean).join(" · ")));
      const last = item.attempts.at(-1);
      if (last?.state === "failed" || last?.error) history.open = true;
      row.insertCell().append(history);
    }
    profiles.replaceChildren(...data.profiles.map(profile => new Option(profile.name, profile.name)));
    if (data.profiles.some(p => p.name === preferred)) profiles.value = preferred;
    status.textContent = "Recent files · " + states.map(state => state + " " + data.files.filter(file => file.state === state).length).join(" · ");
    output.replaceChildren(table);
    snapshot = data;
  }
  async function read() {
    clearTimeout(timer);
    if (reading || busy || scope.signal.aborted || !area.open) return;
    reading = true; sync();
    try {
      const raw = await rpc.call("web.import.batch", "monitor", { model, context }, { signal: scope.signal }) as Snapshot;
      if (!scope.signal.aborted && area.open) {
        draw(raw);
        if (raw.files.some(f => f.state === "queued" || f.state === "running")) timer = setTimeout(() => void read(), 3000);
      }
    } catch {
      snapshot = undefined; output.replaceChildren(); profiles.replaceChildren(); status.textContent = "";
      error.textContent = "Cannot load the monitor. Check the company and import permissions, then refresh.";
    } finally { reading = false; sync(); }
  }
  async function submit(job: () => Promise<void>) {
    if (busy || reading || scope.signal.aborted) return;
    busy = true; writing(true); clearTimeout(timer); error.textContent = ""; sync();
    try { await job(); }
    catch { error.textContent = "The request could not be confirmed. Check the monitor before resubmitting."; }
    finally { busy = false; writing(false); await read(); }
  }
  async function send(retrying: boolean) {
    const profile = profiles.value, selected = Array.from(picker.files ?? []), eligible = failed();
    if (!profile || !selected.length || !snapshot) return;
    if (selected.length > 200 || new Set(selected.map(f => f.name)).size !== selected.length ||
        selected.some(f => f.size > MAX_IMPORT_BYTES || !/\.(csv|xlsx)$/i.test(f.name))) {
      error.textContent = "Choose up to 200 distinct CSV or Excel file names, each at most 10 MiB."; return;
    }
    const files = retrying ? selected.filter(f => eligible.has(f.name)) : selected;
    if (!files.length) { error.textContent = "Select corrected files matching failed uploads in this profile."; return; }
    await submit(async () => {
      let submitted = 0;
      for (const file of files) {
        status.textContent = "Uploading " + (submitted + 1) + " of " + files.length;
        const format = /\.csv$/i.test(file.name) ? "csv" : "xlsx";
        const result = await rpc.postImport("import", file, { model, context, format,
          batch: { source: "upload", profile, name: file.name, retry: retrying } }, options.csrf) as { state: State };
        if (!states.includes(result?.state)) throw new Error("Unconfirmed file.");
        ++submitted;
      }
      picker.value = "";
    });
  }
  area.addEventListener("toggle", () => {
    if (area.open) { error.textContent = ""; void read(); }
    else { clearTimeout(timer); snapshot = undefined; output.replaceChildren(); profiles.replaceChildren(); }
  });
  sync();
  return { area, dispose() { scope.abort(); clearTimeout(timer); } };
}
