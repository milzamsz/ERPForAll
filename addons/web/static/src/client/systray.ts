/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import type { ComponentClass } from "@erpforall/elang";
import type { RpcClient } from "./transport.js";
import type { MessageServices } from "./messages.js";
import type { ActivityWindowAction } from "./activity-menu.js";
import type { ActionRequest, ClientActionEnvironment } from "./registry.js";
import type { Route } from "./route.js";

export interface DiscussNotifications {
  count(): Promise<number>;
  open(): void;
  subscribe(listener: () => void): () => void;
}

export interface SystrayEnvironment {
  userId?: number;
  /** Token issued for this browser session, for authorized same-origin addon requests. */
  csrfToken?: string;
  rpc?: RpcClient;
  context?: Record<string, unknown>;
  /**
   * The open record identity (`active_model`, `active_id`, `active_ids`) for the assistant's
   * "About this record" section, live-updated by the shell. Kept separate from `context` so the
   * record keys never widen other items' RPC contexts.
   */
  assistantContext?: Record<string, unknown>;
  /** UI hint for local shortcuts only. Never included in the request context. */
  screenModel?: () => string | undefined;
  /** Identifiers only, for explicit inclusion in an editable draft. */
  screenSelection?: () => readonly number[];
  /** Live controls of this page. The shell enforces page lifetime and busy state. */
  screenActions?: () => readonly import("./screen-actions.js").ScreenAction[];
  /** Local search over the same authorized destinations as the command palette. */
  findMenus?: (query: string) => readonly { label: string; open(): void }[];
  /** Whether the user has a visible root menu from this module in the current database. */
  hasApp?: (module: string) => boolean;
  run?: (job: () => Promise<void>) => void;
  report?: (error: unknown) => void;
  messages?: MessageServices;
  /** Opens a checked activity window action as a list; `null` opens the user's own "My Activities" list. */
  openActivities?: (action: ActivityWindowAction | null) => Promise<void>;
  /** Open a related list or form with the same company guard as a client action. */
  open?: ClientActionEnvironment["open"];
  openRecord?: (model: string, id: number) => Promise<void>;
  openApprovals?: () => void | Promise<void>;
  /** Personal Discuss notifications, available when Discuss is installed. */
  discussNotifications?: DiscussNotifications;
  /** Goes to a route through the shell (see `ShellNavigation` in registry.ts). */
  navigate?: (route: Route) => Promise<void>;
  /** Opens a window action by XML id; the breadcrumb leads back to the page that was open. */
  openAction?: (request: ActionRequest) => Promise<void>;
}

export interface SystrayItem {
  key?: string;
  sequence?: number;
  /** A bundled extension can be absent from this database or hidden from this user. */
  requiresApp?: string;
  isDisplayed?(env: SystrayEnvironment): boolean | Promise<boolean>;
  Component?: ComponentClass;
  render?(env: SystrayEnvironment): { node: HTMLElement; dispose(): void };
}

export async function prepareSystrayItems(
  entries: readonly (readonly [string, SystrayItem])[],
  env: SystrayEnvironment
): Promise<SystrayItem[]> {
  const admitted: SystrayItem[] = [];

  for (const [key, item] of entries) {
    if (item.requiresApp && !env.hasApp?.(item.requiresApp)) continue;
    if (typeof item.isDisplayed === "function") {
      const display = await item.isDisplayed(env);
      if (!display) continue;
    }
    admitted.push({ key, ...item });
  }

  return admitted.reverse();
}

export interface SystrayHandle {
  dispose(): void;
  update(entries: readonly (readonly [string, SystrayItem])[]): Promise<void>;
}

export async function renderSystray(
  container: HTMLElement,
  entries: readonly (readonly [string, SystrayItem])[],
  env: SystrayEnvironment
): Promise<SystrayHandle> {
  const disposables: (() => void)[] = [];

  async function populate(currentEntries: readonly (readonly [string, SystrayItem])[]): Promise<void> {
    for (const d of disposables) d();
    disposables.length = 0;
    container.replaceChildren();

    const items = await prepareSystrayItems(currentEntries, env);
    for (const item of items) {
      if (typeof item.render === "function") {
        const handle = item.render(env);
        disposables.push(handle.dispose);
        container.append(handle.node);
      }
    }
  }

  await populate(entries);

  return {
    dispose: () => {
      for (const d of disposables) d();
      disposables.length = 0;
      container.replaceChildren();
    },
    update: async (newEntries: readonly (readonly [string, SystrayItem])[]) => {
      await populate(newEntries);
    }
  };
}
