/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import { renderThemeManager } from "../src/client/theme-manager.js";
import type { ThemeCatalog } from "../src/client/theme.js";
import { RpcClient } from "../src/client/transport.js";

afterEach(() => {
  document.body.replaceChildren();
});

function sampleCatalog(canManage = true): ThemeCatalog {
  return {
    wire_major: 1,
    registry_version: "r1",
    active_theme: "default",
    revision: "7",
    can_manage: canManage,
    themes: [
      {
        id: "default",
        addon: "web",
        name: "Default (Apple Liquid Glass)",
        description: "Adaptive light and dark top-bar workspace.",
        stylesheet: null,
        shell: "topbar",
        preview_colors: ["#0f766e", "#f3f6f9", "#ffffff"],
        state: "active",
        builtin: true,
      },
      {
        id: "office-blue",
        addon: "theme_office_blue",
        name: "Office Blue",
        description: "Compact blue office sidebar appearance.",
        stylesheet: "/theme_office_blue/static/src/theme.css",
        shell: "office_sidebar",
        preview_colors: ["#1d5a8a", "#eff4f8", "#ffffff"],
        state: "installed",
        builtin: false,
      },
      {
        id: "emerald-pro",
        addon: "theme_emerald",
        name: "Emerald Pro",
        description: "High-contrast emerald executive topbar theme.",
        stylesheet: null,
        shell: "topbar",
        preview_colors: ["#047857", "#ecfdf5", "#ffffff"],
        state: "available",
        builtin: false,
      },
    ],
  };
}

test("renders all themes in General Settings and activates an installed theme atomically", async () => {
  const host = document.createElement("div");
  document.body.append(host);
  const fetch = vi.fn<typeof globalThis.fetch>(async () =>
    new Response(
      JSON.stringify({
        ...sampleCatalog(true),
        active_theme: "office-blue",
        revision: "8",
        themes: sampleCatalog(true).themes.map(item => ({
          ...item,
          state: item.id === "office-blue" ? "active" : item.id === "default" ? "installed" : item.state,
        })),
      }),
      { headers: { "Content-Type": "application/json" } },
    ),
  );
  const rpc = new RpcClient(fetch, () => {});
  const notices: string[] = [];
  const reloadApp = vi.fn();
  const pending: Promise<void>[] = [];

  const entries = renderThemeManager(host, {
    catalog: sampleCatalog(true),
    rpc,
    context: { lang: "en_US" },
    hasUnsavedEdits: () => false,
    isBusy: () => false,
    run: job => { pending.push(job()); },
    operation: async job => { await job(); },
    notice: msg => notices.push(msg),
    reloadSettings: async () => {},
    reloadApp,
  });

  expect(entries).toHaveLength(3);
  expect(host.querySelectorAll(".theme-card")).toHaveLength(3);
  expect(host.querySelector<HTMLButtonElement>('[data-theme-id="default"] .theme-btn-active')?.disabled).toBe(true);
  expect(host.querySelector<HTMLButtonElement>('[data-theme-id="default"] .theme-btn-active')?.dataset["readonly"]).toBe("true");
  expect(host.querySelector('[data-install-theme="theme_emerald"]')).not.toBeNull();

  const activateOfficeBlue = host.querySelector<HTMLButtonElement>('[data-activate-theme="office-blue"]')!;
  activateOfficeBlue.click();
  await Promise.all(pending);

  expect(fetch).toHaveBeenCalledTimes(1);
  expect(String(fetch.mock.calls[0]?.[0])).toContain("ir.config.setting/erp_activate_theme");
  expect(JSON.parse(String(fetch.mock.calls[0]?.[1]?.body))).toMatchObject({
    theme_id: "office-blue",
    expected_revision: "7",
  });
  expect(reloadApp).toHaveBeenCalledTimes(1);
  expect(notices[0]).toContain("Office Blue");
});

test("non-administrators view themes read-only without Activate or Install actions", () => {
  const host = document.createElement("div");
  document.body.append(host);
  const rpc = new RpcClient(async () => new Response("{}"), () => {});

  renderThemeManager(host, {
    catalog: sampleCatalog(false),
    rpc,
    context: {},
    hasUnsavedEdits: () => false,
    isBusy: () => false,
    run: () => {},
    operation: async () => {},
    notice: () => {},
    reloadSettings: async () => {},
    reloadApp: () => {},
  });

  expect(host.querySelector("[data-activate-theme]")).toBeNull();
  expect(host.querySelector("[data-install-theme]")).toBeNull();
  expect(host.textContent).toContain("Administrator required to switch theme");
});
