/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test, vi } from "vitest";
import { dashboardKey } from "../src/client/dashboard-layout.js";
import { mountDashboard } from "../src/client/dashboard.js";
import { renderKanbanCards } from "../src/client/kanban.js";

const key = dashboardKey(7, 2, [2], "15", 31)!;
const order = () => [...document.querySelectorAll<HTMLElement>(".kanban-card")].map(card => card.dataset["id"]);
const control = (selector: string) => document.querySelector<HTMLButtonElement>(selector)!;
const click = (label: string) => [...document.querySelectorAll("button")].find(b => b.textContent === label)!.click();
const press = (target: Element, name: string) => target.dispatchEvent(new KeyboardEvent("keydown", { key: name, bubbles: true, cancelable: true }));

function board(ids = [11, 12, 13], layoutKey = key) {
  const open = vi.fn();
  const view = renderKanbanCards({
    layout: { title: undefined, lines: [], footer: [], aside: undefined, accent: undefined },
    layoutKey, records: ids.map(id => ({ id })), open,
    renderField: () => { throw new Error("unexpected field"); },
  });
  document.body.replaceChildren(view.node);
  return { ...view, open };
}

afterEach(() => {
  document.body.replaceChildren();
  vi.restoreAllMocks();
  window.localStorage.removeItem(key);
});

test("dashboard order and width persist only in the selected user and company scope, and keyboard navigation follows the new order", () => {
  const first = board();
  click("Customize");
  control(".dashboard-resize").click();
  press(control(".dashboard-grip"), "End");
  expect(order()).toEqual(["12", "13", "11"]);
  expect(first.open).not.toHaveBeenCalled();
  expect(window.localStorage.getItem(key)).toBeNull();
  click("Save");
  first.dispose();
  const second = board();
  expect(order()).toEqual(["12", "13", "11"]);
  expect(document.querySelector<HTMLElement>(".dashboard-full-row")!.dataset["id"]).toBe("11");
  const initial = document.querySelector<HTMLElement>('.kanban-card[tabindex="0"]')!;
  expect(initial.dataset["id"]).toBe("12");
  press(initial, "ArrowRight");
  expect((document.activeElement as HTMLElement).dataset["id"]).toBe("13");
  press(document.activeElement!, "Enter");
  expect(second.open).toHaveBeenCalledWith(13);
  second.dispose();
  for (const scope of [dashboardKey(8, 2, [2], "15", 31), dashboardKey(7, 1, [1], "15", 31),
    dashboardKey(7, 2, [2, 1], "15", 31), dashboardKey(7, 2, [2], "40", 31), dashboardKey(7, 2, [2], "15", 32)]) {
    const other = board(undefined, scope!);
    expect(order()).toEqual(["11", "12", "13"]);
    other.dispose();
  }
});

test("editing filtered cards keeps the unseen cards in position and ignores old ids outside the current read", () => {
  window.localStorage.setItem(key, JSON.stringify({ order: ["11", "12", "13", "99"], wide: ["12"] }));
  const view = board([11, 13]);
  click("Customize");
  control(".dashboard-later").click();
  click("Save");
  view.dispose();
  const full = board([11, 12, 13, 14]);
  expect(order()).toEqual(["13", "12", "11", "14"]);
  expect(document.querySelector<HTMLElement>(".dashboard-full-row")!.dataset["id"]).toBe("12");
  click("Customize");
  click("Reset layout");
  click("Cancel");
  expect(order()).toEqual(["13", "12", "11", "14"]);
  click("Customize");
  click("Reset layout");
  click("Save");
  expect(order()).toEqual(["11", "12", "13", "14"]);
  expect(document.querySelector(".dashboard-full-row")).toBeNull();
  expect(window.localStorage.getItem(key)).toBeNull();
  full.dispose();
});

test("pointer drag drops onto a card, ignores other pointers and cancels cleanly", () => {
  const view = board();
  click("Customize");
  const handle = control(".dashboard-grip");
  const target = document.querySelectorAll<HTMLElement>(".dashboard-layout-tile")[2]!;
  const capture = vi.fn();
  Object.defineProperty(handle, "setPointerCapture", { value: capture });
  const previous = Object.getOwnPropertyDescriptor(document, "elementFromPoint");
  Object.defineProperty(document, "elementFromPoint", { configurable: true, value: () => target });
  const send = (type: string, pointerId = 1) => {
    const event = new MouseEvent(type, { button: 0, clientX: 75, clientY: 80, bubbles: true });
    Object.defineProperties(event, { pointerId: { value: pointerId }, isPrimary: { value: true } });
    handle.dispatchEvent(event);
  };
  try {
    send("pointerdown");
    expect(capture).toHaveBeenCalledWith(1);
    send("pointermove", 2);
    expect(target.classList.contains("is-drop")).toBe(false);
    send("pointermove");
    expect(target.classList.contains("is-drop")).toBe(true);
    send("pointercancel");
    expect(target.classList.contains("is-drop")).toBe(false);
    expect(order()).toEqual(["11", "12", "13"]);
    send("pointerdown");
    send("pointermove");
    send("pointerup");
    expect(order()).toEqual(["12", "13", "11"]);
    expect(view.open).not.toHaveBeenCalled();
  } finally {
    if (previous) Object.defineProperty(document, "elementFromPoint", previous);
    else Reflect.deleteProperty(document, "elementFromPoint");
    view.dispose();
  }
});

test("invalid preferences and blocked writes retain a usable session layout", () => {
  window.localStorage.setItem(key, '{"order":["11","11"],"wide":[]}');
  const view = board();
  expect(order()).toEqual(["11", "12", "13"]);
  expect(view.node.textContent).toContain("Could not load");
  vi.spyOn(Storage.prototype, "setItem").mockImplementation(() => { throw new Error("unavailable"); });
  click("Customize");
  control(".dashboard-later").click();
  click("Save");
  expect(order()).toEqual(["12", "11", "13"]);
  expect(view.node.textContent).toContain("Storage unavailable");
  view.dispose();
});

test("reordering a KPI strip preserves its count domains without additional requests", async () => {
  const read = vi.fn(async () => ({
    version: 1, revision: "abc", hidden: false, period: "week",
    periods: [{ id: "week", label: "Week", kind: "rolling", days: 7 }],
    values: ["open", "done"].map(name => ({ name, value: "3", domain: [["state", "=", name]] })),
  }));
  const apply = vi.fn();
  const strip = mountDashboard({
    config: { version: 1, revision: "abc", items: ["open", "done"].map(name => ({ name, kind: "count", label: name, color: null })) },
    read, apply, selected: () => false, layoutKey: key,
  });
  document.body.replaceChildren(strip.element);
  await strip.refresh([]);
  click("Customize");
  control(".dashboard-later").click();
  click("Save");
  control("[data-dashboard-item]").click();
  expect(apply).toHaveBeenCalledWith("done", [["state", "=", "done"]]);
  expect(read).toHaveBeenCalledTimes(1);
  expect(JSON.parse(window.localStorage.getItem(key)!)).toEqual({ order: ["done", "open"], wide: [] });
  strip.dispose();
});
