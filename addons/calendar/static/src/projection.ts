/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { ClientError, t } from "@erpforall/client";
import { civil, dayStart, instant, shiftDay, utc, type Agenda } from "./time.js";

type Row = Record<string, unknown>;
type Predicate = (row: Row) => boolean;

// Native subject search, saved facets, and the projected calendar owner use only
// values visible to this caller. A private row supplies "Busy" as its searchable title.
function search(domain: unknown[]): Predicate {
  let index = 0;
  function next(): Predicate {
    const term = domain[index++];
    if (term === "!") {
      const child = next();
      return (row) => !child(row);
    }
    if (term === "|" || term === "&") {
      const left = next(),
        right = next();
      return (row) =>
        term === "|" ? left(row) || right(row) : left(row) && right(row);
    }
    if (
      !Array.isArray(term) ||
      term.length !== 3 ||
      typeof term[0] !== "string"
    )
      throw new ClientError(
        "validation",
        t("This filter cannot be applied to the calendar."),
      );
    const [key, op, expected] = term;
    if (
      ![
        "name",
        "display_name",
        "owner_id",
        "start_at",
        "end_at",
        "all_day",
      ].includes(key)
    )
      throw new ClientError(
        "validation",
        t(
          "Filter the calendar by subject, calendar owner, dates or all-day status.",
        ),
      );
    if (
      ![
        "=",
        "!=",
        "ilike",
        "not ilike",
        "like",
        "not like",
        "in",
        "not in",
        "<",
        ">",
        "<=",
        ">=",
      ].includes(op)
    )
      throw new ClientError(
        "validation",
        t("This calendar filter operation is unsupported."),
      );
    return (row) => {
      const cell = row[key];
      const owner = key === "owner_id" && cell ? cell as { id: number; display_name: string } : undefined;
      const value = owner ? (op.includes("like") ? owner.display_name : owner.id) : cell;
      if (op === "=") return value === expected;
      if (op === "!=") return value !== expected;
      if (op === "in" || op === "not in")
        return (
          Array.isArray(expected) && expected.includes(value) === (op === "in")
        );
      if (op.includes("like")) {
        const a = String(value ?? ""),
          b = String(expected ?? "");
        const hit = op.endsWith("ilike")
          ? a.toLocaleLowerCase().includes(b.toLocaleLowerCase())
          : a.includes(b);
        return op.startsWith("not") ? !hit : hit;
      }
      if (typeof value !== "string" && typeof value !== "number") return false;
      if (op === "<") return value < expected;
      if (op === ">") return value > expected;
      if (op === "<=") return value <= expected;
      return value >= expected;
    };
  }
  const predicates: Predicate[] = [];
  while (index < domain.length) predicates.push(next());
  return (row) => predicates.every((p) => p(row));
}

export function calendarRecords(data: Agenda, domain: unknown[], viewer: string): Row[] {
  const visible = search(domain);
  let sequence = 0;
  const rows: Row[] = [];
  // Datetime all-day stops in the native renderer represent the last covered day;
  // the agenda API supplies the exclusive end of an interval.
  function base(
    name: string,
    start: string,
    end: string,
    allDay: boolean,
    zone?: string,
  ): Row {
    let first = instant(start),
      last = new Date(instant(end).getTime() - (allDay ? 1000 : 0));
    // Whole days belong to the zone they were entered in: every viewer sees the same dates.
    if (allDay && zone && zone !== viewer) {
      const until = shiftDay(civil(last, zone).slice(0, 10), 1);
      first = dayStart(civil(first, zone).slice(0, 10), viewer);
      last = new Date(dayStart(until, viewer).getTime() - 1000);
    }
    return {
      id: ++sequence,
      name,
      display_name: name,
      start_at: utc(first),
      end_at: utc(last),
      all_day: allDay,
      owner_id: false,
    };
  }
  for (const item of data.meetings) {
    const row = base(item.name, item.start, item.end, item.all_day, item.zone);
    row.owner_id = { id: item.owner_id, display_name: item.owner };
    if (item.id) row.meeting = item;
    if (visible(row)) rows.push(row);
  }
  for (const absence of data.absences) {
    const row = base(absence.name, absence.start, absence.end, absence.all_day, absence.zone);
    if (absence.user_id && absence.user_name)
      row.owner_id = { id: absence.user_id, display_name: absence.user_name };
    if (visible(row)) rows.push(row);
  }
  return rows;
}
