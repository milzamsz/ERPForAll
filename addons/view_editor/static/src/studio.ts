/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { el, icon, type ClientActionEnvironment, type ClientActionHandle } from "@erpforall/client";
import { action, caption, properties, row, symbols } from "./controls.js";
import { canvas, outline, type Tools } from "./canvas.js";
import { Layout, status, title, viewName, type Entry, type Kind, type Revision, type State } from "./layout.js";
import { Store } from "./store.js";

export class Studio implements ClientActionHandle {
  private root = el("div", undefined, "ve-studio client-fill-height");
  private store: Store;
  private list: Entry[] = [];
  private layout?: Layout;
  private entry?: Entry;
  private selected = 0;
  private pages = new Map<number, number>();
  private preview = false;
  private mobile = false;
  private kind: Kind | "all" = "all";
  private query = "";
  private filter = "";
  private busy = false;
  private disposed = false;
  private message = el("div", undefined, "ve-message");
  private content = el("div", undefined, "ve-content");
  private company: string;
  constructor(private env: ClientActionEnvironment) {
    this.store = new Store(env.rpc, env.currentCompanyId ?? 0);
    this.company = env.companies.find((c) => c.id === env.currentCompanyId)?.name ?? "Current company";
  }
  readonly edits = {
    busy: () => this.busy,
    dirty: () => !!this.layout?.dirty,
    save: () => this.save("draft"),
    discard: () => {
      this.layout?.discard();
      this.draw();
    },
  };
  captureState() {
    return { id: this.entry?.id, query: this.query, kind: this.kind };
  }
  dispose() {
    this.disposed = true;
    this.root.remove();
  }
  async mount() {
    this.list = await this.store.list();
    if (this.disposed) return this;
    const state = this.env.restored as { id?: number; query?: string; kind?: Kind } | undefined;
    this.kind = state?.kind ?? "all";
    this.query = state?.query ?? "";
    this.root.tabIndex = -1;
    this.root.onkeydown = (e) => this.keys(e);
    this.message.setAttribute("role", "status");
    this.root.append(this.content, this.message);
    this.env.host.replaceChildren(this.root);
    const target = this.env.sourceView;
    if (target) {
      const entry = this.list.find(
        (r) =>
          r.id === target.id && r.model === target.model && (r.kind === "wizard" ? "form" : r.kind) === target.type,
      );
      if (!entry) throw new Error("This view is unavailable for editing in the current company.");
      await this.open(entry);
    } else {
      const restored = this.list.find((r) => r.id === state?.id);
      if (restored) await this.open(restored);
      else this.catalogue();
    }
    return this;
  }
  private async work(fn: () => Promise<void>) {
    if (this.busy || this.disposed) return;
    this.busy = true;
    this.content.inert = true;
    this.root.setAttribute("aria-busy", "true");
    try {
      await fn();
    } finally {
      this.busy = false;
      this.content.inert = false;
      this.root.removeAttribute("aria-busy");
    }
  }
  private catalogue() {
    this.layout = undefined;
    this.entry = undefined;
    this.message.textContent = "";
    const head = row(icon("panels-top-left"), caption("View Editor", this.company));
    head.classList.add("ve-brand");
    const area = el("section", undefined, "ve-library");
    const search = el("input");
    search.type = "search";
    search.placeholder = "Search by view name or model";
    search.value = this.query;
    search.setAttribute("aria-label", "Search views");
    const tabs = row(),
      counter = el("span", undefined, "ve-count"),
      results = el("div", undefined, "ve-results");
    const refresh = () => {
      const query = this.query.trim().toLowerCase();
      const matches = this.list.filter(
        (v) =>
          (this.kind === "all" || v.kind === this.kind) &&
          [v.name, v.model, viewName(v)].join(" ").toLowerCase().includes(query),
      );
      counter.textContent = String(matches.length) + " views";
      results.replaceChildren();
      const batch = (from: number) => {
        for (const v of matches.slice(from, from + 60)) {
          const b = action(
            "Open " + v.name,
            undefined,
            () => this.env.run(() => this.work(() => this.open(v))),
            "ve-result",
            true,
          );
          b.append(
            icon(symbols[v.kind]),
            caption(viewName(v), v.name === viewName(v) ? "View #" + v.id : v.name),
            el("span", v.model, "ve-model"),
            el("span", title(v.kind)),
            el("span", status(v.state), "ve-badge " + (v.state ?? "")),
            icon("chevron-right"),
          );
          results.append(b);
        }
        if (from + 60 < matches.length) {
          const more = action(
            "Show more",
            "chevron-down",
            () => {
              more.remove();
              batch(from + 60);
            },
            "ve-link",
          );
          results.append(more);
        }
      };
      batch(0);
      if (!matches.length) results.append(el("p", "No matching views. Try a different name or view type.", "ve-hint"));
    };
    const drawTabs = () =>
      tabs.replaceChildren(
        ...(["all", "form", "list", "wizard"] as const).map((k) => {
          const b = action(
            k === "all" ? "All views" : title(k) + "s",
            k === "all" ? undefined : symbols[k],
            () => {
              this.kind = k;
              drawTabs();
              refresh();
            },
            this.kind === k ? "ve-active" : "",
          );
          b.setAttribute("aria-pressed", String(this.kind === k));
          return b;
        }),
      );
    search.oninput = () => {
      this.query = search.value;
      refresh();
    };
    drawTabs();
    refresh();
    const tools = row(tabs, search);
    tools.classList.add("ve-library-tools");
    area.append(row(el("h1", "Installed views"), counter), tools, results);
    this.content.replaceChildren(head, area);
  }
  private async open(entry: Entry) {
    const source = await this.store.source(entry);
    const saved = await this.store.load(source, source.history[0]);
    if (this.disposed) return;
    this.layout = new Layout(source, saved ?? {});
    this.entry = entry;
    this.pages.clear();
    this.filter = "";
    this.mobile = this.preview = false;
    this.root.dataset["panel"] = "";
    const first = source.nodes.findIndex((n) => n.kind === "field" && n.movable && n.widget !== "statusbar");
    this.selected = first < 0 ? source.root : first;
    this.message.textContent =
      saved === null ? "This revision belongs to an earlier view. The installed layout is shown." : "";
    this.draw();
  }
  private async save(state: State) {
    const { entry, layout } = this;
    if (!entry || !layout) return;
    await this.work(async () => {
      const revision = await this.store.save(entry, layout, state);
      if (this.disposed) return;
      if (state === "retired") layout.replace({});
      layout.savedAs(revision);
      entry.state = state;
      this.message.textContent = "";
      this.draw();
      this.env.notice(
        state === "draft"
          ? "Draft saved."
          : state === "published"
            ? "Published. Reopen the view to see the new layout."
            : "Installed layout restored.",
      );
    });
  }
  private dialog(name: string, detail: string) {
    const d = el("dialog", undefined, "ve-dialog");
    d.setAttribute("aria-label", name);
    d.append(
      row(
        el("h2", name),
        action("Close", "x", () => d.close(), "", true),
      ),
      el("p", detail),
    );
    d.onclose = () => d.remove();
    this.root.append(d);
    d.showModal();
    return d;
  }
  private confirm(name: string, detail: string, run: () => void) {
    const d = this.dialog(name, detail);
    d.append(
      row(
        action("Cancel", undefined, () => d.close()),
        action(
          name,
          undefined,
          () => {
            d.close();
            run();
          },
          "ve-primary",
        ),
      ),
    );
  }
  private history() {
    const layout = this.layout!;
    const d = this.dialog(
      "Revision history",
      "Load a revision into the editor. Publish to make it active for " + this.company + ".",
    );
    const choose = (v?: Revision) =>
      this.env.run(async () => {
        d.close();
        await this.work(async () => {
          const saved = await this.store.load(layout.source, v);
          if (!saved) throw new Error("This revision belongs to a different installed layout.");
          layout.replace(saved);
          this.draw();
        });
      });
    const active = layout.source.history.find((v) => v.state !== "draft");
    for (const v of layout.source.history) {
      d.append(
        action(
          "Revision " + v.revision + " · " + status(v.state) + (active === v ? " · Current" : ""),
          "clock",
          () => choose(v),
          "ve-version",
        ),
      );
    }
    d.append(action("Installed layout", "archive-restore", () => choose(), "ve-version"));
    if (layout.revision)
      d.append(
        action(
          "Restore original",
          "rotate-ccw",
          () => {
            d.close();
            this.confirm(
              "Restore original",
              "Use the installed layout in " +
                this.company +
                ". Unsaved edits will be replaced. Saved revisions remain in history.",
              () => this.env.run(() => this.save("retired")),
            );
          },
          "ve-link",
        ),
      );
  }
  private keys(e: KeyboardEvent) {
    if (!this.layout || this.busy || this.root.querySelector("dialog[open]")) return;
    const key = e.key.toLowerCase(),
      cmd = e.ctrlKey || e.metaKey;
    if (cmd && key === "s") {
      e.preventDefault();
      (e.target as HTMLElement).blur();
      this.env.run(() => this.save("draft"));
      return;
    }
    if ((e.target as HTMLElement).matches("input,select,textarea")) return;
    if (key === "escape") {
      this.preview = false;
      this.root.dataset["panel"] = "";
      this.draw();
      return;
    }
    if (this.preview) return;
    if (cmd && (key === "z" || key === "y")) {
      e.preventDefault();
      if (key === "y" || e.shiftKey) this.layout.redo();
      else this.layout.undo();
      this.draw();
    } else if (e.altKey && ["arrowup", "arrowdown"].includes(key)) {
      e.preventDefault();
      this.shift(key === "arrowup" ? -1 : 1);
    }
  }
  private shift(by: number) {
    const to = this.layout!.neighbor(this.selected, by);
    if (to !== undefined) this.move(this.selected, to);
  }
  private move(from: number, to: number) {
    if (this.layout!.move(from, to)) {
      this.selected = from;
      this.draw(true);
      this.content.querySelector<HTMLElement>(`.ve-tree [data-ve-id="${from}"]`)?.focus({ preventScroll: true });
    }
  }
  private choose(id: number) {
    this.selected = id;
    for (let child = id; ;) {
      const parent = this.layout!.parents.get(child);
      if (parent === undefined) break;
      if (this.layout!.node(child).kind === "page") this.pages.set(parent, child);
      child = parent;
    }
    if (this.root.dataset["panel"] === "structure") this.root.dataset["panel"] = "";
    this.draw(true);
  }
  private draw(reveal = false) {
    const { entry, layout } = this;
    if (!entry || !layout || this.disposed) return;
    const old = this.content.querySelector(".ve-desk"),
      tree = this.content.querySelector(".ve-tree"),
      side = this.content.querySelector(".ve-right");
    const tableOffset = old?.querySelector(".ve-table")?.scrollLeft ?? 0;
    const scroll = [old?.scrollTop ?? 0, old?.scrollLeft ?? 0, tree?.scrollTop ?? 0, side?.scrollTop ?? 0] as const;
    const exit = () =>
      layout.dirty
        ? this.confirm("Discard edits", "Return to the view library and discard unsaved changes?", () =>
            this.catalogue(),
          )
        : this.catalogue();
    const back = action("Installed views", "arrow-left", exit, "", true);
    const doc = row(
      back,
      caption(viewName(entry), (entry.name.includes(".") ? entry.name : entry.model) + " · " + title(entry.kind)),
      el(
        "span",
        layout.dirty ? "Edited" : status(entry.state),
        "ve-badge " + (layout.dirty ? "draft" : (entry.state ?? "")),
      ),
    );
    const history = action("Revision history", "clock", () => this.history(), "", true);
    const save = action("Save draft", "save", () => this.env.run(() => this.save("draft")), "ve-save");
    save.disabled = !layout.dirty;
    const publish = action(
      "Publish",
      "send",
      () =>
        this.confirm(
          "Publish",
          "Apply this layout to " + viewName(entry) + " in " + this.company + " when users reopen the view?",
          () => this.env.run(() => this.save("published")),
        ),
      "ve-primary",
    );
    publish.disabled = !Object.keys(layout.changes).length || (!layout.dirty && entry.state === "published");
    const top = row(doc, row(history, save, publish));
    top.classList.add("ve-top");
    const panel = (name: string) => {
      this.root.dataset["panel"] = this.root.dataset["panel"] === name ? "" : name;
    };
    const undo = action(
        "Undo",
        "undo-2",
        () => {
          layout.undo();
          this.draw();
        },
        "",
        true,
      ),
      redo = action(
        "Redo",
        "redo-2",
        () => {
          layout.redo();
          this.draw();
        },
        "",
        true,
      );
    undo.disabled = !layout.canUndo;
    redo.disabled = !layout.canRedo;
    const modes = row(
      action(
        "Desktop",
        "monitor",
        () => {
          this.mobile = false;
          this.draw();
        },
        this.mobile ? "" : "ve-active",
        true,
      ),
      action(
        "Mobile",
        "smartphone",
        () => {
          this.mobile = true;
          this.draw();
        },
        this.mobile ? "ve-active" : "",
        true,
      ),
    );
    modes.classList.add("ve-modes");
    modes.firstElementChild!.setAttribute("aria-pressed", String(!this.mobile));
    modes.lastElementChild!.setAttribute("aria-pressed", String(this.mobile));
    undo.title = "Undo (Ctrl/Cmd + Z)";
    redo.title = "Redo (Ctrl/Cmd + Shift + Z)";
    save.title = "Save draft (Ctrl/Cmd + S)";
    const preview = action(
      this.preview ? "Edit layout" : "Preview",
      this.preview ? "pen-tool" : "presentation",
      () => {
        this.preview = !this.preview;
        panel("");
        this.draw();
      },
      "ve-preview",
    );
    const bar = row(
      row(
        action("Structure", "layers", () => panel("structure"), "ve-mobile-btn", true),
        undo,
        redo,
      ),
      modes,
      row(
        preview,
        action("Properties", "sliders-horizontal", () => panel("properties"), "ve-mobile-btn", true),
      ),
    );
    bar.classList.add("ve-bar");
    const tools: Tools = {
      entry,
      layout,
      selected: this.selected,
      pages: this.pages,
      mobile: this.mobile,
      preview: this.preview,
      choose: (id) => this.choose(id),
      move: (a, b) => this.move(a, b),
      resize: (id, width) => {
        layout.update(id, { width });
        this.choose(id);
      },
    };
    const workspace = el("div", undefined, "ve-workspace" + (this.preview ? " ve-previewing" : ""));
    const left = el("aside", undefined, "ve-left"),
      right = el("aside", undefined, "ve-right");
    const search = el("input");
    search.type = "search";
    search.placeholder = "Find a field…";
    search.value = this.filter;
    search.setAttribute("aria-label", "Filter components");
    const heading = (text: string) =>
      row(
        el("h3", text),
        action("Close panel", "x", () => panel(""), "ve-mobile-btn", true),
      );
    left.append(heading("Structure"), search, outline(tools, this.filter));
    search.oninput = () => {
      this.filter = search.value;
      left.lastElementChild!.replaceWith(outline(tools, this.filter));
    };
    let typing: HTMLInputElement | undefined;
    right.append(
      heading("Properties"),
      properties(
        layout,
        this.selected,
        (p) => {
          const input = document.activeElement;
          if (!(input instanceof HTMLInputElement) || !right.contains(input)) {
            layout.update(this.selected, p);
            this.draw();
            return;
          }
          // Keep focus and the native selection while typing. One focus session
          // produces a single undo step regardless of the number of keystrokes.
          const before = layout.changes;
          layout.update(this.selected, p, typing === input);
          if (before === layout.changes) return;
          if (typing !== input) {
            typing = input;
            input.addEventListener(
              "blur",
              () => {
                typing = undefined;
              },
              { once: true },
            );
          }
          save.disabled = !layout.dirty;
          undo.disabled = !layout.canUndo;
          redo.disabled = !layout.canRedo;
          publish.disabled = !Object.keys(layout.changes).length || (!layout.dirty && entry.state === "published");
          doc.lastElementChild!.textContent = layout.dirty ? "Edited" : status(entry.state);
          doc.lastElementChild!.className = "ve-badge " + (layout.dirty ? "draft" : (entry.state ?? ""));
          const node = layout.node(this.selected);
          right.querySelector(".ve-caption strong")!.textContent = node.label || node.name || title(node.kind);
          right.querySelector<HTMLButtonElement>(".ve-link")!.hidden = !layout.changes[this.selected];
          const tree = left.lastElementChild!,
            offset = tree.scrollTop;
          tree.replaceWith(outline(tools, this.filter));
          left.lastElementChild!.scrollTop = offset;
          const x = desk.querySelector(".ve-table")?.scrollLeft ?? 0;
          desk.replaceChildren(canvas(tools));
          const table = desk.querySelector(".ve-table");
          if (table) table.scrollLeft = x;
        },
        (step) => this.shift(step),
        (to) => this.move(this.selected, to),
      ),
    );
    const desk = el("div", undefined, "ve-desk");
    desk.append(canvas(tools));
    if (!this.preview) workspace.append(left, desk, right);
    else workspace.append(desk);
    const foot = row(
      row(icon("building"), el("span", this.company)),
      el("span", this.preview ? "Preview · Sample data" : "Drag the grips or use Alt + ↑ / ↓"),
      el("span", "Revision " + layout.revision),
    );
    foot.classList.add("ve-foot");
    this.content.replaceChildren(top, bar, workspace, foot);
    const columns = desk.querySelector(".ve-table");
    if (columns) columns.scrollLeft = tableOffset;
    desk.scrollTop = scroll[0];
    desk.scrollLeft = scroll[1];
    left.lastElementChild!.scrollTop = scroll[2];
    right.scrollTop = reveal ? 0 : scroll[3];
    if (reveal) {
      for (const n of workspace.querySelectorAll(".ve-chosen"))
        n.scrollIntoView?.({ block: "nearest", inline: "nearest" });
    }
    if (!this.busy) this.root.focus({ preventScroll: true });
  }
}
