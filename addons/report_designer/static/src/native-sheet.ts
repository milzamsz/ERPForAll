/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { el } from "@erpforall/client";
import type { Change, Part, Patch, Template } from "./native.js";

export interface LayoutNode {
  kind: string;
  id?: string;
  children?: LayoutNode[];
}

interface Surface {
  select(part: Part): void;
  change(part: Part, change: Change): void;
  move(from: Part, to: Part): void;
}

export function highlight(sheet: HTMLElement, part?: Part, reveal = false): void {
  for (const node of sheet.querySelectorAll<HTMLElement>("[data-part]")) {
    const active = node.dataset["part"] === part?.id;
    node.setAttribute("aria-pressed", String(active));
    if (active && reveal) node.scrollIntoView?.({ block: "nearest", inline: "nearest" });
  }
}

function inline(button: HTMLButtonElement, p: Part, surface: Surface): void {
  if (!p.text || !button.parentNode) return;
  const text = el("input");
  text.setAttribute("aria-label", "Edit printed text");
  text.defaultValue = button.textContent ?? p.label;
  text.maxLength = 250;
  text.className = "rd-inline";
  const finish = (save: boolean) => {
    text.onblur = null;
    text.replaceWith(button);
    if (save && text.value.trim()) surface.change(p, { text: text.value });
  };
  text.onblur = () => finish(true);
  text.onkeydown = (e) => {
    if (!e.isComposing && (e.key === "Enter" || e.key === "Escape")) {
      e.preventDefault();
      finish(e.key === "Enter");
    }
  };
  button.replaceWith(text);
  text.focus();
  text.select();
}

function resizer(box: HTMLElement, p: Part, span: number, surface: Surface) {
  const grip = el("span", undefined, "rd-width-grip");
  grip.title = "Drag to resize · " + span + " / 12";
  grip.onpointerdown = (e) => {
    if (e.button !== 0 || !box.parentElement) return;
    e.preventDefault();
    e.stopPropagation();
    surface.select(p);
    const step = box.parentElement.getBoundingClientRect().width / 12;
    if (!step) return;
    box.draggable = false;
    grip.setPointerCapture(e.pointerId);
    let next = span;
    grip.onpointermove = (event) => {
      next = Math.max(2, Math.min(12, span + Math.round((event.clientX - e.clientX) / step)));
      box.style.gridColumn = "span " + next;
      grip.dataset["width"] = next + " / 12";
    };
    const end = (commit: boolean) => {
      grip.onpointermove = grip.onpointerup = grip.onlostpointercapture = null;
      delete grip.dataset["width"];
      box.draggable = !!p.group;
      box.style.gridColumn = "span " + span;
      if (commit && span !== next) surface.change(p, { span: next });
    };
    grip.onpointerup = () => end(true);
    grip.onlostpointercapture = () => end(false);
  };
  box.append(grip);
}

export function paintSheet(sheet: HTMLElement, t: Template, patch: Patch, surface: Surface): void {
  const parts = new Map(t.parts.map((p) => [p.id, p]));
  const tree = t.blueprint?.length ? t.blueprint : t.parts.map((p) => ({ kind: "part", id: p.id }));
  const item = (n: LayoutNode) => parts.get(n.children?.[0]?.id ?? "");
  let dragged: Part | undefined;
  function draw(n: LayoutNode): HTMLElement {
    if (n.kind === "part") {
      const p = parts.get(n.id ?? "");
      if (!p) return el("span");
      const c = patch.changes[p.id] ?? {};
      const button = el("button", c.text ?? p.label, "rd-token");
      button.type = "button";
      button.dataset["part"] = p.id;
      button.dataset["kind"] = p.kind;
      button.title = p.text ? "Double-click to edit · " + p.label : "Linked field · " + p.label;
      if (c.color) button.style.color = c.color;
      if (c.size) button.style.fontSize = c.size + "pt";
      if (c.bold !== undefined) button.style.fontWeight = c.bold ? "700" : "400";
      if (c.align) button.style.textAlign = c.align;
      button.onclick = () => surface.select(p);
      button.ondblclick = () => inline(button, p, surface);
      button.onkeydown = (e) => {
        if (e.key === "F2" || e.key === "Enter") {
          e.preventDefault();
          surface.select(p);
          inline(button, p, surface);
        }
      };
      return button;
    }
    const box = el("div", undefined, "rd-paper-" + n.kind);
    let children = n.children ?? [];
    if (n.kind === "info") {
      // Reorder the whole slot, never a label separately from its value.
      const byId = new Map(children.map((node) => [item(node)?.id, node]));
      // Dynamic labels may occupy fixed slots between movable blocks.
      let slot = 0;
      children = children.map((child) => {
        const group = item(child)?.group;
        const order = group && patch.order?.[group];
        return order ? (byId.get(order[slot++]) ?? child) : child;
      });
    }
    box.append(...children.map(draw));
    if (n.kind === "title" && !children.length) box.append(t.name);
    if (n.kind === "address") box.append(el("span", "Address", "rd-placeholder"));
    if (n.kind === "item") {
      const part = item(n);
      if (!part) return box;
      if (part.group) {
        box.draggable = true;
        box.ondragstart = (e) => {
          dragged = part;
          e.dataTransfer?.setData("application/x-erp-report-part", part.id);
        };
        box.ondragend = () => {
          dragged = undefined;
        };
        box.ondragover = (e) => {
          if (dragged && dragged !== part && part.group === dragged.group) {
            e.preventDefault();
            box.classList.add("rd-drop");
          }
        };
        box.ondragleave = () => box.classList.remove("rd-drop");
        box.ondrop = (e) => {
          e.preventDefault();
          box.classList.remove("rd-drop");
          if (dragged && part.group === dragged.group) surface.move(dragged, part);
          dragged = undefined;
        };
      }
      if (part.width) {
        const span = patch.changes[part.id]?.span ?? 3;
        box.style.gridColumn = "span " + span;
        resizer(box, part, span, surface);
      }
    }
    return box;
  }
  sheet.replaceChildren(...tree.map(draw));
  if (!sheet.childElementCount) sheet.append(el("p", "No editable components in this document."));
}
