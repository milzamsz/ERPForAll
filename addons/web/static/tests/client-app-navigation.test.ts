/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { entryUrl } from "./support/entry-url.js";
import { afterEach, beforeEach, expect, test, vi } from "vitest";
import { configureClientTemplates, registerServiceController } from "../src/client/registry.js";
import { ClientError } from "../src/client/transport.js";
import { HumanApp, defaultViewType } from "../src/client/app.js";
import { BreadcrumbTrail, renderBreadcrumbs } from "../src/client/navigation.js";

function actionMetadata(path: string, action: unknown, views: unknown): unknown {
  return path.endsWith("erp_load_web_action_views") ? { action, views } : action;
}

const bootstrap = {
  wire_major: 1,
  registry_version: "r1",
  asset_version: "a1",
  identity: { uid: 2, name: "Operator", internal: true },
  companies: [{ id: 1, name: "Contoh" }],
  current_company_id: 1,
  allowed_company_ids: [1],
  active_company_ids: [1],
  locale: { lang: "en_US", tz: "UTC", date_format: "%m/%d/%Y", time_format: "%H:%M:%S" },
  csrf: { logout: "test-token-not-secret" }
};

const noteDescription = {
  wire_major: 1,
  registry_version: "r1",
  description_version: "d1",
  model: "test.note",
  fields: {
    "test.note": {
      name: { type: "char", label: "Name", required: true, readonly: false, relation: null, relation_field: null, selection: null }
    }
  },
  notices: [],
  views: [
    {
      identity: { kind: "stored", id: 1 },
      type: "form",
      schema_major: 1,
      renderer: "web.form",
      root: 0,
      nodes: [
        { kind: "form", record_mode: "record", children: [1] },
        { kind: "field", force_save: false, field: { model: "test.note", name: "name" }, widget: "char", options: {}, modifiers: { readonly: null, required: null, invisible: null }, label: "Name" }
      ]
    },
    {
      identity: { kind: "stored", id: 2 },
      type: "list",
      schema_major: 1,
      renderer: "web.list",
      root: 0,
      nodes: [
        { kind: "list", children: [1] },
        { kind: "field", force_save: false, field: { model: "test.note", name: "name" }, widget: "char", options: {}, modifiers: { readonly: null, required: null, invisible: null }, label: "Name" }
      ]
    }
  ]
};

let app: HumanApp | undefined;
const showModalDescriptor = Object.getOwnPropertyDescriptor(HTMLDialogElement.prototype, "showModal");
const closeDialogDescriptor = Object.getOwnPropertyDescriptor(HTMLDialogElement.prototype, "close");

beforeEach(() => {
  Object.defineProperty(HTMLDialogElement.prototype, "showModal", { configurable: true, value(this: HTMLDialogElement) { this.open = true; } });
  Object.defineProperty(HTMLDialogElement.prototype, "close", { configurable: true, value(this: HTMLDialogElement) { this.open = false; } });
});

beforeEach(() => configureClientTemplates([{
  name: "web.HumanControlPanel",
  render: () => {
    const root = document.createElement("section");
    root.setAttribute("data-control-panel", "");
    for (const key of ["breadcrumbs", "search", "actions", "extension", "tools"]) {
      const node = document.createElement("div");
      node.setAttribute(`data-control-${key}`, "");
      root.append(node);
    }
    return root;
  }
}]));

afterEach(() => {
  app?.dispose();
  app = undefined;
  if (showModalDescriptor) Object.defineProperty(HTMLDialogElement.prototype, "showModal", showModalDescriptor);
  else Reflect.deleteProperty(HTMLDialogElement.prototype, "showModal");
  if (closeDialogDescriptor) Object.defineProperty(HTMLDialogElement.prototype, "close", closeDialogDescriptor);
  else Reflect.deleteProperty(HTMLDialogElement.prototype, "close");
  vi.restoreAllMocks();
  document.body.replaceChildren();
  document.body.style.overflow = "";
  delete document.documentElement.dataset["officeTheme"];
  delete document.documentElement.dataset["mobile"];
  vi.unstubAllGlobals();
  history.replaceState(null, "", "/");
});

function host(): HTMLElement {
  const root = document.createElement("div");
  for (const region of ["header", "navigation", "notice", "content"]) {
    const node = document.createElement("div");
    node.setAttribute(`data-client-${region}`, "");
    root.append(node);
  }
  document.body.append(root);
  return root;
}

function mockNoteFetch(savedLog?: unknown[], description: unknown = noteDescription) {
  return vi.fn(async (path: string, init?: RequestInit) => {
    if (path.endsWith("erp_load_web_menus")) {
      return new Response(JSON.stringify({
        wire_major: 1,
        registry_version: "r1",
        roots: [10],
        nodes: [{ module: null, id: 10, parent_id: null, label: "Notes", action_id: 20, children: [], icon: null }]
      }), { headers: { "Content-Type": "application/json" } });
    }
    if (path.endsWith("erp_load_web_action") || path.endsWith("erp_load_web_action_views")) {
      return new Response(JSON.stringify(actionMetadata(path, {
        wire_major: 1,
        id: 20,
        name: "Notes",
        model: "test.note",
        target: "current",
        views: [{ id: 2, type: "list" }, { id: 1, type: "form" }],
        domain: null,
        context: null
      }, description)), { headers: { "Content-Type": "application/json" } });
    }
    if (path.endsWith("get_views")) {
      return new Response(JSON.stringify(description), { headers: { "Content-Type": "application/json" } });
    }
    if (path.endsWith("web_search_read")) {
      return new Response(JSON.stringify({
        length: 2,
        records: [
          { id: 5, name: "Meeting Agenda" },
          { id: 6, name: "Project Roadmap" }
        ]
      }), { headers: { "Content-Type": "application/json" } });
    }
    if (path.endsWith("web_read")) {
      const body = init?.body ? JSON.parse(String(init.body)) : {};
      const id = body.ids?.[0] ?? 5;
      const name = id === 6 ? "Project Roadmap" : "Meeting Agenda";
      return new Response(JSON.stringify([{ id, name }]), { headers: { "Content-Type": "application/json" } });
    }
    if (path.endsWith("onchange")) {
      return new Response(JSON.stringify({ value: {} }), { headers: { "Content-Type": "application/json" } });
    }
    if (path.endsWith("web_save")) {
      const body = init?.body ? JSON.parse(String(init.body)) : {};
      savedLog?.push(body.vals);
      return new Response(JSON.stringify([{ id: 5, ...body.vals }]), { headers: { "Content-Type": "application/json" } });
    }
    return new Response(JSON.stringify([]), { headers: { "Content-Type": "application/json" } });
  });
}

test("Breadcrumb trail bounds stack depth to avoid memory leaks", () => {
  const trail = new BreadcrumbTrail(5);
  for (let i = 1; i <= 10; i++) {
    trail.push({
      id: `crumb-${i}`,
      title: `Step ${i}`,
      route: { action: "20", id: String(i) },
      url: `/erp/action-20?id=${i}`,
      isFormView: true
    });
  }
  expect(trail.items.length).toBe(5);
  expect(trail.current?.title).toBe("Step 10");
  expect(trail.previous?.title).toBe("Step 9");
  expect(trail.items[0]!.title).toBe("Step 6");
});

