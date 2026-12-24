/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, ClientError, el, errorMessage, icon, newRequestId, type ClientActionEnvironment, type ClientActionHandle } from "@erpforall/client";

type Pending = { key: string; direction: "in" | "out" };

function object(value: unknown): Record<string, unknown> {
  if (value === null || typeof value !== "object" || Array.isArray(value)) throw new Error("Invalid attendance response.");
  return value as Record<string, unknown>;
}

function recover(storage: Storage, name: string): Pending | null {
  const saved = storage.getItem(name);
  if (saved === null) return null;
  const entry = object(JSON.parse(saved));
  if ((entry["direction"] !== "in" && entry["direction"] !== "out") || typeof entry["key"] !== "string" ||
    !/^[a-f\d]{8}(?:-[a-f\d]{4}){3}-[a-f\d]{12}$/i.test(entry["key"])) throw new Error("Invalid pending attendance request.");
  return { key: entry["key"], direction: entry["direction"] };
}

function parseStamp(value: unknown): Date {
  if (typeof value !== "string") throw new Error("Invalid attendance timestamp.");
  return new Date(value.replace(" ", "T") + "Z");
}

function formatDurationMs(ms: number): string {
  const totalMinutes = Math.max(0, Math.floor(ms / 60_000));
  const hours = Math.floor(totalMinutes / 60);
  const minutes = totalMinutes % 60;
  return hours > 0 ? `${hours}h ${String(minutes).padStart(2, "0")}m` : `${minutes}m`;
}

