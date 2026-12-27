/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, it, vi } from "vitest";
import { meetingCalendar } from "../src/client.js";
import type { Agenda, Meeting, Person } from "../src/time.js";
import type { CalendarProjectionEnvironment } from "@erpforall/client";

const guest: Meeting = {
  id: 17,
  name: "Board meeting",
  owner: "Indah",
  owner_id: 2,
  mine: false,
  rsvp: "pending",
  start: "2027-01-04 01:00:00",
  end: "2027-01-04 02:00:00",
  zone: "Asia/Jakarta",
  all_day: false,
  busy_users: [],
};
function setup(options: {
  people?: Person[];
  availability?: { start: string; end: string }[];
  tz?: string;
  meetings?: Meeting[];
  holidayZone?: string;
} = {}) {
  const data: Agenda = {
    meetings: options.meetings ?? [guest, { ...guest, id: null, name: "Busy", rsvp: null }],
    absences: [
      {
        name: "Public holiday",
        start: "2027-01-04T17:00:00Z",
        end: "2027-01-05T17:00:00Z",
        kind: "holiday",
        user_id: null,
        employee_id: null,
        all_day: true,
        ...(options.holidayZone ? { zone: options.holidayZone } : {}),
      },
    ],
    truncated: false,
  };
  const rpc = vi.fn(async (_model: string, method: string): Promise<unknown> =>
    method === "agenda"
      ? data
      : method === "people"
        ? options.people ?? []
        : method === "availability"
          ? options.availability ?? []
          : method === "sync_issues"
            ? []
            : true,
  );
  const reload = vi.fn(async () => {});
  const dialogs = {
    open: vi.fn(({ body, onClose }: { body: HTMLElement; onClose?: () => void }) => {
      document.body.append(body);
      function close() {
        body.remove();
        onClose?.();
      }
      return { dispose: close, close };
    }),
  };
  const env = {
    rpc: { call: rpc },
    context: { allowed_company_ids: [5] },
    editorLocale: { tz: options.tz ?? "Asia/Jakarta", lang: "en_US" },
    userId: 4,
    messages: { dialogs },
    run: (f: () => Promise<void>) => void f(),
    date: () => "2027-01-04",
    reload,
  } as unknown as CalendarProjectionEnvironment;
  return { ui: meetingCalendar(env), rpc, dialogs, reload };
}
const period = {
  start: "2027-01-03 17:00:00",
  end: "2027-01-10 17:00:00",
  domain: [],
  limit: 200,
};
afterEach(() => {
  vi.useRealTimers();
  document.body.replaceChildren();
});
it("binds the ERP calendar range, filters its masked rows, and preserves exclusive holiday stops", async () => {
  const { ui, rpc, reload } = setup();
  const scope = ui.controls.querySelector("select")!;
  scope.value = "team";
  scope.dispatchEvent(new Event("change"));
  expect(reload).toHaveBeenCalledOnce();
  const { records } = await ui.read(period);
  expect(rpc).toHaveBeenCalledWith(
    "calendar.event",
    "agenda",
    {
      start: period.start,
      end: period.end,
      team: true,
      context: { allowed_company_ids: [5] },
    },
    expect.anything(),
  );
  expect(records).toHaveLength(3);
  expect(ui.canOpen(records[0]!)).toBe(true);
  expect(ui.canOpen(records[1]!)).toBe(false);
  expect(ui.canOpen(records[2]!)).toBe(false);
  expect(records[2]!["end_at"]).toBe("2027-01-05 16:59:59");
  const filtered = await ui.read({
    ...period,
    domain: [["name", "ilike", "Board"]],
  });
  expect(filtered.records).toHaveLength(1);
  const byOwner = await ui.read({ ...period, domain: [["owner_id", "ilike", "inda"]] });
  expect(byOwner.records.map(row => row["name"])).toEqual(["Board meeting", "Busy"]);
  expect((await ui.read({ ...period, domain: [["owner_id", "=", 2]] })).records).toEqual(byOwner.records);
  ui.dispose();
});
it.each([
  ["Asia/Makassar", "Asia/Jakarta", "2026-12-27 17:00:00", "2026-12-28 17:00:00", "2026-12-27 16:00:00", "2026-12-28 15:59:59"],
  ["Asia/Jakarta", "Asia/Makassar", "2026-12-27 16:00:00", "2026-12-28 16:00:00", "2026-12-27 17:00:00", "2026-12-28 16:59:59"],
])("shows a viewer in %s an all-day meeting of %s on its own date only", async (tz, zone, start, end, first, last) => {
  const { ui } = setup({ tz, meetings: [{ ...guest, all_day: true, zone, start, end }], holidayZone: "Asia/Jakarta" });
  const { records } = await ui.read(period);
  expect(records[0]).toMatchObject({ start_at: first, end_at: last });
  // The holiday of 5 January in Jakarta covers the viewer's own 5 January.
  expect(records[1]).toMatchObject(tz === "Asia/Makassar"
    ? { start_at: "2027-01-04 16:00:00", end_at: "2027-01-05 15:59:59" }
    : { start_at: "2027-01-04 17:00:00", end_at: "2027-01-05 16:59:59" });
  ui.dispose();
});
it("shows an all-day meeting on a day that starts at one o'clock", async () => {
  // Clocks in Santiago go from midnight to 01:00 on 6 September 2026.
  const { ui } = setup({ tz: "America/Santiago", meetings: [{ ...guest, all_day: true, start: "2026-09-05 17:00:00", end: "2026-09-06 17:00:00" }] });
  const { records } = await ui.read(period);
  expect(records[0]).toMatchObject({ start_at: "2026-09-06 04:00:00", end_at: "2026-09-07 02:59:59" });
  ui.dispose();
});
it("answers a whole series and lets an administrator cancel for an organizer who left", async () => {
  const { ui, rpc, reload } = setup();
  await ui.open({ meeting: { ...guest, frequency: "weekly" } });
  buttonIn(document, "Decline this and following meetings").click();
  await vi.waitFor(() => expect(reload).toHaveBeenCalled());
  expect(rpc).toHaveBeenCalledWith(
    "calendar.event",
    "respond",
    expect.objectContaining({ event_id: 17, response: "declined", following: true }),
    expect.objectContaining({ write: true }),
  );
  await ui.open({ meeting: { ...guest, rsvp: null, can_cancel: true, revision: 3, frequency: "weekly" } });
  expect(buttonIn(document, "Cancel this and following meetings")).toBeTruthy();
  expect(buttonIn(document, "Edit this meeting")).toBeUndefined();
  ui.dispose();
});
it("opens the meeting dialog from New event and lets an invitee RSVP through their detail", async () => {
  const { ui, rpc, dialogs, reload } = setup();
  await ui.create!(new Date("2027-01-05T03:00:00Z"));
  expect(dialogs.open).toHaveBeenCalledWith(
    expect.objectContaining({ title: "New meeting" }),
  );
  expect(
    document.querySelector("input[type=datetime-local]")?.getAttribute("type"),
  ).toBe("datetime-local");
  const { records } = await ui.read(period);
  await ui.open(records[0]!);
  const accept = [...document.querySelectorAll("button")].find(
    (b) => b.textContent === "Accept",
  )!;
  expect(accept).toBeTruthy();
  accept.click();
  await vi.waitFor(() => expect(reload).toHaveBeenCalled());
  expect(rpc).toHaveBeenCalledWith(
    "calendar.event",
    "respond",
    expect.objectContaining({ event_id: 17, response: "accepted" }),
    expect.objectContaining({ write: true }),
  );
  ui.dispose();
});