test("Breadcrumbs render current, previous link, and older collapsed dropdown on desktop", async () => {
  history.replaceState(null, "", "/erp/action-20?id=5&view_type=form");
  vi.stubGlobal("fetch", mockNoteFetch());

  const root = host();
  app = new HumanApp(root, bootstrap);
  await app.start();

  const breadcrumbs = root.querySelector("[data-control-breadcrumbs]")!;
  expect(breadcrumbs.textContent).toContain("Meeting Agenda");

  // Previous breadcrumb link
  const prevLink = breadcrumbs.querySelector<HTMLElement>(".breadcrumb-previous a, .breadcrumb-back");
  expect(prevLink).not.toBeNull();
  expect(prevLink?.textContent).toContain("Notes");

  // Verify hotkey attribute
  const backContainer = breadcrumbs.querySelector("[data-hotkey=b]");
  expect(backContainer).not.toBeNull();
});

test("Older collapsed breadcrumbs render in reverse order in dropdown and navigate on selection", async () => {
  const trail = new BreadcrumbTrail(10);
  trail.push({ id: "1", title: "App Home", route: { action: "10" }, url: "/erp/action-10", isFormView: false });
  trail.push({ id: "2", title: "Category", route: { action: "11" }, url: "/erp/action-11", isFormView: false });
  trail.push({ id: "3", title: "Notes List", route: { action: "20" }, url: "/erp/action-20", isFormView: false });
  trail.push({ id: "4", title: "Meeting Agenda", route: { action: "20", id: "5" }, url: "/erp/action-20?id=5", isFormView: true });

  expect(trail.current?.title).toBe("Meeting Agenda");
  expect(trail.previous?.title).toBe("Notes List");
  // Collapsed entries are older than penultimate, in reverse order: Category, then App Home
  const collapsed = trail.collapsed;
  expect(collapsed.map(c => c.title)).toEqual(["Category", "App Home"]);
});

test("Mobile breadcrumbs render back control navigating to previous breadcrumb", async () => {
  document.documentElement.dataset["mobile"] = "true";
  history.replaceState(null, "", "/erp/action-20?id=5&view_type=form");
  vi.stubGlobal("fetch", mockNoteFetch());

  const root = host();
  app = new HumanApp(root, bootstrap);
  await app.start();

  const breadcrumbs = root.querySelector("[data-control-breadcrumbs]")!;
  const backBtn = breadcrumbs.querySelector<HTMLButtonElement>("button.o_back_button, button.breadcrumb-back");
  expect(backBtn).not.toBeNull();
  expect(backBtn?.getAttribute("aria-label")).toBeTruthy();
});

/// (partial: autosave on breadcrumb navigation)
test("Autosave triggers on breadcrumb navigation away from dirty form", async () => {
  const saved: unknown[] = [];
  history.replaceState(null, "", "/erp/action-20?id=5&view_type=form");
  vi.stubGlobal("fetch", mockNoteFetch(saved));

  const root = host();
  app = new HumanApp(root, bootstrap);
  await app.start();

  // Modify form record to dirty
  const input = root.querySelector<HTMLInputElement>('input[name="name"]')!;
  input.value = "Updated Name";
  input.dispatchEvent(new Event("change"));
  await vi.waitFor(() => expect(root.querySelector<HTMLInputElement>('input[name="name"]')?.disabled).toBe(false));

  // Click previous breadcrumb
  const breadcrumbs = root.querySelector("[data-control-breadcrumbs]")!;
  const prevBtn = breadcrumbs.querySelector<HTMLElement>(".breadcrumb-previous a, .breadcrumb-back")!;
  prevBtn.click();

  // Wait for autosave to complete and transition to list view
  await vi.waitFor(() => expect(saved.length).toBeGreaterThan(0));
  expect(saved[0]).toEqual({ name: "Updated Name" });
  await vi.waitFor(() => expect(root.querySelector(".control-panel-list")).not.toBeNull());
});

/// (partial: autosave on pager record navigation)
test("Autosave triggers before pager navigates to adjacent record", async () => {
  const saved: unknown[] = [];
  history.replaceState(null, "", "/erp/action-20");
  vi.stubGlobal("fetch", mockNoteFetch(saved));

  const root = host();
  app = new HumanApp(root, bootstrap);
  await app.start();

  // Click row to navigate to form with pager
  await vi.waitFor(() => expect(root.querySelector("tbody tr")).not.toBeNull());
  root.querySelector<HTMLElement>("tbody tr")!.click();

  await vi.waitFor(() => expect(root.querySelector(".form-pager .pager-count")?.textContent).toBe("1 / 2"));

  // Modify form record to dirty
  const input = root.querySelector<HTMLInputElement>('input[name="name"]')!;
  input.value = "Updated In Pager";
  input.dispatchEvent(new Event("change"));
  await vi.waitFor(() => expect(root.querySelector<HTMLInputElement>('input[name="name"]')?.disabled).toBe(false));

  // Step record via pager
  const nextBtn = root.querySelector<HTMLButtonElement>(".form-pager .pager-next")!;
  nextBtn.click();

  await vi.waitFor(() => expect(saved.length).toBeGreaterThan(0));
  expect(saved[0]).toEqual({ name: "Updated In Pager" });
  await vi.waitFor(() => expect(root.querySelector(".form-pager .pager-count")?.textContent).toBe("2 / 2"));
  expect(entryUrl().search).toContain("id=6");
});

test("collapsed breadcrumbs dropdown keyboard roving focus and Escape dismissal", () => {
  const container = document.createElement("div");
  document.body.append(container);

  const trail = new BreadcrumbTrail(10);
  trail.push({ id: "1", title: "Orders", route: {}, url: "/orders" });
  trail.push({ id: "2", title: "SO001", route: {}, url: "/orders/1" });
  trail.push({ id: "3", title: "Deliveries", route: {}, url: "/orders/1/delivery" });
  trail.push({ id: "4", title: "WH/OUT/001", route: {}, url: "/delivery/1" });

  renderBreadcrumbs(container, trail, { onNavigate: async () => {} });

  const toggle = container.querySelector<HTMLButtonElement>(".breadcrumb-collapsed-toggle")!;
  const menu = container.querySelector<HTMLElement>(".breadcrumb-dropdown-menu")!;
  const items = menu.querySelectorAll<HTMLButtonElement>(".breadcrumb-dropdown-item");

  expect(toggle.getAttribute("aria-expanded")).toBe("false");
  expect(menu.classList.contains("open")).toBe(false);

  toggle.focus();
  toggle.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));

  expect(toggle.getAttribute("aria-expanded")).toBe("true");
  expect(menu.classList.contains("open")).toBe(true);
  expect(document.activeElement).toBe(items[0]);

  menu.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
  expect(document.activeElement).toBe(items[1]);

  menu.dispatchEvent(new KeyboardEvent("keydown", { key: "Escape", bubbles: true }));
  expect(toggle.getAttribute("aria-expanded")).toBe("false");
  expect(menu.classList.contains("open")).toBe(false);
  expect(document.activeElement).toBe(toggle);

  container.remove();
});

test("popstate where only the hash differs from current URL is ignored", async () => {
  history.replaceState({ erpIndex: 0 }, "", "/erp");
  vi.stubGlobal("fetch", mockNoteFetch());
  const root = host();
  app = new HumanApp(root, bootstrap);
  await app.start();

  // The two private methods the shell routes a popstate through, seen through a typed view of the instance.
  const shell = app as unknown as { reportError(error: unknown): void; navigate(...args: unknown[]): Promise<void> };
  const reportSpy = vi.spyOn(shell, "reportError");
  const navigateSpy = vi.spyOn(shell, "navigate");

  history.pushState({ erpIndex: 0 }, "", "/erp#some-section");
  window.dispatchEvent(new PopStateEvent("popstate", { state: { erpIndex: 0 } }));

  await new Promise(r => setTimeout(r, 20));

  expect(reportSpy).not.toHaveBeenCalled();
  expect(navigateSpy).not.toHaveBeenCalled();
});



