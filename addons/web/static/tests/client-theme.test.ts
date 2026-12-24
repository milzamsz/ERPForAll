/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { afterEach, expect, test, vi } from "vitest";
import { loadDatabaseTheme, officeShell, type ThemeEntry } from "../src/client/theme.js";
import { RpcClient } from "../src/client/transport.js";
import { contrastOnLayers } from "../../../../web/scripts/browser-office-measurements.mjs";
import { hasRule, lastRule, rulesOf } from "./support/stylesheet.js";

function defaultTheme(state: "active" | "installed" = "installed"): ThemeEntry {
  return {
    id: "default",
    addon: "web",
    name: "Default (Apple Liquid Glass)",
    description: "Built-in adaptive light and dark workspace.",
    stylesheet: null,
    shell: "topbar",
    preview_colors: ["#0f766e", "#f3f6f9", "#ffffff"],
    state,
    builtin: true,
  };
}

function officeBlueTheme(state: "active" | "installed" = "active"): ThemeEntry {
  return {
    id: "office-blue",
    addon: "theme_office_blue",
    name: "Office Blue",
    description: "Compact blue office sidebar appearance.",
    stylesheet: "/theme_office_blue/static/src/theme.css",
    shell: "office_sidebar",
    preview_colors: ["#1d5a8a", "#eff4f8", "#ffffff"],
    state,
    builtin: false,
  };
}

function customTheme(
  addon: string,
  id: string,
  name: string,
  shell: "topbar" | "office_sidebar" = "office_sidebar",
  state: "active" | "installed" = "active",
): ThemeEntry {
  return {
    id,
    addon,
    name,
    description: `${name} appearance.`,
    stylesheet: `/${addon}/static/src/theme.css`,
    shell,
    preview_colors: ["#9a3412", "#fff7ed", "#ffffff"],
    state,
    builtin: false,
  };
}

function server(payload: Record<string, unknown>) {
  const fetch = vi.fn<typeof globalThis.fetch>(
    async () =>
      new Response(JSON.stringify(payload), {
        headers: { "Content-Type": "application/json" },
      }),
  );
  return { fetch, rpc: new RpcClient(fetch, () => {}) };
}

function client(
  installed: boolean,
  active: unknown = "office-blue",
  registry = "r1",
) {
  const activeId = installed ? active : "default";
  const themes: ThemeEntry[] = [defaultTheme(activeId === "default" ? "active" : "installed")];
  if (installed) themes.push(officeBlueTheme(activeId === "office-blue" ? "active" : "installed"));
  return server({
    wire_major: 1,
    registry_version: registry,
    active_theme: activeId,
    revision: "1",
    can_manage: true,
    themes,
  });
}

afterEach(() => {
  document.documentElement.removeAttribute("data-office-theme");
  document.documentElement.removeAttribute("data-active-theme");
  document.getElementById("database-appearance-stylesheet")?.remove();
});

test("installed database preference selects Office Blue in one RPC without browser persistence", async () => {
  const { rpc, fetch } = client(true);
  await loadDatabaseTheme(rpc, "r1", {}, async () => {});
  expect(document.documentElement.dataset["officeTheme"]).toBe("office-blue");
  expect(document.documentElement.dataset["activeTheme"]).toBe("office-blue");
  expect(fetch).toHaveBeenCalledTimes(1);
  expect(String(fetch.mock.calls[0]?.[0])).toContain("ir.config.setting/erp_list_themes");
});

test("another database with no installed theme clears the previous appearance", async () => {
  await loadDatabaseTheme(client(true).rpc, "r1", {}, async () => {});
  const { rpc, fetch } = client(false);
  await loadDatabaseTheme(rpc, "r1", {}, async () => {});
  expect(document.documentElement.hasAttribute("data-office-theme")).toBe(false);
  expect(document.documentElement.hasAttribute("data-active-theme")).toBe(false);
  expect(fetch).toHaveBeenCalledTimes(1);
});

test("default selection clears an existing theme", async () => {
  document.documentElement.dataset["officeTheme"] = "office-blue";
  document.documentElement.dataset["activeTheme"] = "office-blue";
  await loadDatabaseTheme(client(true, "default").rpc, "r1", {}, async () => {});
  expect(document.documentElement.hasAttribute("data-office-theme")).toBe(false);
  expect(document.documentElement.hasAttribute("data-active-theme")).toBe(false);
});

test.each(["unknown", false, null])("invalid theme %j is reported instead of silently selecting default", async value => {
  await expect(loadDatabaseTheme(client(true, value).rpc, "r1", {}, async () => {})).rejects.toMatchObject({
    kind: "server",
    message: "Invalid database appearance setting.",
  });
});

