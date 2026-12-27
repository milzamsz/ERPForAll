/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import {
  button,
  el,
  errorMessage,
  icon,
  newRequestId,
  registerClientAction,
  t,
  type ClientActionEnvironment,
  type ClientActionHandle,
} from "@erpforall/client";

type Row = Record<string, unknown>;
function record(v: unknown): Row {
  if (!v || typeof v !== "object" || Array.isArray(v)) throw Error(t("Invalid timesheet response."));
  return v as Row;
}
function rows(v: unknown): Row[] {
  if (!Array.isArray(v)) throw Error(t("Invalid timesheet rows."));
  return v.map(record);
}
function num(v: unknown): number {
  if (typeof v !== "number" || !Number.isSafeInteger(v)) throw Error(t("Invalid timesheet quantity."));
  return v;
}
function text(v: unknown): string {
  if (typeof v !== "string") throw Error(t("Invalid timesheet label."));
  return v;
}
function optional(v: unknown): string {
  return typeof v === "string" ? v : "";
}
function isoAfter(start: string, days: number): string {
  const date = new Date(start + "T00:00:00Z");
  date.setUTCDate(date.getUTCDate() + days);
  return date.toISOString().slice(0, 10);
}
export function clockMinutes(minutes: number): string {
  const n = Math.abs(minutes);
  return (minutes < 0 ? "−" : "") + Math.floor(n / 60) + "h " + String(n % 60).padStart(2, "0");
}
function label(caption: string, control: HTMLElement) {
  const wrapper = el("label", undefined, "ts-input");
  wrapper.append(el("span", caption), control);
  return wrapper;
}
function option(value: string, caption: string) {
  const o = el("option", caption);
  o.value = value;
  return o;
}
function stateLabel(state: unknown) {
  if (state === "draft") return t("Open");
  if (state === "submitted") return t("Awaiting approval");
  if (state === "approved") return t("Approved");
  throw Error(t("Unknown weekly timesheet state."));
}

