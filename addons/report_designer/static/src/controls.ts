/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, el, icon, type IconName } from "@erpforall/client";
import { type Block, type Column, type Format, type Layout, page, thermal } from "./layout.js";
import type { Field } from "./store.js";

export function action(title: string, run: () => void, image?: IconName, css = "", short = false): HTMLButtonElement {
  const b = button(short ? "" : title, run, "rd-btn " + css);
  b.title = title;
  b.setAttribute("aria-label", title);
  if (image) b.prepend(icon(image));
  return b;
}
export function group(...children: HTMLElement[]): HTMLDivElement {
  const g = el("div", undefined, "rd-group");
  g.append(...children);
  return g;
}
export function field(label: string, control: HTMLElement): HTMLLabelElement {
  const node = el("label", undefined, "rd-label");
  node.append(el("span", label), control);
  control.setAttribute("aria-label", label);
  return node;
}
export function input(value: string, change: (v: string) => void, type = "text"): HTMLInputElement {
  const n = el("input");
  n.type = type;
  n.value = value;
  n.addEventListener("change", () => {
    if (!n.checkValidity()) {
      n.reportValidity();
      n.value = value;
      return;
    }
    change(n.value);
  });
  return n;
}
export function num(
  value: number,
  change: (v: number) => void,
  min: number,
  max: number,
  step = 0.1,
): HTMLInputElement {
  const node = input(String(value), (v) => change(Number(v)), "number");
  node.min = String(min);
  node.max = String(max);
  node.step = String(step);
  node.required = true;
  return node;
}
export function select(
  value: string,
  choices: readonly (string | readonly [string, string])[],
  change: (v: string) => void,
): HTMLSelectElement {
  const node = el("select");
  let match = false;
  for (const c of choices) {
    const [v, name] = typeof c === "string" ? [c, c] : c;
    if (v === value) match = true;
    node.add(new Option(name, v));
  }
  if (!match && value) node.add(new Option(value, value));
  node.value = value;
  node.addEventListener("change", () => change(node.value));
  return node;
}
export function section(name: string, ...nodes: HTMLElement[]): HTMLElement {
  const node = el("section", undefined, "rd-section");
  node.append(el("h3", name), ...nodes);
  return node;
}
export function dialog(title: string, detail: string): HTMLDialogElement {
  const d = el("dialog", undefined, "rd-dialog");
  d.setAttribute("aria-label", title);
  const header = el("header");
  header.append(
    el("h2", title),
    action("Close", () => d.close(), "x", "", true),
  );
  d.append(header, el("p", detail));
  d.addEventListener("close", () => d.remove(), { once: true });
  document.body.append(d);
  d.showModal();
  return d;
}
const formats = [
  ["plain", "Original"],
  ["amount", "Amount"],
  ["number", "Number"],
  ["date", "Date"],
  ["upper", "Uppercase"],
] as const;
const options = (fields: Field[]) => fields.map((f) => [f.key, f.label + " · " + f.key] as const);
export const kindLabel: Record<Block["type"], string> = {
  text: "Text",
  field: "Data field",
  image: "Image",
  line: "Line",
  box: "Rectangle",
  qr: "QR code",
  barcode: "Barcode",
  table: "Line items",
  page: "Page number",
  receipt: "Receipt detail",
};