test("stale declaration registry requires reload", async () => {
  await expect(loadDatabaseTheme(client(true, "office-blue", "r2").rpc, "r1", {}, async () => {})).rejects.toMatchObject({
    kind: "unsupported",
    message: "Settings changed. Reload the application.",
  });
});

test("RPC failures propagate to the shell error surface", async () => {
  const rpc = new RpcClient(async () => { throw new Error("offline"); }, () => {});
  await expect(loadDatabaseTheme(rpc, "r1", {}, async () => {})).rejects.toBeDefined();
});

test("asset failure prevents applying a selected theme", async () => {
  await expect(loadDatabaseTheme(client(true).rpc, "r1", {}, async () => { throw new Error("missing CSS"); })).rejects.toThrow("missing CSS");
  expect(document.documentElement.hasAttribute("data-office-theme")).toBe(false);
  expect(document.documentElement.hasAttribute("data-active-theme")).toBe(false);
});

test("the tenant stylesheet must finish loading before its palette is applied", async () => {
  const loading = loadDatabaseTheme(client(true).rpc, "r1", {});
  await vi.waitFor(() => expect(document.querySelector("#database-appearance-stylesheet")).not.toBeNull());
  const link = document.querySelector<HTMLLinkElement>("#database-appearance-stylesheet")!;
  expect(link.getAttribute("href")).toBe("/theme_office_blue/static/src/theme.css");
  expect(document.documentElement.hasAttribute("data-office-theme")).toBe(false);
  link.dispatchEvent(new Event("load"));
  await loading;
  expect(document.documentElement.dataset["officeTheme"]).toBe("office-blue");
  await loadDatabaseTheme(client(false).rpc, "r1", {});
  expect(document.querySelector("#database-appearance-stylesheet")).toBeNull();
});

test("a missing tenant stylesheet reports a precise error and removes its link", async () => {
  const loading = loadDatabaseTheme(client(true).rpc, "r1", {});
  const rejection = expect(loading).rejects.toMatchObject({
    kind: "server",
    message: "The database appearance stylesheet could not be loaded. Reload the application.",
  });
  await vi.waitFor(() => expect(document.querySelector("#database-appearance-stylesheet")).not.toBeNull());
  document.querySelector("#database-appearance-stylesheet")!.dispatchEvent(new Event("error"));
  await rejection;
  expect(document.querySelector("#database-appearance-stylesheet")).toBeNull();
  expect(document.documentElement.hasAttribute("data-office-theme")).toBe(false);
});

test("multiple parallel installed themes apply only the single active theme and respect shell mode", async () => {
  const loaded: string[] = [];
  const { rpc } = server({
    wire_major: 1,
    registry_version: "r1",
    active_theme: "emerald-glass",
    revision: "4",
    can_manage: true,
    themes: [
      defaultTheme("installed"),
      officeBlueTheme("installed"),
      customTheme("theme_emerald", "emerald-glass", "Emerald Glass", "topbar", "active"),
    ],
  });
  await loadDatabaseTheme(rpc, "r1", {}, async href => { loaded.push(href); });
  expect(loaded).toEqual(["/theme_emerald/static/src/theme.css"]);
  expect(document.documentElement.dataset["activeTheme"]).toBe("emerald-glass");
  expect(officeShell()).toBe(false);
});

test("office_sidebar theme enables officeShell while topbar theme does not", async () => {
  expect(officeShell()).toBe(false);
  await loadDatabaseTheme(
    server({
      wire_major: 1,
      registry_version: "r1",
      active_theme: "warm",
      revision: "2",
      can_manage: true,
      themes: [defaultTheme("installed"), customTheme("theme_warm", "warm", "Warm", "office_sidebar", "active")],
    }).rpc,
    "r1",
    {},
    async () => {},
  );
  expect(officeShell()).toBe(true);
  await loadDatabaseTheme(client(false).rpc, "r1", {}, async () => {});
  expect(officeShell()).toBe(false);
});

test("two active themes in a corrupt response are refused instead of picking one", async () => {
  const { rpc } = server({
    wire_major: 1,
    registry_version: "r1",
    active_theme: "office-blue",
    revision: "2",
    can_manage: true,
    themes: [
      defaultTheme("installed"),
      officeBlueTheme("active"),
      customTheme("theme_warm", "warm", "Warm", "office_sidebar", "active"),
    ],
  });
  const loaded: string[] = [];
  await expect(loadDatabaseTheme(rpc, "r1", {}, async href => { loaded.push(href); })).rejects.toMatchObject({
    kind: "server",
    message: "More than one database appearance is selected. Choose one in Settings.",
  });
  expect(loaded).toEqual([]);
});

