/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { bindScreenActions } from "./screen-actions.js";
import { DateTime } from "luxon";
import { button, el, errorMessage } from "./dom.js";
import type { EditorLocale } from "./datetime-values.js";
import {
  type Bar,
  type DisplayPlacement,
  GANTT_PAGE_SIZE,
  type GanttPage,
  type GanttSource,
  type GanttState,
  ganttStep,
  placeDisplayBars,
  readGantt,
} from "./gantt.js";
import { icon } from "./icons.js";
import type { GanttNode, GanttScale, View } from "./metadata.js";
import { t } from "./translate.js";
import { ClientError } from "./transport.js";
export type { GanttState } from "./gantt.js";

interface Options extends GanttSource {
  view: View;
  locale: EditorLocale;
  initial?: Partial<GanttState>;
  scopeLabel?: string;
  open?: (id: number) => Promise<void>;
  changed?: (state: GanttState) => void;
  run: (job: () => Promise<void>) => void;
}
const SCALES: readonly GanttScale[] = ["day", "week", "month", "quarter"];
const TRACK_STEP_REM = 2.65;
const TRACK_PAD_REM = 0.6;
const SUBROW_HEIGHT_REM = 3.05;

function scaleLabel(scale: GanttScale): string {
  return scale === "day"
    ? t("Day")
    : scale === "week"
    ? t("Week")
    : scale === "month"
    ? t("Month")
    : t("Quarter");
}

function ganttRoot(view: View): GanttNode {
  const root = view.nodes[0];
  if (view.type !== "gantt" || root?.kind !== "gantt") {
    throw new ClientError("server", "Missing Gantt view description.");
  }
  return root;
}

function compactTimeRange(start: DateTime, end: DateTime): string {
  const sameDay = start.hasSame(end, "day");
  if (start.minute === 0 && end.minute === 0) {
    return `${start.toFormat("HH")}–${end.toFormat("HH")}`;
  }
  return sameDay
    ? `${start.toFormat("HH:mm")}–${end.toFormat("HH:mm")}`
    : `${start.toFormat("HH:mm")}–${end.toFormat("HH:mm")}`;
}

function subrowTimeText(start: DateTime, end: DateTime, isDate: boolean): string {
  if (isDate) {
    return start.hasSame(end, "day")
      ? start.toFormat("d LLL yyyy")
      : `${start.toFormat("d LLL")} – ${end.toFormat("d LLL yyyy")}`;
  }
  return start.hasSame(end, "day")
    ? `${start.toFormat("d LLL")} · ${start.toFormat("HH:mm")}–${end.toFormat("HH:mm")}`
    : `${start.toFormat("d LLL HH:mm")} – ${end.toFormat("d LLL HH:mm")}`;
}

interface Tick {
  readonly start: DateTime;
  readonly stop: DateTime;
  readonly left: number;
  readonly width: number;
  readonly weekend: boolean;
  readonly today: boolean;
}