it("only the latest dialog opens and the shell observes dirty and pending meeting edits", async () => {
  const { ui, rpc, dialogs } = setup();
  let resolveFree!: (value: unknown) => void;
  rpc.mockImplementationOnce(() => new Promise(resolve => { resolveFree = resolve; }));
  const free = [...ui.controls.querySelectorAll("button")].find(b => b.textContent === "Find free time")!;
  free.click();
  const date = new Date("2027-01-05T03:00:00Z");
  await ui.create!(date);
  function modify() {
    const subject = document.querySelector<HTMLInputElement>("form input")!;
    subject.value = "Quarterly planning";
    subject.dispatchEvent(new Event("input", { bubbles: true }));
  }
  modify();
  expect(ui.edits!.dirty()).toBe(true);
  resolveFree([]);
  await vi.waitFor(() => expect(free.disabled).toBe(false));
  expect(dialogs.open).toHaveBeenCalledTimes(1);
  expect(ui.edits!.dirty()).toBe(true);
  let resolveSave!: (value: unknown) => void;
  rpc.mockImplementationOnce(() => new Promise(resolve => { resolveSave = resolve; }));
  const save = ui.edits!.save();
  expect(ui.edits!.busy()).toBe(true);
  ui.edits!.discard();
  expect(ui.edits!.dirty()).toBe(true);
  resolveSave(true);
  await save;
  expect(ui.edits!.busy()).toBe(false);
  expect(ui.edits!.dirty()).toBe(false);
  await ui.create!(date);
  modify();
  ui.edits!.discard();
  expect(document.querySelector("form")).toBeNull();
  expect(ui.edits!.dirty()).toBe(false);
  await ui.create!(date);
  modify();
  ui.dispose();
  expect(ui.edits!.dirty()).toBe(false);
  expect(document.querySelector("form")).toBeNull();
});

