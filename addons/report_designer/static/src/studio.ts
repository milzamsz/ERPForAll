/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { el, icon, type ClientActionEnvironment, type ClientActionHandle, type IconName } from "@erpforall/client";
import { catalogue, statusLabel, type Filter } from "./catalogue.js";
import { type NativeSession, installedReports, openInstalled, type Installed } from "./native.js";
import { Canvas, shift, type Tools } from "./canvas.js";
import { action, dialog, field, group, input, kindLabel, properties, section, select } from "./controls.js";
import {
  block,
  fit,
  modelKey,
  page,
  parseLayout,
  sample,
  starter,
  targets,
  thermal,
  validate,
  type Block,
  type Doc,
  type Kind,
  type Paper,
  type Row,
} from "./layout.js";
import { preview } from "./render.js";
import { key, latest, LayoutStore, type Field, type Revision } from "./store.js";

const palette: [Kind, string, IconName][] = [
  ["text", "Text", "file-text"],
  ["field", "Field", "database"],
  ["image", "Logo", "image"],
  ["table", "Table", "layout-grid"],
  ["line", "Rule", "move-horizontal"],
  ["box", "Shape", "square-plus"],
  ["qr", "QR code", "qr-code"],
  ["barcode", "Barcode", "scan-barcode"],
  ["page", "Page no.", "files"],
];
function label(b: Block): string {
  return (b.type === "text" ? b.text : b.field) || kindLabel[b.type];
}
const maxSteps = 60;
export class Studio implements ClientActionHandle {
  private root = el("div", undefined, "rd-studio client-fill-height");
  private workspace = el("div", undefined, "rd-workspace");
  private browsing = true;
  private native?: NativeSession;
  private filter: Filter = { query: "", kind: "All" };
  private reports: Installed[] = [];
  private top = el("header", undefined, "rd-top");
  private status = el("span", undefined, "rd-status");
  private toolsBar = el("div", undefined, "rd-tools");
  private left = el("aside", undefined, "rd-left");
  private right = el("aside", undefined, "rd-right");
  private footer = el("footer", undefined, "rd-footer");
  private info = el("span", undefined, "rd-information");
  private zoom = el("span", undefined, "rd-zoom");
  private store: LayoutStore;
  private doc = starter("res.partner");
  private fields: Field[] = [];
  private children: Field[] = [];
  private versions: Revision[] = [];
  private selected = new Set<string>();
  private tools: Tools = {
    selected: this.selected,
    grid: true,
    snap: true,
    select: (id, more) => this.choose(id, more),
    edit: (id) => {
      this.choose(id, false);
      this.right.querySelector("textarea")?.focus();
    },
    change: (blocks) => this.replace(blocks),
    drop: (type, x, y) => this.add(type, x, y),
  };
  private canvas = new Canvas(this.tools);
  private tab: "Insert" | "Data" | "Layers" = "Insert";
  private past: string[] = [];
  private future: string[] = [];
  private original = "";
  private working = false;
  private disposed = false;
  private record?: Row;
  private buffer: Block[] = [];
  private observer?: ResizeObserver;
  private generation = 0;
  private detailGeneration = 0;
  private fitting = true;
  private historyId = 0;
  constructor(private env: ClientActionEnvironment) {
    this.store = new LayoutStore(env.rpc, env.currentCompanyId ?? 0);
  }
  readonly edits = {
    busy: () => this.working || !!this.native?.busy(),
    dirty: () => this.dirty(),
    save: async () => {
      if (this.native) await this.native.save();
      else if (!this.browsing) await this.persist("draft");
    },
    discard: () => {
      if (this.native) return this.showCatalogue();
      if (this.browsing) return;
      if (this.original) this.load(JSON.parse(this.original) as Doc, this.historyId);
      else this.showCatalogue();
    },
  };
  captureState(): unknown {
    return { revisionId: this.historyId, filter: { ...this.filter } };
  }
  dispose(): void {
    this.disposed = true;
    this.native?.dispose();
    this.observer?.disconnect();
    this.canvas.dispose();
    this.root.remove();
  }
  async mount(): Promise<this> {
    [this.versions, this.reports] = await Promise.all([this.store.list(), installedReports(this.env, this.store)]);
    const state = this.env.restored as { revisionId?: number; filter?: Filter } | null;
    if (state?.filter) this.filter = { ...state.filter };
    const revision = latest(this.versions).find((r) => r.id === state?.revisionId);
    const restored = revision && (await this.store.open(revision));
    if (this.disposed) return this;
    this.workspace.append(this.left, this.canvas.viewport, this.right);
    this.env.host.replaceChildren(this.root);
    this.root.tabIndex = -1;
    this.root.addEventListener("keydown", (e) => {
      if (!this.browsing) this.keys(e);
    });
    this.status.setAttribute("role", "status");
    if (typeof ResizeObserver !== "undefined") {
      this.observer = new ResizeObserver(() => {
        if (!this.browsing && this.fitting) this.fit();
      });
    }
    if (restored && revision) this.load(restored, revision.id);
    else this.showCatalogue();
    return this;
  }
  private showCatalogue(): void {
    this.native?.dispose();
    this.native = undefined;
    this.browsing = true;
    this.historyId = 0;
    this.generation++;
    this.detailGeneration++;
    this.observer?.disconnect();
    this.canvas.dispose();
    this.root.replaceChildren(
      catalogue({
        company: this.env.companies.find((c) => c.id === this.store.company)?.name ?? "Current company",
        reports: this.reports,
        revisions: latest(this.versions),
        filter: this.filter,
        create: () => this.newDialog(),
        importFile: () => this.importFile(),
        open: (entry) => this.env.run(() => this.openReport(entry)),
      }),
    );
  }
  private async openReport(entry: Installed | Revision): Promise<void> {
    if (this.working || this.disposed) return;
    this.working = true;
    this.root.inert = true;
    this.root.setAttribute("aria-busy", "true");
    try {
      if ("report" in entry) {
        const session = await openInstalled(
          this.env,
          this.store,
          entry.report,
          () => !this.disposed && this.browsing,
          () => this.switchDoc(() => this.showCatalogue()),
        );
        if (session && !this.disposed) {
          this.native = session;
          this.root.replaceChildren(session.node);
        }
      } else {
        const doc = await this.store.open(entry);
        if (!this.disposed && this.browsing) this.load(doc, entry.id);
      }
    } finally {
      this.working = false;
      this.root.inert = false;
      this.root.removeAttribute("aria-busy");
    }
  }
  private load(doc: Doc, revision = 0, modified = false): void {
    if (this.browsing) {
      this.browsing = false;
      this.root.replaceChildren(this.top, this.toolsBar, this.workspace, this.footer);
      this.observer?.observe(this.canvas.viewport);
    }
    this.doc = doc;
    this.historyId = revision;
    this.original = modified ? "" : JSON.stringify(doc);
    this.fields = [];
    this.children = [];
    this.selected.clear();
    this.past = [];
    this.future = [];
    this.record = undefined;
    this.tab = "Insert";
    this.root.dataset["panel"] = "";
    this.fitting = true;
    this.header();
    this.refresh();
    this.fit();
    void this.fetchFields();
  }
  private async fetchFields(): Promise<void> {
    const generation = ++this.generation;
    try {
      const fields = await this.store.fields(this.doc.target);
      if (this.disposed || generation !== this.generation) return;
      this.fields = fields;
      this.palette();
      this.inspector();
      await this.details();
    } catch (e) {
      if (!this.disposed && generation === this.generation) this.message(e);
    }
  }
  private async details(): Promise<void> {
    const id = ++this.detailGeneration;
    const table = this.doc.layout.blocks.find((b) => b.type === "table");
    const related = this.fields.find((f) => f.key === table?.field)?.relation;
    this.children = [];
    if (!related) return;
    const children = await this.store.fields(related);
    if (this.disposed || id !== this.detailGeneration) return;
    this.children = children.filter((f) => f.type !== "one2many");
    this.inspector();
  }
  private message(e: unknown): void {
    this.env.notice(e instanceof Error ? e.message : String(e));
  }
  private dirty(): boolean {
    if (this.native) return this.native.dirty();
    return !this.browsing && JSON.stringify(this.doc) !== this.original;
  }
  private async persist(state: Revision["state"]): Promise<void> {
    if (this.working) throw new Error("A revision is being saved.");
    this.working = true;
    this.root.inert = true;
    this.root.setAttribute("aria-busy", "true");
    this.status.textContent = state === "published" ? "Publishing…" : state === "retired" ? "Restoring…" : "Saving…";
    try {
      const d = state === "retired" ? await this.store.withdraw(this.doc) : this.doc;
      if (state === "published" && !thermal(d.layout)) {
        const fields = await this.store.fields(d.target);
        for (const b of d.layout.blocks) {
          if (b.hidden) continue;
          for (const key of [b.field, b.when].filter(Boolean)) {
            const f = fields.find((x) => x.key === key);
            if (!f || (f.type === "one2many") !== (b.type === "table" && b.field === key))
              throw new Error("Check field " + key + " before publishing.");
            if (b.type === "table" && b.field === key) {
              const children = await this.store.fields(f.relation ?? "");
              if (b.columns.some((c) => !children.some((child) => child.key === c.field && child.type !== "one2many")))
                throw new Error("Check the detail columns.");
            }
          }
        }
      }
      if (state !== "retired") await this.store.save(d, state);
      else this.load(d);
      this.original = JSON.stringify(d);
      this.versions = await this.store.list();
      this.historyId = this.versions.find((v) => key(v) === key(d) && v.revision === d.revision)?.id ?? 0;
      this.env.notice(statusLabel[state] + " · Revision " + d.revision);
    } finally {
      this.working = false;
      this.root.removeAttribute("aria-busy");
      this.root.inert = false;
      this.state();
    }
  }
  private state(): void {
    const v = this.versions.find((r) => this.historyId === r.id);
    const changed = this.dirty();
    this.status.textContent =
      (changed ? "Unsaved" : v ? statusLabel[v.state] : "New layout") +
      (this.doc.revision ? " · v" + this.doc.revision : "");
    this.status.classList.toggle("rd-changed", changed);
    const { w, h } = page(this.doc.layout);
    this.info.textContent = `${w} × ${h} mm    ·    ${this.doc.layout.blocks.length} blocks    ·    ${this.record ? "Record preview" : "Sample data"}`;
  }
  private confirm(title: string, note: string, label: string, run: () => void): void {
    const d = dialog(title, note);
    d.append(
      group(
        action("Cancel", () => d.close()),
        action(
          label,
          () => {
            d.close();
            run();
          },
          undefined,
          "rd-primary",
        ),
      ),
    );
  }
  private switchDoc(run: () => void): void {
    if (this.dirty())
      this.confirm("Discard edits?", "The last saved revision will still be available.", "Discard edits", run);
    else run();
  }
  private header(): void {
    const brand = el("div", undefined, "rd-brand");
    brand.append(icon("printer"), el("strong", "Report Designer"));
    const name = input(this.doc.name, (value) => {
      if (value.trim()) {
        this.doc.name = value.trim();
        this.state();
      } else name.value = this.doc.name;
    });
    name.setAttribute("aria-label", "Layout name");
    name.maxLength = 120;
    name.title = "Rename layout";
    name.className = "rd-name";
    const save = action("Save draft", () => this.env.run(() => this.persist("draft")), "save");
    const publish = action(
      "Publish",
      () =>
        this.confirm(
          "Publish this layout?",
          thermal(this.doc.layout)
            ? "This replaces the company’s " + this.doc.layout.paper + " mm browser receipt for newly opened terminals."
            : "Add this revision to the Print menu for " + this.doc.target + " in the current company.",
          "Publish",
          () => this.env.run(() => this.persist("published")),
        ),
      "send",
      "rd-primary",
    );
    save.title = "Save draft (Ctrl/Cmd + S)";
    this.top.replaceChildren(
      brand,
      action("Reports", () => this.switchDoc(() => this.showCatalogue()), "arrow-left"),
      name,
      this.status,
      action("Preview", () => this.proof(), "printer"),
      save,
      publish,
    );
  }
  private toolbar(): void {
    const toggle = (k: "grid" | "snap", title: string, i: IconName) => {
      const a = action(
        title,
        () => {
          this.tools[k] = !this.tools[k];
          this.refresh();
        },
        i,
        this.tools[k] ? "is-on" : "",
      );
      a.setAttribute("aria-pressed", String(this.tools[k]));
      return a;
    };
    const undo = action("Undo", () => this.travel(false), "undo-2", "", true),
      redo = action("Redo", () => this.travel(true), "redo-2", "", true);
    undo.disabled = !this.past.length;
    redo.disabled = !this.future.length;
    const tab = (panel: "left" | "right", label: string, i: IconName) =>
      action(
        label,
        () => {
          this.root.dataset["panel"] = this.root.dataset["panel"] === panel ? "" : panel;
        },
        i,
        "rd-mobile",
        true,
      );
    const file = action("Export layout", () => this.exportFile(), "download", "", true);
    const history = action("History", () => this.history(), "clock");
    const align = select(
      "",
      [
        ["", "Align"],
        ["left", "Left edges"],
        ["center", "Centers"],
        ["right", "Right edges"],
        ["top", "Tops"],
        ["middle", "Middles"],
        ["bottom", "Bottoms"],
        ["horizontal", "Space across"],
        ["vertical", "Space down"],
      ],
      (v) => this.align(v),
    );
    align.setAttribute("aria-label", "Align selection");
    align.disabled = !this.movable().length;
    this.toolsBar.replaceChildren(
      tab("left", "Tools", "menu"),
      group(undo, redo),
      action("New layout", () => this.newDialog(), "plus"),
      action(
        "Edit existing",
        () =>
          this.switchDoc(() => {
            this.filter = { kind: "Installed", query: "" };
            this.showCatalogue();
          }),
        "file-text",
      ),
      history,
      file,
      el("i", undefined, "rd-divider"),
      toggle("grid", "Grid", "layout-grid"),
      toggle("snap", "Snap", "target"),
      align,
      el("div", undefined, "rd-spacer"),
      ...(thermal(this.doc.layout)
        ? []
        : [action(this.record ? "Sample data" : "Use record", () => this.chooseRecord(), "database")]),
      tab("right", "Properties", "sliders-horizontal"),
    );
    const zoom = (by: number) => {
      this.fitting = false;
      this.canvas.resize(this.doc.layout, this.canvas.zoom + by);
      this.updateZoom();
    };
    this.footer.replaceChildren(
      this.info,
      group(
        action("Zoom out", () => zoom(-10), "zoom-out", "", true),
        this.zoom,
        action("Zoom in", () => zoom(10), "zoom-in", "", true),
        action(
          "Fit",
          () => {
            this.fitting = true;
            this.fit();
          },
          "maximize",
        ),
      ),
    );
  }
  private fit(): void {
    if (this.canvas.viewport.clientWidth) {
      this.canvas.fitPage(this.doc.layout);
      this.updateZoom();
    }
  }
  private updateZoom(): void {
    this.zoom.textContent = this.canvas.zoom + "%";
  }
  private refresh(): void {
    this.canvas.render(this.doc.layout, this.record ?? sample(this.doc), this.env.editorLocale.lang);
    this.toolbar();
    this.palette();
    this.inspector();
    this.state();
    this.updateZoom();
  }
  private palette(): void {
    const scroll = this.left.scrollTop;
    const rail = group(
      ...(["Insert", "Data", "Layers"] as const).map((tab) =>
        action(
          tab,
          () => {
            this.tab = tab;
            this.palette();
          },
          undefined,
          tab === this.tab ? "is-on" : "",
        ),
      ),
    );
    rail.classList.add("rd-tabs");
    this.left.replaceChildren(rail);
    const layout = this.doc.layout;
    if (this.tab === "Insert") {
      const grid = el("div", undefined, "rd-palette");
      for (const [kind, title, img] of palette) {
        if (thermal(layout) && (kind === "table" || kind === "page")) continue;
        const a = action(title, () => this.add(kind), img);
        a.disabled = kind === "table" && layout.blocks.some((b) => b.type === "table");
        this.draggable(a, kind);
        grid.append(a);
      }
      this.left.append(section("Blocks", grid, el("p", "Drag onto the page or select a block to insert it.")));
      const data = el("div", undefined, "rd-source");
      data.append(icon(thermal(layout) ? "receipt" : "database"), el("strong", this.doc.target));
      this.left.append(
        section(
          "Data source",
          data,
          action(
            "Browse fields",
            () => {
              this.tab = "Data";
              this.palette();
            },
            "list",
          ),
        ),
      );
    } else if (this.tab === "Data") {
      const list = el("div", undefined, "rd-list");
      const query = el("input");
      query.type = "search";
      query.placeholder = "Find a field";
      query.setAttribute("aria-label", "Find a field");
      const show = () => {
        list.replaceChildren();
        for (const f of this.fields.filter((f) =>
          (f.key + " " + f.label).toLowerCase().includes(query.value.toLowerCase()),
        )) {
          const a = action(
            f.label,
            () => this.add("field:" + f.key),
            f.type === "one2many" ? "layout-grid" : "database",
          );
          a.append(el("small", f.key));
          this.draggable(a, "field:" + f.key);
          list.append(a);
        }
        if (!list.childElementCount) list.append(el("p", "No matching fields."));
      };
      query.oninput = show;
      show();
      this.left.append(
        section(this.doc.target, query, list),
        action("Reload fields", () => void this.fetchFields(), "refresh-cw"),
      );
    } else {
      const list = el("div", undefined, "rd-list");
      for (const b of layout.blocks.slice().reverse()) {
        const a = action(
          label(b),
          () => this.choose(b.id, false),
          b.locked ? "lock" : "layers",
          this.selected.has(b.id) ? "is-on" : "",
        );
        a.append(el("small", b.hidden ? "Hidden" : kindLabel[b.type]));
        list.append(a);
      }
      this.left.append(section("Stacking order", list));
    }
    this.left.scrollTop = scroll;
  }
  private draggable(n: HTMLElement, type: string): void {
    n.draggable = true;
    n.ondragstart = (e) => {
      e.dataTransfer?.setData("application/x-erp-block", type);
    };
  }
  private movable(): Block[] {
    return this.doc.layout.blocks.filter((b) => this.selected.has(b.id) && !b.locked);
  }
  private choose(id: string, more: boolean): void {
    if (!more) this.selected.clear();
    if (id) {
      if (more && this.selected.has(id)) this.selected.delete(id);
      else this.selected.add(id);
    }
    this.canvas.mark();
    this.toolbar();
    this.inspector();
    if (this.tab === "Layers") this.palette();
  }
  private inspector(): void {
    const layout = this.doc.layout;
    const b = layout.blocks.find((n) => this.selected.has(n.id));
    const previous = this.right.dataset["focus"] === b?.id ? this.right.scrollTop : 0;
    this.right.dataset["focus"] = b?.id ?? "";
    if (!b) {
      const roll = thermal(layout);
      const paper = select(layout.paper, roll ? [layout.paper] : ["A4", "A5", "Letter"], (v) =>
        this.paper(v as Paper, layout.landscape),
      );
      paper.disabled = roll;
      const heading = el("h2", "Page setup");
      const settings = section("Paper", field("Format", paper));
      if (!roll)
        settings.append(
          field(
            "Orientation",
            select(layout.landscape ? "Landscape" : "Portrait", ["Portrait", "Landscape"], (s) =>
              this.paper(layout.paper, s === "Landscape"),
            ),
          ),
        );
      else
        settings.append(
          el("p", "The receipt expands with each line. The register keeps the original financial details."),
        );
      this.right.replaceChildren(
        heading,
        settings,
        section(
          "Document",
          el("p", this.doc.target),
          action("Revision history", () => this.history(), "clock"),
          action("Import JSON", () => this.importFile(), "folder-open"),
          action("Export JSON", () => this.exportFile(), "download"),
        ),
        section(
          "Shortcuts",
          el(
            "p",
            "Shift+click to select several blocks. Use arrows to move, Ctrl/⌘ D to duplicate, Delete to remove and Ctrl/⌘ Z to undo.",
          ),
        ),
      );
      return;
    }
    const head = group(
      el("h2", this.selected.size > 1 ? this.selected.size + " selected" : kindLabel[b.type]),
      action("Page setup", () => this.choose("", false), "x", "", true),
    );
    this.right.replaceChildren(head);
    if (this.selected.size === 1) {
      if (b.type !== "receipt") {
        this.right.append(
          group(
            action(
              b.locked ? "Unlock" : "Lock",
              () => this.replace([{ ...b, locked: !b.locked }]),
              "lock",
              b.locked ? "is-on" : "",
            ),
            action(b.hidden ? "Show" : "Hide", () => this.replace([{ ...b, hidden: !b.hidden }]), "layers"),
          ),
        );
      }
      if (!b.locked || b.type === "receipt")
        this.right.append(
          ...properties(b, layout, this.fields, this.children, (patch) => {
            const next = fit({ ...b, ...patch }, layout);
            this.replace([next]);
            if (b.type === "table" && patch.field) void this.details().catch((e) => this.message(e));
          }),
        );
    } else this.right.append(el("p", "Use Align to line up edges or distribute blocks evenly."));
    if (this.movable().length) {
      this.right.append(
        section(
          "Arrange",
          group(
            action("To front", () => this.reorder(true)),
            action("To back", () => this.reorder(false)),
          ),
          group(
            action("Duplicate", () => this.duplicate(), "files"),
            action("Delete", () => this.remove(), "trash", "rd-danger"),
          ),
        ),
      );
    }
    this.right.scrollTop = previous;
  }
  private saveStep(): void {
    this.past.push(JSON.stringify(this.doc.layout));
    if (this.past.length > maxSteps) this.past.shift();
    this.future = [];
  }
  private replace(blocks: Block[]): void {
    if (!blocks.length) return;
    this.saveStep();
    const changes = new Map(blocks.map((b) => [b.id, b]));
    this.doc.layout.blocks = this.doc.layout.blocks.map((b) => changes.get(b.id) ?? b);
    this.refresh();
  }
  private travel(redo: boolean): void {
    const source = redo ? this.future : this.past;
    const snap = source.pop();
    if (!snap) return;
    (redo ? this.past : this.future).push(JSON.stringify(this.doc.layout));
    this.doc.layout = JSON.parse(snap);
    this.selected.clear();
    this.refresh();
    if (this.fitting) this.fit();
    void this.details().catch((e) => this.message(e));
  }
  private paper(paper: Paper, landscape: boolean): void {
    const l = this.doc.layout;
    const from = page(l);
    this.saveStep();
    l.paper = paper;
    l.landscape = landscape;
    const to = page(l);
    l.blocks = l.blocks.map((b) =>
      fit(
        {
          ...b,
          x: (b.x * to.w) / from.w,
          y: (b.y * to.h) / from.h,
          w: (b.w * to.w) / from.w,
          h: (b.h * to.h) / from.h,
        },
        l,
      ),
    );
    this.refresh();
    this.fit();
  }
  private add(type: string, x?: number, y?: number): void {
    const l = this.doc.layout,
      { w, h } = page(l);
    const binding = this.fields.find((f) => "field:" + f.key === type);
    const kind = binding ? (binding.type === "one2many" ? "table" : "field") : (type as Kind);
    if (!palette.some(([k]) => kind === k) || l.blocks.length >= 150) return;
    if (kind === "table" && (thermal(l) || l.blocks.some((b) => b.type === "table"))) {
      this.message("Only one repeating table fits a document.");
      return;
    }
    const start = thermal(l) ? 3 : 12;
    const b = block(kind, x ?? start, y ?? (thermal(l) ? 1 : Math.round(h * 0.25)), Math.min(65, w - start * 2), 9);
    if (kind === "text") b.text = "New text";
    if (kind === "field") b.field = binding?.key ?? (thermal(l) ? "storeName" : "display_name");
    if (kind === "line") {
      b.w = w - 2 * start;
      b.h = 0.5;
      b.color = "#527578";
    }
    if (kind === "box") {
      b.fill = "#d5eae5";
      b.h = 22;
    }
    if (kind === "qr" || kind === "barcode") {
      b.field = thermal(l) ? "receiptNumber" : "name";
      b.w = kind === "qr" ? 26 : Math.min(60, w - 6);
      b.h = kind === "qr" ? 26 : 16;
    }
    if (kind === "table") {
      b.field = binding?.key ?? this.fields.find((f) => f.type === "one2many")?.key ?? "";
      if (!b.field) {
        this.message("No readable detail relation is available.");
        return;
      }
      b.h = 60;
      b.w = w - 2 * start;
      b.color = "#ffffff";
      b.fill = "#12665f";
      b.columns = [{ field: "name", title: "Description", weight: 60, format: "plain" }];
    }
    if (kind === "image") {
      const load = el("input");
      load.type = "file";
      load.accept = "image/png,image/jpeg";
      load.onchange = () =>
        this.env.run(async () => {
          const file = load.files?.[0];
          if (!file || this.doc.layout !== l) return;
          if (file.size > 4_000_000 || !["image/png", "image/jpeg"].includes(file.type))
            throw new Error("Choose a PNG or JPEG up to 4 MB.");
          const img = await createImageBitmap(file);
          const c = el("canvas"),
            ratio = Math.min(1, 800 / Math.max(img.width, img.height));
          c.width = Math.max(1, Math.round(img.width * ratio));
          c.height = Math.max(1, Math.round(img.height * ratio));
          c.getContext("2d")!.drawImage(img, 0, 0, c.width, c.height);
          img.close();
          b.text = c.toDataURL(file.type, 0.85);
          if (b.text.length > 380000) throw new Error("Choose a smaller logo.");
          b.w = 32;
          b.h = Math.min(40, (32 * c.height) / c.width);
          if (!this.disposed && this.doc.layout === l) this.insert([b]);
        });
      load.click();
      return;
    }
    this.insert([b]);
    if (kind === "table") void this.details().catch((e) => this.message(e));
  }
  private insert(blocks: Block[]): void {
    if (!blocks.length || this.doc.layout.blocks.length + blocks.length > 150) return;
    this.saveStep();
    this.selected.clear();
    for (const b of blocks) {
      this.doc.layout.blocks.push(fit(b, this.doc.layout));
      this.selected.add(b.id);
    }
    this.root.dataset["panel"] = "";
    this.refresh();
    this.canvas.viewport.focus({ preventScroll: true });
  }
  private duplicate(copy = this.movable()): void {
    if (copy.some((b) => b.type === "table" || b.type === "receipt")) {
      this.message("A repeating section can appear only once.");
      return;
    }
    this.insert(copy.map((b) => ({ ...structuredClone(b), id: crypto.randomUUID(), x: b.x + 4, y: b.y + 4 })));
  }
  private remove(): void {
    const remove = this.movable();
    if (!remove.length) return;
    this.saveStep();
    this.doc.layout.blocks = this.doc.layout.blocks.filter((b) => !remove.includes(b));
    this.selected.clear();
    this.refresh();
  }
  private reorder(front: boolean): void {
    this.saveStep();
    const move = this.movable(),
      keep = this.doc.layout.blocks.filter((b) => !move.includes(b));
    this.doc.layout.blocks = front ? [...keep, ...move] : [...move, ...keep];
    this.refresh();
  }
  private align(mode: string): void {
    const list = this.movable();
    if (!mode || !list.length) return;
    const l = this.doc.layout,
      horizontal = ["left", "center", "right", "horizontal"].includes(mode);
    const xy = horizontal ? "x" : "y",
      wh = horizontal ? "w" : "h";
    const low = list.length === 1 ? 0 : Math.min(...list.map((b) => b[xy]));
    const high = list.length === 1 ? page(l)[wh] : Math.max(...list.map((b) => b[xy] + b[wh]));
    if (mode === "horizontal" || mode === "vertical") {
      if (list.length < 3) {
        this.message("Select at least three blocks.");
        this.toolbar();
        return;
      }
      const gap = (high - low - list.reduce((n, b) => n + b[wh], 0)) / (list.length - 1);
      let at = low;
      this.replace(
        list
          .sort((a, b) => a[xy] - b[xy])
          .map((b) => {
            const out = fit({ ...b, [xy]: at }, l);
            at += b[wh] + gap;
            return out;
          }),
      );
      return;
    }
    this.replace(
      list.map((b) =>
        fit(
          {
            ...b,
            [xy]: ["left", "top"].includes(mode)
              ? low
              : ["right", "bottom"].includes(mode)
                ? high - b[wh]
                : (low + high - b[wh]) / 2,
          },
          l,
        ),
      ),
    );
  }
  private keys(e: KeyboardEvent): void {
    if (!(e.target instanceof HTMLElement) || e.target.matches("input,textarea,select") || this.working) return;
    const k = e.key.toLowerCase(),
      mod = e.metaKey || e.ctrlKey;
    if (mod && k === "z") this.travel(e.shiftKey);
    else if (mod && k === "y") this.travel(true);
    else if (mod && k === "s") this.env.run(() => this.persist("draft"));
    else if (mod && k === "d") this.duplicate();
    else if (mod && k === "c") this.buffer = structuredClone(this.movable());
    else if (mod && k === "v") this.duplicate(this.buffer);
    else if (mod && k === "a") {
      this.doc.layout.blocks.filter((b) => !b.locked && !b.hidden).forEach((b) => this.selected.add(b.id));
      this.canvas.mark();
      this.inspector();
      this.toolbar();
    } else if (k === "delete" || k === "backspace") this.remove();
    else if (k === "escape") {
      this.root.dataset["panel"] = "";
      this.choose("", false);
    } else if (["arrowup", "arrowdown", "arrowleft", "arrowright"].includes(k)) {
      const step = e.shiftKey ? 5 : 1;
      this.replace(
        shift(
          this.movable(),
          this.doc.layout,
          k === "arrowleft" ? -step : k === "arrowright" ? step : 0,
          k === "arrowup" ? -step : k === "arrowdown" ? step : 0,
        ),
      );
    } else return;
    e.preventDefault();
  }

