/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { el, icon } from "@erpforall/client";
import { action, fieldSymbol, row, symbols } from "./controls.js";
import { type Layout, type Entry, type Item, label, title, viewName } from "./layout.js";

export interface Tools {
  entry: Entry;
  layout: Layout;
  preview: boolean;
  mobile: boolean;
  selected: number;
  pages: Map<number, number>;
  choose: (id: number) => void;
  move: (from: number, to: number) => void;
  resize: (id: number, px: number) => void;
}

function sample(n: Item, i: number) {
  if (n.name?.includes("email")) return "demo@erpforall.example.id";
  if (n.name?.includes("phone")) return "+62 000 000";
  switch (n.type) {
    case "boolean":
      return i % 3 === 2 ? "No" : "Yes";
    case "integer":
      return String(3 + i * 2);
    case "float":
    case "monetary":
      return (1250 + i * 125).toLocaleString("en-US", { minimumFractionDigits: 2 });
    case "selection":
      return ["Draft", "Open", "Done"][i % 3]!;
    case "date":
    case "datetime":
      return 12 + i + " Dec 2026";
    case "many2one":
      return "Contoh " + (i + 1);
    default:
      return label(n) + " " + String(i + 1).padStart(2, "0");
  }
}
function input(n: Item) {
  const value = el("span", undefined, "ve-value");
  if (n.type === "boolean") {
    if (n.widget === "boolean_toggle") value.append(el("i", undefined, "ve-switch"));
    else if (n.widget === "boolean_favorite") value.append(el("b", "★"));
    else value.append(icon("square-check-big"));
  } else if (n.widget === "radio" || n.widget === "badges_selection") {
    for (const text of ["First", "Second"])
      value.append(el("span", (n.widget === "radio" ? (text === "First" ? "◉ " : "○ ") : "") + text, "ve-chip"));
  } else if (n.widget === "progressbar") {
    const progress = el("progress");
    progress.max = 100;
    progress.value = 65;
    value.append(progress, el("span", "65%"));
  } else if (n.type === "one2many" || n.type === "many2many") {
    value.append(el("span", n.type === "one2many" ? "Related lines" : "Related records", "ve-chip"), icon("plus"));
  } else {
    value.append(el("span", n.placeholder || (n.readonly ? sample(n, 0) : "")));
    if (n.type === "date" || n.type === "datetime") value.append(icon("calendar-days"));
    if (n.type === "selection" || n.type === "many2one") value.append(icon("chevron-down"));
    if (n.widget === "percentage") value.append(icon("percent"));
    if (n.widget === "CopyClipboardChar") value.append(icon("clipboard-list"));
    if (n.widget === "email" || n.widget === "phone") value.append(icon(n.widget === "email" ? "mail" : "phone"));
    if (n.rows) value.style.minHeight = Math.min(12, n.rows) * 19 + "px";
  }
  return value;
}

// Keep native scrolling on the sheet. Only the grip captures a pointer.
function grip(tools: Tools, id: number) {
  const drag = el("span", undefined, "ve-grip");
  drag.title = "Drag to reorder · Alt + ↑ or ↓";
  drag.setAttribute("aria-hidden", "true");
  drag.onpointerdown = (e) => {
    if (e.button !== 0) return;
    e.preventDefault();
    e.stopPropagation();
    const peers = tools.layout.peers(id);
    for (const group of tools.layout.destinations(id)) peers.push(group, ...tools.layout.node(group).order!);
    const root = drag.closest(".ve-studio")!;
    const origin = drag.closest<HTMLElement>("[data-ve-id]");
    const clear = () => {
      origin?.classList.remove("ve-moving");
      over?.classList.remove("ve-target", "ve-after");
    };
    let over: HTMLElement | undefined;
    drag.setPointerCapture(e.pointerId);
    drag.onpointermove = (event) => {
      clear();
      origin?.classList.add("ve-moving");
      over = undefined;
      for (const hit of document.elementsFromPoint(event.clientX, event.clientY)) {
        if (!(hit instanceof HTMLElement) || !hit.dataset["veId"]) continue;
        const to = Number(hit.dataset["veId"]);
        if (root.contains(hit) && to !== id && peers.includes(to)) {
          over = hit;
          over.classList.add("ve-target");
          over.classList.toggle(
            "ve-after",
            tools.layout.parents.get(to) === tools.layout.parents.get(id) && peers.indexOf(to) > peers.indexOf(id),
          );
          break;
        }
      }
    };
    drag.onpointerup = () => {
      const target = over?.dataset["veId"];
      clear();
      if (target) tools.move(id, Number(target));
    };
    drag.onlostpointercapture = () => {
      clear();
      drag.onpointermove = null;
      drag.onpointerup = null;
    };
  };
  return drag;
}

function bind(tools: Tools, id: number, element: HTMLElement, handle: HTMLElement = element) {
  const n = tools.layout.node(id);
  element.dataset["veId"] = String(id);
  if (tools.preview || !n.movable) return;
  if (id === tools.selected) element.classList.add("ve-chosen");
  element.classList.add("ve-editable");
  handle.onclick = (e) => {
    e.stopPropagation();
    tools.choose(id);
  };
  if (tools.layout.peers(id).length > 1) handle.prepend(grip(tools, id));
}