export function properties(
  b: Block,
  l: Layout,
  fields: Field[],
  children: Field[],
  update: (patch: Partial<Block>) => void,
): HTMLElement[] {
  const nodes: HTMLElement[] = [];
  const f = fields.filter((v) => v.type !== "one2many"),
    available = options(f),
    { w, h } = page(l);
  const patch = (key: "x" | "y" | "w" | "h", label: string, min: number, max: number) =>
    field(
      label,
      num(b[key], (v) => update({ [key]: v }), min, max),
    );
  if (b.type === "receipt") {
    return [
      section(
        "Protected receipt",
        el(
          "p",
          "The register supplies items, payments, totals and reprint notices. Header and footer follow the actual receipt length.",
        ),
        field(
          "Header height (mm)",
          num(b.y, (y) => update({ y }), 0, h - b.h),
        ),
      ),
    ];
  }
  const frame = section(
    "Position & size · mm",
    group(patch("x", "X", 0, w), patch("y", "Y", 0, h)),
    group(patch("w", "Width", 1, w), patch("h", "Height", 0.3, h)),
  );
  nodes.push(frame);
  if (b.type === "text" || b.type === "barcode" || b.type === "qr") {
    const text = el("textarea");
    text.rows = 3;
    text.value = b.text;
    text.maxLength = 4000;
    text.addEventListener("change", () => update({ text: text.value }));
    const content = section("Content");
    if (b.type !== "text")
      content.append(
        field(
          "Code source",
          select(b.field, [["", "Fixed value"], ...available], (field) => update({ field })),
        ),
      );
    if (!b.field) content.append(field(b.type === "text" ? "Text" : "Value", text));
    nodes.push(content);
  }
  if (b.type === "field")
    nodes.push(
      section(
        "Data",
        field(
          "Field",
          select(b.field, available, (field) => update({ field })),
        ),
        field(
          "Display",
          select(b.format, formats, (v) => update({ format: v as Format })),
        ),
      ),
    );
  if (b.type === "table") {
    const data = section(
      "Repeating table",
      field(
        "Detail relation",
        select(b.field, options(fields.filter((x) => x.type === "one2many")), (v) => update({ field: v })),
      ),
    );
    const edit = (idx: number, patch: Partial<Column>) =>
      update({ columns: b.columns.map((c, i) => (idx === i ? { ...c, ...patch } : c)) });
    b.columns.forEach((c, i) => {
      const col = el("div", undefined, "rd-col");
      const remove = action(
        "Remove column",
        () => update({ columns: b.columns.filter((_, n) => n !== i) }),
        "trash",
        "",
        true,
      );
      remove.disabled = b.columns.length === 1;
      const up = action(
        "Move column left",
        () => {
          const cols = b.columns.slice();
          cols.splice(i, 1);
          cols.splice(i - 1, 0, c);
          update({ columns: cols });
        },
        "arrow-left",
        "",
        true,
      );
      up.disabled = i === 0;
      const title = input(c.title, (v) => edit(i, { title: v }));
      title.maxLength = 100;
      title.setAttribute("aria-label", "Column heading");
      col.append(
        group(title, up, remove),
        field(
          "Column field",
          select(c.field, options(children), (v) => edit(i, { field: v })),
        ),
        group(
          field(
            "Weight",
            num(c.weight, (v) => edit(i, { weight: v }), 1, 200, 1),
          ),
          field(
            "Format",
            select(c.format, formats, (v) => edit(i, { format: v as Format })),
          ),
        ),
      );
      data.append(col);
    });
    const add = action(
      "Add column",
      () => update({ columns: [...b.columns, { title: "Name", field: "name", weight: 25, format: "plain" }] }),
      "plus",
    );
    add.disabled = b.columns.length >= 10;
    data.append(add);
    nodes.push(data);
  }
  if (!["qr", "barcode", "line", "box", "image"].includes(b.type)) {
    const toggle = (label: string, flag: "bold" | "italic") =>
      action(label, () => update({ [flag]: !b[flag] }), undefined, b[flag] ? "is-on" : "");
    nodes.push(
      section(
        "Typography",
        group(
          field(
            "Family",
            select(
              b.font,
              [
                ["sans", "Sans"],
                ["serif", "Serif"],
                ["mono", "Mono"],
              ],
              (font) => update({ font: font as Block["font"] }),
            ),
          ),
          field(
            "Size · pt",
            num(b.size, (size) => update({ size }), 5, 90, 0.5),
          ),
        ),
        group(toggle("Bold", "bold"), toggle("Italic", "italic")),
        ...(b.type === "table"
          ? []
          : [
              group(
                ...(["left", "center", "right"] as const).map((align) =>
                  action(align, () => update({ align }), undefined, b.align === align ? "is-on" : ""),
                ),
              ),
            ]),
      ),
    );
  }
  if (!["image", "qr", "barcode"].includes(b.type)) {
    const fill = field(
      "Fill",
      input(b.fill === "transparent" ? "#ffffff" : b.fill, (fill) => update({ fill }), "color"),
    );
    const ink = field(
      "Ink",
      input(b.color, (color) => update({ color }), "color"),
    );
    const colors = group(...(b.type === "box" ? [] : [ink]), ...(b.type === "line" ? [] : [fill]));
    if (!["line", "box", "table"].includes(b.type))
      colors.append(action("Clear fill", () => update({ fill: "transparent" }), "x", "", true));
    nodes.push(section("Colors", colors));
  }
  nodes.push(
    section(
      "Visibility",
      field(
        "Show when filled",
        select(b.when, [["", "Always"], ...available], (when) => update({ when })),
      ),
      ...(thermal(l) || b.type === "table"
        ? []
        : [
            field(
              "Pages",
              select(
                b.repeat,
                [
                  ["all", "Every page"],
                  ["first", "First only"],
                  ["last", "Last only"],
                ],
                (repeat) => update({ repeat: repeat as Block["repeat"] }),
              ),
            ),
          ]),
    ),
  );
  return nodes;
}
