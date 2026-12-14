/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, el, t } from "@erpforall/client";

// Keep pricing, bundle previews and DOM work bounded even for a full grocery catalogue.
export class CatalogPage {
  private offset = 0;
  private query = "";
  reset(): void { this.offset = 0; }
  show<T>(grid: HTMLElement, rows: readonly T[], query: string, render: () => void): readonly T[] {
    const step = 48;
    if (query !== this.query || this.offset >= rows.length) this.reset();
    this.query = query;
    if (rows.length <= step) return rows;
    const to = Math.min(rows.length, this.offset + step);
    const turn = (delta: number) => {
      this.offset += delta;
      if (grid.parentElement) grid.parentElement.scrollTop = 0;
      render();
      grid.querySelector<HTMLButtonElement>(".pos-product-tile:not(:disabled)")?.focus({preventScroll: true});
    };
    const nav = el("div", undefined, "pos-catalog-pages");
    const prev = button("‹", () => turn(-step), "pos-btn");
    const next = button("›", () => turn(step), "pos-btn");
    prev.setAttribute("aria-label", t("Previous products"));
    next.setAttribute("aria-label", t("Next products"));
    prev.disabled = this.offset === 0;
    next.disabled = to === rows.length;
    const range = el("span", `${this.offset + 1}–${to} / ${rows.length}`, "pos-num");
    range.setAttribute("aria-live", "polite");
    nav.append(range, prev, next);
    grid.append(nav);
    return rows.slice(this.offset, to);
  }
}
