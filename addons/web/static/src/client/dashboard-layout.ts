/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { bindScreenActions } from "./screen-actions.js";
import { button, el } from "./dom.js";
import { icon, type IconName } from "./icons.js";
import { t } from "./translate.js";

interface Card { id: string; label: string; node: HTMLElement }
interface Layout { order: string[]; wide: string[] }

// Web storage is scoped to the database's origin. Only identifiers and presentation
// choices are stored, never field values, domains, labels, actions or permissions.
export function dashboardKey(user: number, current: number, companies: number[], action: string | undefined, view: number | undefined): string | undefined {
  if (!action || !view) return undefined;
  return "erp.dashboard.v1." + JSON.stringify([user, current, companies, action, view]);
}

function readLayout(key: string): Layout {
  const raw = window.localStorage.getItem(key);
  if (!raw) return { order: [], wide: [] };
  const value = JSON.parse(raw) as Partial<Layout> | null;
  const valid = (ids: unknown): ids is string[] => Array.isArray(ids) && ids.length <= 2048 &&
    ids.every(id => typeof id === "string" && /^[a-zA-Z0-9_]{1,256}$/.test(id)) && new Set(ids).size === ids.length;
  if (!valid(value?.order) || !valid(value?.wide)) throw new Error("Invalid dashboard layout");
  return { order: value.order, wide: value.wide };
}

function tool(label: string, glyph: IconName, run: () => void): HTMLButtonElement {
  const control = button("", run, "dashboard-layout-tool");
  control.title = label;
  control.setAttribute("aria-label", label);
  control.append(icon(glyph));
  return control;
}

/** Only moves already admitted cards on this page. The widget instances and their
 * original actions stay alive across edits. No record or sequence is written. */
