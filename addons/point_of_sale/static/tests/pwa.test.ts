/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, it, vi } from "vitest";
import { createPosStandaloneController } from "../src/pwa.js";

it("installs the terminal at its own action and restores the workspace manifest on exit", () => {
  const shell = document.createElement("link");
  shell.rel = "manifest";
  shell.href = "/erp/manifest.webmanifest";
  document.head.append(shell);
  const previous = location.href;
  history.replaceState(null, "", "/erp/terminal-12/customer-7?cids=9#private");
  const controller = createPosStandaloneController({ appName: "Restaurant", shortName: "POS", surface: "restaurant" });
  try {
    const url = new URL(document.querySelector<HTMLLinkElement>('link[rel="manifest"]')!.href);
    expect(url.origin).toBe(location.origin);
    expect(url.pathname).toBe("/erp/manifest.webmanifest");
    expect([...url.searchParams]).toEqual([["surface", "restaurant"], ["start", "/erp/terminal-12"]]);
  } finally {
    controller.dispose();
    history.replaceState(null, "", previous);
  }
  expect(document.querySelector('link[rel="manifest"]')).toBe(shell);
  shell.remove();
});

it("consumes the install prompt only once and clears it on external installation", async () => {
  const controller = createPosStandaloneController({appName:"Restaurant",shortName:"POS"});
  try {
    const prompt = vi.fn(async () => {});
    const event = Object.assign(new Event("beforeinstallprompt"), {prompt, userChoice:Promise.resolve({outcome:"accepted"})});
    window.dispatchEvent(event);
    expect(await Promise.all([controller.promptInstall(), controller.promptInstall()])).toEqual([true,false]);
    expect(prompt).toHaveBeenCalledOnce();
    window.dispatchEvent(event);
    window.dispatchEvent(new Event("appinstalled"));
    expect(controller.canInstall()).toBe(false);
  } finally { controller.dispose(); }
});

it("releases a late screen lock when the cashier has left fullscreen", async () => {
  const release = vi.fn(async () => {});
  const lock = Object.assign(new EventTarget(), {release});
  const request = vi.fn(async () => lock);
  const original = Object.getOwnPropertyDescriptor(navigator, "wakeLock");
  Object.defineProperty(navigator,"wakeLock",{configurable:true,value:{request}});
  const previous = Object.getOwnPropertyDescriptor(document, "fullscreenElement");
  Object.defineProperty(document,"fullscreenElement",{configurable:true,value:document.documentElement});
  const controller = createPosStandaloneController({appName:"Restaurant",shortName:"POS"});
  try {
    controller.setStandalone(true);
    controller.setStandalone(true);
    controller.dispose();
    await Promise.resolve();
    expect(request).toHaveBeenCalledOnce();
    expect(release).toHaveBeenCalledOnce();
  } finally {
    if (original) Object.defineProperty(navigator, "wakeLock", original);
    else Reflect.deleteProperty(navigator,"wakeLock");
    if (previous) Object.defineProperty(document, "fullscreenElement", previous);
    else Reflect.deleteProperty(document,"fullscreenElement");
  }
});
