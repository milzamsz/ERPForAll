/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import interact from "interactjs";
import { el } from "@erpforall/client";
import { fit, page, round, type Block, type Layout, type Row } from "./layout.js";
import { draw, position, sheet } from "./render.js";

type Move = { dx: number; dy: number; deltaRect?: { left: number; top: number; width: number; height: number } };
export interface Tools {
  selected: Set<string>;
  grid: boolean;
  snap: boolean;
  select: (id: string, more: boolean) => void;
  edit: (id: string) => void;
  change: (blocks: Block[]) => void;
  drop: (type: string, x: number, y: number) => void;
}
export function shift(blocks: Block[], l: Layout, dx: number, dy: number): Block[] {
  const { w, h } = page(l);
  dx = Math.max(-Math.min(...blocks.map((b) => b.x)), Math.min(dx, w - Math.max(...blocks.map((b) => b.x + b.w))));
  dy = Math.max(-Math.min(...blocks.map((b) => b.y)), Math.min(dy, h - Math.max(...blocks.map((b) => b.y + b.h))));
  return blocks.map((b) => ({ ...b, x: round(b.x + dx), y: round(b.y + dy) }));
}
export class Canvas {
  private unbind: (() => void)[] = [];
  private paper?: HTMLElement;
  readonly viewport = el("div", undefined, "rd-viewport");
  private mount = el("div", undefined, "rd-mount");
  private readout = el("output", undefined, "rd-readout");
  private scale = 1;
  zoom = 100;
  constructor(private tools: Tools) {
    this.viewport.append(this.mount);
    this.viewport.tabIndex = 0;
  }
  dispose(): void {
    this.unbind.splice(0).forEach((f) => f());
  }
  mark(): void {
    for (const node of this.mount.querySelectorAll<HTMLElement>(".rd-block")) {
      const active = this.tools.selected.has(node.dataset["id"]!);
      node.classList.toggle("is-selected", active);
      node.setAttribute("aria-pressed", String(active));
    }
  }
  resize(l: Layout, percent: number): void {
    const { w, h } = page(l);
    const px = 96 / 25.4;
    this.zoom = Math.max(20, Math.min(250, Math.round(percent)));
    this.scale = (px * this.zoom) / 100;
    this.mount.style.width = w * this.scale + "px";
    this.mount.style.height = h * this.scale + "px";
    if (this.paper) this.paper.style.transform = `scale(${this.zoom / 100})`;
  }
  fitPage(l: Layout): void {
    const { w, h } = page(l);
    this.resize(
      l,
      (100 * Math.min((this.viewport.clientWidth - 76) / w, (this.viewport.clientHeight - 86) / h)) / (96 / 25.4),
    );
  }
  render(l: Layout, row: Row, locale?: string): void {
    this.dispose();
    const p = sheet(l);
    this.paper = p;
    const { w, h } = page(l);
    p.classList.toggle("rd-grid", this.tools.grid);
    this.mount.replaceChildren(p);
    this.resize(l, this.zoom);
    for (const axis of ["x", "y"]) {
      const ruler = el("div", undefined, "rd-ruler rd-ruler-" + axis);
      for (let at = 0; at < (axis === "x" ? w : h); at += 10) {
        const tick = el("span", at % 20 === 0 ? String(at) : "");
        tick.style[axis === "x" ? "left" : "top"] = at + "mm";
        ruler.append(tick);
      }
      p.append(ruler);
    }
    const guideX = el("div", undefined, "rd-guide-x"),
      guideY = el("div", undefined, "rd-guide-y");
    guideX.hidden = guideY.hidden = this.readout.hidden = true;
    p.append(guideX, guideY, this.readout);
    p.addEventListener("dragover", (e) => {
      if (e.dataTransfer?.types.includes("application/x-erp-block")) e.preventDefault();
    });
    p.addEventListener("drop", (e) => {
      const type = e.dataTransfer?.getData("application/x-erp-block");
      if (!type) return;
      e.preventDefault();
      const r = p.getBoundingClientRect();
      this.tools.drop(type, round((e.clientX - r.left) / this.scale), round((e.clientY - r.top) / this.scale));
    });
    p.addEventListener("pointerdown", (e) => {
      if (e.target === p) this.tools.select("", false);
    });
    const rendered = new Map<string, HTMLElement>();
    for (const b of l.blocks) {
      if (b.hidden) continue;
      let node: HTMLElement;
      try {
        node = draw(b, row, 1, 1, locale);
      } catch {
        node = el("div", "Check data", "rd-block rd-invalid");
        node.dataset["id"] = b.id;
        position(node, b);
      }
      if (!node.hasChildNodes() && b.field) node.append(el("span", b.field, "rd-missing"));
      rendered.set(b.id, node);
      node.tabIndex = 0;
      node.setAttribute("role", "button");
      node.setAttribute("aria-label", b.type + " " + (b.field || (b.type === "text" ? b.text : "")));
      node.classList.toggle("rd-locked", b.locked);
      node.addEventListener("pointerdown", (e) => {
        if (e.button !== 0) return;
        this.viewport.focus({ preventScroll: true });
        const more = e.shiftKey || e.metaKey || e.ctrlKey;
        if (more || !this.tools.selected.has(b.id)) this.tools.select(b.id, more);
      });
      node.addEventListener("keydown", (e) => {
        if (e.key === "Enter" || e.key === " ") {
          e.preventDefault();
          this.tools.select(b.id, e.shiftKey);
        }
      });
      node.addEventListener("dblclick", () => this.tools.edit(b.id));
      p.append(node);
      if (b.locked) continue;
      for (const side of ["nw", "n", "ne", "e", "se", "s", "sw", "w"])
        node.append(el("i", undefined, "rd-grip rd-" + side));
      let moved: Block[] = [];
      let deltaX = 0,
        deltaY = 0,
        deltaW = 0,
        deltaH = 0;
      const start = () => {
        deltaX = deltaY = deltaW = deltaH = 0;
        moved = [];
      };
      const move = (e: Move) => {
        if (!this.tools.selected.has(b.id)) return;
        const s = this.scale;
        deltaX += (e.deltaRect?.left ?? e.dx) / s;
        deltaY += (e.deltaRect?.top ?? e.dy) / s;
        const step = (v: number) => (this.tools.snap ? Math.round(v / 2) * 2 : round(v));
        if (e.deltaRect) {
          deltaW += e.deltaRect.width / s;
          deltaH += e.deltaRect.height / s;
          moved = [
            fit(
              {
                ...b,
                x: deltaX ? step(b.x + deltaX) : b.x,
                y: deltaY ? step(b.y + deltaY) : b.y,
                w: deltaW ? step(b.w + deltaW) : b.w,
                h: deltaH ? step(b.h + deltaH) : b.h,
              },
              l,
            ),
          ];
        } else {
          const group = l.blocks.filter((n) => !n.locked && this.tools.selected.has(n.id));
          const snap = (proposed: number, span: number, axis: "x" | "y", guide: HTMLElement) => {
            guide.hidden = true;
            if (!this.tools.snap) return round(proposed);
            const ends = [0, (axis === "x" ? w : h) / 2, axis === "x" ? w : h];
            for (const other of l.blocks) {
              if (other.hidden || this.tools.selected.has(other.id)) continue;
              const t = other[axis],
                size = axis === "x" ? other.w : other.h;
              ends.push(t, t + size / 2, t + size);
            }
            for (const offset of [0, span / 2, span]) {
              const v = ends.find((n) => Math.abs(n - proposed - offset) < 1.2);
              if (v !== undefined) {
                guide.style[axis === "x" ? "left" : "top"] = v + "mm";
                guide.hidden = false;
                return v - offset;
              }
            }
            return step(proposed);
          };
          moved = shift(
            group,
            l,
            snap(b.x + deltaX, b.w, "x", guideX) - b.x,
            snap(b.y + deltaY, b.h, "y", guideY) - b.y,
          );
        }
        for (const current of moved) {
          const element = rendered.get(current.id);
          if (element) position(element, current);
        }
        const v = moved.find((n) => n.id === b.id);
        if (v) {
          this.readout.hidden = false;
          this.readout.textContent = `${v.x}, ${v.y}  ·  ${v.w} × ${v.h} mm`;
          this.readout.style.left = v.x + "mm";
          this.readout.style.top = v.y + v.h + "mm";
        }
      };
      const end = (e: { type: string; originalEvent?: Event }) => {
        guideX.hidden = guideY.hidden = this.readout.hidden = true;
        if (e.originalEvent?.type === "pointercancel") {
          for (const original of l.blocks) {
            const n = rendered.get(original.id);
            if (n) position(n, original);
          }
        } else if (moved.length) this.tools.change(moved);
      };
      const listeners = { start, move, end };
      const binding = interact(node)
        .draggable({ listeners, ignoreFrom: ".rd-grip", inertia: false })
        .resizable({
          edges: {
            left: ".rd-w,.rd-nw,.rd-sw",
            top: ".rd-n,.rd-nw,.rd-ne",
            right: ".rd-e,.rd-ne,.rd-se",
            bottom: ".rd-s,.rd-sw,.rd-se",
          },
          listeners,
        });
      this.unbind.push(() => binding.unset());
    }
    this.mark();
  }
}
