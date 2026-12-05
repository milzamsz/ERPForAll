/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { array, object, text } from "./metadata.js";
import { ClientError, type RpcClient } from "./transport.js";

const stylesheetId = "database-appearance-stylesheet";
const themeIdPattern = /^[a-z][a-z0-9-]{0,63}$/;
const hexColorPattern = /^#[0-9a-fA-F]{6}$/;

export const ACTIVE_THEME_SETTING_KEY = "web.active_theme";

export type ThemeShell = "topbar" | "office_sidebar";
export type ThemeState = "active" | "installed" | "available";

export interface ThemeEntry {
  id: string;
  addon: string;
  name: string;
  description: string;
  stylesheet: string | null;
  shell: ThemeShell;
  preview_colors: [string, string, string];
  state: ThemeState;
  builtin: boolean;
}

export interface ThemeCatalog {
  wire_major: number;
  registry_version: string;
  active_theme: string;
  revision: string;
  can_manage: boolean;
  themes: ThemeEntry[];
}

async function loadThemeStylesheet(href: string): Promise<void> {
  const link = document.createElement("link");
  link.id = stylesheetId;
  link.rel = "stylesheet";
  // Tenant-published fixed static alias; the server resolves only the current admitted bundle.
  link.href = href;
  await new Promise<void>((resolve, reject) => {
    const fail = (): void => {
      clearTimeout(timer);
      link.remove();
      reject(new ClientError("server", "The database appearance stylesheet could not be loaded. Reload the application."));
    };
    const timer = setTimeout(fail, 15000);
    link.onload = () => { clearTimeout(timer); resolve(); };
    link.onerror = fail;
    document.head.append(link);
  });
}

/** Whether a sidebar (office) theme shell is currently applied. */
export function officeShell(): boolean {
  return document.documentElement.hasAttribute("data-office-theme");
}

function parseThemeEntry(raw: unknown): ThemeEntry {
  const invalid = (): ClientError => new ClientError("server", "Invalid database appearance declaration.");
  const item = object(raw, "theme entry");
  const id = item["id"];
  const addon = item["addon"];
  const name = item["name"];
  const description = item["description"];
  const stylesheet = item["stylesheet"];
  const shell = item["shell"];
  const state = item["state"];
  const builtin = item["builtin"];
  const rawColors = item["preview_colors"];

  if (typeof id !== "string" || (id !== "default" && !themeIdPattern.test(id))) throw invalid();
  if (typeof addon !== "string" || !/^[a-z][a-z0-9_]*$/.test(addon)) throw invalid();
  if (typeof name !== "string" || !name.trim() || typeof description !== "string") throw invalid();
  if (stylesheet !== null && (typeof stylesheet !== "string" || !stylesheet.startsWith(`/${addon}/static/`) || !stylesheet.endsWith(".css"))) {
    throw invalid();
  }
  if (shell !== "topbar" && shell !== "office_sidebar") throw invalid();
  if (state !== "active" && state !== "installed" && state !== "available") throw invalid();
  if (typeof builtin !== "boolean") throw invalid();
  if (!Array.isArray(rawColors) || rawColors.length !== 3 || rawColors.some(c => typeof c !== "string" || !hexColorPattern.test(c))) {
    throw invalid();
  }
  return {
    id,
    addon,
    name,
    description,
    stylesheet,
    shell,
    preview_colors: [rawColors[0] as string, rawColors[1] as string, rawColors[2] as string],
    state,
    builtin,
  };
}

export function parseThemeCatalog(raw: unknown, expectedRegistry?: string): ThemeCatalog {
  const response = object(raw, "theme catalog");
  if (response["wire_major"] !== 1) {
    throw new ClientError("unsupported", "Unsupported appearance response.");
  }
  const registryVersion = text(response["registry_version"], "theme registry version");
  if (expectedRegistry !== undefined && registryVersion !== expectedRegistry) {
    throw new ClientError("unsupported", "Settings changed. Reload the application.");
  }
  const activeTheme = response["active_theme"];
  if (typeof activeTheme !== "string" || (activeTheme !== "default" && !themeIdPattern.test(activeTheme))) {
    throw new ClientError("server", "Invalid database appearance setting.");
  }
  const revision = text(response["revision"], "theme settings revision");
  const canManage = response["can_manage"];
  if (typeof canManage !== "boolean") {
    throw new ClientError("server", "Invalid database appearance declaration.");
  }
  const themes = array(response["themes"], "theme list").map(parseThemeEntry);
  const seen = new Set<string>();
  for (const theme of themes) {
    if (seen.has(theme.id)) throw new ClientError("server", "Invalid database appearance declaration.");
    seen.add(theme.id);
  }
  const activeEntries = themes.filter(theme => theme.state === "active");
  if (activeEntries.length > 1) {
    throw new ClientError("server", "More than one database appearance is selected. Choose one in Settings.");
  }
  const activeEntry = activeEntries[0];
  if (!activeEntry || activeEntry.id !== activeTheme) {
    throw new ClientError("server", "Invalid database appearance setting.");
  }
  return {
    wire_major: 1,
    registry_version: registryVersion,
    active_theme: activeTheme,
    revision,
    can_manage: canManage,
    themes,
  };
}