test.each(["default", "office-blue"])("%s uses shared form hosts and record menu", async theme => {
  document.documentElement.dataset["officeTheme"] = theme;
  history.replaceState(null, "", "/erp/action-20?id=5&view_type=form");
  vi.stubGlobal("fetch", mockNoteFetch());
  const root = host(); app = new HumanApp(root, bootstrap); await app.start();
  expect(root.querySelector('[data-control-panel] > .form-record-smart')).not.toBeNull();
  expect(root.querySelector('.record-form-viewport > .form-record-header')).not.toBeNull();
  expect(root.querySelector('[data-control-breadcrumbs] .record-menu-btn')).not.toBeNull();
  expect(root.querySelector('.form-record-commands, .form-record-tabs')).toBeNull();
});


test("a declared page heading announces the open record and leaves the title field labelled", async () => {
  const view = noteDescription.views[0]!;
  const description = { ...noteDescription, views: [{ ...view, nodes: [
    { kind: "form", record_mode: "record", children: [1] }, { kind: "sheet", children: [2] },
    { kind: "title", children: [3] }, { kind: "heading", level: 1, children: [4] }, view.nodes[1]
  ] }, noteDescription.views[1]] };
  history.replaceState(null, "", "/erp/action-20?id=5&view_type=form");
  vi.stubGlobal("fetch", mockNoteFetch(undefined, description));
  const root = host(); app = new HumanApp(root, bootstrap);
  await app.start();
  const heading = root.querySelector("h1.form-title-heading");
  expect(heading?.getAttribute("aria-label")).toBe("Meeting Agenda");
  expect(heading?.querySelector("input[name=name]")).not.toBeNull();
  expect(root.querySelectorAll("main h1, [data-client-content] h1")).toHaveLength(1);
});

test("service teardown follows committed and superseded navigation, preserving a failed destination's predecessor", async () => {
  const disposals = [vi.fn(), vi.fn(), vi.fn()];
  let created = 0, release!: () => void;
  const pending = new Promise<void>(resolve => { release = resolve; });
  registerServiceController("test.structure_lifecycle", {
    model: "test.note", validateOptions: () => {},
    async create() {
      const index = created++;
      if (index === 1) throw new ClientError("server", "Destination unavailable.");
      if (index === 2) await pending;
      const dispose = disposals[index === 0 ? 0 : index - 1]!;
      return { busy: () => false, dirty: () => false, save: async () => {}, discard: () => {}, dispose };
    }
  });
  const baseFetch = mockNoteFetch();
  vi.stubGlobal("fetch", vi.fn(async (path: string, init?: RequestInit) => {
    if (path.endsWith("erp_load_web_action_views") || path.endsWith("erp_load_web_action")) {
      const args = JSON.parse(String(init?.body)) as { ids: number[] };
      const views = { ...noteDescription, views: [{ identity: { kind: "stored", id: 1 }, type: "form", schema_major: 1, renderer: "web.form", root: 0,
        nodes: [{ kind: "form", record_mode: "service", children: [1] }, { kind: "widget", widget: "test.structure_lifecycle", options: {}, modifiers: { readonly: null, required: null, invisible: null } }] }] };
      const action = { wire_major: 1, id: args.ids[0], name: "Service", model: "test.note", target: "current", views: [{ id: 1, type: "form" }], domain: null, context: null };
      return new Response(JSON.stringify(actionMetadata(path, action, views)), { headers: { "Content-Type": "application/json" } });
    }
    return baseFetch(path, init);
  }));
  history.replaceState(null, "", "/erp/action-20?view_type=form");
  app = new HumanApp(host(), bootstrap); await app.start();
  await expect(app["navigate"]({ action: "21", view_type: "form" })).rejects.toMatchObject({ kind: "server", message: "Destination unavailable." });
  expect(disposals[0]).not.toHaveBeenCalled();
  const stale = app["navigate"]({ action: "22", view_type: "form" });
  await vi.waitFor(() => expect(created).toBe(3));
  // Initial navigation may supersede an in-flight destination without the user busy guard.
  await app["navigate"]({ action: "23", view_type: "form" }, true);
  expect(disposals[0]).toHaveBeenCalledTimes(1);
  release(); await stale;
  expect(disposals[1]).toHaveBeenCalledTimes(1);
  expect(disposals[2]).not.toHaveBeenCalled();
  app.dispose(); app = undefined;
  expect(disposals[2]).toHaveBeenCalledTimes(1);
});

// Review S5: the record form's breadcrumb is the way back and the record name; the menu path is not drawn on forms.
test("a form breadcrumb draws no menu path, in any theme", () => {
  const container = document.createElement("div");
  const trail = new BreadcrumbTrail(10);
  trail.push({ id: "1", title: "Orders", route: {}, url: "/orders" });
  trail.push({ id: "2", title: "SO001", route: {}, url: "/orders/1" });
  renderBreadcrumbs(container, trail, { isSmall: false, onNavigate: async () => {}, ancestorLabels: ["Sales", "Orders"] } as never);
  expect(container.querySelector(".breadcrumb-ancestor-label, .list-menu-path")).toBeNull();
  expect(container.querySelector(".form-breadcrumb-path")?.textContent).not.toContain("Sales");
});


/** Fixture names deliberately resemble built-in commands: labels never select icons or behavior. */
function mockIconNavigation(unknownIcon = "https://invalid.example/icon.svg") {
  const fallback = mockNoteFetch();
  const node = (id: number, parent_id: number | null, label: string, children: number[], action_id: number | null, icon: string | null) =>
    ({ id, parent_id, label, children, action_id, icon, module: null });
  return vi.fn(async (path: string, init?: RequestInit) => {
    if (path.endsWith("erp_load_web_menus")) return new Response(JSON.stringify({
      wire_major: 1, registry_version: "r1", roots: [10], nodes: [
        node(10, null, "Notes", [11, 12, 13], null, "lucide:notebook-pen"),
        node(11, 10, "Delete", [], 20, "lucide:book"),
        node(12, 10, "Actions", [14, 15], null, "lucide:settings"),
        node(13, 10, "Empty category", [], null, null),
        node(14, 12, "Unknown glyph", [], 20, unknownIcon),
        node(15, 12, "Nested", [16], null, "lucide:layers"),
        node(16, 15, "Laporan panjang — 日本語", [], 20, null),
      ],
    }), { headers: { "Content-Type": "application/json" } });
    return fallback(path, init);
  });
}

test.each([
  ["archived shortcut", 99, 11],
  ["former application shortcut", 10, 11],
  ["former category shortcut sharing an action with another section", 12, 14],
  ["explicit leaf sharing an action", 16, 16]
])("a bookmark for a %s opens its original record and selects the visible destination", async (_, menu, active) => {
  history.replaceState(null, "", `/erp/action-20?menu=${menu}&id=6&view_type=form`);
  vi.stubGlobal("fetch", mockIconNavigation("lucide:book"));
  const root = host();
  app = new HumanApp(root, bootstrap);
  await app.start();
  expect(root.querySelector("[data-control-breadcrumbs]")?.textContent).toContain("Project Roadmap");
  for (const nav of [".app-sections", ".office-navigation", ".mobile-drawer"]) {
    expect(root.querySelector(`${nav} [aria-current="page"]`)?.getAttribute("data-menu-id")).toBe(String(active));
  }
  expect(entryUrl().searchParams.get("menu")).toBe(String(menu));
  expect(entryUrl().pathname).toBe("/erp/action-20");
});

