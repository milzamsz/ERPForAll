/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/**
 * Standalone fullscreen & PWA lifecycle helper for POS Web Neon (`point_of_sale` & `pos_restaurant`).
 * - Toggles full-viewport standalone mode (`html[data-pos-standalone="true"]`), hiding ERP chrome
 * - Injects a scoped Web App Manifest (`display: "standalone"`) and mobile web-app meta tags
 * - Captures `beforeinstallprompt` so cashiers can install POS as a standalone desktop/tablet PWA
 * - Provides browser Fullscreen API toggle and guarantees complete cleanup on `dispose()`
 */

interface BeforeInstallPromptEvent extends Event {
  prompt(): Promise<void>;
  readonly userChoice: Promise<{ outcome: "accepted" | "dismissed" }>;
}

export interface PosStandaloneController {
  setStandalone(active: boolean): void;
  isStandalone(): boolean;
  isFullscreen(): boolean;
  toggleFullscreen(): Promise<void>;
  canInstall(): boolean;
  promptInstall(): Promise<boolean>;
  dispose(): void;
}

const activeStandaloneOwners = new Set<symbol>();

function syncStandaloneDom(): void {
  if (typeof document === "undefined") return;
  if (activeStandaloneOwners.size > 0) {
    document.documentElement.dataset["posStandalone"] = "true";
    document.body.dataset["posStandalone"] = "true";
  } else {
    delete document.documentElement.dataset["posStandalone"];
    delete document.body.dataset["posStandalone"];
  }
}

export function createPosStandaloneController(options: {
  readonly appName: string;
  readonly surface?: "pos" | "restaurant";
  readonly shortName: string;
  readonly onChange?: () => void;
}): PosStandaloneController {
  const ownerId = Symbol(options.shortName);
  let standalone = false;
  let disposed = false;
  let ownsFullscreen = false;
  let requesting = false;
  let screenLock: WakeLockSentinel | null = null;
  let deferredInstall: BeforeInstallPromptEvent | null = null;
  let manifestLink: HTMLLinkElement | null = null;
  const injectedMetas: HTMLMetaElement[] = [];

  const canUseDom = typeof document !== "undefined" && typeof window !== "undefined";

  if (canUseDom) {
    // Inject PWA manifest + mobile standalone metadata while POS is active
    try {
      // Keep the terminal's install identity separate from the workspace. Only the
      // action address is a launch target; current record, company and query stay in this tab.
      const action = window.location.pathname.split("/")[2] ?? "";
      const start = window.location.pathname.startsWith("/erp/") && /^(?:[a-z0-9]+-)+[0-9]+$/.test(action)
        ? "/erp/" + action : "/erp";
      const query = new URLSearchParams({ surface: options.surface ?? "pos", start });
      manifestLink = document.createElement("link");
      manifestLink.rel = "manifest";
      manifestLink.href = "/erp/manifest.webmanifest?" + query.toString();
      manifestLink.title = options.appName;
      manifestLink.dataset["posPwa"] = "true";
      // Browsers use the first manifest. Removing it on dispose restores the shell's manifest.
      document.head.prepend(manifestLink);

      const addMeta = (name: string, content: string) => {
        const meta = document.createElement("meta");
        meta.name = name;
        meta.content = content;
        meta.dataset["posPwa"] = "true";
        document.head.append(meta);
        injectedMetas.push(meta);
      };
      addMeta("mobile-web-app-capable", "yes");
      addMeta("apple-mobile-web-app-capable", "yes");
      addMeta("apple-mobile-web-app-status-bar-style", "black-translucent");
      addMeta("apple-mobile-web-app-title", options.shortName);
    } catch {
      // Ignore in restricted DOM test environments
    }
  }

  const onBeforeInstall = (event: Event) => {
    event.preventDefault();
    deferredInstall = event as BeforeInstallPromptEvent;
    options.onChange?.();
  };

  // Keep a dedicated till awake while foregrounded. Browser and battery policies take priority.
  const needsScreen = () => canUseDom && !disposed && standalone && document.visibilityState === "visible"
    && (!!document.fullscreenElement || !!window.matchMedia?.("(display-mode: standalone)").matches);
  const releaseScreen = () => {
    const lock = screenLock;
    screenLock = null;
    if (lock) void lock.release().catch(() => {});
  };
  const syncScreen = () => {
    if (!needsScreen()) { releaseScreen(); return; }
    if (requesting || screenLock || !navigator.wakeLock) return;
    requesting = true;
    void navigator.wakeLock.request("screen").then(lock => {
      screenLock = lock;
      lock.addEventListener("release", () => { if (screenLock === lock) screenLock = null; }, { once: true });
      if (!needsScreen()) releaseScreen();
    }).catch(() => {}).finally(() => { requesting = false; });
  };
  const onInstalled = () => {
    deferredInstall = null;
    options.onChange?.();
  };
  const onFullscreenChange = () => {
    if (!document.fullscreenElement) ownsFullscreen = false;
    syncScreen();
    options.onChange?.();
  };

  if (canUseDom) {
    window.addEventListener("beforeinstallprompt", onBeforeInstall);
    window.addEventListener("appinstalled", onInstalled);
    document.addEventListener("visibilitychange", syncScreen);
    document.addEventListener("fullscreenchange", onFullscreenChange);
  }

  return {
    setStandalone(active: boolean): void {
      if (disposed || active === standalone) return;
      standalone = active;
      syncScreen();
      if (canUseDom) {
        if (active) activeStandaloneOwners.add(ownerId);
        else activeStandaloneOwners.delete(ownerId);
        syncStandaloneDom();
      }
    },

    isStandalone(): boolean {
      return standalone;
    },

    isFullscreen(): boolean {
      if (!canUseDom) return false;
      return Boolean(document.fullscreenElement);
    },

    async toggleFullscreen(): Promise<void> {
      if (!canUseDom) return;
      try {
        if (document.fullscreenElement) {
          await document.exitFullscreen?.();
        } else {
          if (document.documentElement.requestFullscreen) {
            await document.documentElement.requestFullscreen({ navigationUI: "hide" });
            ownsFullscreen = document.fullscreenElement === document.documentElement;
          }
        }
      } catch {
        // Browser may deny fullscreen outside user gesture or in headless mode
      }
      options.onChange?.();
    },

    canInstall(): boolean {
      return deferredInstall !== null;
    },

    async promptInstall(): Promise<boolean> {
      const prompt = deferredInstall;
      if (!prompt || disposed) return false;
      deferredInstall = null;
      try {
        await prompt.prompt();
        return (await prompt.userChoice).outcome === "accepted";
      } catch {
        return false;
      } finally {
        if (!disposed) options.onChange?.();
      }
    },

    dispose(): void {
      disposed = true;
      releaseScreen();
      if (canUseDom) {
        activeStandaloneOwners.delete(ownerId);
        syncStandaloneDom();
        window.removeEventListener("beforeinstallprompt", onBeforeInstall);
        document.removeEventListener("fullscreenchange", onFullscreenChange);
        window.removeEventListener("appinstalled", onInstalled);
        document.removeEventListener("visibilitychange", syncScreen);
        if (ownsFullscreen && activeStandaloneOwners.size === 0 && document.fullscreenElement === document.documentElement) {
          void document.exitFullscreen?.().catch(() => {});
        }
        manifestLink?.remove();
        for (const meta of injectedMetas) meta.remove();
      }
      standalone = false;
      deferredInstall = null;
      manifestLink = null;
    },
  };
}