export function dashboardLayout(grid: HTMLElement, cards: Card[], key: string): HTMLElement {
  const toolbar = el("div", undefined, "dashboard-layout");
  const status = el("span", undefined, "dashboard-layout-note");
  status.setAttribute("role", "status");
  const announce = el("span", undefined, "visually-hidden");
  announce.setAttribute("aria-live", "polite");
  const available = new Map(cards.map(card => [card.id, card]));
  let saved: Layout;
  try { saved = readLayout(key); }
  catch {
    saved = { order: [], wide: [] };
    status.textContent = t("Could not load your dashboard layout. Showing the default.");
  }

  const visible = (layout: Layout) => {
    const ranked = new Set(layout.order);
    return [...layout.order.filter(id => available.has(id)), ...cards.map(card => card.id).filter(id => !ranked.has(id))];
  };
  const show = () => {
    const wide = new Set(saved.wide);
    const nodes = visible(saved).map(id => {
      const { node } = available.get(id)!;
      node.inert = false;
      node.classList.toggle("dashboard-full-row", wide.has(id));
      return node;
    });
    grid.replaceChildren(...nodes);
    if (grid.classList.contains("kanban-grid")) {
      for (const node of nodes) node.tabIndex = -1;
      nodes[0]!.tabIndex = 0;
    }
  };

  const customize = button(t("Customize"), edit, "dashboard-customize");
  bindScreenActions(customize, [{ id: "customize_dashboard", label: t("Customize"), run: () => customize.click() }]);
  customize.prepend(icon("sliders-horizontal"));
  customize.title = t("Customize this dashboard on this device");
  const close = () => {
    show();
    toolbar.classList.remove("is-editing");
    toolbar.replaceChildren(status, customize);
    customize.focus();
  };

  function edit(): void {
    status.textContent = "";
    let order = visible(saved);
    const wide = new Set(saved.wide);
    const tiles = new Map<string, HTMLElement>();
    let resetAll = false;
    const position = (id: string) => t("{label}, position {position} of {total}", {
      label: available.get(id)!.label, position: order.indexOf(id) + 1, total: order.length,
    });
    const arrange = () => {
      for (const [i, id] of order.entries()) {
        const tile = tiles.get(id)!;
        tile.classList.toggle("dashboard-full-row", wide.has(id));
        tile.querySelector(".dashboard-resize")!.setAttribute("aria-pressed", String(wide.has(id)));
        tile.querySelector<HTMLButtonElement>(".dashboard-earlier")!.disabled = i === 0;
        tile.querySelector<HTMLButtonElement>(".dashboard-later")!.disabled = i === order.length - 1;
      }
      grid.replaceChildren(...order.map(id => tiles.get(id)!));
    };
    const move = (id: string, to: number) => {
      const from = order.indexOf(id);
      if (from === to || to < 0 || to >= order.length) return;
      order.splice(from, 1);
      order.splice(to, 0, id);
      arrange();
      tiles.get(id)!.querySelector<HTMLButtonElement>(".dashboard-grip")!.focus();
      announce.textContent = position(id);
    };
    for (const { id, label, node } of cards) {
      const tile = el("div", undefined, "dashboard-layout-tile");
      if (grid.getAttribute("role") === "list") tile.setAttribute("role", "listitem");
      tiles.set(id, tile);
      const tools = el("div", undefined, "dashboard-layout-actions");
      const handle = button("", () => { announce.textContent = position(id); }, "dashboard-grip dashboard-layout-tool");
      handle.title = t("Drag {label} or use the arrow keys to move it", { label });
      handle.setAttribute("aria-label", handle.title);
      handle.append(el("span", undefined, "dashboard-grip-dots"));
      handle.addEventListener("keydown", event => {
        const at = order.indexOf(id);
        const target = new Map([["ArrowLeft", at - 1], ["ArrowUp", at - 1], ["ArrowRight", at + 1], ["ArrowDown", at + 1],
          ["Home", 0], ["End", order.length - 1]]).get(event.key);
        if (target === undefined) return;
        event.preventDefault();
        move(id, target);
      });
      const earlier = tool(t("Move {label} earlier", { label }), "chevron-left", () => move(id, order.indexOf(id) - 1));
      earlier.classList.add("dashboard-earlier");
      const later = tool(t("Move {label} later", { label }), "chevron-right", () => move(id, order.indexOf(id) + 1));
      later.classList.add("dashboard-later");
      const resize = tool(t("Full row for {label}", { label }), "move-horizontal", () => {
        if (!wide.delete(id)) wide.add(id);
        tile.classList.toggle("dashboard-full-row", wide.has(id));
        resize.setAttribute("aria-pressed", String(wide.has(id)));
      });
      resize.classList.add("dashboard-resize");
      tools.append(handle, earlier, later, resize);
      node.inert = true;
      tile.append(tools, node);
      tile.addEventListener("keydown", event => { if (event.key === "Escape") { event.preventDefault(); close(); } });
      handle.addEventListener("pointerdown", event => {
        if (!event.isPrimary || event.button !== 0) return;
        const pointer = event.pointerId;
        handle.setPointerCapture(pointer);
        tile.classList.add("is-moving");
        let target: HTMLElement | undefined;
        const over = (e: PointerEvent) => {
          if (e.pointerId !== pointer) return;
          const next = document.elementFromPoint(e.clientX, e.clientY)?.closest<HTMLElement>(".dashboard-layout-tile");
          target?.classList.remove("is-drop");
          target = next?.parentElement === grid && next !== tile ? next : undefined;
          target?.classList.add("is-drop");
          tile.style.transform = "translate(" + (e.clientX - event.clientX) + "px," + (e.clientY - event.clientY) + "px)";
        };
        const end = (e: PointerEvent) => {
          if (e.pointerId !== pointer) return;
          handle.removeEventListener("pointermove", over);
          handle.removeEventListener("lostpointercapture", end);
          handle.removeEventListener("pointercancel", end);
          handle.removeEventListener("pointerup", end);
          tile.classList.remove("is-moving");
          tile.style.removeProperty("transform");
          target?.classList.remove("is-drop");
          if (e.type === "pointerup" && target) move(id, order.findIndex(key => tiles.get(key) === target));
        };
        handle.addEventListener("pointermove", over);
        handle.addEventListener("lostpointercapture", end);
        handle.addEventListener("pointercancel", end);
        handle.addEventListener("pointerup", end);
      });
    }
    const reset = button(t("Reset layout"), () => {
      order = cards.map(card => card.id);
      wide.clear();
      resetAll = true;
      arrange();
      announce.textContent = t("Default layout restored. Save to keep it.");
    }, "dashboard-reset");
    reset.prepend(icon("rotate-ccw"));
    const save = button(t("Save"), () => {
      // Preserve the slots of records outside this page or hidden by the current search.
      let i = 0;
      const kept = resetAll ? [] : saved.order.map(id => available.has(id) ? order[i++]! : id);
      const merged = [...kept, ...order.slice(i)];
      const ids = merged.length > 2048 ? order : merged;
      saved = { order: ids, wide: ids.filter(id => wide.has(id)) };
      try {
        if (resetAll && !wide.size && order.every((id, i) => cards[i]!.id === id)) window.localStorage.removeItem(key);
        else window.localStorage.setItem(key, JSON.stringify(saved));
      } catch {
        status.textContent = t("Storage unavailable. Layout applies to this view only.");
      }
      close();
    }, "primary");
    toolbar.classList.add("is-editing");
    toolbar.replaceChildren(el("span", t("Drag cards or use the arrows. Saved on this device."), "dashboard-layout-note"),
      announce, reset, button(t("Cancel"), close), save);
    arrange();
    reset.focus();
  }
  toolbar.append(status, customize);
  if (saved.order.length || saved.wide.length) show();
  return toolbar;
}
