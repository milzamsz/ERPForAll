/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, el, t } from "@erpforall/client";
import type { RestaurantTable } from "./api.js";

// The wire format stores geometry only. Capacity always comes from the table record.
const shapes = ["rectangle", "square", "round", "oval"] as const;
type Shape = typeof shapes[number];
type Place = { x: number; y: number; width: number; height: number; shape: Shape; seats: number };
export type Positions = Map<number, Place>;
type Table = Pick<RestaurantTable, "id" | "seats" | "name">;
const minimum = 112;
const maximum = 480;
const bound = 32000;
const equalSides = (shape: Shape) => shape === "square" || shape === "round";
const clamp = (n: number, min: number, max: number) => Math.max(min, Math.min(max, Math.round(n)));

function vacant(plan: Positions, id: number, box: Place): boolean {
  for (const [key, other] of plan) {
    if (key !== id && box.x < other.x + other.width && other.x < box.x + box.width &&
        box.y < other.y + other.height && other.y < box.y + box.height) return false;
  }
  return true;
}

// Old layouts were five-column slot numbers. Keep aisles and table order on first edit.
function slotBox(slot: number, seats: number): Place {
  const small = seats <= 4;
  // Continue in a new strip if a custom layout fills the whole original aisle.
  const rows = Math.floor((bound - 16) / 168) + 1;
  const column = slot % 5 + Math.floor(slot / (5 * rows)) * 5;
  return { x: column * 192 + (small ? 28 : 12), y: Math.floor(slot / 5) % rows * 168 + 16,
    width: small ? 136 : 168, height: 136, shape: small ? "round" : "rectangle", seats };
}

export function positions(tables: readonly Table[], saved: string): Positions {
  const result: Positions = new Map();
  const byId = new Map(tables.map(table => [table.id, table]));
  const invalid = () => new Error(t("Invalid floor plan."));
  const data: unknown = saved ? JSON.parse(saved) : [];
  if (!Array.isArray(data) || data.length > 500) throw invalid();
  for (const item of data) {
    if (!Array.isArray(item) || (item.length !== 2 && item.length !== 6) ||
        !item.every(Number.isSafeInteger)) throw invalid();
    const [id, x, y, width, height, index] = item as [number, number, number, number, number, number];
    if (id < 1 || result.has(id)) throw invalid();
    const table = byId.get(id);
    if (!table) continue;
    let box: Place;
    if (item.length === 2) {
      if (x < 0 || x >= 600) throw invalid();
      box = slotBox(x, table.seats);
    } else {
      const shape = shapes[index];
      if (!shape || x < 0 || x > bound || y < 0 || y > bound || width < minimum || width > maximum ||
          height < minimum || height > maximum || (equalSides(shape) && width !== height)) throw invalid();
      box = { x, y, width, height, shape, seats: table.seats };
    }
    if (!vacant(result, id, box)) throw invalid();
    result.set(id, box);
  }
  let slot = 0;
  for (const { id, seats } of tables) {
    if (result.has(id)) continue;
    let box = slotBox(slot++, seats);
    while (!vacant(result, id, box)) {
      if (box.x > bound) throw invalid();
      box = slotBox(slot++, seats);
    }
    result.set(id, box);
  }
  return result;
}

export function serializePlan(plan: Positions): string {
  return JSON.stringify(Array.from(plan, ([id, p]) => [id, p.x, p.y, p.width, p.height, shapes.indexOf(p.shape)]));
}