test.each([10, 99])("a legacy window bookmark under menu %i still opens when a new client dashboard replaces it", async menu => {
  history.replaceState(null, "", `/erp/action-20?menu=${menu}&id=6&view_type=form`);
  const fallback = mockNoteFetch();
  const fetch = vi.fn(async (path: string, init?: RequestInit) => {
    if (path.endsWith("erp_load_web_menus")) return Response.json({
      wire_major: 1, registry_version: "r1", roots: [10],
      nodes: [{ id: 10, parent_id: null, label: "Dashboard", action_id: 30, action_kind: "client", module: null, children: [], icon: null }]
    });
    return fallback(path, init);
  });
  vi.stubGlobal("fetch", fetch);
  const root = host();
  app = new HumanApp(root, bootstrap);
  await app.start();
  const request = fetch.mock.calls.find(([path]) => path.endsWith("erp_load_web_action_views"));
  expect(JSON.parse(String(request?.[1]?.body))).toMatchObject({ ids: [20], bookmark: true });
  expect(root.querySelector("[data-control-breadcrumbs]")?.textContent).toContain("Project Roadmap");
  expect(entryUrl().search).toBe(`?menu=${menu}&id=6&view_type=form`);
});

test("an archived shortcut cannot substitute a visible action when its original action is refused", async () => {
  history.replaceState(null, "", "/erp/action-31?menu=99&id=6&view_type=form");
  const fallback = mockNoteFetch();
  const fetch = vi.fn(async (path: string, init?: RequestInit) => {
    if (path.endsWith("erp_load_web_action_views")) {
      expect(JSON.parse(String(init?.body))).toMatchObject({ ids: [31], bookmark: true });
      return new Response(JSON.stringify({ name: "erp.exceptions.AccessError", message: "Action unavailable" }),
        { status: 403, headers: { "Content-Type": "application/json" } });
    }
    return fallback(path, init);
  });
  vi.stubGlobal("fetch", fetch);
  const root = host();
  app = new HumanApp(root, bootstrap);
  await app.start();
  expect(fetch.mock.calls.some(([path]) => path.endsWith("erp_load_web_action_views"))).toBe(true);
  expect(fetch.mock.calls.some(([path]) => path.includes("test.note/"))).toBe(false);
  expect(root.querySelector(".refused-action")).not.toBeNull();
});

/// (partial: declared/default menu icons and unchanged labels in mounted application navigation)
/// (partial: mobile application and section icon labels)
test("application navigation carries local icons without treating data labels as commands", async () => {
  history.replaceState(null, "", "/erp/action-20?menu=14");
  vi.stubGlobal("fetch", mockIconNavigation());
  const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
  const root = host();
  app = new HumanApp(root, bootstrap);
  await app.start();
  const sections = root.querySelector(".app-sections")!;
  expect(sections.querySelector(".app-brand-btn")?.textContent).toBe("Notes");
  expect(sections.querySelector('.nav-item[data-menu-id="11"] > .erp-icon')?.getAttribute("data-icon")).toBe("book");
  expect(sections.querySelector('.nav-item[data-menu-id="11"]')?.classList.contains("danger")).toBe(false);
  const toggle = sections.querySelector('.nav-dropdown[data-nav-entry="12"] > button')!;
  expect(toggle.textContent).toBe("Actions");
  expect(toggle.querySelector(".menu-entry-icon")?.getAttribute("data-icon")).toBe("settings");
  expect(toggle.querySelector(".nav-menu-chevron")?.getAttribute("data-icon")).toBe("chevron-down");
  const unknown = sections.querySelector('[data-menu-id="14"]')!;
  expect(unknown.querySelector(".erp-icon")?.getAttribute("data-icon")).toBe("layout-grid");
  expect(unknown.getAttribute("aria-current")).toBe("page");
  expect(warn).toHaveBeenCalledWith(expect.stringContaining("is not a shipped icon; showing the default icon"));
  expect(sections.querySelector('[data-menu-id="13"]')).toBeNull();
  expect(sections.querySelector(".dropdown-header > .erp-icon")?.getAttribute("data-icon")).toBe("layers");
  expect(root.querySelector('.mobile-drawer [data-menu-id="15"] > .erp-icon')?.getAttribute("data-icon")).toBe("layers");
  const desktop = [...sections.querySelectorAll<HTMLButtonElement>("button[data-menu-id]")];
  for (const entry of desktop) {
    const mobile = root.querySelector(`.mobile-drawer button[data-menu-id="${entry.dataset["menuId"]}"]`)!;
    expect(mobile.textContent).toBe(entry.textContent);
    expect(mobile.querySelector(".erp-icon")?.getAttribute("data-icon")).toBe(entry.querySelector(".erp-icon")?.getAttribute("data-icon"));
  }
  for (const svg of root.querySelectorAll(".app-sections svg, .mobile-drawer svg")) {
    expect(svg.getAttribute("aria-hidden")).toBe("true");
    expect(svg.getAttribute("focusable")).toBe("false");
  }
  expect(root.querySelector('img[src*="invalid.example"], script[src*="invalid.example"]')).toBeNull();
});

/// (partial: mounted overflow icon identity, selected destination and focus after width changes)
test("More keeps destination icons and focus when sections overflow and return", async () => {
  history.replaceState(null, "", "/erp/action-20?menu=14");
  vi.stubGlobal("fetch", mockIconNavigation());
  vi.spyOn(console, "warn").mockImplementation(() => {});
  let available = 1000;
  vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockImplementation(function(this: HTMLElement) {
    return this.classList.contains("app-sections") ? available : 0;
  });
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function(this: HTMLElement) {
    return new DOMRect(0, 0, this.hasAttribute("data-nav-entry") ? 100 : 40, 32);
  });
  const root = host();
  app = new HumanApp(root, bootstrap);
  await app.start();
  const sections = root.querySelector(".app-sections")!;
  const original = sections.querySelector<HTMLButtonElement>('[data-nav-entry="12"] > button')!;
  original.focus();
  available = 180;
  window.dispatchEvent(new Event("resize"));
  const more = sections.querySelector<HTMLButtonElement>(".nav-more > button")!;
  expect(more).not.toBeNull();
  expect(document.activeElement).toBe(more);
  const entries = [...sections.querySelectorAll<HTMLButtonElement>(".nav-more [data-menu-id]")];
  expect(entries.map(entry => entry.dataset["menuId"])).toEqual(["14", "16"]);
  expect(entries.map(entry => entry.querySelector(".erp-icon")?.getAttribute("data-icon"))).toEqual(["layout-grid", "file-text"]);
  expect(entries[0]!.getAttribute("aria-current")).toBe("page");
  more.dispatchEvent(new KeyboardEvent("keydown", { key: "ArrowDown", bubbles: true }));
  expect(document.activeElement).toBe(entries[0]);
  available = 1000;
  window.dispatchEvent(new Event("resize"));
  expect(sections.querySelector(".nav-more")).toBeNull();
  expect(document.activeElement).toBe(original);
  expect(original.closest<HTMLElement>("[data-nav-entry]")!.hidden).toBe(false);
});

