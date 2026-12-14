/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { el, type ClientActionEnvironment } from "@erpforall/client";
import { action, dialog, field, group, input, select } from "./controls.js";
import type { LayoutStore, Revision } from "./store.js";
import { paintSheet, highlight, type LayoutNode } from "./native-sheet.js";
import { proof } from "./native-proof.js";
import type { Row } from "./layout.js";

export interface Installed {
  report: string;
  model: string;
  name: string;
}
export interface Part {
  id: string;
  label: string;
  kind: string;
  source: string;
  text: boolean;
  style: boolean;
  width?: boolean;
  group?: string | null;
}
export interface Template {
  series: string;
  name: string;
  model: string;
  digest: string;
  parts: Part[];
  blueprint?: LayoutNode[];
}
export interface Change {
  text?: string;
  size?: number;
  bold?: boolean;
  color?: string;
  align?: string;
  span?: number;
}
export interface Patch {
  schema: 1;
  digest: string;
  changes: Record<string, Change>;
  order?: Record<string, string[]>;
}
const target = "ir.actions.report";

export async function installedReports(env: ClientActionEnvironment, store: LayoutStore): Promise<Installed[]> {
  return (await env.rpc.call("report.design", "erp_installed_reports", {
    context: { allowed_company_ids: [store.company] },
  })) as Installed[];
}

export interface NativeSession {
  node: HTMLElement;
  dirty(): boolean;
  busy(): boolean;
  save(): Promise<void>;
  dispose(): void;
}

