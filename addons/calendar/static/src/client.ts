/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { replies } from "./alerts.js";
import {
  ClientError,
  el,
  newRequestId,
  registerCalendarProjection,
  registerClientActionRedirect,
  t,
  type CalendarProjection,
  type CalendarProjectionEnvironment,
  type DialogHandle,
} from "@erpforall/client";
import { field, meetingEditor, select, type CalendarForm } from "./editor.js";
import {
  dateAt,
  dayStart,
  defaultSlotRange,
  instant,
  shiftDay,
  slots,
  utc,
  type Agenda,
  type Meeting,
  type Person,
} from "./time.js";
import { calendarRecords } from "./projection.js";

/** `HH:MM` from a time input as minutes from midnight; `undefined` for a missing or malformed value. */
function clockMinutes(value: string): number | undefined {
  const match = /^(\d{2}):(\d{2})$/.exec(value);
  if (!match) return undefined;
  const hours = Number(match[1]),
    minutes = Number(match[2]);
  return hours < 24 && minutes < 60 ? hours * 60 + minutes : undefined;
}
function clockValue(minutes: number): string {
  return String(Math.floor(minutes / 60)).padStart(2, "0") + ":" + String(minutes % 60).padStart(2, "0");
}

export function meetingCalendar(
  env: CalendarProjectionEnvironment,
): CalendarProjection {
  const abort = new AbortController(),
    zone = env.editorLocale.tz,
    locale = env.editorLocale.lang.replaceAll("_", "-");
  const dateFormat = new Intl.DateTimeFormat(locale, {
    dateStyle: "medium",
    timeZone: zone,
  });
  const clock = new Intl.DateTimeFormat(locale, {
    timeStyle: "short",
    timeZone: zone,
  });
  let dialog: DialogHandle | undefined,
    form: CalendarForm | undefined,
    dirty = false,
    intent = 0;
  const saving = () => Boolean(form?.querySelector("button[type=submit]:disabled"));
  function begin(): number | undefined {
    if (abort.signal.aborted || dirty || saving()) return undefined;
    return ++intent;
  }
  function current(token: number) {
    return !abort.signal.aborted && intent === token;
  }
  type Issue = {
    id: number;
    name: string;
    start: string;
    end: string;
    summary: string;
    fingerprint: string;
    choice: string | null;
    destination: string;
  };
  const pending = new Map<string, string>();
  async function call(
    method: string,
    args: Record<string, unknown>,
    write = false,
  ): Promise<unknown> {
    const signature = JSON.stringify([method, args]);
    let key = write ? pending.get(signature) : undefined;
    if (write && !key) {
      key = newRequestId();
      pending.set(signature, key);
    }
    const answer = await env.rpc.call(
      "calendar.event",
      method,
      { ...args, context: env.context },
      {
        signal: abort.signal,
        ...(write ? { write: true, idempotencyKey: key! } : {}),
      },
    );
    pending.delete(signature);
    return answer;
  }
  const colleagues = async (): Promise<Person[]> =>
    (await call("people", { query: "" })) as Person[];
  function button(
    label: string,
    act: () => void | Promise<void>,
    primary = false,
  ) {
    const b = el(
      "button",
      label,
      primary ? "erp-button erp-button-primary" : "erp-button",
    );
    b.type = "button";
    b.onclick = () =>
      env.run(async () => {
        b.disabled = true;
        try {
          await act();
        } finally {
          b.disabled = false;
        }
      });
    return b;
  }
  async function dismiss() {
    if (saving()) return false;
    if (!dirty) return true;
    return (
      "confirm" ===
      (await env.messages.dialogs.confirm({
        title: t("Discard changes?"),
        message: t("Your meeting has unsaved changes."),
        confirmLabel: t("Discard"),
      }).result)
    );
  }
  function close() {
    ++intent;
    const previous = dialog;
    dialog = undefined;
    dirty = false;
    form = undefined;
    previous?.dispose();
  }
  function present(title: string) {
    close();
    const body = el("section", undefined, "calendar-workspace");
    const handle = env.messages.dialogs.open({
      title,
      body,
      size: "lg",
      signal: abort.signal,
      dismiss,
      onClose() {
        if (dialog === handle) close();
      },
    });
    dialog = handle;
    return body;
  }
  async function reload(body: HTMLElement) {
    if (body.isConnected) close();
    if (!abort.signal.aborted) await env.reload();
  }
  async function edit(
    start: Date,
    row?: Meeting,
    selected: Person[] = [],
    minutes = 60,
  ) {
    const token = begin();
    if (token === undefined) return;
    const people = await colleagues();
    if (!current(token)) return;
    const body = present(row ? t("Edit meeting") : t("New meeting"));
    form = meetingEditor(
      env,
      call,
      people,
      start,
      row,
      () => reload(body),
      () =>
        env.run(async () => {
          if (await dismiss() && body.isConnected) close();
        }),
      (d) => {
        if (body.isConnected) dirty = d;
      },
      selected,
      minutes,
    );
    body.append(form);
    form.querySelector("input")?.focus();
  }
  function detail(row: Meeting) {
    if (begin() === undefined) return;
    const body = present(row.name);
    const card = el("article", undefined, "calendar-detail");
    card.append(
      el(
        "p",
        dateFormat.format(instant(row.start)) +
          " · " +
          clock.format(instant(row.start)) +
          " – " +
          dateFormat.format(instant(row.end)) +
          " " +
          clock.format(instant(row.end)),
      ),
      el(
        "p",
        (row.external_invitation ? t("Calendar owner") : t("Organizer")) +
          " · " +
          row.owner,
      ),
    );
    if (row.location) card.append(el("p", row.location));
    if (row.description) card.append(el("p", row.description));
    const group = el("ul");
    for (const p of row.attendees ?? []) {
      group.append(el("li", p.name + " · " + t(p.response ?? "pending")));
    }
    card.append(group);
    if (row.external_invitation) {
      card.append(
        el("p", t("Managed by the organizer in the connected calendar.")),
      );
    } else if (row.mine || row.can_cancel) {
      if (row.mine)
        card.append(
          button(
            t("Edit this meeting"),
            () => edit(instant(row.start), row),
            true,
          ),
        );
      else
        card.append(
          el("p", t("The organizer can no longer sign in to this company. You can cancel the meeting as an administrator.")),
        );
      for (const following of row.frequency !== "once"
        ? [false, true]
        : [false])
        card.append(
          button(
            following
              ? t("Cancel this and following meetings")
              : t("Cancel this meeting"),
            async () => {
              const answer = await env.messages.dialogs.confirm({
                title: t("Cancel meeting?"),
                message: following
                  ? t(
                      "This occurrence and every later meeting in this series will be cancelled.",
                    )
                  : row.name,
                confirmLabel: t("Cancel meeting"),
              }).result;
              if (answer === "confirm") {
                await call(
                  "cancel_meeting",
                  { event_id: row.id, revision: row.revision, following },
                  true,
                );
                await reload(body);
              }
            },
          ),
        );
    }
    if (!row.external_invitation && !row.mine && row.rsvp) {
      for (const following of row.frequency !== "once" ? [false, true] : [false])
        for (const [key, label] of replies(following)) {
          const b = button(label, async () => {
            await call("respond", { event_id: row.id, response: key, following }, true);
            await reload(body);
          });
          b.disabled = !following && row.rsvp === key;
          card.append(b);
        }
    }
    body.append(card);
  }
  async function availability() {
    const token = begin();
    if (token === undefined) return;
    const people = await colleagues();
    if (!current(token)) return;
    const body = present(t("Find free time"));
    const panel = el("section", undefined, "calendar-detail"),
      when = el("input"),
      who = el("select");
    when.type = "date";
    when.value = env.date();
    who.multiple = true;
    who.size = 6;
    for (const p of people) {
      const o = el("option", p.name);
      o.value = String(p.id);
      o.selected = p.id === env.userId;
      who.append(o);
    }
    const result = el("div", undefined, "calendar-chips");
    result.setAttribute("aria-live", "polite");
    const from = el("input"),
      to = el("input");
    from.type = to.type = "time";
    from.step = to.step = "1800";
    from.value = clockValue(defaultSlotRange.start);
    to.value = clockValue(defaultSlotRange.end);
    const range = el("div", undefined, "calendar-search-range");
    range.append(
      field(t("Search from"), from),
      field(t("Search to"), to),
      el(
        "p",
        t("This range applies to this search only. It does not change stored working hours."),
      ),
    );
    const duration = select(
      [
        ["30", t("30 minutes")],
        ["60", t("1 hour")],
      ],
      "30",
    );
    // An edit invalidates both the visible slots and any pending availability read.
    function invalidateResults() {
      ++intent;
      result.replaceChildren();
    }
    panel.addEventListener("input", invalidateResults);
    panel.addEventListener("change", invalidateResults);
    panel.append(
      el("p", t("Meetings in the companies you have selected count as busy, and leave and holidays of the current company. A colleague may have other meetings or leave in another company.")),
      field(t("Colleagues"), who),
      field(t("Date"), when),
      range,
      field(t("Duration"), duration),
      button(
        t("Find times"),
        async () => {
          const search = begin();
          if (search === undefined) return;
          result.replaceChildren();
          const day = when.value;
          if (!day) throw new Error(t("Choose a date."));
          const users = Array.from(who.selectedOptions, (o) => Number(o.value));
          if (!users.length)
            throw new Error(t("Choose at least one colleague."));
          const start = clockMinutes(from.value),
            end = clockMinutes(to.value);
          if (start === undefined || end === undefined)
            throw new Error(t("Enter a search start and end time."));
          const minutes = Number(duration.value);
          // Refuse an impossible search before the read; this also rejects a missing local start time.
          slots(day, zone, [], minutes, new Date(), { start, end });
          const matchesSearch = () =>
            current(search) &&
            body.isConnected &&
            when.value === day &&
            clockMinutes(from.value) === start &&
            clockMinutes(to.value) === end &&
            Number(duration.value) === minutes &&
            Array.from(who.selectedOptions, (o) => Number(o.value)).join(",") === users.join(",");
          const bounds = {
            start: utc(dayStart(day, zone)),
            end: utc(dayStart(shiftDay(day, 1), zone)),
          };
          const busy = (await call("availability", { ...bounds, users })) as {
            start: string;
            end: string;
          }[];
          // The dialog, date, range or colleague selection may have changed while the read was in flight.
          if (!matchesSearch()) return;
          const values = slots(day, zone, busy, minutes, new Date(), { start, end });
          const selected = people.filter(
            (p) => users.includes(p.id) && p.id !== env.userId,
          );
          for (const value of values)
            result.append(
              button(clock.format(value), () => {
                if (!matchesSearch()) return;
                return edit(value, undefined, selected, minutes);
              }),
            );
          if (!values.length)
            result.append(
              el(
                "p",
                t("No shared free time between {from} and {to} on this date.", {
                  from: clock.format(dateAt(day, start, zone)),
                  to: clock.format(dateAt(day, end, zone)),
                }),
              ),
            );
        },
        true,
      ),
      result,
    );
    body.append(panel);
  }
  async function conflicts() {
    const token = begin();
    if (token === undefined) return;
    const issues = (await call("sync_issues", {})) as Issue[];
    if (!current(token)) return;
    const panel = present(t("Calendar conflicts"));
    if (!issues.length) panel.append(el("p", t("No calendar conflicts.")));
    for (const issue of issues) {
      const entry = el("article");
      entry.append(
        el("h3", issue.name),
        el("p", "ERP · " + issue.start + " – " + issue.end + " UTC"),
        el("p", issue.destination + " · " + issue.summary),
      );
      if (issue.choice) entry.append(el("p", t("Waiting for synchronization")));
      else
        for (const [key, label] of [
          ["local", t("Keep ERP version")],
          ["remote", t("Keep connected version")],
        ] as const) {
          entry.append(
            button(label, async () => {
              await call(
                "conflict_choice",
                {
                  event_id: issue.id,
                  fingerprint: issue.fingerprint,
                  choice: key,
                },
                true,
              );
              await reload(panel);
            }),
          );
        }
      panel.append(entry);
    }
  }

  const controls = el("div", undefined, "meeting-calendar-tools");
  const scope = select(
    [
      ["mine", t("My agenda")],
      ["team", t("Team agenda")],
    ],
    "mine",
  );
  scope.setAttribute("aria-label", t("Calendar scope"));
  scope.onchange = () => env.run(env.reload);
  controls.append(
    scope,
    button(t("Find free time"), availability),
    button(t("Calendar conflicts"), conflicts),
  );
  return {
    controls,
    edits: {
      dirty: () => dirty || saving(),
      busy: saving,
      discard: () => { if (!saving()) close(); },
      save: async () => { await form?.saveDraft(); },
    },
    create: edit,
    async read({ start, end, domain }) {
      const data = (await call("agenda", {
        start,
        end,
        team: scope.value === "team",
      })) as Agenda;
      if (data.truncated)
        throw new ClientError(
          "validation",
          t(
            "This range exceeds 1,000 meetings. Choose a shorter range or My agenda.",
          ),
        );
      return { records: calendarRecords(data, domain, zone) };
    },
    canOpen: (row) => Boolean(row.meeting),
    async open(record) {
      const row = record.meeting as Meeting | undefined;
      if (row?.id) detail(row);
    },
    dispose() {
      close();
      abort.abort();
      controls.remove();
    },
  };
}
registerCalendarProjection("calendar.event", meetingCalendar);

// Preserve existing bookmarks to the former client action through the normal window action.
registerClientActionRedirect(
  "calendar.agenda",
  async ({ route, rpc, context, signal }) => {
    const action = (await rpc.call(
      "ir.actions.act_window",
      "erp_load_web_action_ref",
      { xml_id: "calendar.action_meeting_calendar", context },
      { signal },
    )) as { wire_major: number; target: string; id: number };
    if (
      action.wire_major !== 1 ||
      action.target !== "current" ||
      !Number.isSafeInteger(action.id) ||
      action.id < 1
    )
      throw new ClientError("server", t("Invalid Calendar action."));
    return {
      action: String(action.id),
      menu: route.menu,
      cids: route.cids,
      debug: route.debug,
      view_type: "calendar",
    };
  },
);