export function placeTables(grid: HTMLElement, buttons: Map<number, HTMLButtonElement>,
  plan: Positions, tables: readonly Table[], editor: HTMLElement | null, announce: (text: string) => void,
  reset?: HTMLButtonElement): void {
  grid.classList.add("pos-planned-floor");
  const names = new Map(tables.map(table => [table.id, table.name]));
  const handle = el("span", undefined, "pos-resize-handle");
  handle.setAttribute("aria-hidden", "true");
  const first = tables[0];
  if (!first) return;
  let selected = first.id;
  const box = () => plan.get(selected)!;
  function paint(id: number, p: Place) {
    const node = buttons.get(id)!;
    node.style.left = p.x + "px";
    node.style.top = p.y + "px";
    node.style.width = p.width + "px";
    node.style.height = p.height + "px";
    node.dataset["shape"] = p.shape;
    if (editor) {
      node.setAttribute("aria-pressed", String(selected === id));
      const capacity = node.querySelector(".pos-table-capacity");
      if (capacity) capacity.textContent = t("Seats: {count}", { count: p.seats });
    }
    // Seat markers follow the perimeter. The exact capacity stays legible for large groups.
    const seatCount = Math.min(12, p.seats);
    const ring = node.querySelector<HTMLElement>(".pos-seat-ring");
    if (ring && (ring.childElementCount !== seatCount || ring.dataset["shape"] !== p.shape)) {
      ring.dataset["shape"] = p.shape;
      ring.replaceChildren();
      for (let i = 0; i < seatCount; i++) {
        const marker = el("span", undefined, "pos-table-chair");
        if (p.shape === "round" || p.shape === "oval") {
          const angle = 2 * Math.PI * i / seatCount;
          marker.style.left = (50 + 50 * Math.sin(angle)) + "%";
          marker.style.top = (50 - 50 * Math.cos(angle)) + "%";
          marker.style.transform = "translate(-50%, -50%) rotate(" + angle + "rad)";
        } else {
          const top = Math.ceil(seatCount / 2);
          marker.style.left = (100 * (i % top + .5) / (i < top ? top : seatCount - top)) + "%";
          marker.style.top = i < top ? "0" : "100%";
          marker.style.width = Math.min(28, 82 / top) + "%";
        }
        ring.append(marker);
      }
    }
  }
  function extent() {
    let width = 0, height = 0;
    for (const p of plan.values()) {
      width = Math.max(width, p.x + p.width);
      height = Math.max(height, p.y + p.height);
    }
    grid.style.minWidth = (editor ? Math.max(960, width + 192) : width + 12) + "px";
    grid.style.height = (editor ? Math.max(560, height + 168) : height + 16) + "px";
  }
  for (const [id, node] of buttons) {
    grid.append(node);
    paint(id, plan.get(id)!);
  }
  extent();
  if (!editor) return;
  grid.classList.add("pos-arranging");
  const title = el("strong", undefined, "pos-plan-title");
  const status = el("span", undefined, "pos-plan-status");
  status.setAttribute("role", "status");
  const snap = document.createElement("input");
  snap.type = "checkbox";
  const toggle = el("label", undefined, "pos-plan-snap");
  toggle.append(snap, t("Snap to grid"));
  const history: { id: number; before: [number, Place][] }[] = [];
  function remember(id: number, before: [number, Place][]) {
    history.push({ id, before });
    if (history.length > 100) history.shift();
  }
  function restore(id: number, entries: Iterable<[number, Place]>) {
    for (const [key, value] of entries) {
      plan.set(key, value);
      paint(key, value);
    }
    select(id);
    extent();
  }
  reset?.addEventListener("click", () => {
    remember(selected, Array.from(plan));
    restore(selected, positions(tables.map(table => ({ ...table, seats: plan.get(table.id)!.seats })), ""));
    buttons.get(selected)!.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  });
  const undo = button(t("Undo"), () => {
    const previous = history.pop();
    if (!previous) return;
    restore(previous.id, previous.before);
  }, "pos-btn pos-btn-sm");
  function commit(id: number, next: Place) {
    const prev = plan.get(id)!;
    if (!vacant(plan, id, next)) {
      select(id);
      status.textContent = t("Leave space between tables.");
      return;
    }
    if (prev.x !== next.x || prev.y !== next.y || prev.width !== next.width || prev.height !== next.height ||
        prev.seats !== next.seats || prev.shape !== next.shape) {
      remember(id, [[id, prev]]);
      plan.set(id, next);
    }
    select(id);
    extent();
    announce(names.get(id) + " · " + next.x + ", " + next.y + " · " + next.width + " × " + next.height);
  }
  function numberField(label: string, key: "width" | "height" | "seats") {
    const input = document.createElement("input");
    input.className = "pos-input";
    input.type = "number";
    input.required = true;
    input.min = key === "seats" ? "1" : String(minimum);
    input.max = key === "seats" ? "1000" : String(maximum);
    input.step = "1";
    input.addEventListener("change", () => {
      if (!input.checkValidity()) {
        status.textContent = input.validationMessage;
        input.value = String(box()[key]);
        return;
      }
      const value = input.valueAsNumber;
      const next = { ...box(), [key]: value };
      if (key !== "seats" && equalSides(next.shape)) next.width = next.height = value;
      commit(selected, next);
    });
    const field = el("label");
    field.append(label, input);
    editor!.append(field);
    return input;
  }
  const shape = document.createElement("select");
  shape.className = "pos-select";
  const labels = [t("Rectangle"), t("Square"), t("Round"), t("Oval")];
  shapes.forEach((s, i) => shape.add(new Option(labels[i], s)));
  shape.addEventListener("change", () => {
    const next = { ...box(), shape: shape.value as Shape };
    if (equalSides(next.shape)) next.width = next.height = Math.min(next.width, next.height);
    else if (next.width === next.height) next.width = Math.min(maximum, next.width + 32);
    commit(selected, next);
  });
  const shapeLabel = el("label");
  shapeLabel.append(t("Shape"), shape);
  editor.append(title, shapeLabel);
  const width = numberField(t("Width"), "width");
  const height = numberField(t("Height"), "height");
  const seats = numberField(t("Seats"), "seats");
  editor.append(toggle, undo, status);
  function select(id: number) {
    const old = selected;
    selected = id;
    if (old !== id) paint(old, plan.get(old)!);
    paint(id, box());
    buttons.get(id)!.append(handle);
    title.textContent = names.get(id)!;
    shape.value = box().shape;
    width.value = String(box().width);
    height.value = String(box().height);
    seats.value = String(box().seats);
    undo.disabled = !history.length;
    status.textContent = "";
  }
  select(selected);

  type Gesture = { id: number; pointer: number; x: number; y: number; resize: boolean; preview?: Place };
  let drag: Gesture | null = null;
  function cancel() {
    if (!drag) return;
    const { id } = drag;
    drag = null;
    buttons.get(id)!.classList.remove("pos-moving", "pos-collision");
    paint(id, plan.get(id)!);
  }
  function point(e: MouseEvent) {
    const rect = grid.getBoundingClientRect();
    const scale = rect.width ? grid.offsetWidth / rect.width : 1;
    return { x: (e.clientX - rect.left) * scale, y: (e.clientY - rect.top) * scale };
  }
  grid.addEventListener("click", e => {
    if (e.target !== grid || drag || !e.detail) return;
    const p = box();
    const { x, y } = point(e);
    const position = (n: number) => clamp(snap.checked ? Math.round(n / 16) * 16 : n, 0, bound);
    commit(selected, { ...p, x: position(x - p.width / 2), y: position(y - p.height / 2) });
  });
  for (const [id, node] of buttons) {
    node.addEventListener("click", () => { if (!drag && selected !== id) select(id); });
    node.addEventListener("keydown", e => {
      if (e.key === "Escape") { cancel(); status.textContent = ""; return; }
      const directions: Record<string, [number, number]> = { ArrowUp: [0,-1], ArrowDown: [0,1], ArrowLeft: [-1,0], ArrowRight: [1,0] };
      const delta = directions[e.key];
      if (!delta || drag) return;
      e.preventDefault();
      const p = plan.get(id)!;
      const step = e.shiftKey ? 1 : snap.checked ? 16 : 8;
      commit(id, { ...p, x: clamp(p.x + delta[0] * step, 0, bound), y: clamp(p.y + delta[1] * step, 0, bound) });
      node.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    });
    node.addEventListener("pointerdown", e => {
      if (drag || !e.isPrimary || e.button !== 0) return;
      node.setPointerCapture(e.pointerId);
      select(id);
      drag = { id, pointer: e.pointerId, ...point(e), resize: e.target === handle };
    });
    node.addEventListener("pointermove", e => {
      if (!drag || drag.pointer !== e.pointerId || drag.id !== id) return;
      const at = point(e);
      const dx = at.x - drag.x, dy = at.y - drag.y;
      if (!drag.preview && Math.hypot(dx, dy) < 4) return;
      const p = box();
      const next = { ...p };
      const step = (n: number) => snap.checked ? Math.round(n / 16) * 16 : n;
      if (drag.resize) {
        next.width = clamp(step(p.width + dx), minimum, maximum);
        next.height = clamp(step(p.height + dy), minimum, maximum);
        if (equalSides(p.shape)) next.width = next.height = Math.abs(dx) >= Math.abs(dy) ? next.width : next.height;
      } else {
        next.x = clamp(step(p.x + dx), 0, bound);
        next.y = clamp(step(p.y + dy), 0, bound);
      }
      drag.preview = next;
      node.classList.add("pos-moving");
      node.classList.toggle("pos-collision", !vacant(plan, id, next));
      paint(id, next);
      status.textContent = drag.resize ? next.width + " × " + next.height : next.x + ", " + next.y;
    });
    node.addEventListener("pointerup", e => {
      if (drag?.pointer !== e.pointerId || drag.id !== id) return;
      const preview = drag.preview;
      cancel();
      if (preview) commit(id, preview);
    });
    const abort = (e: PointerEvent) => {
      if (drag?.pointer === e.pointerId && drag.id === id) { cancel(); status.textContent = ""; }
    };
    node.addEventListener("lostpointercapture", abort);
    node.addEventListener("pointercancel", abort);
  }
}