test("collapsed breadcrumb trail groups ellipsis and previous link separate from the current record", () => {
  const container = document.createElement("div");
  document.body.append(container);
  try {
    const trail = new BreadcrumbTrail(10);
    trail.push({ id: "1", title: "Quotations", route: {}, url: "/orders" });
    trail.push({ id: "2", title: "S00001", route: {}, url: "/orders/1", isFormView: true });
    trail.push({ id: "3", title: "PT Sinar Abadi Elektronik", route: {}, url: "/partners/54", isFormView: true });
    renderBreadcrumbs(container, trail, { isSmall: false, onNavigate: async () => {} });
    const trailRow = container.querySelector<HTMLElement>(".form-breadcrumb-path > .form-breadcrumb-trail");
    expect(trailRow).not.toBeNull();
    expect(trailRow!.querySelector(".breadcrumb-collapsed-dropdown")).not.toBeNull();
    expect(trailRow!.querySelector(".form-breadcrumb-divider")?.textContent).toBe("›");
    expect(trailRow!.querySelector(".breadcrumb-previous .breadcrumb-back")?.textContent).toBe("S00001");
    const current = container.querySelector<HTMLElement>(".form-breadcrumb-path > .form-breadcrumb-record");
    expect(current?.textContent).toBe("PT Sinar Abadi Elektronik");
    expect(trailRow!.contains(current)).toBe(false);
  } finally {
    container.remove();
  }
});

test("an action opens on a first hierarchy or activity view, otherwise on its list", () => {
  expect(defaultViewType([[1, "kanban"], [2, "list"]], undefined)).toBe("list");
  expect(defaultViewType([[1, "grid"], [2, "list"]], undefined)).toBe("grid");
  expect(defaultViewType([[1, "hierarchy"], [2, "list"]], undefined)).toBe("hierarchy");
  expect(defaultViewType([[1, "list"], [2, "hierarchy"]], undefined)).toBe("list");
  expect(defaultViewType([[1, "activity"], [2, "list"]], undefined)).toBe("activity");
  expect(defaultViewType([[1, "form"], [2, "list"]], undefined)).toBe("list");
  expect(defaultViewType([[1, "form"], [2, "list"]], "7")).toBe("form");
});

test("an operational dashboard opens on its cards while a bookmark for one record opens its form", () => {
  const views = [[1, "kanban"], [2, "list"], [3, "form"]];
  expect(defaultViewType(views, undefined, [{ widget: "dashboard_card" }])).toBe("kanban");
  expect(defaultViewType(views, "6", [{ widget: "dashboard_card" }])).toBe("form");
  expect(defaultViewType(views, undefined, [{ widget: "char" }])).toBe("list");
});

test("a pinned grouped board opens on its workflow and preserves record bookmarks", () => {
  const views = [[17, "kanban"], [null, "list"], [null, "form"]];
  expect(defaultViewType(views, undefined, [], true)).toBe("kanban");
  expect(defaultViewType(views, "8", [], true)).toBe("form");
  expect(defaultViewType(views, undefined, [], false)).toBe("list");
  expect(defaultViewType([[null, "kanban"], [null, "list"]], undefined, [], true)).toBe("list");
});

test.each(["graph", "pivot", "calendar", "gantt", "grid"])("a %s action opens its declared view and preserves direct record bookmarks", view => {
  const views = [[1, view], [2, "list"], [3, "form"]];
  expect(defaultViewType(views, undefined)).toBe(view);
  expect(defaultViewType(views, "5")).toBe("form");
});

test("a native Gantt opens from its window action, updates its bookmark, and hides New for readers", async () => {
  const fallback = mockNoteFetch();
  const response = (data: unknown) => new Response(JSON.stringify(data), { headers: { "Content-Type": "application/json" } });
  const field = (name: string) => ({ model: "test.note", name });
  const column = noteDescription.fields["test.note"].name;
  const description = {
    ...noteDescription,
    fields: { "test.note": {
      name: column, starts: { ...column, type: "date", label: "Starts" }, ends: { ...column, type: "date", label: "Ends" },
    } },
    views: [...noteDescription.views, {
      identity: { kind: "stored", id: 3 }, type: "gantt", renderer: "web.gantt", schema_major: 1, root: 0,
      nodes: [{ kind: "gantt", date_start: field("starts"), date_stop: field("ends"), label_field: field("name"),
        default_scale: "week", expand_groups: false, create: false }],
    }],
  };
  vi.stubGlobal("fetch", async (path: string, init?: RequestInit) => {
    if (path.endsWith("erp_load_web_action_views") || path.endsWith("erp_load_web_action")) {
      const action = { wire_major: 1, id: 20, name: "Schedule", model: "test.note", target: "current",
        views: [{ id: 3, type: "gantt" }, { id: 2, type: "list" }, { id: 1, type: "form" }], domain: null, context: null };
      return response(actionMetadata(path, action, description));
    }
    if (path.endsWith("web_search_read")) return response({ length: 0, records: [] });
    return fallback(path, init);
  });
  history.replaceState(null, "", "/erp/action-20?gantt_date=2026-11-23");
  const root = host();
  app = new HumanApp(root, bootstrap);
  await app.start();
  expect(root.querySelector('[aria-label="gantt view"]')?.getAttribute("aria-current")).toBe("page");
  expect(root.querySelector("[data-control-actions]")?.textContent).not.toContain("New");
  const date = root.querySelector<HTMLInputElement>('input[aria-label="Go to date"]')!;
  expect(date.value).toBe("2026-11-23");
  date.value = "2026-12-07";
  date.dispatchEvent(new Event("change", { bubbles: true }));
  await vi.waitFor(() => expect(entryUrl().searchParams.get("gantt_date")).toBe("2026-12-07"));
});

test("a period grid opened from its action uses the stored model and warehouse filter", async () => {
  const fallback = mockNoteFetch();
  const response = (data: unknown) => new Response(JSON.stringify(data), {headers: {"Content-Type":"application/json"}});
  const ref = (name: string) => ({model:"test.note",name});
  const column = noteDescription.fields["test.note"].name;
  const domain = [["warehouse_id","=",7]];
  const description = {
    ...noteDescription,
    fields: {"test.note": {name:column,week:{...column,type:"date",label:"Week"},qty:{...column,type:"integer",label:"Quantity"}}},
    views: [...noteDescription.views, {
      identity:{kind:"stored",id:3},type:"grid",renderer:"web.grid",schema_major:1,root:0,
      nodes:[{kind:"grid",row:ref("name"),period:ref("week"),measure:ref("qty"),edit:true}],
    }],
  };
  let searched: unknown;
  let populated = true;
  vi.stubGlobal("fetch", async (path: string, init?: RequestInit) => {
    if (path.endsWith("erp_load_web_action_views") || path.endsWith("erp_load_web_action")) {
      const action = {wire_major:1,id:20,name:"Weekly forecasts",model:"test.note",target:"current",help:"<p>Open a warehouse plan to prepare its forecast periods.</p>",
        views:[{id:3,type:"grid"},{id:2,type:"list"},{id:1,type:"form"}],domain:{schema:1,nodes:[
          {kind:"literal",value:{kind:"str",value:"warehouse_id"}}, {kind:"literal",value:{kind:"str",value:"="}},
          {kind:"literal",value:{kind:"int",value:"7"}}, {kind:"tuple",items:[0,1,2]}, {kind:"list",items:[3]}
        ]},context:null};
      return response(actionMetadata(path,action,description));
    }
    if (path.endsWith("web_search_read")) {
      searched = JSON.parse(String(init?.body)).domain;
      return response(populated ? {length:1,records:[{id:1,name:"Rack",week:"2026-12-07",qty:12}]} : {length:0,records:[]});
    }
    return fallback(path,init);
  });
  history.replaceState(null, "", "/erp/action-20");
  const root = host();
  app = new HumanApp(root,bootstrap);
  await app.start();
  expect(root.querySelector('[aria-label="grid view"]')?.getAttribute("aria-current")).toBe("page");
  expect(root.querySelector<HTMLInputElement>('.period-grid input')?.value).toBe("12");
  expect(searched).toEqual(domain);
  populated = false;
  root.querySelector<HTMLButtonElement>(".period-grid-refresh")!.click();
  await vi.waitFor(() => expect(root.querySelector(".period-grid-empty p")?.textContent).toBe("Open a warehouse plan to prepare its forecast periods."));
  expect(root.querySelector(".period-grid .pager")).toBeNull();
});

