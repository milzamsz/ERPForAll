/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, t } from "@erpforall/client";

/** Keep the current register visible even when compact screens fold the secondary actions. */
export function compactNavigation(bar: HTMLElement): void {
  const toggle = button(t("POS menu"), () => {
    toggle.setAttribute("aria-expanded", String(bar.classList.toggle("pos-nav-open")));
  }, "pos-btn pos-nav-toggle");
  toggle.setAttribute("aria-expanded", "false");
  bar.prepend(toggle);
}