export async function openInstalled(
  env: ClientActionEnvironment,
  store: LayoutStore,
  reference: string,
  active: () => boolean,
  back: () => void,
): Promise<NativeSession | undefined> {
  const context = { allowed_company_ids: [store.company] };
  const call = (method: string, args: Record<string, unknown> = {}) =>
    env.rpc.call("report.design", method, { ...args, context });
  const template = (await call("erp_template_parts", { report: reference })) as Template;
  return active() ? edit(template, reference) : undefined;

  async function edit(t: Template, report: string): Promise<NativeSession | undefined> {
    const history = async () =>
      (await env.rpc.call("report.design", "search_read", {
        domain: [
          ["target", "=", target],
          ["series", "=", t.series],
          ["company_id", "=", store.company],
        ],
        fields: ["id", "revision", "state", "create_date"],
        order: "revision desc",
        limit: 100,
        context,
      })) as Revision[];
    let versions = await history();
    const blank = (): Patch => ({ schema: 1, digest: t.digest, changes: {} });
    const read = async (v?: Revision): Promise<Patch> => {
      if (!v || v.state === "retired") return blank();
      const rows = (await env.rpc.call("report.design", "read", { ids: [v.id], fields: ["layout"], context })) as {
        layout: string;
      }[];
      if (!rows[0]) throw new Error("Revision unavailable.");
      return JSON.parse(rows[0].layout) as Patch;
    };
    let patch = await read(versions[0]);
    if (!active()) return;
    let saved = JSON.stringify(patch);
    const d = el("section", undefined, "rd-native");
    const sheet = el("div", undefined, "rd-paper");
    sheet.setAttribute("aria-label", "Editable report layout");
    const desk = el("div", undefined, "rd-paper-desk");
    const preview = proof((id) =>
      call("erp_preview_template", { report, record_id: id, patch: JSON.stringify(patch) }),
    );
    desk.append(sheet, preview.node);
    const past: string[] = [],
      future: string[] = [];
    let disposed = false;
    let merge = "";
    let revisionId = versions[0]?.id ?? 0;
    const status = el("span", undefined, "rd-status");
    status.setAttribute("role", "status");
    const warn = (message: string) => {
      status.textContent = message;
      status.classList.add("rd-warning");
    };
    const stale = patch.digest !== t.digest;
    if (stale) patch = blank();
    const inline = () => sheet.querySelector<HTMLInputElement>(".rd-inline");
    const dirty = () => {
      const input = inline();
      return (!!input && input.value !== input.defaultValue) || JSON.stringify(patch) !== saved;
    };
    const undo = action("Undo", () => travel(past, future), "undo-2", "", true);
    const redo = action("Redo", () => travel(future, past), "redo-2", "", true);
    const version = el("div", undefined, "rd-revision");
    const header = el("header", undefined, "rd-top");
    const outline = el("aside", undefined, "rd-native-outline");
    const rows = el("div", undefined, "rd-native-parts");
    const editor = el("div", undefined, "rd-native-editor");
    const tools = el("div", undefined, "rd-tools");
    const footer = el("div", undefined, "rd-footer");
    const filter = el("input");
    filter.type = "search";
    filter.placeholder = "Find titles, labels or fields";
    filter.setAttribute("aria-label", "Filter report content");
    let current = t.parts.find((p) => p.group) ?? t.parts[0];
    function selectPart(p: Part, reveal = false) {
      current = p;
      if (reveal && d.dataset["panel"] === "left") d.dataset["panel"] = "";
      merge = "";
      highlight(sheet, p, reveal);
      refresh();
      properties();
      editor.scrollTop = 0;
      if (!reveal) rows.querySelector(".is-on")?.scrollIntoView?.({ block: "nearest" });
    }
    function paint() {
      paintSheet(sheet, t, patch, {
        select: selectPart,
        change(p, change) {
          update(p, change);
          selectPart(p);
        },
        move(from, to) {
          if (!from.group || from.group !== to.group) return;
          const ids = patch.order?.[from.group] ?? t.parts.filter((p) => p.group === from.group).map((p) => p.id);
          current = from;
          move(from.group, ids.indexOf(from.id), ids.indexOf(to.id));
        },
      });
      highlight(sheet, current);
    }
    function redraw() {
      refresh();
      properties();
      paint();
      details();
      preview.refresh();
    }
    function modify(run: () => void, key = "") {
      const before = JSON.stringify(patch);
      run();
      if (before === JSON.stringify(patch)) return;
      if (!key || key !== merge) {
        past.push(before);
        if (past.length > 60) past.shift();
      }
      merge = key;
      future.length = 0;
      refresh();
      paint();
      details();
      preview.refresh();
    }
    function update(p: Part, change: Change, key = "") {
      modify(() => {
        const result = { ...patch.changes[p.id], ...change };
        if (result.text === p.label) delete result.text;
        if (result.span === 3) delete result.span;
        if (Object.values(result).every((x) => x === undefined)) delete patch.changes[p.id];
        else patch.changes[p.id] = result;
      }, key);
    }
    function travel(from: string[], to: string[]) {
      const value = from.pop();
      if (!value) return;
      merge = "";
      to.push(JSON.stringify(patch));
      patch = JSON.parse(value) as Patch;
      redraw();
    }
    function move(name: string, a: number, b: number) {
      const ids = t.parts.filter((p) => p.group === name).map((p) => p.id);
      const order = patch.order?.[name] ?? ids;
      if (a < 0 || a >= order.length || b < 0 || b >= order.length || a === b) return;
      modify(() => {
        const next = order.slice();
        next.splice(b, 0, ...next.splice(a, 1));
        patch.order ??= {};
        if (next.join() === ids.join()) delete patch.order[name];
        else patch.order[name] = next;
        if (!Object.keys(patch.order).length) delete patch.order;
      });
      properties();
    }
    const details = () => {
      undo.disabled = !past.length;
      redo.disabled = !future.length;
      status.classList.toggle("rd-changed", dirty());
      const count = Object.keys(patch.changes).length + Object.keys(patch.order ?? {}).length;
      status.classList.remove("rd-warning");
      status.textContent =
        (dirty() ? "Unsaved" : versions[0] ? "v" + versions[0].revision + " · " + versions[0].state : "Original") +
        " · " +
        count +
        " changes";
    };
    const refresh = () => {
      rows.replaceChildren();
      let section = "";
      for (const p of t.parts) {
        const change = patch.changes[p.id] ?? {};
        const label = change.text ?? p.label;
        if (![p.kind, p.label, p.source, label].join(" ").toLowerCase().includes(filter.value.toLowerCase())) continue;
        if (p.source !== section) {
          rows.append(el("h3", p.source.replaceAll("_", " ")));
          section = p.source;
        }
        const btn = action(label, () => selectPart(p, true));
        btn.prepend(el("small", p.kind));
        if (p.id === current?.id) btn.classList.add("is-on");
        if (patch.changes[p.id]) btn.append(el("small", "Edited"));
        rows.append(btn);
      }
      if (!rows.childElementCount) rows.append(el("p", "No matching editable parts."));
    };
    const arrange = (name: string) => {
      const members = t.parts.filter((p) => p.group === name);
      if (members.length < 2) return;
      const ids = members.map((p) => p.id);
      const order = patch.order?.[name] ?? ids;
      const box = el("div", undefined, "rd-native-order");
      box.append(
        el("h3", "Information order"),
        el("p", "Drag a label to move its value and visibility rule together."),
      );
      for (const [i, id] of order.entries()) {
        const item = members.find((p) => p.id === id)!;
        const label = patch.changes[id]?.text ?? item.label;
        const up = action("Move " + label + " up", () => move(name, i, i - 1));
        up.textContent = "↑";
        up.disabled = i === 0;
        const down = action("Move " + label + " down", () => move(name, i, i + 1));
        down.textContent = "↓";
        down.disabled = i === order.length - 1;
        const line = group(el("span", label), up, down);
        line.draggable = true;
        line.ondragstart = (e) => e.dataTransfer?.setData("application/x-erp-report-part", id);
        line.ondragover = (e) => {
          if (e.dataTransfer?.types.includes("application/x-erp-report-part")) {
            e.preventDefault();
            line.classList.add("rd-drop");
          }
        };
        line.ondragleave = () => line.classList.remove("rd-drop");
        line.ondrop = (e) => {
          e.preventDefault();
          line.classList.remove("rd-drop");
          move(name, order.indexOf(e.dataTransfer?.getData("application/x-erp-report-part") ?? ""), i);
        };
        box.append(line);
      }
      editor.append(box);
    };
    const properties = () => {
      editor.replaceChildren();
      const p = current;
      if (!p) {
        editor.append(el("p", "This report has no editable titles, labels or fields."));
        return;
      }
      editor.append(el("h3", p.kind), el("strong", p.label));
      const edit = (change: Change) => update(p, change, p.id + ":" + Object.keys(change)[0]);
      const change = patch.changes[p.id] ?? {};
      if (p.text) {
        const text = input(change.text ?? p.label, () => {});
        text.maxLength = 250;
        text.oninput = () => edit({ text: text.value });
        editor.append(field("Printed text", text));
      } else editor.append(el("p", "The report reads this field from ERP. Its data binding is protected."));
      if (p.width) {
        const widths = Array.from({ length: 11 }, (_, i) => [String(i + 2), i + 2 + " / 12"] as const);
        editor.append(
          field(
            "Column width",
            select(String(change.span ?? 3), widths, (v) => edit({ span: Number(v) })),
          ),
        );
      }
      if (p.style) {
        const size = input(String(change.size ?? 12), () => {}, "range");
        size.min = "6";
        size.max = "48";
        size.step = "1";
        const caption = el("span", size.value + " pt");
        size.oninput = () => {
          caption.textContent = size.value + " pt";
          edit({ size: Number(size.value) });
        };
        const bold = select(
          change.bold === undefined ? "" : String(change.bold),
          [
            ["", "Original weight"],
            ["true", "Bold"],
            ["false", "Regular"],
          ],
          (value) => edit({ bold: value === "" ? undefined : value === "true" }),
        );
        const color = input(change.color ?? "#172b3d", (color) => edit({ color }), "color");
        editor.append(group(field("Size", size), caption), group(field("Weight", bold), field("Ink", color)));
        editor.append(
          field(
            "Alignment",
            select(
              change.align ?? "",
              [
                ["", "Original"],
                ["left", "Left"],
                ["center", "Centre"],
                ["right", "Right"],
              ],
              (v) => edit({ align: v || undefined }),
            ),
          ),
        );
      }
      editor.append(
        action(
          "Reset this part",
          () => {
            modify(() => {
              delete patch.changes[p.id];
            });
            properties();
          },
          "undo-2",
        ),
      );
      if (p.group) arrange(p.group);
    };
    function versionMenu() {
      const revisions = select(
        String(revisionId),
        [
          ...versions.map(
            (v) => [String(v.id), ["v" + v.revision, v.state, v.create_date].filter(Boolean).join(" · ")] as const,
          ),
          ["0", "Installed original"],
        ],
        (value) => {
          env.run(async () => {
            if (dirty() && !window.confirm("Discard edits and open this revision?")) {
              versionMenu();
              return;
            }
            d.inert = true;
            let old: Patch;
            try {
              old = await read(versions.find((v) => String(v.id) === value));
            } finally {
              d.inert = false;
              versionMenu();
            }
            if (disposed) return;
            if (old.digest !== t.digest) {
              warn("This revision is based on a different source. Choose the installed original.");
              return;
            }
            patch = old;
            revisionId = Number(value);
            past.length = future.length = 0;
            merge = "";
            versionMenu();
            redraw();
          });
        },
      );
      revisions.setAttribute("aria-label", "Source revision");
      version.replaceChildren(revisions);
    }
    async function save(state: Revision["state"]) {
      inline()?.blur();
      if (
        state !== "draft" &&
        !window.confirm(
          state === "retired"
            ? "Restore the original report for this company?"
            : "Publish these changes to the existing report for this company?",
        )
      )
        return;
      if (d.inert || disposed) return;
      const next = state === "retired" ? blank() : patch;
      const data = {
        name: t.name.slice(0, 120),
        target,
        company_id: store.company,
        series: t.series,
        layout: JSON.stringify(next),
        revision: (versions[0]?.revision ?? 0) + 1,
        state,
      };
      d.inert = true;
      try {
        const ids = await env.rpc.call("report.design", "create", { vals_list: [data], context }, { write: true });
        if (!Array.isArray(ids) || ids.length !== 1) throw new Error("Check the revision before retrying.");
        if (disposed) return;
        saved = data.layout;
        patch = next;
        merge = "";
        versions = await history();
        if (disposed) return;
        revisionId = versions[0]?.id ?? 0;
        versionMenu();
        redraw();
      } catch (e) {
        warn(e instanceof Error ? e.message : String(e));
        throw e;
      } finally {
        d.inert = false;
      }
    }
    filter.oninput = refresh;
    editor.addEventListener("focusout", () => {
      merge = "";
    });
    versionMenu();
    refresh();
    properties();
    paint();
    details();
    if (stale) warn("Source changed. Review this layout before publishing.");
    const panes = el("div", undefined, "rd-native-panes");
    outline.append(filter, rows);
    panes.append(outline, desk, editor);
    const heading = el("div", undefined, "rd-native-name");
    heading.append(el("strong", t.name), el("span", t.model));
    const draft = () => save("draft");
    const publish = (state: Revision["state"]) => env.run(() => save(state));
    header.append(
      action("Reports", back, "arrow-left"),
      heading,
      status,
      action("Save draft", () => publish("draft"), "save"),
      action("Publish", () => publish("published"), "send", "rd-primary"),
    );
    let percent = 100;
    const scale = el("span", "100%");
    const zoom = (step: number) => {
      percent = Math.min(180, Math.max(60, percent + step));
      scale.textContent = percent + "%";
      sheet.style.zoom = String(percent / 100);
      preview.node.style.zoom = String(percent / 100);
    };
    const layout = action(
      "Layout",
      () => {
        preview.hide();
        sheet.hidden = false;
        layout.classList.add("is-on");
        pdf.classList.remove("is-on");
      },
      "panels-top-left",
      "is-on",
    );
    const pdf = action(
      "Preview PDF",
      () =>
        choosePreview(store, t.model, async (id) => {
          if (disposed) return;
          sheet.hidden = true;
          preview.show(id);
          layout.classList.remove("is-on");
          pdf.classList.add("is-on");
        }),
      "printer",
    );
    desk.addEventListener("pointerdown", () => {
      d.dataset["panel"] = "";
    });
    const toggle = (key: string) => {
      d.dataset["panel"] = d.dataset["panel"] === key ? "" : key;
    };
    header.append(
      action("Outline", () => toggle("left"), "layers", "rd-native-toggle", true),
      action("Properties", () => toggle("right"), "settings", "rd-native-toggle", true),
    );
    tools.append(
      layout,
      pdf,
      el("span", undefined, "rd-divider"),
      undo,
      redo,
      el("span", undefined, "rd-spacer"),
      action("Zoom out", () => zoom(-10), "zoom-out", "", true),
      scale,
      action("Zoom in", () => zoom(10), "zoom-in", "", true),
      version,
      action("Restore original", () => publish("retired"), "undo-2"),
    );
    const company = env.companies.find((c) => c.id === store.company)?.name ?? "Current company";
    footer.append(
      el("span", "Double-click text to edit · Drag information blocks to arrange · Preview PDF for exact output"),
      el("span", company),
    );
    footer.append(el("span", "Tap a field, then open Properties", "rd-touch-help"));
    d.append(header, tools, panes, footer);
    d.onkeydown = (e) => {
      if (e.key === "Escape") d.dataset["panel"] = "";
      if (!(e.ctrlKey || e.metaKey) || e.altKey || e.isComposing) return;
      const key = e.key.toLowerCase();
      if (key === "s") {
        e.preventDefault();
        publish("draft");
        return;
      }
      if (e.target instanceof HTMLInputElement) return;
      if (key === "z" || key === "y") {
        e.preventDefault();
        if (key === "y" || e.shiftKey) redo.click();
        else undo.click();
      }
    };
    return {
      node: d,
      dirty,
      busy: () => d.inert,
      save: draft,
      dispose: () => {
        disposed = true;
        preview.hide();
      },
    };
  }
}

function choosePreview(store: LayoutStore, model: string, render: (id: number) => Promise<void>) {
  const d = dialog("Preview PDF", "Select a record of the current company. No changes will be saved.");
  const q = el("input");
  q.type = "search";
  q.placeholder = "Find a record";
  q.setAttribute("aria-label", "Find a record");
  const items = el("div", undefined, "rd-library"),
    notice = el("p");
  async function search() {
    try {
      const choices: Row[] = await store.candidates(model, q.value);
      items.replaceChildren();
      notice.textContent = choices.length ? "" : "No records found.";
      for (const row of choices)
        items.append(
          action(String(row["display_name"] || row["id"]), async () => {
            d.inert = true;
            notice.textContent = "Preparing PDF…";
            try {
              await render(Number(row["id"]));
              d.close();
            } catch (e) {
              notice.textContent = e instanceof Error ? e.message : String(e);
            } finally {
              d.inert = false;
            }
          }),
        );
    } catch (e) {
      notice.textContent = e instanceof Error ? e.message : String(e);
    }
  }
  q.onkeydown = (e) => {
    if (e.key === "Enter") void search();
  };
  d.append(
    group(
      q,
      action("Search", () => void search(), "search"),
    ),
    notice,
    items,
  );
  void search();
}
