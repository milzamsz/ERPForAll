/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { describe, expect, it } from "vitest";
import { civil, dateAt, monday, slots, utc } from "../src/time.js";
describe("meeting time and shared availability", () => {
  it("handles local Mondays and rejects a skipped civil time", () => {
    expect(monday("2027-01-03")).toBe("2026-12-28");
    expect(civil(dateAt("2026-11-30", 540, "Asia/Jakarta"), "Asia/Jakarta")).toBe("2026-11-30T09:00:00");
    expect(() => dateAt("2026-03-08", 150, "America/New_York")).toThrow();
  });
  it("excludes conflicting intervals and offers an immediately adjacent slot", () => {
    const busy = [{ start: "2026-12-01 02:00:00", end: "2026-12-01 02:30:00" }];
    const free = slots("2026-12-01", "Asia/Jakarta", busy, 30, new Date("2026-11-30T00:00:00Z"));
    expect(utc(free[0]!)).toBe("2026-12-01 02:30:00");
  });
  it("keeps the old 09:00-17:00 window and its sixteen half-hour slots by default", () => {
    const free = slots("2026-12-01", "Asia/Jakarta", [], 30, new Date("2026-11-30T00:00:00Z"));
    expect(free).toHaveLength(16);
    expect(utc(free[0]!)).toBe("2026-12-01 02:00:00");
    expect(utc(free.at(-1)!)).toBe("2026-12-01 09:30:00");
  });
  it("searches an earlier or later range and still steps by thirty minutes", () => {
    const now = new Date("2026-11-30T00:00:00Z");
    const early = slots("2026-12-01", "Asia/Jakarta", [], 30, now, { start: 7 * 60, end: 10 * 60 });
    expect(early).toHaveLength(6);
    expect(utc(early[0]!)).toBe("2026-12-01 00:00:00");
    expect(utc(early.at(-1)!)).toBe("2026-12-01 02:30:00");
    const late = slots("2026-12-01", "Asia/Jakarta", [], 30, now, { start: 18 * 60, end: 22 * 60 });
    expect(late).toHaveLength(8);
    expect(utc(late[0]!)).toBe("2026-12-01 11:00:00");
    expect(utc(late.at(-1)!)).toBe("2026-12-01 14:30:00");
  });
  it("never lets a meeting run past the end of the chosen range", () => {
    const free = slots("2026-12-01", "Asia/Jakarta", [], 60, new Date("2026-11-30T00:00:00Z"), {
      start: 9 * 60,
      end: 17 * 60,
    });
    expect(free).toHaveLength(15);
    expect(utc(free.at(-1)!)).toBe("2026-12-01 09:00:00");
    const lastEnd = dateAt("2026-12-01", 17 * 60, "Asia/Jakarta").getTime();
    for (const begin of free) expect(begin.getTime() + 60 * 60000).toBeLessThanOrEqual(lastEnd);
  });
  it("rejects a conflict and accepts the slot right after it", () => {
    const busy = [{ start: "2026-12-01 02:30:00", end: "2026-12-01 03:30:00" }];
    const free = slots("2026-12-01", "Asia/Jakarta", busy, 30, new Date("2026-11-30T00:00:00Z"));
    const times = free.map((value) => utc(value));
    expect(times).toContain("2026-12-01 02:00:00");
    expect(times).not.toContain("2026-12-01 02:30:00");
    expect(times).not.toContain("2026-12-01 03:00:00");
    expect(times).toContain("2026-12-01 03:30:00");
  });
  it("does not offer a slot that already started", () => {
    const free = slots("2026-12-01", "Asia/Jakarta", [], 30, new Date("2026-12-01T05:00:00Z"));
    expect(utc(free[0]!)).toBe("2026-12-01 05:00:00");
    expect(free).toHaveLength(10);
    expect(free.every((value) => value >= new Date("2026-12-01T05:00:00Z"))).toBe(true);
  });
  it("uses the selected zone, including across a daylight-saving change", () => {
    const now = new Date("2027-01-01T00:00:00Z");
    expect(utc(slots("2027-03-10", "America/New_York", [], 30, now)[0]!)).toBe("2027-03-10 14:00:00");
    expect(utc(slots("2027-03-14", "America/New_York", [], 30, now)[0]!)).toBe("2027-03-14 13:00:00");
    expect(utc(slots("2027-11-07", "America/New_York", [], 30, now)[0]!)).toBe("2027-11-07 14:00:00");
    expect(utc(slots("2026-12-01", "Asia/Jakarta", [], 30, new Date("2026-11-30T00:00:00Z"))[0]!)).toBe(
      "2026-12-01 02:00:00",
    );
  });
  it("refuses a range that starts at a local time the clock skips", () => {
    expect(() =>
      slots("2027-03-14", "America/New_York", [], 30, new Date("2027-03-13T00:00:00Z"), {
        start: 2 * 60,
        end: 4 * 60,
      }),
    ).toThrow("This local time does not exist in the selected time zone.");
  });
  it("refuses a range that ends at a local time the clock skips", () => {
    expect(() =>
      slots("2027-03-14", "America/New_York", [], 30, new Date("2027-03-13T00:00:00Z"), {
        start: 60,
        end: 2 * 60,
      }),
    ).toThrow("This local time does not exist in the selected time zone.");
  });
  it("does not return a spring-forward slot whose real end passes the range end", () => {
    const now = new Date("2027-03-13T00:00:00Z");
    // The wall clock is 01:30-03:00, but 02:00-03:00 never happens: only thirty real minutes remain.
    expect(
      slots("2027-03-14", "America/New_York", [], 90, now, { start: 90, end: 3 * 60 }),
    ).toHaveLength(0);
    const short = slots("2027-03-14", "America/New_York", [], 30, now, { start: 90, end: 3 * 60 });
    expect(short).toHaveLength(1);
    expect(utc(short[0]!)).toBe("2027-03-14 06:30:00");
    expect(civil(short[0]!, "America/New_York")).toBe("2027-03-14T01:30:00");
    expect(short[0]!.getTime() + 30 * 60000).toBe(dateAt("2027-03-14", 3 * 60, "America/New_York").getTime());
  });
  it("keeps the real end of a fall-back slot inside the range and stops at the boundary", () => {
    const now = new Date("2027-11-06T00:00:00Z");
    const boundary = dateAt("2027-11-07", 3 * 60, "America/New_York");
    expect(boundary.getTime() - dateAt("2027-11-07", 60, "America/New_York").getTime()).toBe(3 * 3600000);
    const free = slots("2027-11-07", "America/New_York", [], 60, now, { start: 60, end: 3 * 60 });
    expect(free.map((value) => utc(value))).toEqual([
      "2027-11-07 05:00:00",
      "2027-11-07 05:30:00",
      "2027-11-07 07:00:00",
    ]);
    for (const begin of free) {
      expect(begin.getTime()).toBeGreaterThanOrEqual(dateAt("2027-11-07", 60, "America/New_York").getTime());
      expect(begin.getTime() + 60 * 60000).toBeLessThanOrEqual(boundary.getTime());
    }
    expect(free.at(-1)!.getTime() + 60 * 60000).toBe(boundary.getTime());
    // Three real hours fit in the repeated night even though the wall span reads two.
    const long = slots("2027-11-07", "America/New_York", [], 180, now, { start: 60, end: 3 * 60 });
    expect(long.map((value) => utc(value))).toEqual(["2027-11-07 05:00:00"]);
    expect(long[0]!.getTime() + 180 * 60000).toBe(boundary.getTime());
  });
  it("rejects an invalid duration with a clear message", () => {
    const now = new Date("2026-11-30T00:00:00Z");
    for (const minutes of [0, -30, 30.5, Number.NaN])
      expect(() => slots("2026-12-01", "Asia/Jakarta", [], minutes, now)).toThrow(
        "The meeting duration must be a whole number of minutes greater than zero.",
      );
    expect(() =>
      slots("2026-12-01", "Asia/Jakarta", [], 60, now, { start: 9 * 60, end: 9 * 60 + 30 }),
    ).toThrow("The meeting duration is longer than the search range.");
  });
  it("rejects an empty, inverted or out-of-day range with a clear message", () => {
    const now = new Date("2026-11-30T00:00:00Z");
    for (const range of [
      { start: 9 * 60, end: 9 * 60 },
      { start: 10 * 60, end: 9 * 60 },
    ])
      expect(() => slots("2026-12-01", "Asia/Jakarta", [], 30, now, range)).toThrow(
        "Pick a search start and end within one day, with the start before the end.",
      );
    for (const range of [
      { start: -30, end: 10 * 60 },
      { start: 0, end: 25 * 60 },
      { start: 9 * 60 + 0.5, end: 17 * 60 },
    ])
      expect(() => slots("2026-12-01", "Asia/Jakarta", [], 30, now, range)).toThrow(
        "Pick a search start and end within one day, with the start before the end.",
      );
  });
});
