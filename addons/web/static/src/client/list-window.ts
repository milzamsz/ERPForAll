/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { el } from "./dom.js";

/** Only the current server page is held. Measure displayed rows (including wrapped
 * text), estimate unseen ones, and preserve overlapping widget instances. */
export function listWindow(viewport: HTMLElement, body: HTMLTableSectionElement, count: number, columns: number,
  build: (index: number, stops: (() => void)[]) => HTMLTableRowElement) {
  const active = count > 32 && typeof ResizeObserver === "function";
  viewport.classList.toggle("list-window", active);
  const mounted = new Map<number, { row: HTMLTableRowElement; stops: (() => void)[] }>();
  const heights = new Map<number, number>();
  const height = (index: number): number => heights.get(index) ?? 40;
  const spacer = (): HTMLTableCellElement => {
    const row = el("tr", undefined, "list-spacer"), cell = el("td");
    row.setAttribute("aria-hidden", "true"); cell.colSpan = columns;
    row.append(cell); body.append(row);
    return cell;
  };
  const before = active ? spacer() : undefined, after = active ? spacer() : undefined;
  let frame = 0;
  const schedule = (): void => { if (!frame) frame = requestAnimationFrame(() => { frame = 0; render(); }); };
  const observer = active ? new ResizeObserver(schedule) : undefined;
  const drop = (index: number): void => {
    const { row, stops } = mounted.get(index)!;
    observer?.unobserve(row);
    for (const stop of stops) stop();
    row.remove(); mounted.delete(index);
  };
  const render = (target?: number): void => {
    let start = 0, end = count;
    if (active) {
      for (const [i, { row }] of mounted) {
        const measured = row.getBoundingClientRect().height;
        if (measured > 0) heights.set(i, measured);
      }
      let top = 0;
      const y = viewport.scrollTop, limit = y + (viewport.clientHeight || 760);
      while (start + 1 < count && top + height(start) < y) top += height(start++);
      end = start;
      while (end < count && top < limit) top += height(end++);
      start = Math.max(0, start - 5); end = Math.min(count, end + 5);
      if (target !== undefined && (target < start || target >= end)) {
        start = Math.max(0, target - 10); end = Math.min(count, target + 20);
      }
      let lead = 0, tail = 0;
      for (let i = 0; i < start; i++) lead += height(i);
      for (let i = end; i < count; i++) tail += height(i);
      before!.style.height = `${lead}px`; after!.style.height = `${tail}px`;
      for (const i of mounted.keys()) if (i < start || i >= end) drop(i);
    }
    let next = after?.parentElement ?? null;
    for (let i = end - 1; i >= start; i--) {
      let item = mounted.get(i);
      if (!item) {
        const stops: (() => void)[] = [], row = build(i, stops);
        item = { row, stops }; mounted.set(i, item);
        row.dataset["index"] = String(i); row.setAttribute("aria-rowindex", String(i + 2));
        body.insertBefore(row, next); observer?.observe(row);
      }
      next = item.row;
    }
    if (!body.querySelector("td[tabindex='0']")) {
      const first = body.querySelector<HTMLElement>("tr[data-id] > td[tabindex]");
      if (first) first.tabIndex = 0;
    }
  };
  render();
  if (active) { viewport.addEventListener("scroll", schedule); observer?.observe(viewport); }
  return {
    ensure(index: number) {
      if (!mounted.has(index) && index >= 0 && index < count) render(index);
      return mounted.get(index)?.row;
    },
    dispose() {
      if (frame) cancelAnimationFrame(frame);
      observer?.disconnect();
      viewport.removeEventListener("scroll", schedule);
      viewport.classList.remove("list-window");
      for (const i of mounted.keys()) drop(i);
    }
  };
}

/** A per-record visibility rule may leave this column empty. */
export function focusListCell(row: HTMLTableRowElement | undefined, column: number): void {
  const cell = row?.cells[column];
  (cell?.hasAttribute("tabindex") ? cell : row?.querySelector<HTMLElement>("td[tabindex]"))?.focus();
}

/** Only cells and the normal record opener participate. Leave links, checkboxes,
 * text editors, and independent widget shortcuts alone. */
export function listKeys(body: HTMLTableSectionElement, options: {
  open?: (id: number, newTab: boolean) => void;
  move?: (index: number, column: number) => void;
}): void {
  body.addEventListener("focusin", event => {
    const cell = event.target;
    if (!(cell instanceof HTMLTableCellElement) || !cell.hasAttribute("tabindex")) return;
    const previous = body.querySelector<HTMLElement>("td[tabindex='0']");
    if (previous) previous.tabIndex = -1;
    cell.tabIndex = 0;
  });
  body.addEventListener("keydown", event => {
    const element = event.target;
    if (event.defaultPrevented || event.isComposing || event.altKey || event.shiftKey || !(element instanceof HTMLElement)
      || !element.matches("td[tabindex], button[data-record-open]")) return;
    const cell = element.closest("td"), row = cell?.closest("tr");
    if (!cell || !row?.dataset["id"] || row.parentElement !== body) return;
    const column = cell.cellIndex;
    if (event.key === "Enter" && options.open) {
      event.preventDefault(); options.open(Number(row.dataset["id"]), event.ctrlKey || event.metaKey); return;
    }
    if (event.ctrlKey || event.metaKey) return;
    if (event.key === "F2") {
      const edit = cell.querySelector<HTMLButtonElement>(".list-edit");
      if (edit) { event.preventDefault(); edit.click(); }
      return;
    }
    if (!["ArrowUp", "ArrowDown", "ArrowLeft", "ArrowRight"].includes(event.key)) return;
    event.preventDefault();
    if (event.key === "ArrowRight" || event.key === "ArrowLeft") {
      const delta = event.key === "ArrowRight" ? 1 : -1;
      for (let i = column + delta; row.cells[i]; i += delta) {
        if (row.cells[i]!.hasAttribute("tabindex")) { row.cells[i]!.focus(); break; }
      }
      return;
    }
    const delta = event.key === "ArrowDown" ? 1 : -1;
    if (options.move) options.move(Number(row.dataset["index"]) + delta, column);
    else {
      const rows = [...body.querySelectorAll<HTMLTableRowElement>("tr[data-id]")];
      focusListCell(rows[rows.indexOf(row) + delta], column);
    }
  });
}
