/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { t } from "@erpforall/client";
export function utc(value: Date): string {
  return value.toISOString().slice(0, 19).replace("T", " ");
}
export function instant(value: string): Date {
  return new Date(value.replace(" ", "T").replace(/Z?$/, "Z"));
}
export function civil(value: Date, zone: string): string {
  const parts = new Intl.DateTimeFormat("en-CA", {
    timeZone: zone,
    year: "numeric",
    month: "2-digit",
    day: "2-digit",
    hour: "2-digit",
    minute: "2-digit",
    second: "2-digit",
    hourCycle: "h23",
  }).formatToParts(value);
  const part = (key: string) => parts.find((p) => p.type === key)?.value ?? "";
  return (
    part("year") +
    "-" +
    part("month") +
    "-" +
    part("day") +
    "T" +
    part("hour") +
    ":" +
    part("minute") +
    ":" +
    part("second")
  );
}
export function dateAt(day: string, minutes: number, zone: string): Date {
  const desired = Date.parse(day + "T00:00:00Z") + minutes * 60000;
  let guess = desired;
  for (let n = 0; n < 5; n++) {
    const seen = Date.parse(civil(new Date(guess), zone) + "Z");
    if (seen === desired) return new Date(guess);
    guess += desired - seen;
  }
  throw new Error("This local time does not exist in the selected time zone.");
}
/** The first moment of `day`: a zone can skip midnight when its summer time starts. */
export function dayStart(day: string, zone: string): Date {
  try {
    return dateAt(day, 0, zone);
  } catch {
    return dateAt(day, 60, zone);
  }
}
export function shiftDay(day: string, days: number): string {
  return new Date(Date.parse(day + "T12:00:00Z") + days * 86400000).toISOString().slice(0, 10);
}
export function monday(day: string): string {
  return shiftDay(day, -((new Date(day + "T12:00:00Z").getUTCDay() + 6) % 7));
}
export interface Person {
  id: number;
  name: string;
  response?: string;
}
export interface Meeting {
  id: number | null;
  name: string;
  owner: string;
  owner_id: number;
  mine: boolean;
  rsvp: string | null;
  start: string;
  end: string;
  zone: string;
  all_day: boolean;
  busy_users: number[];
  /** The organizer left: a Settings administrator may cancel the meeting. */
  can_cancel?: boolean;
  revision?: number;
  private?: boolean;
  location?: string;
  description?: string;
  frequency?: string;
  key?: string;
  external_invitation?: boolean;
  destination?: string;
  reminder?: number;
  guests?: string;
  attendees?: Person[];
}
export interface Block {
  name: string;
  start: string;
  end: string;
  user_id: number | null;
  user_name?: string;
  employee_id: number | null;
  kind: string;
  all_day: boolean;
  zone?: string;
}
export interface Agenda {
  meetings: Meeting[];
  absences: Block[];
  truncated: boolean;
}
export function overlaps(a: Date, b: Date, start: string, end: string): boolean {
  return instant(start) < b && instant(end) > a;
}
/** The old fixed 09:00–17:00 window. A search dialog starts here and may narrow or widen it for one search. */
export const defaultSlotRange = { start: 9 * 60, end: 17 * 60 } as const;
export interface SlotRange {
  start: number;
  end: number;
}
export function slots(
  day: string,
  zone: string,
  busy: readonly { start: string; end: string }[],
  minutes: number,
  now: Date,
  range: SlotRange = defaultSlotRange,
): Date[] {
  if (!Number.isInteger(minutes) || minutes <= 0)
    throw new Error(t("The meeting duration must be a whole number of minutes greater than zero."));
  const { start, end } = range;
  if (!Number.isInteger(start) || !Number.isInteger(end) || start < 0 || end > 1440 || start >= end)
    throw new Error(t("Pick a search start and end within one day, with the start before the end."));
  // Both boundaries must exist locally; a skipped end would otherwise compare wall minutes only.
  const first = dateAt(day, start, zone),
    last = dateAt(day, end, zone);
  // The wall span can be shorter or longer than the real one across a clock change, so only reject a
  // duration that fits neither: otherwise a valid empty search would turn into an error.
  if (minutes > Math.max(end - start, (last.getTime() - first.getTime()) / 60000))
    throw new Error(t("The meeting duration is longer than the search range."));
  const result: Date[] = [];
  for (let m = start; m <= end; m += 30) {
    let begin: Date;
    try {
      begin = dateAt(day, m, zone);
    } catch {
      continue; // A local time the clock skips inside the range is not a candidate start.
    }
    const slotEnd = new Date(begin.getTime() + minutes * 60000);
    // Wall minutes hide the real span at a daylight-saving change, so compare instants.
    if (begin < now || begin < first || slotEnd > last) continue;
    if (!busy.some((b) => overlaps(begin, slotEnd, b.start, b.end))) result.push(begin);
  }
  return result;
}