export function mountGantt(o: Options) {
  const root = ganttRoot(o.view);
  const { tz: zone, lang } = o.locale, locale = lang.replaceAll("_", "-");
  const today = () => DateTime.now().setZone(zone).setLocale(locale).startOf("day");
  const restore = o.initial;
  const chosen = restore?.date && /^\d{4}-\d\d-\d\d$/.test(restore.date)
    ? DateTime.fromISO(restore.date, { zone, locale })
    : today();
  const state: GanttState = {
    date: (chosen.isValid ? chosen : today()).toISODate()!,
    scale: restore?.scale && SCALES.includes(restore.scale) ? restore.scale : root.defaultScale,
    query: typeof restore?.query === "string" ? restore.query.slice(0, 120) : "",
    offset: typeof restore?.offset === "number" && Number.isSafeInteger(restore.offset) && restore.offset >= 0
      ? restore.offset
      : 0,
  };
  let pending: AbortController | undefined,
    timer: ReturnType<typeof setTimeout> | undefined,
    disposed = false,
    previousDomain: string | undefined;
  /** Expanded group lanes stay open across scale/date changes while the view remains mounted. */
  const expandedLanes = new Set<string>();
  let expandableLaneKeys: string[] = [];
  let applyExpandState: (() => void) | undefined;

  const element = el("section", undefined, "gantt-view");
  element.setAttribute("aria-label", root.label ?? t("Gantt"));

  const toolbar = el("div", undefined, "gantt-toolbar");
  const toolbarStart = el("div", undefined, "gantt-toolbar-start");
  const toolbarEnd = el("div", undefined, "gantt-toolbar-end");
  const navGroup = el("div", undefined, "gantt-nav-group");
  const period = el("h2", undefined, "gantt-period");
  const zoneBadge = el("span", [o.scopeLabel, zone].filter(Boolean).join(" · "), "gantt-zone");
  const safelyReload = () => o.run(reload);
  const changePeriod = (delta: 1 | -1) => {
    state.date = ganttStep(state.scale, DateTime.fromISO(state.date, { zone }), delta).toISODate()!;
    state.offset = 0;
    safelyReload();
  };
  for (const [textLabel, delta] of [[t("Previous period"), -1], [t("Today"), 0], [t("Next period"), 1]] as const) {
    const b = button(delta ? "" : textLabel, () => {
      if (delta) changePeriod(delta);
      else {
        state.date = today().toISODate()!;
        state.offset = 0;
        safelyReload();
      }
    }, delta ? "gantt-nav-btn gantt-icon-btn" : "gantt-nav-btn gantt-today-btn");
    if (delta) {
      b.append(icon(delta < 0 ? "chevron-left" : "chevron-right"));
      b.title = textLabel;
      b.setAttribute("aria-label", textLabel);
    }
    navGroup.append(b);
  }
  const date = el("input", undefined, "gantt-date-input");
  date.type = "date";
  date.setAttribute("aria-label", t("Go to date"));
  date.onchange = () => {
    if (DateTime.fromISO(date.value, { zone }).isValid) {
      state.date = date.value;
      state.offset = 0;
      safelyReload();
    }
  };
  toolbarStart.append(navGroup, date, period, zoneBadge);

  const status = el("span", undefined, "gantt-status");
  status.setAttribute("role", "status");

  const expandAllBtn = button(t("Expand all"), () => {
    const allOpen = expandableLaneKeys.length > 0 && expandableLaneKeys.every((k) => expandedLanes.has(k));
    if (allOpen) expandedLanes.clear();
    else for (const k of expandableLaneKeys) expandedLanes.add(k);
    applyExpandState?.();
  }, "erp-button gantt-expand-all");
  expandAllBtn.hidden = true;

  const modes = el("div", undefined, "gantt-scales");
  modes.setAttribute("role", "group");
  modes.setAttribute("aria-label", t("Time scale"));
  const modeButtons = SCALES.map((scale) => {
    const b = button(scaleLabel(scale), () => {
      state.scale = scale;
      state.offset = 0;
      safelyReload();
    }, "gantt-scale-btn");
    modes.append(b);
    return b;
  });

  const searchWrap = el("div", undefined, "gantt-search");
  searchWrap.append(icon("search"));
  const filter = el("input", undefined, "gantt-search-input");
  filter.type = "search";
  bindScreenActions(filter, [{ id: "focus_search", label: t("Search"), run: () => filter.focus() }]);
  filter.maxLength = 120;
  filter.value = state.query;
  const resourceName = root.groupBy?.label ?? t("resource");
  filter.placeholder = t("Find {name}…", { name: resourceName });
  filter.setAttribute("aria-label", filter.placeholder.replace(/…$/, ""));
  filter.oninput = () => {
    state.query = filter.value.trim();
    state.offset = 0;
    pending?.abort();
    clearTimeout(timer);
    timer = setTimeout(() => {
      if (!disposed) safelyReload();
    }, 220);
  };
  searchWrap.append(filter);

  toolbarEnd.append(status, expandAllBtn, modes, searchWrap);
  toolbar.append(toolbarStart, toolbarEnd);

  const area = el("div", undefined, "gantt-body");
  const pager = el("div", undefined, "gantt-pager");
  const prev = button(t("Previous page"), () => {
    state.offset = Math.max(0, state.offset - GANTT_PAGE_SIZE);
    safelyReload();
  }, "erp-button");
  const next = button(t("Next page"), () => {
    state.offset += GANTT_PAGE_SIZE;
    safelyReload();
  }, "erp-button");
  pager.append(prev, next);
  element.append(toolbar, area, pager);

  function buildBackdrop(ticks: readonly Tick[], nowPct: number | null): HTMLElement {
    const grid = el("div", undefined, "gantt-grid");
    grid.setAttribute("aria-hidden", "true");
    for (const [i, tick] of ticks.entries()) {
      if (tick.weekend || tick.today) {
        const band = el("span", undefined, tick.today ? "gantt-col-today" : "gantt-col-weekend");
        band.style.insetInlineStart = tick.left + "%";
        band.style.inlineSize = tick.width + "%";
        grid.append(band);
      }
      if (i > 0) {
        const line = el("i", undefined, "gantt-line");
        line.style.insetInlineStart = tick.left + "%";
        grid.append(line);
      }
    }
    if (nowPct !== null) {
      const nowLine = el("i", undefined, "gantt-now-line");
      nowLine.style.insetInlineStart = nowPct + "%";
      grid.append(nowLine);
    }
    return grid;
  }

  function renderBar(
    placement: DisplayPlacement,
    laneLabel: string,
    trackIndex: number,
    isDate: boolean,
  ): HTMLElement {
    const { bar, left, width: span, clippedStart, clippedEnd, tier } = placement;
    const start = bar.start.setLocale(locale),
      end = (isDate ? bar.end.minus({ days: 1 }) : bar.end).setLocale(locale);
    const format = isDate ? "d LLL yyyy" : "d LLL yyyy HH:mm";
    const full = `${bar.title} · ${laneLabel} · ${start.toFormat(format)} – ${end.toFormat(format)} (${zone})`;
    const classes = tier === "compact" ? "gantt-bar gantt-bar-compact" : "gantt-bar";
    const pill = o.open
      ? button("", () => o.run(() => o.open!(bar.id)), classes)
      : el("span", undefined, classes);
    pill.setAttribute("aria-label", full);
    pill.title = full;
    pill.dataset["tier"] = tier;
    if (clippedStart) pill.dataset["clippedStart"] = "true";
    if (clippedEnd) pill.dataset["clippedEnd"] = "true";
    if (bar.color) pill.style.setProperty("--gantt-color", `var(--palette-${bar.color})`);
    pill.style.setProperty("--bar-left", left + "%");
    pill.style.setProperty("--bar-width", span + "%");
    pill.style.top = (0.3 + TRACK_STEP_REM * trackIndex) + "rem";

    if (tier === "compact") {
      const compactLabel = isDate ? bar.title : compactTimeRange(start, end);
      pill.append(el("span", compactLabel, "gantt-bar-compact-text"));
    } else {
      const timeLabel = isDate
        ? (start.hasSame(end, "day") ? start.toFormat("d LLL") : `${start.toFormat("d LLL")} – ${end.toFormat("d LLL")}`)
        : `${start.toFormat("HH:mm")} – ${end.toFormat(start.hasSame(end, "day") ? "HH:mm" : "ccc HH:mm")}`;
      pill.append(el("strong", bar.title), el("small", timeLabel));
    }
    return pill;
  }

  function draw(page: GanttPage) {
    const { range } = page, from = range.start.setLocale(locale), until = range.end.setLocale(locale);
    const isDate = root.dateStart.kind === "date";
    const grouped = root.groupBy !== null;
    const frame = el("div", undefined, "gantt-scroll");
    frame.tabIndex = 0;
    frame.setAttribute("role", "region");
    frame.setAttribute("aria-label", t("Timeline"));
    const table = el("table", undefined, "gantt-table gantt-" + state.scale);
    const heading = table.createTHead().insertRow();
    const laneTitle = el("th", root.groupBy?.label ?? t("Record"));
    laneTitle.scope = "col";
    heading.append(laneTitle);
    const trackTitle = el("th");
    trackTitle.scope = "col";
    trackTitle.setAttribute("aria-label", period.textContent ?? t("Period"));

    const axis = el("div", undefined, "gantt-axis");
    const totalMs = +until - +from;
    const nowInstant = DateTime.now().setZone(zone);
    const nowIso = nowInstant.toISODate();
    const isDay = state.scale === "day";
    const isMonth = state.scale === "month";
    const isQuarter = state.scale === "quarter";
    const tickDates: DateTime[] = [];
    for (
      let d = from;
      d < until;
      d = isDay ? d.plus({ hours: 2 }) : isQuarter ? d.plus({ weeks: 1 }) : d.plus({ days: 1 })
    ) tickDates.push(d);
    const ticks: Tick[] = tickDates.map((d, i) => {
      const stop = tickDates[i + 1] ?? until;
      return {
        start: d,
        stop,
        left: 100 * (+d - +from) / totalMs,
        width: 100 * (+stop - +d) / totalMs,
        weekend: !isDay && !isQuarter && (d.weekday === 6 || d.weekday === 7),
        today: isQuarter
          ? (+nowInstant >= +d && +nowInstant < +stop)
          : !isDay && d.toISODate() === nowIso,
      };
    });
    table.style.setProperty("--gantt-cols", String(ticks.length));
    const nowPct = (isDay || isQuarter) && +nowInstant >= +from && +nowInstant <= +until
      ? 100 * (+nowInstant - +from) / totalMs
      : null;

    for (const [tickIdx, tick] of ticks.entries()) {
      const d = tick.start;
      const node = isDay ? el("span") : button("", () => {
        state.scale = isQuarter ? "week" : "day";
        state.date = d.toISODate()!;
        state.offset = 0;
        safelyReload();
      }, "gantt-date");
      node.classList.add("gantt-tick");
      if (isDay) {
        node.classList.add("gantt-tick-hour");
        node.textContent = d.toFormat("HH:mm");
      } else if (isQuarter) {
        node.classList.add("gantt-tick-quarter");
        node.append(
          el("span", d.toFormat("d LLL"), "gantt-tick-dow"),
          el("span", `W${tickIdx + 1}`, "gantt-tick-day gantt-tick-weeknum"),
        );
      } else if (isMonth) {
        node.classList.add("gantt-tick-month");
        node.append(
          el("span", d.toFormat("ccc"), "gantt-tick-dow"),
          el("span", d.toFormat("d"), "gantt-tick-day"),
        );
      } else {
        node.classList.add("gantt-tick-week");
        node.append(
          el("span", d.toFormat("ccc"), "gantt-tick-dow"),
          el("span", d.toFormat("d"), "gantt-tick-day"),
        );
      }
      node.style.insetInlineStart = tick.left + "%";
      node.style.inlineSize = tick.width + "%";
      if (!isDay) {
        node.title = isQuarter
          ? `W${tickIdx + 1} · ${d.toFormat("d LLL")} – ${tick.stop.minus({ days: 1 }).toFormat("d LLL yyyy")}`
          : d.toLocaleString(DateTime.DATE_FULL);
        node.setAttribute("aria-label", node.title);
        if (tick.weekend) node.dataset["weekend"] = "true";
        if (tick.today) node.setAttribute("aria-current", "date");
      }
      axis.append(node);
    }
    trackTitle.append(axis);
    heading.append(trackTitle);

    const body = table.createTBody();
    const byLane = new Map<string, Bar[]>();
    for (const bar of page.bars) {
      const row = byLane.get(bar.lane) ?? [];
      row.push(bar);
      byLane.set(bar.lane, row);
    }

    const rowControls: { key: string; toggleBtn: HTMLButtonElement; subrows: HTMLTableRowElement[] }[] = [];
    expandableLaneKeys = [];

    for (const [laneIndex, lane] of page.lanes.entries()) {
      const placements = placeDisplayBars(byLane.get(lane.key) ?? [], range, state.scale);
      const count = placements.length;
      const canExpand = grouped && count > 0;
      const isExpanded = canExpand && expandedLanes.has(lane.key);

      const tr = body.insertRow();
      tr.className = count === 0 ? "gantt-lane-row is-empty" : "gantt-lane-row";
      const th = el("th", undefined, "gantt-lane-cell");
      th.scope = "row";
      const head = el("div", undefined, "gantt-lane-head");

      let toggleBtn: HTMLButtonElement | undefined;
      if (canExpand) {
        expandableLaneKeys.push(lane.key);
        toggleBtn = button("", () => {
          if (expandedLanes.has(lane.key)) expandedLanes.delete(lane.key);
          else expandedLanes.add(lane.key);
          applyExpandState?.();
        }, "gantt-expand-btn");
        toggleBtn.append(icon("chevron-right"));
        toggleBtn.setAttribute("aria-expanded", String(isExpanded));
        toggleBtn.setAttribute("aria-label", t("Records for {name}", { name: lane.label }));
        toggleBtn.title = toggleBtn.getAttribute("aria-label")!;
        head.append(toggleBtn);
      } else if (grouped) {
        head.append(el("span", undefined, "gantt-expand-spacer"));
      }

      if (!grouped && count === 1 && o.open) {
        const recordId = placements[0]!.bar.id;
        const link = button(lane.label, () => o.run(() => o.open!(recordId)), "gantt-lane-link");
        link.title = lane.label;
        head.append(link);
      } else {
        const name = el("span", lane.label, "gantt-lane-name");
        name.title = lane.label;
        head.append(name);
      }

      if (grouped) {
        const badge = el("span", String(count), count === 0 ? "gantt-lane-count is-zero" : "gantt-lane-count");
        badge.setAttribute("aria-label", count === 1 ? t("1 record") : t("{count} records", { count }));
        head.append(badge);
      }
      th.append(head);
      tr.append(th);

      const td = tr.insertCell();
      td.className = "gantt-lane-track";
      const track = el("div", undefined, "gantt-track");
      track.append(buildBackdrop(ticks, nowPct));
      let tracks = 1;
      for (const p of placements) {
        track.append(renderBar(p, lane.label, p.track, isDate));
        tracks = Math.max(tracks, p.track + 1);
      }
      track.style.minHeight = (TRACK_STEP_REM * tracks + TRACK_PAD_REM) + "rem";
      td.append(track);

      if (canExpand && toggleBtn) {
        const subrows: HTMLTableRowElement[] = [];
        const subIds: string[] = [];
        for (const [subIndex, p] of placements.entries()) {
          const subTr = body.insertRow();
          const subId = `gantt-sub-${laneIndex}-${subIndex}`;
          subTr.id = subId;
          subIds.push(subId);
          subTr.className = "gantt-subrow";
          subTr.hidden = !isExpanded;

          const start = p.bar.start.setLocale(locale),
            end = (isDate ? p.bar.end.minus({ days: 1 }) : p.bar.end).setLocale(locale);
          const fullFormat = isDate ? "d LLL yyyy" : "d LLL yyyy HH:mm";
          const fullLabel = `${p.bar.title} · ${lane.label} · ${start.toFormat(fullFormat)} – ${end.toFormat(fullFormat)} (${zone})`;

          const subTh = el("th", undefined, "gantt-subrow-cell");
          subTh.scope = "row";
          const subEntry = o.open
            ? button(p.bar.title, () => o.run(() => o.open!(p.bar.id)), "gantt-record-link")
            : el("span", p.bar.title, "gantt-record-title");
          subEntry.setAttribute("aria-label", fullLabel);
          subEntry.title = fullLabel;
          const subTime = el("small", subrowTimeText(start, end, isDate), "gantt-record-time");
          subTime.title = `${start.toFormat(fullFormat)} – ${end.toFormat(fullFormat)}`;
          subTh.append(subEntry, subTime);
          subTr.append(subTh);

          const subTd = subTr.insertCell();
          subTd.className = "gantt-subrow-track";
          const subTrack = el("div", undefined, "gantt-track gantt-subrow-lane");
          subTrack.style.minHeight = SUBROW_HEIGHT_REM + "rem";
          subTrack.append(buildBackdrop(ticks, nowPct), renderBar(p, lane.label, 0, isDate));
          subTd.append(subTrack);

          subrows.push(subTr);
        }
        toggleBtn.setAttribute("aria-controls", subIds.join(" "));
        rowControls.push({ key: lane.key, toggleBtn, subrows });
      }
    }

    applyExpandState = () => {
      for (const { key, toggleBtn, subrows } of rowControls) {
        const open = expandedLanes.has(key);
        toggleBtn.setAttribute("aria-expanded", String(open));
        for (const sub of subrows) sub.hidden = !open;
      }
      expandAllBtn.hidden = expandableLaneKeys.length === 0;
      const allOpen = expandableLaneKeys.length > 0 && expandableLaneKeys.every((k) => expandedLanes.has(k));
      expandAllBtn.textContent = allOpen ? t("Collapse all") : t("Expand all");
      expandAllBtn.setAttribute("aria-pressed", String(allOpen));
    };
    applyExpandState();

    frame.append(table);
    area.replaceChildren(frame);
  }

  async function reload() {
    if (disposed) return;
    clearTimeout(timer);
    pending?.abort();
    const controller = new AbortController();
    pending = controller;
    const domain = o.domain(), signature = JSON.stringify(domain);
    if (previousDomain !== undefined && previousDomain !== signature) {
      state.offset = 0;
      state.query = "";
      filter.value = "";
    }
    previousDomain = signature;
    searchWrap.hidden = !root.expandGroups || Boolean(domain.length);
    if (searchWrap.hidden) {
      state.query = "";
      filter.value = "";
    }
    date.value = state.date;
    const d = DateTime.fromISO(state.date, { zone, locale });
    period.textContent = state.scale === "day"
      ? d.toLocaleString(DateTime.DATE_FULL)
      : state.scale === "quarter"
      ? `Q${Math.floor((d.month - 1) / 3) + 1} ${d.year}`
      : state.scale === "month"
      ? d.toFormat("LLLL yyyy")
      : d.startOf("week").toFormat("d LLL") + " – " + d.endOf("week").toFormat("d LLL yyyy");
    modeButtons.forEach((b, i) => b.setAttribute("aria-pressed", String(SCALES[i] === state.scale)));
    status.classList.remove("is-error");
    status.textContent = t("Loading timeline…");
    expandAllBtn.hidden = true;
    expandableLaneKeys = [];
    applyExpandState = undefined;
    area.replaceChildren();
    area.setAttribute("aria-busy", "true");
    pager.hidden = true;
    try {
      const page = await readGantt({ ...o, domain: () => domain }, root, state, zone, controller.signal);
      if (controller.signal.aborted || disposed) return;
      if (!page.lanes.length && state.offset > 0) {
        state.offset = 0;
        await reload();
        return;
      }
      status.textContent = page.lanes.length
        ? (page.bars.length === 0
          ? t("No scheduled records")
          : page.bars.length === 1
          ? t("1 record")
          : t("{count} records", { count: page.bars.length })) +
          " · " +
          (page.lanes.length === 1 ? t("1 row") : t("{count} rows", { count: page.lanes.length })) +
          (state.offset || page.more ? ` · ${t("Page {page}", { page: 1 + Math.floor(state.offset / GANTT_PAGE_SIZE) })}` : "")
        : t("No scheduled records match this selection.");
      if (page.lanes.length) draw(page);
      else {
        const empty = el("div", undefined, "view-empty-card gantt-empty");
        const glyph = el("div", undefined, "view-empty-icon");
        glyph.setAttribute("aria-hidden", "true");
        glyph.append(icon("calendar-days"));
        empty.append(
          glyph,
          el("h2", t("No scheduled records"), "view-empty-title"),
          el("p", t("No scheduled records match this selection."), "view-empty-body"),
        );
        area.replaceChildren(empty);
      }
      pager.hidden = state.offset === 0 && !page.more;
      prev.disabled = state.offset === 0;
      next.disabled = !page.more;
      o.changed?.({ ...state });
    } catch (err) {
      if (controller.signal.aborted || disposed) return;
      const errText = errorMessage(err);
      status.classList.add("is-error");
      status.textContent = errText;
      const retryBox = el("div", undefined, "view-empty-card gantt-empty");
      retryBox.dataset["state"] = "unavailable";
      const glyph = el("div", undefined, "view-empty-icon");
      glyph.setAttribute("aria-hidden", "true");
      glyph.append(icon("calendar-days"));
      const actions = el("div", undefined, "view-empty-actions");
      const retryBtn = button(t("Retry"), safelyReload, "erp-button erp-button-primary view-empty-cta");
      retryBtn.prepend(icon("refresh-cw"));
      actions.append(retryBtn);
      retryBox.append(
        glyph,
        el("h2", t("Unable to load timeline"), "view-empty-title"),
        el("p", errText, "view-empty-body"),
        actions,
      );
      area.replaceChildren(retryBox);
    } finally {
      if (!controller.signal.aborted) area.removeAttribute("aria-busy");
    }
  }
  return {
    element,
    reload,
    state: () => ({ ...state }),
    dispose() {
      disposed = true;
      pending?.abort();
      clearTimeout(timer);
      element.remove();
    },
  };
}