/** Read this database's centralized theme catalog and active theme. */
export async function fetchThemeCatalog(
  rpc: RpcClient,
  expectedRegistry: string | undefined,
  context: Record<string, unknown>,
): Promise<ThemeCatalog> {
  const raw = await rpc.call("ir.config.setting", "erp_list_themes", { context });
  return parseThemeCatalog(raw, expectedRegistry);
}

/** Atomically activate a database-wide theme (administrators only, CAS-checked and audited). */
export async function activateDatabaseTheme(
  rpc: RpcClient,
  themeId: string,
  expectedRevision: string,
  context: Record<string, unknown>,
): Promise<ThemeCatalog> {
  const raw = await rpc.call(
    "ir.config.setting",
    "erp_activate_theme",
    { theme_id: themeId, expected_revision: expectedRevision, context },
    { write: true },
  );
  return parseThemeCatalog(raw);
}

/** Resolve and apply only this database's active theme from the centralized Themes service.
 * Never persists theme selection in browser storage.
 */
export async function loadDatabaseTheme(
  rpc: RpcClient,
  registry: string,
  context: Record<string, unknown>,
  loadStylesheet: (href: string) => Promise<void> = loadThemeStylesheet,
): Promise<void> {
  document.documentElement.removeAttribute("data-office-theme");
  document.documentElement.removeAttribute("data-active-theme");
  document.getElementById(stylesheetId)?.remove();

  const catalog = await fetchThemeCatalog(rpc, registry, context);
  const chosen = catalog.themes.find(theme => theme.id === catalog.active_theme && theme.state === "active");
  if (!chosen) {
    throw new ClientError("server", "Invalid database appearance setting.");
  }
  if (chosen.id === "default") return;
  if (!chosen.stylesheet) {
    throw new ClientError("server", "Invalid database appearance declaration.");
  }
  await loadStylesheet(chosen.stylesheet);
  document.documentElement.dataset["activeTheme"] = chosen.id;
  if (chosen.shell === "office_sidebar") {
    document.documentElement.dataset["officeTheme"] = chosen.id;
  }
}

let stopWatchingDevice: (() => void) | undefined;

/** Apply the effective scheme to every surface, including those styled by data-theme selectors. */
export function applyColorScheme(value: unknown, doc: Document = document): void {
  if (value !== "system" && value !== false && value !== "light" && value !== "dark") {
    throw new ClientError("server", "Invalid colour scheme.");
  }
  stopWatchingDevice?.();
  stopWatchingDevice = undefined;
  const root = doc.documentElement;
  if (value === "light" || value === "dark") {
    root.dataset["theme"] = value;
    return;
  }
  const device = doc.defaultView?.matchMedia?.("(prefers-color-scheme: dark)");
  if (!device) {
    delete root.dataset["theme"];
    return;
  }
  const sync = (): void => { root.dataset["theme"] = device.matches ? "dark" : "light"; };
  sync();
  device.addEventListener("change", sync);
  stopWatchingDevice = () => device.removeEventListener("change", sync);
}

/** Read the signed-in user's own `res.users.color_scheme` and apply it. */
export async function loadUserColorScheme(rpc: RpcClient, uid: number, context: Record<string, unknown>): Promise<void> {
  const rows = array(await rpc.call("res.users", "read", { ids: [uid], fields: ["color_scheme"], context }), "user rows");
  if (rows.length !== 1) throw new ClientError("server", "Invalid colour scheme response.");
  applyColorScheme(object(rows[0], "user row")["color_scheme"]);
}