it("locks meeting inputs until the save finishes and restores editable controls after failure", async () => {
  const { ui, rpc } = setup();
  await ui.open({ meeting: { ...guest, mine: true, rsvp: null } });
  [...document.querySelectorAll("button")].find(b => b.textContent === "Edit this meeting")!.click();
  await vi.waitFor(() => expect(document.querySelector("form")).toBeTruthy());
  const form = document.querySelector("form")!;
  const subject = form.querySelector("input")!;
  const destination = [...form.querySelectorAll("select")].find(select => select.value === "internal")!;
  expect(destination.disabled).toBe(true);
  subject.value = "Updated subject";
  subject.dispatchEvent(new Event("input", { bubbles: true }));
  let rejectSave!: (reason: Error) => void;
  rpc.mockImplementationOnce(() => new Promise((_resolve, reject) => { rejectSave = reject; }));
  const saving = ui.edits!.save();
  expect(form.getAttribute("aria-busy")).toBe("true");
  expect(form.querySelectorAll("input:enabled, button:enabled, select:enabled, textarea:enabled")).toHaveLength(0);
  rejectSave(new Error("Connection interrupted"));
  await expect(saving).rejects.toThrow("Connection interrupted");
  expect(ui.edits!.dirty()).toBe(true);
  expect(ui.edits!.busy()).toBe(false);
  expect(subject.disabled).toBe(false);
  expect(subject.value).toBe("Updated subject");
  expect(form.hasAttribute("aria-busy")).toBe(false);
  expect(destination.disabled).toBe(true);
  await ui.edits!.save();
  expect(ui.edits!.dirty()).toBe(false);
  expect(document.querySelector("form")).toBeNull();
  ui.dispose();
});
async function openFreeTime(ui: { controls: HTMLElement }) {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date("2027-01-03T12:00:00Z"));
  buttonIn(ui.controls, "Find free time").click();
  await vi.waitFor(() =>
    expect(document.querySelector(".calendar-workspace")).not.toBeNull(),
  );
  const body = document.querySelector<HTMLElement>(".calendar-workspace")!;
  const [from, to] = [
    ...body.querySelectorAll<HTMLInputElement>('input[type="time"]'),
  ] as [HTMLInputElement, HTMLInputElement];
  return { body, from, to };
}
function buttonIn(root: ParentNode, label: string): HTMLButtonElement {
  return [...root.querySelectorAll("button")].find(
    (b) => b.textContent === label,
  )!;
}
it("offers a per-search time range that starts at 09:00-17:00", async () => {
  const { ui } = setup({ people: [{ id: 4, name: "Me" }] });
  const { body, from, to } = await openFreeTime(ui);
  expect(from.value).toBe("09:00");
  expect(to.value).toBe("17:00");
  expect(body.textContent).toContain("Search from");
  expect(body.textContent).toContain("Search to");
  expect(body.textContent).toContain("applies to this search only");
  expect(body.textContent).toContain("does not change stored working hours");
  ui.dispose();
});
it("searches only the chosen range and keeps the server read to the whole day", async () => {
  const { ui, rpc } = setup({ people: [{ id: 4, name: "Me" }] });
  const { body, from, to } = await openFreeTime(ui);
  from.value = "07:00";
  to.value = "09:00";
  buttonIn(body, "Find times").click();
  await vi.waitFor(() =>
    expect(body.querySelectorAll(".calendar-chips button")).toHaveLength(4),
  );
  expect(
    [...body.querySelectorAll(".calendar-chips button")].map(
      (b) => b.textContent,
    ),
  ).toEqual(["7:00 AM", "7:30 AM", "8:00 AM", "8:30 AM"]);
  expect(rpc).toHaveBeenCalledWith(
    "calendar.event",
    "availability",
    expect.objectContaining({
      start: "2027-01-03 17:00:00",
      end: "2027-01-04 17:00:00",
      users: [4],
    }),
    expect.anything(),
  );
  ui.dispose();
});
it("names the chosen range when no shared time is free in it", async () => {
  const { ui } = setup({
    people: [{ id: 4, name: "Me" }],
    availability: [
      { start: "2027-01-04 00:00:00", end: "2027-01-04 02:00:00" },
    ],
  });
  const { body, from, to } = await openFreeTime(ui);
  from.value = "07:00";
  to.value = "09:00";
  buttonIn(body, "Find times").click();
  await vi.waitFor(() =>
    expect(body.textContent).toContain("No shared free time between"),
  );
  expect(body.textContent).toContain("7:00 AM and 9:00 AM");
  ui.dispose();
});
it("drops a free-time answer for a date the dialog no longer shows", async () => {
  const { ui, rpc } = setup({ people: [{ id: 4, name: "Me" }] });
  const { body } = await openFreeTime(ui);
  let resolveBusy!: (value: unknown) => void;
  rpc.mockImplementationOnce(
    () => new Promise((resolve) => (resolveBusy = resolve)),
  );
  const find = buttonIn(body, "Find times");
  find.click();
  body.querySelector<HTMLInputElement>('input[type="date"]')!.value =
    "2027-01-06";
  resolveBusy([]);
  await vi.waitFor(() => expect(find.disabled).toBe(false));
  expect(body.querySelectorAll(".calendar-chips button")).toHaveLength(0);
  expect(body.textContent).not.toContain("No shared free time");
  ui.dispose();
});
it("drops a free-time answer after another dialog replaces the search", async () => {
  const { ui, rpc } = setup({ people: [{ id: 4, name: "Me" }] });
  const { body } = await openFreeTime(ui);
  let resolveBusy!: (value: unknown) => void;
  rpc.mockImplementationOnce(
    () => new Promise((resolve) => (resolveBusy = resolve)),
  );
  buttonIn(body, "Find times").click();
  buttonIn(ui.controls, "Find free time").click();
  await vi.waitFor(() => expect(body.isConnected).toBe(false));
  resolveBusy([]);
  await new Promise((resolve) => setTimeout(resolve, 0));
  const latest = document.querySelector<HTMLElement>(".calendar-workspace")!;
  expect(latest).not.toBe(body);
  expect(latest.querySelectorAll(".calendar-chips button")).toHaveLength(0);
  ui.dispose();
});
it.each([
  ["date", "2027-01-05", "change"],
  ["from", "08:00", "input"],
  ["to", "08:30", "change"],
  ["colleagues", "2", "change"],
  ["duration", "60", "change"],
] as const)("clears displayed slots when %s changes", async (name, value, event) => {
  const { ui, rpc } = setup({ people: [{ id: 4, name: "Me" }, { id: 2, name: "Colleague" }] });
  const { body, from, to } = await openFreeTime(ui);
  from.value = "07:00";
  to.value = "09:00";
  buttonIn(body, "Find times").click();
  await vi.waitFor(() => expect(body.querySelectorAll(".calendar-chips button")).toHaveLength(4));
  const oldSlot = buttonIn(body, "7:00 AM");
  const field = {
    date: body.querySelector<HTMLInputElement>('input[type="date"]')!,
    from,
    to,
    colleagues: body.querySelector<HTMLSelectElement>("select[multiple]")!,
    duration: body.querySelector<HTMLSelectElement>("select:not([multiple])")!,
  }[name];
  field.value = value;
  field.dispatchEvent(new Event(event, { bubbles: true }));
  expect(body.querySelector(".calendar-chips")!.childElementCount).toBe(0);
  rpc.mockClear();
  oldSlot.click();
  expect(rpc).not.toHaveBeenCalled();
  ui.dispose();
});
it("checks the current range on click and lets the user search again", async () => {
  const { ui, rpc } = setup({ people: [{ id: 4, name: "Me" }] });
  const { body, from, to } = await openFreeTime(ui);
  from.value = "07:00";
  to.value = "09:00";
  const find = buttonIn(body, "Find times");
  find.click();
  await vi.waitFor(() => expect(buttonIn(body, "7:00 AM")).toBeDefined());
  // Programmatic edits do not emit input events.
  from.value = "14:00";
  to.value = "16:00";
  rpc.mockClear();
  buttonIn(body, "7:00 AM").click();
  expect(rpc).not.toHaveBeenCalled();
  find.click();
  await vi.waitFor(() => expect(buttonIn(body, "2:00 PM")).toBeDefined());
  expect(buttonIn(body, "7:00 AM")).toBeUndefined();
  ui.dispose();
});
it("opens the meeting from a slot with the searched duration and colleagues", async () => {
  const people = [
    { id: 2, name: "Andi" },
    { id: 3, name: "Sari" },
    { id: 4, name: "Me" },
  ];
  const { ui } = setup({ people });
  const { body, from, to } = await openFreeTime(ui);
  const who = body.querySelectorAll<HTMLSelectElement>("select")[0]!;
  for (const option of [...who.options])
    option.selected = option.value === "2" || option.value === "3";
  from.value = "07:00";
  to.value = "12:00";
  const duration = body.querySelectorAll<HTMLSelectElement>("select")[1]!;
  duration.value = "60";
  buttonIn(body, "Find times").click();
  await vi.waitFor(() =>
    expect(
      body.querySelectorAll(".calendar-chips button").length,
    ).toBeGreaterThan(0),
  );
  buttonIn(body, "7:00 AM").click();
  await vi.waitFor(() =>
    expect(document.querySelector("form.calendar-editor")).not.toBeNull(),
  );
  const form = document.querySelector("form.calendar-editor")!;
  const [start, end] = [
    ...form.querySelectorAll<HTMLInputElement>('input[type="datetime-local"]'),
  ] as [HTMLInputElement, HTMLInputElement];
  expect(start.value).toBe("2027-01-04T07:00");
  expect(end.value).toBe("2027-01-04T08:00");
  expect(
    [...form.querySelectorAll("button")].map((b) => b.getAttribute("aria-label")),
  ).toEqual(expect.arrayContaining(["Remove Andi", "Remove Sari"]));
  expect(form.querySelector('[aria-label="Remove Me"]')).toBeNull();
  ui.dispose();
});