test("duplicate theme ids or invalid stylesheet paths are refused", async () => {
  const { rpc: dupRpc } = server({
    wire_major: 1,
    registry_version: "r1",
    active_theme: "office-blue",
    revision: "1",
    can_manage: true,
    themes: [officeBlueTheme("active"), officeBlueTheme("installed")],
  });
  await expect(loadDatabaseTheme(dupRpc, "r1", {}, async () => {})).rejects.toMatchObject({
    kind: "server",
    message: "Invalid database appearance declaration.",
  });

  const { rpc: badPathRpc } = server({
    wire_major: 1,
    registry_version: "r1",
    active_theme: "warm",
    revision: "1",
    can_manage: true,
    themes: [
      defaultTheme("installed"),
      { ...customTheme("theme_warm", "warm", "Warm"), stylesheet: "/other_addon/static/src/theme.css" },
    ],
  });
  await expect(loadDatabaseTheme(badPathRpc, "r1", {}, async () => {})).rejects.toMatchObject({
    kind: "server",
    message: "Invalid database appearance declaration.",
  });
});

const clientCss = readFileSync(resolve(process.cwd(), "..", "addons/web/static/src/client/client.css"), "utf8");

test("the drawer actions use the theme's paired foreground and surface colours", () => {
  for (const selector of [":root:not([data-office-theme]) .home-menu-close-btn", ".home-menu-backdrop-btn"]) {
    const declarations = rulesOf(clientCss, selector).map(rule => rule.body).join(" ");
    expect(declarations).toMatch(/background:\s*var\(--surface-subtle\)/);
    expect(declarations).toMatch(/color:\s*var\(--text\)/);
  }
});

test("default theme defines complete Apple Glass tokens in light, dark and system dark palettes", () => {
  const requiredTokens = [
    /--canvas-ambient:/,
    /--glass-bg:/,
    /--glass-bg-elevated:/,
    /--glass-bg-subtle:/,
    /--glass-hairline:/,
    /--glass-specular:/,
    /--glass-rim:/,
    /--shadow-thumb:/,
    /--shadow-card:/,
    /--field-rule:\s*#[0-9a-f]{6}/i,
    /--info:/,
  ];
  const rootBodies = rulesOf(clientCss, ":root").map(r => r.body).join(" ");
  const darkBodies = rulesOf(clientCss, ':root[data-theme="dark"]').map(r => r.body).join(" ");
  const systemDarkBodies = rulesOf(clientCss, ':root:not([data-theme="light"])')
    .filter(r => r.media?.includes("prefers-color-scheme: dark"))
    .map(r => r.body)
    .join(" ");

  for (const pattern of requiredTokens) {
    expect(rootBodies, `:root missing ${pattern}`).toMatch(pattern);
    expect(darkBodies, `dark missing ${pattern}`).toMatch(pattern);
    expect(systemDarkBodies, `system dark missing ${pattern}`).toMatch(pattern);
  }
  expect(rootBodies).toMatch(/--glass-blur:/);
  expect(rootBodies).toMatch(/--glass-blur-heavy:/);
});

test("dark search and filter text stays readable over the brightest wallpaper", () => {
  const dark = ':root[data-theme="dark"]';
  const palette = lastRule(clientCss, dark).body;
  const muted = /--muted:\s*([^;]+);/.exec(palette)![1]!;
  const wallpaper = lastRule(clientCss, dark + '[data-wallpaper]:not([data-office-theme])', { media: "any" });
  const search = lastRule(clientCss, dark + ':not([data-office-theme]) :is(.search-form, .erp-search-view)', { media: "any" });
  expect(search.body).toMatch(/background:\s*var\(--glass-bg-elevated\)/);
  for (const declarations of [palette, wallpaper.body]) {
    const surface = /--glass-bg-elevated:\s*([^;]+);/.exec(declarations)![1]!;
    const sample = document.createElement("div");
    sample.style.backgroundColor = surface;
    expect(contrastOnLayers(muted, [sample.style.backgroundColor, "#ffffff"]).ratio).toBeGreaterThanOrEqual(4.5);
  }
});