export function outline(tools: Tools, filter: string) {
  const root = el("div", undefined, "ve-tree");
  function render(id: number, depth: number) {
    const n = tools.layout.node(id);
    const match = !filter || (label(n) + " " + (n.name ?? "")).toLowerCase().includes(filter.toLowerCase());
    const show = n.movable && match;
    if (show) {
      const b = action(label(n), fieldSymbol(n), () => {}, "ve-item");
      b.style.setProperty("--depth", String(filter ? 0 : Math.min(depth, 4)));
      b.title = [label(n), n.name].filter(Boolean).join(" · ");
      if (tools.layout.changes[id]) b.append(el("i", undefined, "ve-dot"));
      b.setAttribute("aria-pressed", String(id === tools.selected));
      bind(tools, id, b);
      root.append(b);
    }
    for (const child of n.order ?? []) render(child, depth + (show ? 1 : 0));
  }
  render(tools.layout.source.root, 0);
  if (!root.childElementCount) root.append(el("p", "No matching components.", "ve-hint"));
  return root;
}

function grid(tools: Tools, children: number[]) {
  const table = el("div", undefined, "ve-table");
  const indexes = el("div", undefined, "ve-index");
  indexes.append(el("b", "#"));
  for (let i = 1; i <= 7; i++) indexes.append(el("span", String(i)));
  table.append(indexes);
  for (const id of children) {
    const n = tools.layout.node(id);
    if (n.kind !== "field" || (tools.preview && n.visibility === "hide")) continue;
    const col = el("div", undefined, "ve-column");
    col.style.width = (n.width || 168) + "px";
    const heading = el("b", label(n));
    heading.title = label(n);
    if (n.visibility === "hide") {
      col.classList.add("ve-hidden");
      heading.title += " · Hidden by default";
    }
    col.append(heading);
    for (let i = 0; i < 7; i++) {
      const cell = el("span", sample(n, i));
      if (n.widget === "boolean_toggle" || n.widget === "progressbar" || n.widget === "boolean_favorite") {
        cell.replaceChildren(input(n));
      } else if (n.widget === "percentage") cell.append(" %");
      else if (n.widget === "CopyClipboardChar") cell.append(icon("clipboard-list"));
      col.append(cell);
    }
    if (!tools.preview) {
      bind(tools, id, col);
      const resize = el("i", undefined, "ve-resize");
      resize.title = "Drag to resize column";
      resize.onclick = (e) => e.stopPropagation();
      resize.onpointerdown = (e) => {
        e.preventDefault();
        e.stopPropagation();
        const start = col.offsetWidth;
        resize.setPointerCapture(e.pointerId);
        resize.onpointermove = (p) => {
          const px = Math.round(Math.min(1200, Math.max(48, start + p.clientX - e.clientX)));
          col.style.width = px + "px";
          resize.dataset["width"] = px + " px";
        };
        resize.onpointerup = () => tools.resize(id, col.offsetWidth);
        resize.onlostpointercapture = () => {
          delete resize.dataset["width"];
          resize.onpointermove = null;
          resize.onpointerup = null;
          col.style.width = start + "px";
        };
      };
      col.append(resize);
    }
    table.append(col);
  }
  return table;
}

export function canvas(tools: Tools) {
  const { layout, entry, pages } = tools;
  const paper = el(
    "div",
    undefined,
    "ve-paper ve-" + entry.kind + (tools.mobile ? " ve-narrow" : "") + (tools.preview ? " ve-proof" : ""),
  );
  const bar = row(icon(symbols[entry.kind]), el("strong", viewName(entry)), el("small", title(entry.kind)));
  bar.classList.add("ve-paperbar");
  paper.append(bar);
  function render(id: number): HTMLElement {
    const n = layout.node(id),
      children = n.order ?? [];
    const box = el("div", undefined, "ve-node ve-node-" + n.kind);
    if (n.kind === "list") return grid(tools, children);
    if (n.kind === "field") {
      const caption = el("span", label(n) + (n.required ? " *" : ""), "ve-label");
      if (n.readonly) caption.append(icon("lock"));
      if (n.conditional) caption.title = "Visibility depends on the record";
      box.append(caption, input(n));
      if (n.help) box.title = n.help;
      bind(tools, id, box);
      return box;
    }
    if (n.kind === "notebook") {
      const tabs = el("div", undefined, "ve-tabs");
      const active = pages.get(id) ?? children[0];
      for (const page of children) {
        const tab = action(label(layout.node(page)), undefined, () => {}, "ve-tab");
        bind(tools, page, tab);
        tab.classList.toggle("ve-current", page === active);
        tab.onclick = (e) => {
          e.stopPropagation();
          pages.set(id, page);
          tools.choose(page);
        };
        tabs.append(tab);
      }
      bind(tools, id, box, tabs);
      box.append(tabs);
      if (active !== undefined) box.append(render(active));
      return box;
    }
    if (n.kind === "group" || n.kind === "separator") {
      const heading = el("div", n.label || (tools.preview ? "" : "Group"), "ve-section");
      if (n.label || !tools.preview) box.append(heading);
      const parent = layout.parents.get(id);
      if (n.span && parent !== undefined && layout.node(parent).kind === "group")
        box.style.gridColumn = "span " + Math.max(1, Math.min(layout.node(parent).columns ?? 2, n.span) / 2);
      bind(tools, id, box, heading);
      if (n.kind === "group") {
        const body = el("div", undefined, "ve-tracks");
        body.style.setProperty("--tracks", String((n.columns ?? 2) / 2));
        for (const child of children) body.append(render(child));
        box.append(body);
      }
      return box;
    }
    if (n.caption) box.append(el("span", n.caption));
    for (const child of children) box.append(render(child));
    return box;
  }
  paper.append(render(layout.source.root));
  return paper;
}