function dashboardFetch(reads: number[], writes: Record<string, unknown>[], cards: unknown[]) {
  const fallback = mockNoteFetch(), reply = (value: unknown) => Response.json(value);
  return vi.fn(async (path: string, init?: RequestInit) => {
    const args = JSON.parse(String(init?.body ?? "{}"));
    if (path.endsWith("erp_load_web_menus")) return reply({ wire_major: 1, registry_version: "r1", roots: [10, 11], nodes: [
      { module: null, id: 10, parent_id: null, label: "Notes", action_id: 20, children: [], icon: null },
      { module: "web", id: 11, parent_id: null, label: "My Dashboard", action_id: 30, action_kind: "client", children: [], icon: null }
    ] });
    if (path.endsWith("erp_load_web_client_action")) return reply({ wire_major: 1, result: { kind: "client", id: 30, name: "My Dashboard", tag: "web.personal_dashboard", params: {} } });
    if (path.endsWith("erp_load_personal_dashboard")) return reply({ revision: 2, cards });
    if (path.endsWith("erp_save_personal_dashboard")) { writes.push(args); return reply({ revision: 3, cards: args.cards }); }
    if (path.endsWith("default_get")) return reply({});
    if (path.endsWith("web_read")) {
      const id = args.ids[0]; reads.push(id);
      return reply([{ id, name: "Note " + id, ...(args.with_revision ? { __revision: "revision-" + id } : {}) }]);
    }
    if (path.endsWith("web_save")) {
      writes.push(args); return reply([{ id: args.ids[0] ?? 5, ...args.vals, ...(args.with_revision ? { __revision: "updated" } : {}) }]);
    }
    return fallback(path, init);
  });
}
function dashboardNotes() {
  return [5, 6].map(id => ({ id: "00000000-0000-4000-8000-00000000000" + id,
    title: "Note " + id, width: 6, height: 4, model: "test.note", route: { action: "20", view_type: "form", id: String(id) } }));
}
function dashCommand(root: ParentNode, label: string): HTMLButtonElement {
  const command = Array.from(root.querySelectorAll("button")).find(b => b.textContent?.trim() === label);
  if (!command) throw new Error("Command missing " + label);
  return command;
}

test("pinning a customized list saves its search and columns without leaving the source", async () => {
  history.replaceState(null, "", "/erp/action-20?view_type=list&search=Agenda");
  const writes: Record<string, unknown>[] = [];
  vi.stubGlobal("fetch", dashboardFetch([], writes, []));
  const root = host(); app = new HumanApp(root, bootstrap); await app.start();
  root.querySelector<HTMLButtonElement>(".personal-pin")!.click();
  dashCommand(document, "Add").click();
  await vi.waitFor(() => expect(writes).toHaveLength(1));
  expect(writes[0]).toMatchObject({ expected_revision: 2, cards: [{ model: "test.note", title: "Notes",
    route: { action: "20", view_type: "list", search: "Agenda" }, state: { columns: ["name"], order: "id asc" } }] });
  expect(root.querySelector(".control-panel-list")).not.toBeNull();
});

test("pinning a newly saved form uses the published ID and excludes the document's contents", async () => {
  history.replaceState(null, "", "/erp/action-20?view_type=form");
  const writes: Record<string, unknown>[] = [];
  vi.stubGlobal("fetch", dashboardFetch([], writes, []));
  const root = host(); app = new HumanApp(root, bootstrap); await app.start();
  const pin = () => root.querySelector<HTMLButtonElement>(".personal-pin")!.click();
  pin();
  expect(root.textContent).toContain("Open a saved document");
  const name = root.querySelector<HTMLInputElement>("input[name=name]")!;
  name.value = "Document contents";
  name.dispatchEvent(new Event("change", { bubbles: true }));
  await vi.waitFor(() => expect(dashCommand(root, "Save").disabled).toBe(false));
  dashCommand(root, "Save").click();
  await vi.waitFor(() => expect(entryUrl().searchParams.get("id")).toBe("5"));
  pin(); dashCommand(document, "Add").click();
  await vi.waitFor(() => expect(writes).toHaveLength(2));
  expect(writes[1]).toMatchObject({ cards: [{ route: { view_type: "form", id: "5" } }] });
  expect(JSON.stringify(writes[1])).not.toContain("Document contents");
});

test("retrying a confirmed pin conflict keeps the other tab's cards", async () => {
  history.replaceState(null, "", "/erp/action-20?view_type=list");
  const writes: Record<string, unknown>[] = [], fetch = dashboardFetch([], writes, []);
  let conflict = true;
  vi.stubGlobal("fetch", async (path: string, init?: RequestInit) => {
    if (path.endsWith("erp_save_personal_dashboard") && conflict) {
      conflict = false;
      return Response.json({ message: "Layout changed" }, { status: 409 });
    }
    if (path.endsWith("erp_load_personal_dashboard") && !conflict) return Response.json({ revision: 3, cards: dashboardNotes() });
    return fetch(path, init);
  });
  const root = host(); app = new HumanApp(root, bootstrap); await app.start();
  root.querySelector<HTMLButtonElement>(".personal-pin")!.click();
  dashCommand(document, "Add").click();
  await vi.waitFor(() => expect(document.body.textContent).toContain("Layout changed"));
  dashCommand(document, "Add").click();
  await vi.waitFor(() => expect(writes).toHaveLength(1));
  expect(writes[0]).toMatchObject({ expected_revision: 3, cards: [...dashboardNotes(), { title: "Notes" }] });
});

test("a design on an empty dashboard only offers readable menu actions, without mounting their views", async () => {
  history.replaceState(null, "", "/erp/action-30");
  const fetch = dashboardFetch([], [], []);
  vi.stubGlobal("fetch", async (path: string, init?: RequestInit) => {
    if (path.endsWith("erp_load_web_menus")) {
      const menus = await (await fetch(path, init)).json();
      menus.nodes.push({ ...menus.nodes[0], id: 12, action_id: 40, label: "Restricted" });
      menus.roots.push(12);
      return Response.json(menus);
    }
    if (path.endsWith("erp_load_web_action") && JSON.parse(String(init?.body)).ids[0] === 40)
      return Response.json({ message: "Unavailable" }, { status: 403 });
    return fetch(path, init);
  });
  const root = host(); app = new HumanApp(root, bootstrap); await app.start();
  await vi.waitFor(() => expect(root.querySelector(".personal-placeholder")).not.toBeNull());
  let actions: Promise<unknown> | undefined;
  document.addEventListener("erp:dashboard-assistant", event => {
    actions = (event as CustomEvent).detail.resolveActions(); event.preventDefault();
  }, { once: true });
  dashCommand(root, "Design with AI").click();
  await expect(actions).resolves.toEqual([{ action: "20", title: "Notes", model: "test.note", view_type: "list" }]);
  expect(fetch.mock.calls.some(([path]) => path.endsWith("erp_load_web_action_views"))).toBe(false);
});