export async function attendance(env: ClientActionEnvironment): Promise<ClientActionHandle> {
  if (!env.userId || !env.currentCompanyId) throw new Error("Attendance requires an active user and company.");
  const locale = env.editorLocale.lang.replaceAll("_", "-");
  const context = { allowed_company_ids: [env.currentCompanyId], tz: env.editorLocale.tz, lang: env.editorLocale.lang };
  const format = new Intl.DateTimeFormat(locale, {
    dateStyle: "medium", timeStyle: "short", timeZone: env.editorLocale.tz,
  });
  const timeFormat = new Intl.DateTimeFormat(locale, {
    hour: "2-digit", minute: "2-digit", timeZone: env.editorLocale.tz,
  });
  const dayFormat = new Intl.DateTimeFormat(locale, {
    weekday: "long", month: "short", day: "numeric", year: "numeric", timeZone: env.editorLocale.tz,
  });
  function date(value: unknown): string {
    return format.format(parseStamp(value));
  }

  // Per tab, user and company. An interrupted write can be recovered after reloading.
  const storageKey = `erp.hr.attendance.${env.userId}.${env.currentCompanyId}`;
  let pending = recover(sessionStorage, storageKey);
  let open = false, ready = false, busy = false, disposed = false;
  let openSince: Date | null = null;
  let next = "", page = "";
  const previous: string[] = [];
  const abort = new AbortController();
  const root = el("section", undefined, "hr-attendance");
  const clock = el("section", undefined, "hr-attendance-clock");
  const clockHead = el("div", undefined, "hr-attendance-clock-head");
  const clockTitle = el("h2", "Attendance clock");
  const liveClock = el("div", undefined, "hr-attendance-now");
  const liveTime = el("strong", undefined, "hr-attendance-time");
  const liveDate = el("span", undefined, "hr-attendance-date");
  liveClock.append(liveTime, liveDate);
  clockHead.append(clockTitle, liveClock);

  const status = el("p", undefined, "hr-attendance-status");
  status.setAttribute("role", "status");
  const elapsed = el("p", undefined, "hr-attendance-elapsed");
  elapsed.hidden = true;
  const punch = button("", () => env.run(submit), "erp-button erp-button-primary hr-attendance-punch");
  const alert = el("p", undefined, "hr-attendance-alert");
  alert.setAttribute("role", "alert");

  const stats = el("dl", undefined, "hr-attendance-stats");
  const statSessionsVal = el("dd", "—");
  const statHoursVal = el("dd", "—");
  const statSessions = el("div");
  statSessions.append(el("dt", "Recent sessions"), statSessionsVal);
  const statHours = el("div");
  statHours.append(el("dt", "Completed time"), statHoursVal);
  stats.append(statSessions, statHours);

  const history = el("section", undefined, "hr-attendance-history");
  const historyHead = el("div", undefined, "hr-attendance-history-head");
  const historyCount = el("span", "", "hr-attendance-count");
  historyHead.append(el("h2", "My recent attendance"), historyCount);
  const body = el("div", undefined, "hr-attendance-table-wrap");
  const navigation = el("div", undefined, "hr-attendance-pagination");
  const back = button("Previous", () => env.run(() => loadPage("previous")), "erp-button");
  const more = button("Next", () => env.run(() => loadPage("next")), "erp-button");
  const refresh = button("Refresh", () => env.run(reload), "erp-button");
  navigation.append(back, more);
  history.append(historyHead, body, navigation);
  clock.append(clockHead, status, elapsed, punch, alert, stats);
  root.append(clock, history);
  env.host.append(root);
  env.controls.append(refresh);

  function tickClock() {
    const now = new Date();
    liveTime.textContent = timeFormat.format(now);
    liveDate.textContent = dayFormat.format(now);
    if (open && openSince) {
      elapsed.textContent = `Elapsed · ${formatDurationMs(now.getTime() - openSince.getTime())}`;
      elapsed.hidden = false;
    } else {
      elapsed.textContent = "";
      elapsed.hidden = true;
    }
  }
  tickClock();
  const clockTimer = setInterval(tickClock, 30_000);

  function controls() {
    punch.textContent = pending ? `Retry check-${pending.direction}` : open ? "Check out" : "Check in";
    punch.disabled = busy || !ready;
    clock.dataset["state"] = !ready ? "unavailable" : pending ? "retry" : open ? "in" : "out";
    back.disabled = busy || !previous.length;
    more.disabled = busy || !next;
    refresh.disabled = busy;
  }
  async function fetchPage(cursor: string) {
    const response = object(await env.rpc.call("hr.attendance", "my_history", { after: cursor, limit: 20, context }, { signal: abort.signal }));
    if (!Array.isArray(response["rows"]) || response["rows"].length > 20 || typeof response["next"] !== "string") throw new Error("Invalid attendance history.");
    const table = el("table");
    const header = table.createTHead().insertRow();
    for (const label of ["Check-in", "Check-out", "Duration"]) { const th = el("th", label); th.scope = "col"; header.append(th); }
    const tbody = table.createTBody();
    let completedMs = 0;
    let completedCount = 0;
    for (const item of response["rows"]) {
      const row = object(item), tr = tbody.insertRow();
      const inDate = parseStamp(row["check_in"]);
      tr.insertCell().textContent = format.format(inDate);
      const outCell = tr.insertCell();
      const durCell = tr.insertCell();
      durCell.className = "hr-attendance-dur";
      if (row["check_out"] === false || row["check_out"] === null) {
        outCell.append(el("span", "In progress", "hr-attendance-badge-live"));
        durCell.textContent = formatDurationMs(Date.now() - inDate.getTime());
      } else {
        const outDate = parseStamp(row["check_out"]);
        outCell.textContent = format.format(outDate);
        const diff = Math.max(0, outDate.getTime() - inDate.getTime());
        completedMs += diff;
        completedCount++;
        durCell.textContent = formatDurationMs(diff);
      }
    }
    if (disposed) return;
    next = response["next"];
    const count = response["rows"].length;
    historyCount.textContent = count ? `${count} ${count === 1 ? "record" : "records"}` : "";
    statSessionsVal.textContent = String(count);
    statHoursVal.textContent = completedCount ? formatDurationMs(completedMs) : "—";
    if (count) {
      body.replaceChildren(table);
    } else {
      const empty = el("div", undefined, "hr-attendance-empty");
      empty.append(icon("clock"), el("p", "No attendance recorded yet."));
      body.replaceChildren(empty);
    }
  }
  async function loadPage(direction: "next" | "previous") {
    const cursor = direction === "next" ? next : previous.at(-1);
    if (busy || cursor === undefined || (direction === "next" && !cursor)) return;
    busy = true; controls();
    try {
      await fetchPage(cursor);
      if (disposed) return;
      if (direction === "next") previous.push(page); else previous.pop();
      page = cursor;
    } finally { busy = false; controls(); }
  }
  async function read() {
    ready = false;
    const reply = object(await env.rpc.call("hr.attendance", "my_status", { context }, { signal: abort.signal }));
    if (disposed) return;
    const employee = reply["employee_id"], stamp = reply["checked_in"];
    if (employee === null && stamp === null) {
      open = false; openSince = null;
      status.textContent = "Employee not linked";
      tickClock();
      page = next = ""; previous.length = 0;
      historyCount.textContent = "";
      statSessionsVal.textContent = statHoursVal.textContent = "—";
      const empty = el("div", undefined, "hr-attendance-empty");
      empty.append(icon("users"), el("p", "Ask HR to link your account to an active employee in this company. Then choose Refresh."));
      body.replaceChildren(empty);
      return;
    }
    if (typeof employee !== "number" || !Number.isSafeInteger(employee) || employee < 1 ||
      (stamp !== null && typeof stamp !== "string")) throw new Error("Invalid attendance status.");
    open = stamp !== null;
    openSince = stamp !== null ? parseStamp(stamp) : null;
    ready = true;
    status.textContent = open ? `Checked in since ${date(stamp)}` : "Currently checked out";
    tickClock();
    await fetchPage("");
    page = ""; previous.length = 0;
  }
  async function reload() {
    if (busy) return;
    busy = true; controls(); alert.textContent = "";
    try { await read(); } catch (err) { if (!disposed) alert.textContent = errorMessage(err); }
    finally { busy = false; controls(); }
  }
  async function submit() {
    if (busy || !ready) return;
    const intent = pending ?? { key: newRequestId(), direction: open ? "out" : "in" };
    sessionStorage.setItem(storageKey, JSON.stringify(intent));
    pending = intent; busy = true; controls(); alert.textContent = "";
    try {
      const reply = object(await env.rpc.call("hr.attendance", "punch", { direction: intent.direction, request_key: intent.key, context },
        { write: true, idempotencyKey: intent.key }));
      if (reply["direction"] !== intent.direction || !Number.isSafeInteger(reply["attendance_id"])) throw new Error("Invalid attendance acknowledgement.");
      sessionStorage.removeItem(storageKey); pending = null;
      ready = false;
      if (!disposed) await read();
    } catch (err) {
      // A lost response may follow a committed write. Keep its key and direction for retry.
      if (err instanceof ClientError && ["validation", "permission"].includes(err.kind)) {
        sessionStorage.removeItem(storageKey); pending = null; ready = false;
      }
      if (!disposed) alert.textContent = errorMessage(err);
    } finally { busy = false; controls(); }
  }
  await reload();
  return { dispose() { disposed = true; clearInterval(clockTimer); abort.abort(); root.remove(); refresh.remove(); } };
}