export async function weekly(env: ClientActionEnvironment): Promise<ClientActionHandle> {
  const root = el("section", undefined, "ts-workspace"),
    body = el("div"),
    notices = el("p", undefined, "ts-feedback");
  notices.setAttribute("role", "alert");
  notices.hidden = true;
  root.append(notices, body);
  env.host.append(root);
  const lifetime = new AbortController();
  const ctx = {
    lang: env.editorLocale.lang,
    tz: env.editorLocale.tz,
    ...(env.currentCompanyId ? { allowed_company_ids: [env.currentCompanyId] } : {}),
  };
  const origin = optional(env.action.params["source"]),
    sourceId = env.action.params["source_id"];
  let initialSource = !!origin;
  let viewedWeek = Number(env.action.params["week_id"] ?? 0),
    selectedDate = "",
    week: Row = {},
    capacity: Row[] = [],
    capacityError = "";
  let busy = false,
    disposed = false,
    dirty = false,
    pending: { signature: string; key: string } | undefined;
  const format = new Intl.DateTimeFormat(env.editorLocale.lang.replaceAll("_", "-"), {
    weekday: "short",
    month: "short",
    day: "numeric",
    timeZone: "UTC",
  });
  function rpc(model: string, method: string, args: Row) {
    return env.rpc.call(model, method, { ...args, context: ctx }, { signal: lifetime.signal });
  }
  async function write(model: string, method: string, args: Row) {
    const signature = JSON.stringify([model, method, args]);
    if (!pending || pending.signature !== signature) pending = { signature, key: newRequestId() };
    const result = await env.rpc.call(
      model,
      method,
      { ...args, context: ctx },
      { write: true, idempotencyKey: pending.key, signal: lifetime.signal },
    );
    pending = undefined;
    dirty = false;
    return result;
  }
  function renderUnavailable(message: string, needsProfile = false) {
    notices.hidden = true;
    notices.textContent = "";
    const card = el("div", undefined, "view-empty-card ts-empty-card");
    card.dataset["state"] = needsProfile ? "setup" : "unavailable";
    const glyph = el("div", undefined, "view-empty-icon");
    glyph.setAttribute("aria-hidden", "true");
    glyph.append(icon(needsProfile ? "user-cog" : "clock"));
    const title = el(
      "h2",
      needsProfile ? t("Employee profile required") : t("Unable to load timesheet"),
      "view-empty-title",
    );
    const detail = el("p", message, "view-empty-body ts-empty-message");
    detail.setAttribute("role", needsProfile ? "status" : "alert");
    const actions = el("div", undefined, "view-empty-actions");
    const retryBtn = action(needsProfile ? t("Refresh") : t("Retry"), () => load(""), "primary");
    retryBtn.classList.add("view-empty-cta");
    retryBtn.prepend(icon("refresh-cw"));
    actions.append(retryBtn);
    card.append(glyph, title, detail, actions);
    body.replaceChildren(card);
  }
  async function run(task: () => Promise<void>) {
    if (busy || disposed) return;
    busy = true;
    body.inert = true;
    root.setAttribute("aria-busy", "true");
    notices.hidden = true;
    try {
      await task();
    } catch (err) {
      if (!disposed) {
        const msg = errorMessage(err);
        if (!week["start"]) {
          renderUnavailable(msg);
        } else {
          notices.textContent = msg;
          notices.hidden = false;
        }
      }
    } finally {
      busy = false;
      body.inert = false;
      root.removeAttribute("aria-busy");
    }
  }
  function action(caption: string, task: () => Promise<void>, kind = "") {
    return button(
      caption,
      () => env.run(() => run(task)),
      kind === "primary" ? "erp-button erp-button-primary" : "erp-button",
    );
  }
  async function discard(): Promise<boolean> {
    if (!dirty) return true;
    const response = await env.messages.dialogs.confirm({
      title: t("Discard unsaved time entry?"),
      message: t("Your saved entries will remain in this week."),
      confirmLabel: t("Discard"),
    }).result;
    if (response === "confirm") {
      dirty = false;
      return true;
    }
    return false;
  }
  async function load(date: string) {
    const next = record(await rpc("hr.timesheet.week", "weekly", { date, week_id: viewedWeek }));
    if (disposed) return;
    if (viewedWeek === 0 && next["state"] === "employee_required" && next["employee_id"] === null) {
      week = next;
      capacity = [];
      capacityError = "";
      saveEditor = undefined;
      renderUnavailable(
        t("Ask HR to link your account to an active employee in this company. Then choose Refresh."),
        true,
      );
      return;
    }
    let info: Row[] = [],
      failure = "";
    try {
      const caps = await rpc("hr.timesheet.week", "weekly_capacity", {
        date: next["start"],
        week_id: viewedWeek,
      });
      if (caps !== null && caps !== false) info = rows(caps);
    } catch (err) {
      failure = errorMessage(err);
    }
    if (disposed) return;
    week = next;
    capacity = info;
    capacityError = failure;
    render();
  }
  async function weekOf(entry: number): Promise<number> {
    const [row] = rows(await rpc("hr.timesheet.entry", "search_read", { domain: [["id", "=", entry]], fields: ["week_id"] }));
    const link = row?.["week_id"];
    return num(Array.isArray(link) ? link[0] : link);
  }
  let saveEditor: (() => Promise<void>) | undefined;
  const entries = () => rows(week["entries"]);
  function formArea(title: string, saveLabel: string, save: () => Promise<void>) {
    const f = el("form", undefined, "ts-editor");
    f.append(el("h3", title));
    f.addEventListener("input", () => {
      dirty = true;
    });
    f.addEventListener("submit", (event) => {
      event.preventDefault();
      if (f.reportValidity()) env.run(() => run(save));
    });
    const submit = el("button", saveLabel, "erp-button erp-button-primary");
    submit.type = "submit";
    return { f, submit };
  }
  async function openEditor(host: HTMLElement, date: string, entry?: Row, correct = false) {
    if (!(await discard())) return;
    const updating = !!entry && !correct;
    const name = el("input");
    name.required = true;
    name.maxLength = 500;
    name.value = updating ? text(entry!["name"]) : "";
    const when = el("input");
    when.type = "date";
    when.required = true;
    when.value = correct ? text(week["date"]) : date;
    when.max = text(week["date"]);
    when.disabled = updating;
    const duration = el("input");
    duration.type = "number";
    duration.step = "1";
    duration.min = correct ? "-1500" : "1";
    duration.max = "1500";
    duration.value = updating ? String(entry!["minutes"]) : "";
    const bill = el("input");
    bill.type = "checkbox";
    bill.checked = false;
    const kind = el("select");
    kind.append(
      option("internal", t("Internal work")),
      option("project.project", t("Project")),
      option("project.task", t("Task")),
    );
    const matches = el("select"),
      query = el("input");
    query.type = "search";
    query.placeholder = t("Search by name");
    const picker = el("div", undefined, "ts-source");
    let chosen = origin || "internal",
      id = sourceId ? num(sourceId) : 0;
    async function search() {
      const found = rows(
        await rpc(kind.value, "search_read", {
          domain: query.value.trim() ? [["name", "ilike", query.value.trim()]] : [],
          fields: ["id", "name"],
          order: "name,id",
          limit: 60,
        }),
      );
      matches.replaceChildren(option("", found.length ? t("Select a result") : t("No matching work items")));
      for (const item of found) matches.append(option(String(num(item["id"])), text(item["name"])));
      id = 0;
    }
    const find = action(t("Search"), search);
    kind.addEventListener("change", () => {
      chosen = kind.value;
      id = 0;
      picker.hidden = chosen === "internal";
      matches.replaceChildren();
      if (!picker.hidden) env.run(() => run(search));
    });
    matches.addEventListener("change", () => {
      id = Number(matches.value);
    });
    picker.append(label(t("Find work"), query), find, label(t("Work item"), matches));
    picker.hidden = true;
    const model = "hr.timesheet.entry";
    async function save(timer = false) {
      if (!name.reportValidity() || !when.reportValidity()) return;
      if (!timer && (!duration.value || !duration.reportValidity())) {
        duration.focus();
        return;
      }
      const n = Number(duration.value);
      let corrected = 0;
      if (correct) {
        const saved = num(await write(model, "correct_entry", {
          ids: [entry!["id"]],
          date: when.value,
          reason: name.value,
          minutes: n,
        }));
        // The correction of a colleague is in their week. My own week opens by its date.
        if (week["owner"] !== true) corrected = await weekOf(saved);
      } else if (updating) {
        await write(model, "edit_entry", { ids: [entry!["id"]], description: name.value, minutes: n });
      } else {
        if (chosen !== "internal" && !id) throw Error(t("Select the project or task first."));
        await write(model, "log_work", {
          date: timer ? week["date"] : when.value,
          source: chosen,
          source_id: id,
          description: name.value,
          minutes: timer ? 0 : n,
          billable: bill.checked,
        });
      }
      selectedDate = correct ? when.value : "";
      if (correct) viewedWeek = corrected;
      await load(selectedDate || text(week["start"]));
    }
    const { f, submit } = formArea(
      correct ? t("Correct approved time") : updating ? t("Edit time entry") : t("Log time"),
      correct ? t("Save correction") : t("Save time"),
      () => save(false),
    );
    saveEditor = async () => {
      if (!f.reportValidity()) throw Error(t("Complete the required time entry fields."));
      await save(false);
      if (dirty) throw Error(t("Complete the time entry."));
    };
    f.append(
      label(correct ? t("Reason for correction") : t("Activity"), name),
      label(t("Work date"), when),
      label(correct ? t("Adjustment in minutes") : t("Minutes worked"), duration),
    );
    if (!entry) {
      if (origin) {
        f.append(el("p", optional(env.action.params["source_name"]) || t("Selected work item")));
      } else f.append(label(t("Work on"), kind), picker);
      f.append(label(t("Billable to customer"), bill));
    }
    const controls = el("div", undefined, "ts-buttons");
    controls.append(submit);
    if (!entry && !week["running"]) controls.append(action(t("Start timer today"), () => save(true)));
    controls.append(
      action(t("Cancel"), async () => {
        if (await discard()) {
          saveEditor = undefined;
          host.replaceChildren();
        }
      }),
    );
    f.append(controls);
    host.replaceChildren(f);
    name.focus();
  }
  function render() {
    if (disposed) return;
    saveEditor = undefined;
    const start = text(week["start"]),
      state = week["state"],
      items = entries(),
      own = week["owner"] === true,
      editable = own && state === "draft",
      // An employee who left can no longer submit or correct: the reviewer does it for them.
      behalf = week["manager"] === true && week["gone"] === true;
    const editor = el("div");
    const header = el("header", undefined, "ts-heading ts-topbar"),
      group = el("div"),
      titleRow = el("div", undefined, "ts-title-row"),
      stateBadge = el("span", stateLabel(state), "ts-state-badge"),
      nav = el("div", undefined, own && !viewedWeek ? "ts-buttons ts-segmented" : "ts-buttons");
    stateBadge.dataset["state"] = String(state);
    titleRow.append(el("h1", own ? t("My timesheet") : t("Weekly review")), stateBadge);
    group.append(
      titleRow,
      el(
        "p",
        format.format(new Date(start + "T12:00:00Z")) +
          " – " +
          format.format(new Date(text(week["end"]) + "T12:00:00Z")),
        "ts-date-range",
      ),
    );
    if (own && !viewedWeek) {
      for (const [caption, offset] of [
        [t("Previous week"), -7],
        [t("This week"), 0],
        [t("Next week"), 7],
      ] as const) {
        nav.append(
          action(caption, async () => {
            if (await discard()) await load(offset ? isoAfter(start, offset) : "");
          }),
        );
      }
    }
    header.append(group, nav);
    const summary = el("dl", undefined, "ts-week-summary");
    const logged = items.reduce((sum, item) => sum + num(item["minutes"]), 0);
    const available = capacity.length === 7 ? capacity.reduce((sum, day) => sum + num(day["available_minutes"]), 0) : undefined;
    for (const [key, caption, minutes] of [
      ["logged", t("Logged time"), logged],
      ["available", t("Available capacity"), available],
      ["remaining", t("Remaining capacity"), available === undefined ? undefined : available - logged],
    ] as const) {
      const metric = el("div");
      metric.dataset["metric"] = key;
      if (key === "remaining" && minutes !== undefined && minutes < 0) metric.dataset["over"] = "true";
      metric.append(el("dt", caption), el("dd", minutes === undefined ? "—" : clockMinutes(minutes)));
      if (key === "logged" && available !== undefined && available > 0) {
        const track = el("span", undefined, "ts-kpi-bar");
        track.setAttribute("aria-hidden", "true");
        const fill = el("span");
        fill.style.width = `${Math.min(100, Math.round((logged / available) * 100))}%`;
        track.append(fill);
        metric.append(track);
      }
      summary.append(metric);
    }
    body.replaceChildren(header, summary);
    const grid = el("div", undefined, "ts-days");
    grid.setAttribute("aria-label", t("Time by day"));
    for (let i = 0; i < 7; i++) {
      const date = isoAfter(start, i),
        total = items.filter((r) => r["date"] === date).reduce((n, r) => n + num(r["minutes"]), 0);
      const card = el("article", undefined, "ts-day");
      card.dataset["logged"] = total > 0 ? "true" : "false";
      card.dataset["future"] = date > text(week["date"]) ? "true" : "false";
      if (date === text(week["date"])) card.setAttribute("aria-current", "date");
      card.append(el("h2", format.format(new Date(date + "T12:00:00Z"))), el("strong", clockMinutes(total)));
      const cap = capacity.find((r) => r["date"] === date);
      if (cap) {
        const dayCap = num(cap["available_minutes"]);
        if (dayCap > 0) {
          const track = el("span", undefined, "ts-day-bar");
          track.setAttribute("aria-hidden", "true");
          const fill = el("span");
          fill.style.width = `${Math.min(100, Math.round((total / dayCap) * 100))}%`;
          track.append(fill);
          card.append(track);
        }
        for (const [field, caption] of [
          ["leave_minutes", t("Leave")],
          ["holiday_minutes", t("Holiday")],
        ] as const) {
          const n = num(cap[field]);
          if (n) card.append(el("small", caption + " " + clockMinutes(n)));
        }
        card.append(
          el("small", t("Remaining capacity") + " " + clockMinutes(dayCap - total)),
        );
      }
      if (editable && date <= text(week["date"])) {
        const addBtn = action(t("Log time"), () => openEditor(editor, date));
        addBtn.classList.add("ts-day-action");
        card.append(addBtn);
      }
      grid.append(card);
    }
    body.append(grid);
    if (capacityError) body.append(el("p", t("Capacity unavailable") + " · " + capacityError, "ts-feedback"));
    if (optional(week["reason"])) body.append(el("p", t("Review note") + " · " + text(week["reason"]), "ts-review-note"));
    body.append(editor);
    if (initialSource && editable) {
      initialSource = false;
      void openEditor(editor, text(week["date"]));
    }
    const entriesCard = el("section", undefined, "ts-entries-card");
    const toolbar = el("div", undefined, "ts-heading ts-entries-header");
    toolbar.append(
      el(
        "h2",
        t("Time entries") + " · " + clockMinutes(items.reduce((n, item) => n + num(item["minutes"]), 0)),
      ),
    );
    const buttons = el("div", undefined, "ts-buttons");
    if (editable) {
      buttons.append(
        action(
          t("Log time"),
          () =>
            openEditor(
              editor,
              start <= text(week["date"]) && text(week["date"]) <= text(week["end"])
                ? text(week["date"])
                : start,
            ),
          "primary",
        ),
      );
      if (items.length && !items.some((item) => item["running"] === true))
        buttons.append(
          action(t("Submit week"), async () => {
            if (!(await discard())) return;
            await write("hr.timesheet.week", "decide", {
              ids: [week["week_id"]],
              decision: "submit",
              reason: "",
            });
            await load(start);
          }),
        );
    }
    if (own && week["running"])
      buttons.append(
        action(t("Stop active timer"), async () => {
          if (!(await discard())) return;
          await write("hr.timesheet.entry", "stop_timer", { ids: [week["running"]] });
          await load(start);
        }),
      );
    toolbar.append(buttons);
    entriesCard.append(toolbar);
    if (!items.length) {
      const empty = el("div", undefined, "ts-empty");
      empty.append(icon("clock"), el("p", t("No time recorded this week.")));
      entriesCard.append(empty);
    }
    const list = el("ul", undefined, "ts-entries");
    for (const item of items) {
      const row = el("li");
      const info = el("div");
      info.append(
        el("strong", text(item["name"])),
        el(
          "small",
          [
            item["date"],
            optional(item["project"]),
            optional(item["task"]),
            item["billable"] ? t("Billable") : t("Internal"),
          ]
            .filter(Boolean)
            .join(" · "),
        ),
      );
      if (item["correction_id"])
        info.append(el("small", t("Corrects entry") + " #" + num(item["correction_id"])));
      const durBadge = el(
        "span",
        item["running"] ? t("Timer running") : clockMinutes(num(item["minutes"])),
        "ts-entry-duration",
      );
      durBadge.dataset["running"] = item["running"] ? "true" : "false";
      row.append(info, durBadge);
      const ops = el("div", undefined, "ts-buttons");
      if (editable || (behalf && state === "draft" && (item["running"] || item["correction_id"]))) {
        if (editable && !item["running"] && !item["correction_id"])
          ops.append(action(t("Edit"), () => openEditor(editor, text(item["date"]), item)));
        const discardBtn = action(t("Discard entry"), async () => {
          if (!(await discard())) return;
          const decision = await env.messages.dialogs.confirm({
            title: t("Discard this time entry?"),
            message: text(item["name"]),
            confirmLabel: t("Discard"),
            destructive: true,
          }).result;
          if (decision === "confirm") {
            await write("hr.timesheet.entry", "discard_entry", { ids: [item["id"]] });
            await load(start);
          }
        });
        discardBtn.classList.add("ts-btn-danger");
        ops.append(discardBtn);
      } else if ((own || behalf) && state === "approved" && !item["correction_id"]) {
        ops.append(action(t("Correct time"), () => openEditor(editor, text(item["date"]), item, true)));
      }
      row.append(ops);
      list.append(row);
    }
    entriesCard.append(list);
    body.append(entriesCard);
    const reviews = week["manager"] === true && (state !== "draft" || (behalf && items.length > 0));
    if (reviews) {
      const reason = el("textarea");
      reason.maxLength = 2000;
      const box = el("section", undefined, "ts-editor");
      const done = { approve: t("Week approved"), return: t("Week returned for correction"), reopen: t("Week reopened") };
      const decide = async (decision: keyof typeof done) => {
        await write("hr.timesheet.week", "decide", {
          ids: [week["week_id"]],
          decision,
          reason: reason.value,
        });
        // The reviewer may no longer read this week once the decision is final.
        if (disposed) return;
        const message = el("p", done[decision]);
        message.setAttribute("role", "status");
        body.replaceChildren(message);
        const open = env.openMenuAction;
        if (open) body.append(action(t("Awaiting My Approval"), () => open("hr_timesheet.review_action"), "primary"));
      };
      if (state === "submitted")
        box.append(
          el("h2", t("Review week")),
          label(t("Return reason"), reason),
          action(t("Approve week"), () => decide("approve"), "primary"),
          action(t("Return for correction"), () => decide("return")),
        );
      else if (state === "draft")
        box.append(
          el("h2", t("Approve for the employee")),
          el("p", t("The employee can no longer submit this week.")),
          label(t("Reason"), reason),
          action(t("Approve week"), () => decide("approve"), "primary"),
        );
      else
        box.append(
          el("h2", t("Reopen week")),
          el("p", t("The employee can change the entries and submit the week again.")),
          label(t("Reason"), reason),
          action(t("Reopen week"), () => decide("reopen")),
        );
      body.append(box);
    }
  }
  body.textContent = t("Loading timesheet…");
  await run(() => load(""));
  if (!week["start"] && !body.querySelector(".ts-empty-card")) {
    renderUnavailable(t("Unable to load timesheet"));
  }
  return {
    dispose() {
      disposed = true;
      lifetime.abort();
      root.remove();
    },
    edits: {
      dirty: () => dirty,
      busy: () => busy,
      save: async () => {
        if (dirty && saveEditor) await saveEditor();
      },
      discard: () => {
        dirty = false;
        if (week["start"]) render();
      },
    },
  };
}
registerClientAction("hr_timesheet.weekly", { create: weekly });