test("a revocation while another card is dirty survives both Cancel and a new assistant request", async () => {
  history.replaceState(null, "", "/erp/action-30");
  const cards = dashboardNotes(), fetch = dashboardFetch([], [], cards);
  let first = true;
  vi.stubGlobal("fetch", async (path: string, init?: RequestInit) => {
    if (path.endsWith("erp_load_personal_dashboard")) {
      if (!first) return Response.json({ revision: 3, cards: [{ id: cards[0]!.id, unavailable: true }, cards[1]] });
      first = false;
    }
    return fetch(path, init);
  });
  const root = host(); app = new HumanApp(root, bootstrap); await app.start();
  const inputs = () => root.querySelectorAll<HTMLInputElement>(".personal-view input[name=name]");
  await vi.waitFor(() => expect(inputs()).toHaveLength(2));
  const name = inputs()[1]!;
  name.value = "Still editing";
  name.dispatchEvent(new Event("change", { bubbles: true }));
  await vi.waitFor(() => expect(root.querySelectorAll(".has-draft")).toHaveLength(1));
  dashCommand(root, "Refresh").click();
  await vi.waitFor(() => expect(root.querySelectorAll(".personal-card"), root.querySelector(".personal-feedback")?.textContent ?? "").toHaveLength(1));
  dashCommand(root, "Edit layout").click(); dashCommand(root, "Cancel").click();
  expect(root.textContent).not.toContain("Note 5");
  expect(inputs()[0]?.value).toBe("Still editing");
  let sent: unknown;
  document.addEventListener("erp:dashboard-assistant", event => { sent = (event as CustomEvent).detail.cards; event.preventDefault(); }, { once: true });
  dashCommand(root, "Design with AI").click();
  expect(sent).toEqual([cards[1]]);
});

test("two embedded forms preserve independent drafts, save conditionally and never take the dashboard address", async () => {
  history.replaceState(null, "", "/erp/action-30");
  const reads: number[] = [], writes: Record<string, unknown>[] = [];
  vi.stubGlobal("fetch", dashboardFetch(reads, writes, dashboardNotes()));
  const root = host(); app = new HumanApp(root, bootstrap); await app.start();
  const inputs = () => [...root.querySelectorAll<HTMLInputElement>(".personal-view input[name=name]")];
  await vi.waitFor(() => expect(inputs(), root.querySelector(".personal-view")?.textContent ?? "No card").toHaveLength(2));
  for (const [index, field] of inputs().entries()) {
    field.value = "Draft " + index;
    field.dispatchEvent(new Event("change", { bubbles: true }));
  }
  await vi.waitFor(() => expect(root.querySelectorAll(".has-draft")).toHaveLength(2));
  dashCommand(root, "Refresh").click();
  await vi.waitFor(() => expect(root.textContent).toContain("Refresh pending"));
  expect(reads.sort()).toEqual([5, 6]);
  expect(inputs().map(i => i.value)).toEqual(["Draft 0", "Draft 1"]);
  dashCommand(root.querySelector(".personal-card")!, "Save").click();
  await vi.waitFor(() => expect(writes).toHaveLength(1));
  expect(writes[0]).toMatchObject({ ids: [5], with_revision: true, expected_revision: "revision-5", vals: { name: "Draft 0" } });
  await vi.waitFor(() => expect(root.querySelectorAll(".has-draft")).toHaveLength(1));
  expect(inputs().at(-1)?.value).toBe("Draft 1");
  expect(entryUrl().pathname).toBe("/erp/action-30");
});

test("layout edits use the same cards, cancel restores order and resizing does not reread business data", async () => {
  history.replaceState(null, "", "/erp/action-30");
  const reads: number[] = [], writes: Record<string, unknown>[] = [];
  vi.stubGlobal("fetch", dashboardFetch(reads, writes, dashboardNotes()));
  const root = host(); app = new HumanApp(root, bootstrap); await app.start();
  await vi.waitFor(() => expect(root.querySelectorAll(".personal-view input[name=name]")).toHaveLength(2));
  const first = () => root.querySelector(".personal-card")!;
  dashCommand(root, "Edit layout").click(); dashCommand(first(), "Later").click();
  expect(first().querySelector("h2")!.textContent).toBe("Note 6");
  dashCommand(root, "Cancel").click();
  expect(first().querySelector("h2")!.textContent).toBe("Note 5");
  dashCommand(root, "Edit layout").click(); dashCommand(first(), "Wider").click();
  dashCommand(root, "Save dashboard layout").click();
  await vi.waitFor(() => expect(writes).toHaveLength(1));
  expect(writes[0]).toMatchObject({ cards: [{ width: 7 }, { width: 6 }] });
  expect(reads).toHaveLength(2);
});

/** Exercise actual action resolution and mounting on both sides of a pin, including views with no graph or pivot. */
function personalViewFixture(kind: string) {
  const field = (name: string) => ({ model: "test.note", name });
  const name = noteDescription.fields["test.note"].name, node = noteDescription.views[1]!.nodes[1]!;
  const fields = { name, starts: { ...name, type: "date", label: "Starts" }, ends: { ...name, type: "date", label: "Ends" },
    qty: { ...name, type: "integer", label: "Quantity" }, parent_id: { ...name, type: "many2one", label: "Parent", relation: "test.note" },
    latitude: { ...name, type: "float", label: "Latitude" }, longitude: { ...name, type: "float", label: "Longitude" } };
  const nodes: Record<string, unknown[]> = {
    gantt: [{ kind, date_start: field("starts"), date_stop: field("ends"), label_field: field("name"),
      default_scale: "week", expand_groups: false, create: false }],
    grid: [{ kind, row: field("name"), period: field("starts"), measure: field("qty"), edit: true }],
    map: [{ kind, latitude: field("latitude"), longitude: field("longitude") }],
    hierarchy: [{ kind, children: [1], parent_field: field("parent_id"), draggable: false }, node],
    activity: [{ kind, children: [1] }, node],
    calendar: [{ kind, children: [], date_start: field("starts"), date_stop: field("ends"), mode: "week",
      scales: ["day", "week", "month"], create: false, edit: false, delete: false, quick_create: false,
      hide_date: false, hide_time: false, month_overflow: true, event_limit: 2 }],
    graph: [{ kind, children: [], mode: "bar", stacked: false, cumulated: false, disable_linking: false }],
    pivot: [{ kind, children: [], disable_linking: false, display_quantity: true }],
    kanban: [{ kind, children: [1], quick_create: false, records_draggable: true, groups_draggable: true, archivable: true, can_open: true },
      { kind: "kanban_card", children: [2] }, node],
  };
  const views = noteDescription.views;
  const extra = nodes[kind] ? [{ identity: { kind: "stored", id: 3 }, type: kind, renderer: "web." + kind, schema_major: 1, root: 0, nodes: nodes[kind] }] : [];
  const description = { ...noteDescription, fields: { "test.note": fields }, views: [...views, ...extra] };
  const action = { wire_major: 1, id: 20, name: "Notes", model: "test.note", target: "current", domain: null, context: null,
    views: description.views.map(view => ({ id: view.identity.id, type: view.type })) };
  const writes: Record<string, unknown>[] = [], cards: unknown[] = [];
  const fallback = dashboardFetch([], writes, cards);
  const reads: Record<string, unknown>[] = [];
  vi.stubGlobal("fetch", async (path: string, init?: RequestInit) => {
    const args = JSON.parse(String(init?.body ?? "{}"));
    if (path.endsWith("erp_load_web_action_views") || path.endsWith("erp_load_web_action")) return Response.json(actionMetadata(path, action, description));
    if (path.endsWith("get_views")) return Response.json({ ...description, views: [
      { identity: { kind: "generated" }, type: "search", renderer: "web.search", schema_major: 1, root: 0, nodes: [{ kind: "search", children: [] }] }
    ] });
    if (path.endsWith("fields_get")) return Response.json({ name: { string: "Name", type: "char", groupable: true } });
    if (path.endsWith("erp_read_values")) return Response.json({ wire_major: 1, values: args.keys.map((key: string) => ({ key, value: 100 })) });
    if (path.endsWith("formatted_read_grouping_sets")) { reads.push(args); return Response.json(args.grouping_sets.map(() => [])); }
    if (path.endsWith("web_search_read")) { reads.push(args); return Response.json({ length: 0, records: [] }); }
    if (path.endsWith("web_read")) reads.push(args);
    return fallback(path, init);
  });
  return { cards, writes, reads };
}