  private history(): void {
    this.env.run(async () => {
      this.versions = await this.store.list();
      const d = dialog("Revision history", "Open an earlier revision and save it as the next one.");
      const items = el("div", undefined, "rd-library");
      const versions = this.versions.filter((v) => key(v) === key(this.doc));
      const q = el("input");
      q.type = "search";
      q.placeholder = "Filter by name or model";
      q.setAttribute("aria-label", "Find layout");
      const show = () => {
        items.replaceChildren();
        for (const r of versions.filter((v) =>
          (v.name + " " + v.target).toLowerCase().includes(q.value.toLowerCase()),
        )) {
          const title = action(
            r.name,
            () => {
              d.close();
              this.switchDoc(() =>
                this.env.run(async () => {
                  const doc = await this.store.open(r);
                  const head = latest(this.versions).find((v) => key(v) === key(r))!;
                  doc.revision = head.revision;
                  this.load(doc, head.id, head.id !== r.id);
                }),
              );
            },
            r.target === "pos.receipt" ? "receipt" : "file-text",
          );
          title.append(el("small", `${r.target}  ·  v${r.revision}  ·  ${statusLabel[r.state]}  ·  ${r.create_date}`));
          items.append(title);
        }
        if (!items.childElementCount) items.append(el("p", "No saved revisions here yet."));
      };
      q.oninput = show;
      show();
      d.append(q, items);
      const actions = group(
        action(
          "New layout",
          () => {
            d.close();
            this.newDialog();
          },
          "plus",
        ),
        action(
          "Import JSON",
          () => {
            d.close();
            this.importFile();
          },
          "folder-open",
        ),
      );
      if (latest(this.versions, true).some((v) => key(v) === key(this.doc))) {
        actions.append(
          action(
            "Withdraw",
            () => {
              d.close();
              this.switchDoc(() =>
                this.confirm(
                  "Withdraw layout?",
                  "New print sessions will use the standard layout. Revision history is retained.",
                  "Withdraw",
                  () => this.env.run(() => this.persist("retired")),
                ),
              );
            },
            "archive",
            "rd-danger",
          ),
        );
      }
      if (!thermal(this.doc.layout))
        actions.append(
          action(
            "Save a copy",
            () => {
              const doc = structuredClone(this.doc);
              doc.revision = 0;
              doc.series = crypto.randomUUID();
              doc.name += " copy";
              d.close();
              this.load(doc, 0, true);
            },
            "files",
          ),
        );
      d.append(actions);
    });
  }
  private newDialog(): void {
    const d = dialog("New layout", "Choose a document or thermal roll. Start from a template or a blank report.");
    const cards = el("div", undefined, "rd-templates");
    for (const [target, [title]] of Object.entries(targets)) {
      const roll = target === "pos.receipt";
      for (const p of (roll ? ["58", "80"] : ["A4"]) as Paper[]) {
        const c = action(
          title,
          () => {
            d.close();
            this.switchDoc(() => this.newDoc(starter(target, p)));
          },
          roll ? "receipt" : "file-text",
        );
        c.append(el("small", roll ? p + " mm" : target));
        cards.append(c);
      }
    }
    const model = el("input");
    model.value = "res.partner";
    model.placeholder = "Model name";
    const create = action(
      "Blank report",
      () => {
        const target = model.value.trim();
        if (!modelKey.test(target) || target === "ir.actions.report" || target === "pos.receipt") {
          model.setCustomValidity("Enter an ERP model name.");
          model.reportValidity();
          return;
        }
        this.env.run(async () => {
          await this.store.fields(target);
          const doc = starter(target);
          doc.layout.blocks = [block("text", 15, 16, 180, 14, { text: "Report title", size: 24, bold: true })];
          d.close();
          this.switchDoc(() => this.newDoc(doc));
        });
      },
      "plus",
    );
    model.oninput = () => model.setCustomValidity("");
    d.append(cards, section("Custom model", group(field("Technical name", model), create)));
  }
  private newDoc(doc: Doc): void {
    const head = latest(this.versions).find((r) => key(r) === key(doc));
    if (head) doc.revision = head.revision;
    this.load(doc, head?.id, true);
  }
  private async proof(): Promise<void> {
    const doc = this.doc;
    try {
      validate(doc.layout);
      if (this.record) {
        const original = this.record;
        const [record] = await this.store.records(doc, [Number(original["id"])]);
        if (this.disposed || this.doc !== doc || this.record !== original) return;
        this.record = record;
        this.refresh();
      }
      preview(doc.name + (this.record ? "" : " · Sample data"), doc.layout, [this.record ?? sample(doc)], this.env.editorLocale.lang);
    } catch (e) {
      this.message(e);
    }
  }
  private chooseRecord(): void {
    if (this.record) {
      this.record = undefined;
      this.refresh();
      return;
    }
    const d = dialog(
      "Preview with ERP data",
      "Records are read using your access rights. Their values stay out of the layout.",
    );
    const q = el("input");
    q.type = "search";
    q.placeholder = "Search records";
    q.setAttribute("aria-label", "Search records");
    const items = el("div", undefined, "rd-library");
    const search = () =>
      this.env.run(async () => {
        const rows = await this.store.candidates(this.doc.target, q.value);
        items.replaceChildren();
        for (const row of rows)
          items.append(
            action(
              String(row["display_name"] || row["id"]),
              () =>
                this.env.run(async () => {
                  const [record] = await this.store.records(this.doc, [Number(row["id"])]);
                  if (!d.open || this.disposed) return;
                  this.record = record;
                  d.close();
                  this.refresh();
                }),
              "file-text",
            ),
          );
        if (!rows.length) items.append(el("p", "No matching records."));
      });
    q.onkeydown = (e) => {
      if (e.key === "Enter") search();
    };
    d.append(group(q, action("Search", search, "search")), items);
    search();
  }
  private exportFile(): void {
    try {
      validate(this.doc.layout);
    } catch (e) {
      this.message(e);
      return;
    }
    const { name, target, layout } = this.doc;
    const url = URL.createObjectURL(
      new Blob([JSON.stringify({ name, target, layout }, null, 2)], { type: "application/json" }),
    );
    const link = el("a");
    link.href = url;
    link.download = target + "-layout.json";
    link.click();
    setTimeout(() => URL.revokeObjectURL(url), 1000);
  }
  private importFile(): void {
    const picker = el("input");
    picker.type = "file";
    picker.accept = ".json,application/json";
    picker.onchange = () =>
      this.env.run(async () => {
        const file = picker.files?.[0];
        if (!file) return;
        if (file.size > 700000) throw new Error("Select a layout under 700 KB.");
        const raw = JSON.parse(await file.text()) as Doc;
        if (
          !raw ||
          typeof raw.name !== "string" ||
          !raw.name.trim() ||
          raw.name.length > 120 ||
          typeof raw.target !== "string" ||
          !modelKey.test(raw.target)
        )
          throw new Error("Invalid layout file.");
        const layout = parseLayout(JSON.stringify(raw.layout));
        if ((raw.target === "pos.receipt") !== thermal(layout))
          throw new Error("The data source and paper do not match.");
        const doc = starter(raw.target, layout.paper);
        doc.name = raw.name;
        doc.layout = layout;
        this.switchDoc(() => this.newDoc(doc));
      });
    picker.click();
  }
}
