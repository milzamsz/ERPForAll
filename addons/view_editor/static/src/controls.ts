/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, el, icon, type IconName } from "@erpforall/client";
import { label, title, type Layout, type Props, type Item, type Kind } from "./layout.js";

export const symbols: Record<Kind, IconName> = { form: "panels-top-left", list: "list", wizard: "workflow" };
export function action(name: string, symbol: IconName | undefined, run: () => void, style = "", compact = false) {
  const b = button(compact ? "" : name, run, "ve-btn " + style);
  b.title = name;
  b.setAttribute("aria-label", name);
  if (symbol) b.prepend(icon(symbol));
  return b;
}
export function row(...items: Element[]) {
  const box = el("div", undefined, "ve-row");
  box.append(...items);
  return box;
}
export function caption(name: string, detail: string) {
  const text = el("div", undefined, "ve-caption");
  text.append(el("strong", name), el("small", detail));
  return text;
}
export function control(name: string, input: HTMLElement) {
  const field = el("label", undefined, "ve-control");
  input.setAttribute("aria-label", name);
  field.append(el("span", name), input);
  return field;
}
function entry(value: string, change: (s: string) => void, limit: number, required = false) {
  const node = el("input");
  node.value = value;
  node.maxLength = limit;
  node.required = required;
  node.placeholder = required ? "Display label" : "None";
  let last = value;
  node.oninput = () => {
    if (required && !node.value.trim()) return;
    last = node.value.trim();
    change(last);
  };
  node.onblur = () => {
    node.value = last;
  };
  return node;
}
function numeric(value: number, change: (v: number) => void, min: number, max: number) {
  const input = el("input");
  input.type = "number";
  input.min = String(min);
  input.max = String(max);
  input.step = "1";
  input.placeholder = "Auto";
  input.value = value ? String(value) : "";
  let last = input.value;
  input.oninput = () => {
    if (input.checkValidity() && input.value) {
      last = input.value;
      change(input.valueAsNumber);
    }
  };
  input.onblur = () => {
    input.value = last;
  };
  return input;
}
function select<T extends string>(
  value: T,
  choices: readonly T[],
  change: (v: T) => void,
  names: Record<string, string> = {},
) {
  const s = el("select");
  for (const v of choices) {
    const option = el("option", names[v] ?? title(v));
    option.value = v;
    s.append(option);
  }
  s.value = value;
  s.onchange = () => change(s.value as T);
  return s;
}
export function properties(
  layout: Layout,
  id: number,
  update: (p: Props | null) => void,
  move: (by: number) => void,
  transfer: (id: number) => void,
) {
  const n = layout.node(id);
  const content = el("div", undefined, "ve-properties");
  content.append(caption(label(n), n.name ?? title(n.kind)));
  if (n.label !== undefined)
    content.append(
      control(
        "Label",
        entry(n.label, (v) => update({ label: v }), 120, true),
      ),
    );
  if (n.widget !== undefined) {
    const choices = n.widgets ?? [];
    const kind = select(
      n.widget,
      choices.length ? choices : [n.widget],
      (widget) => {
        const keepPlaceholder = !["radio", "CopyClipboardChar", "percentage"].includes(widget);
        update(keepPlaceholder ? { widget } : { widget, placeholder: undefined });
      },
      {
        CopyClipboardChar: "Copy to clipboard",
        boolean_toggle: "Toggle switch",
        boolean_checkbox: "Checkbox",
        boolean_favorite: "Favorite star",
        many2one_avatar: "With avatar",
        badges_selection: "Badge choices",
        filterable_selection: "Searchable menu",
        progressbar: "Progress bar",
      },
    );
    kind.disabled = choices.length <= 1;
    content.append(control("Widget", kind));
  }
  if (n.columns !== undefined && n.span !== undefined) {
    const values = ["1", "2", "3", "4", "5", "6"];
    content.append(
      row(
        control(
          "Columns",
          select(String(n.columns / 2), values, (v) => update({ columns: Number(v) * 2 })),
        ),
        control(
          "Span",
          select(String(n.span / 2), values, (v) => update({ span: Number(v) * 2 })),
        ),
      ),
    );
  }
  if (n.width !== undefined && n.visibility !== undefined) {
    content.append(
      control(
        "Column width (px)",
        numeric(n.width, (width) => update({ width }), 48, 1200),
      ),
      control(
        "Visibility",
        select(n.visibility, ["fixed", "show", "hide"] as const, (visibility) => update({ visibility }), {
          fixed: "Always shown",
          show: "Optional · shown",
          hide: "Optional · hidden",
        }),
      ),
    );
  }
  if (
    n.placeholder !== undefined &&
    !["radio", "CopyClipboardChar", "percentage"].includes(n.widget ?? "") &&
    n.type !== "boolean"
  )
    content.append(
      control(
        "Placeholder",
        entry(n.placeholder, (placeholder) => update({ placeholder }), 120),
      ),
    );
  if (n.rows !== undefined)
    content.append(
      control(
        "Text rows",
        numeric(n.rows, (rows) => update({ rows }), 1, 100),
      ),
    );
  if (n.help !== undefined)
    content.append(
      control(
        "Help text",
        entry(n.help, (help) => update({ help }), 320),
      ),
    );
  const peers = layout.peers(id);
  if (peers.length > 1) {
    const previous = action("Move earlier", "chevron-up", () => move(-1), "", true),
      next = action("Move later", "chevron-down", () => move(1), "", true);
    previous.disabled = peers[0] === id;
    next.disabled = peers.at(-1) === id;
    content.append(
      el("h4", "Position"),
      row(previous, el("span", peers.indexOf(id) + 1 + " of " + peers.length), next),
    );
  }
  const groups = layout.destinations(id);
  if (groups.length) {
    const current = layout.parents.get(id)!;
    const all = [current, ...groups];
    content.append(
      control(
        "Section",
        select(
          String(current),
          all.map(String),
          (v) => transfer(Number(v)),
          Object.fromEntries(all.map((i) => [i, label(layout.node(i))])),
        ),
      ),
    );
  }
  if (n.type) {
    content.append(el("h4", "Model field"));
    for (const [name, v] of [
      ["Data type", title(n.type)],
      ["Access", n.readonly ? "Read only" : "Model rules"],
      ["Required", n.required ? "Yes" : "Model rules"],
    ] as const) {
      content.append(row(el("span", name), el("strong", v)));
    }
  }
  const reset = action(
    layout.changes[id]?.order ? "Reset layout order and component" : "Reset component",
    "rotate-ccw",
    () => update(null),
    "ve-link",
  );
  reset.hidden = !layout.changes[id];
  content.append(reset);
  return content;
}
export function fieldSymbol(n: Item): IconName {
  if (n.kind === "group") return "layout-grid";
  if (n.kind === "page") return "notebook";
  if (n.kind === "notebook") return "layers";
  if (n.kind !== "field") return n.movable ? "file-text" : "lock";
  switch (n.type) {
    case "boolean":
      return "square-check-big";
    case "date":
    case "datetime":
      return "calendar-days";
    case "many2one":
    case "many2many":
    case "one2many":
      return "network";
    case "selection":
      return "list-todo";
    case "float":
    case "integer":
    case "monetary":
      return "calculator";
    default:
      return "file-text";
  }
}