test("Apple Glass chrome is scoped to the default theme and keeps fixed overlays untrapped", () => {
  const appBar = lastRule(clientCss, ":root:not([data-office-theme]) .app-bar", { media: "any" });
  expect(appBar.media).toBe("@media screen");
  expect(appBar.body).not.toMatch(/backdrop-filter/);

  const appBarGlass = rulesOf(clientCss, ":root:not([data-office-theme]) .app-bar::before")
    .find(r => r.media === "@media screen");
  expect(appBarGlass?.body).toMatch(/inset:\s*0 0 -1px 0/);
  expect(appBarGlass?.body).toMatch(/background:\s*var\(--glass-bg\)/);
  expect(appBarGlass?.body).toMatch(/-webkit-backdrop-filter:\s*var\(--glass-blur\)/);
  expect(appBarGlass?.body).toMatch(/backdrop-filter:\s*var\(--glass-blur\)/);

  const controlPanel = lastRule(clientCss, ":root:not([data-office-theme]) .control-panel", { media: "any" });
  expect(controlPanel.media).toBe("@media screen");
  expect(controlPanel.body).not.toMatch(/backdrop-filter/);

  const controlPanelGlass = rulesOf(clientCss, ":root:not([data-office-theme]) .control-panel::before")
    .find(r => r.media === "@media screen");
  expect(controlPanelGlass?.body).toMatch(/inset:\s*0 0 -1px 0/);
  expect(controlPanelGlass?.body).toMatch(/background:\s*var\(--glass-bg-subtle\)/);
  expect(controlPanelGlass?.body).toMatch(/-webkit-backdrop-filter:\s*var\(--glass-blur\)/);
  expect(controlPanelGlass?.body).toMatch(/backdrop-filter:\s*var\(--glass-blur\)/);

  const loginCard = lastRule(clientCss, ":root:not([data-office-theme]) .login-card", { media: "any" });
  expect(loginCard.body).toMatch(/background:\s*var\(--glass-bg-elevated\)/);
  expect(loginCard.body).toMatch(/backdrop-filter:\s*var\(--glass-blur-heavy\)/);
});

test("wallpaper presets never override opaque menu surfaces when transparency is reduced", () => {
  for (const selector of [
    ":root[data-wallpaper]:not([data-glass-intensity]):not([data-office-theme])",
    ...["subtle", "balanced", "vivid"].map(value => `:root[data-wallpaper][data-glass-intensity="${value}"]:not([data-office-theme])`),
    ':root[data-wallpaper][data-wallpaper-tone="dark"]:not([data-theme="dark"]):not([data-office-theme])',
    ':root[data-wallpaper][data-wallpaper-tone="dark"][data-glass-intensity="vivid"]:not([data-theme="dark"]):not([data-office-theme])',
    ':root[data-theme="dark"][data-wallpaper]:not([data-office-theme])'
  ]) {
    const presets = rulesOf(clientCss, selector).filter(rule => rule.body.includes("--glass-bg-elevated:"));
    expect(presets.length, selector).toBeGreaterThan(0);
    for (const rule of presets) expect(rule.media).toBe("@media screen and (not (prefers-reduced-transparency: reduce))");
  }
});

test("reduced transparency restores solid opaque surfaces and disables backdrop filters", () => {
  const reducedRoot = rulesOf(clientCss, ":root")
    .filter(r => r.media?.includes("prefers-reduced-transparency: reduce"))
    .map(r => r.body)
    .join(" ");
  expect(reducedRoot).toMatch(/--glass-bg:\s*var\(--surface\)/);
  expect(reducedRoot).toMatch(/--glass-bg-elevated:\s*var\(--surface\)/);
  expect(reducedRoot).toMatch(/--glass-bg-subtle:\s*var\(--surface-subtle\)/);
  expect(reducedRoot).toMatch(/--canvas-ambient:\s*var\(--canvas\)/);
  expect(hasRule(clientCss, ":root:not([data-office-theme]) dialog::backdrop", /backdrop-filter:\s*none/)).toBe(true);
});

test("default theme enforces clean desktop form/chatter rhythm and mobile touch/anti-zoom/safe-area rules", () => {
  expect(hasRule(clientCss, ":root:not([data-office-theme]) .record-form:not(.settings-form) .form-tab[aria-selected=true]", /border:\s*0/)).toBe(true);
  expect(hasRule(clientCss, ":root:not([data-office-theme]) .x2many-table td:has(.many2many-tags)", /min-width:\s*96px/)).toBe(true);
  expect(hasRule(clientCss, ":root:not([data-office-theme]) .record-form-chatter .erp-mail-kinds", /border-radius:\s*9px/)).toBe(true);
  expect(clientCss).toMatch(/@media screen and \(max-width:\s*768px\)[\s\S]*?font-size:\s*16px/);
  expect(clientCss).toMatch(/@media screen and \(max-width:\s*700px\)[\s\S]*?\.control-panel-host\s*\{\s*position:\s*static/);
  expect(clientCss).toMatch(/@media screen and \(max-width:\s*640px\)[\s\S]*?dialog:not\(\.document-viewer\)[\s\S]*?safe-area-inset-bottom/);
});