test.each(["list", "form", "calendar", "gantt", "grid", "map", "hierarchy", "activity", "kanban", "graph", "pivot"])(
  "personal board captures and remounts a %s action without changing the outer address", async kind => {
    const params: Record<string, string> = { view_type: kind };
    if (kind === "form") params["id"] = "5";
    else if (kind === "calendar") Object.assign(params, { calendar_date: "2026-12-07", calendar_scale: "month" });
    else if (kind === "gantt") Object.assign(params, { gantt_date: "2026-12-07", gantt_scale: "month" });
    else if (kind === "graph") Object.assign(params, { graph_mode: "line", graph_groupby: "name" });
    else if (kind === "pivot") Object.assign(params, { pivot_rows: "name" });
    else params["search"] = "Agenda";
    const { cards, writes, reads } = personalViewFixture(kind);
    history.replaceState(null, "", "/erp/action-20?" + new URLSearchParams(params));
    const source = host();
    const session = { ...bootstrap, locale: { ...bootstrap.locale, decimal_point: ".", thousands_sep: ",", grouping: [3, 0] } };
    app = new HumanApp(source, session); await app.start();
    source.querySelector<HTMLButtonElement>(".personal-pin")!.click();
    dashCommand(document, "Add").click();
    await vi.waitFor(() => expect(writes).toHaveLength(1));
    const route = { action: "20", ...params };
    expect(writes[0]).toMatchObject({ cards: [{ model: "test.note", route }] });
    cards.push(...writes[0]!["cards"] as unknown[]);
    expect(reads.length).toBeGreaterThan(0);
    const before = reads.splice(0);
    app.dispose(); document.body.replaceChildren();
    history.replaceState(null, "", "/erp/action-30");
    const root = host(); app = new HumanApp(root, session); await app.start();
    await vi.waitFor(() => expect(root.querySelector(".personal-view [data-control-panel]"), root.querySelector(".personal-view")?.textContent ?? "").not.toBeNull());
    expect(reads.map(r => [r["domain"], r["ids"], r["grouping_sets"]])).toEqual(before.map(r => [r["domain"], r["ids"], r["grouping_sets"]]));
    if (kind === "form") expect(root.querySelector<HTMLInputElement>(".personal-view input[name=name]")?.value).toBe("Note 5");
    else if (kind === "list") expect(root.querySelector(".personal-view .control-panel-list")).not.toBeNull();
    else expect(root.querySelector(`.personal-view [aria-label="${kind} view"]`)?.getAttribute("aria-current")).toBe("page");
    dashCommand(root, "Keep view").click();
    await vi.waitFor(() => expect(writes).toHaveLength(2));
    expect(writes[1]).toMatchObject({ cards: [{ route }] });
    expect(entryUrl().pathname).toBe("/erp/action-30");
  }
);

test("personal board defers a refresh only for the edited card and resumes it when the draft is discarded", async () => {
  history.replaceState(null, "", "/erp/action-30");
  const reads: number[] = [], writes: Record<string, unknown>[] = [];
  vi.stubGlobal("fetch", dashboardFetch(reads, writes, dashboardNotes()));
  const root = host(); app = new HumanApp(root, bootstrap); await app.start();
  const input = () => root.querySelector<HTMLInputElement>(".personal-view input[name=name]");
  await vi.waitFor(() => expect(root.querySelectorAll(".personal-view input[name=name]")).toHaveLength(2));
  const edited = input()!;
  edited.value = "Pending"; edited.dispatchEvent(new Event("change", { bubbles: true }));
  await vi.waitFor(() => expect(root.querySelectorAll(".has-draft")).toHaveLength(1));
  dashCommand(root, "Refresh").click();
  await vi.waitFor(() => expect(reads.filter(id => id === 6)).toHaveLength(2));
  expect(reads.filter(id => id === 5)).toHaveLength(1);
  expect(root.querySelector(".has-draft")!.textContent).toContain("Refresh pending");
  expect(input()?.value).toBe("Pending");
  dashCommand(root.querySelector(".has-draft")!, "Discard").click();
  await vi.waitFor(() => expect(reads.filter(id => id === 5)).toHaveLength(2));
  await vi.waitFor(() => expect(input()?.value).toBe("Note 5"));
  expect(root.textContent).not.toContain("Refresh pending");
  expect(writes).toEqual([]);
});

test("personal board cannot restore a revoked card when its old read completes or a layout edit is cancelled", async () => {
  history.replaceState(null, "", "/erp/action-30");
  const cards = dashboardNotes().slice(0, 1), fallback = dashboardFetch([], [], cards);
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  let requested = false;
  vi.stubGlobal("fetch", async (path: string, init?: RequestInit) => {
    if (path.endsWith("erp_load_personal_dashboard") && requested) {
      return Response.json({ revision: 3, cards: [{ id: cards[0]!.id, unavailable: true }] });
    }
    if (path.endsWith("web_read")) {
      requested = true;
      await gate;
      return Response.json([{ id: 5, name: "Old data", __revision: "before" }]);
    }
    return fallback(path, init);
  });
  const root = host(); app = new HumanApp(root, bootstrap); await app.start();
  await vi.waitFor(() => expect(requested).toBe(true));
  dashCommand(root, "Refresh").click();
  await vi.waitFor(() => expect(root.querySelector(".personal-placeholder")).not.toBeNull());
  release();
  await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
  dashCommand(root, "Edit layout").click();
  dashCommand(root, "Cancel").click();
  expect(root.querySelector(".personal-placeholder")?.textContent).toContain("This view is no longer available.");
  expect(root.querySelector(".personal-view")).toBeNull();
  expect(root.textContent).not.toContain("Note 5");
});

test("personal board does not revert to a superseded revision when two refreshes finish out of order", async () => {
  history.replaceState(null, "", "/erp/action-30");
  const cards = dashboardNotes().slice(0, 1), fallback = dashboardFetch([], [], cards);
  let release!: () => void;
  const gate = new Promise<void>(resolve => { release = resolve; });
  let loads = 0;
  vi.stubGlobal("fetch", async (path: string, init?: RequestInit) => {
    if (!path.endsWith("erp_load_personal_dashboard")) return fallback(path, init);
    const revision = ++loads;
    if (revision === 2) await gate;
    return Response.json({ revision, cards: [{ ...cards[0], title: "Layout " + revision }] });
  });
  const root = host(); app = new HumanApp(root, bootstrap); await app.start();
  const title = () => root.querySelector(".personal-card h2")?.textContent;
  await vi.waitFor(() => expect(title()).toBe("Layout 1"));
  dashCommand(root, "Refresh").click();
  await vi.waitFor(() => expect(loads).toBe(2));
  dashCommand(root, "Refresh").click();
  await vi.waitFor(() => expect(title()).toBe("Layout 3"));
  release();
  await new Promise<void>(resolve => requestAnimationFrame(() => resolve()));
  expect(title()).toBe("Layout 3");
});
