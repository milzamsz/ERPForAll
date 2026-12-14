/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import { positions, serializePlan, placeTables } from "../src/floor.js";

const tables = [1, 2, 3].map(id => ({ id, name: "Table " + id, seats: 4 }));

test("migrate old slots, preserve aisles, ignore removed tables, fill gaps and round-trip geometry", () => {
  const plan = positions(tables, "[[2,5],[1,0],[9,1]]");
  expect(plan.get(1)).toMatchObject({x: 28, y: 16});
  expect(plan.get(2)).toMatchObject({x: 28, y: 184});
  expect(plan.get(3)).toMatchObject({x: 220, y: 16});
  expect(plan.has(9)).toBe(false);
  expect(positions(tables, serializePlan(plan))).toEqual(plan);
  expect(positions([{...tables[0]!,seats:8}], serializePlan(plan)).get(1)).toMatchObject({shape:"round", seats:8});
});

test.each(["[[1,4],[2,4]]","[[1,600]]","[[1,0,0,120,180,2]]","[[1,-1,0,120,120,0]]",
  "[[1,0,0,800,140,0]]","[[1,0,0,160,140,5]]","[[1,0,0,160,140,1.5]]","[[1,0,0,160,140,3],[2,0]]"])(
  "reject malformed and overlapping positions %s", saved => expect(() => positions(tables, saved)).toThrow());

function setup() {
  const grid = document.createElement("div");
  const panel = document.createElement("div");
  const nodes = new Map(tables.map(table => [table.id, document.createElement("button")]));
  const plan = positions(tables, "");
  const reset = document.createElement("button");
  placeTables(grid, nodes, plan, tables, panel, vi.fn(), reset);
  const node = nodes.get(1)!;
  node.setPointerCapture = vi.fn();
  const pointer = (name: string, x: number, y: number, target: Element = node) =>
    target.dispatchEvent(new PointerEvent(name, { pointerType:"touch", isPrimary:true, pointerId:1, clientX:x, clientY:y, bubbles:true }));
  return { panel, plan, node, pointer, grid, reset };
}

test("tap a destination at reduced zoom, then reset and undo without losing capacity", () => {
  const { plan, panel, grid, reset } = setup();
  Object.defineProperty(grid, "offsetWidth", { value: 960 });
  grid.getBoundingClientRect = () => new DOMRect(10, 20, 720, 420);
  grid.dispatchEvent(new MouseEvent("click", { detail: 1, clientX: 280, clientY: 260 }));
  const seats = panel.querySelector<HTMLInputElement>('input[max="1000"]')!;
  seats.value = "6";
  seats.dispatchEvent(new Event("change"));
  const before = serializePlan(plan);
  expect(plan.get(1)).toMatchObject({ x: 292, y: 252, seats: 6 });
  reset.click();
  expect(plan.get(1)).toMatchObject({ x: 12, y: 16, seats: 6 });
  panel.querySelector("button")!.click();
  expect(serializePlan(plan)).toBe(before);
  expect(plan.get(1)?.seats).toBe(6);
});

test("drag to arbitrary coordinates, reject collisions, cancel cleanly and undo", () => {
  const { panel, plan, pointer } = setup();
  pointer("pointerdown", 50, 30); pointer("pointermove", 94, 53); pointer("pointercancel", 94, 53);
  expect(plan.get(1)).toMatchObject({x:28, y:16});
  pointer("pointerdown", 50, 30); pointer("pointermove", 242, 30); pointer("pointerup", 242, 30);
  expect(plan.get(1)).toMatchObject({x:28, y:16});
  expect(panel.querySelector('[role="status"]')!.textContent).toContain("space");
  pointer("pointerdown", 50, 30); pointer("pointermove", 94, 253);
  expect(plan.get(1)).toMatchObject({x:28, y:16});
  pointer("pointerup", 94, 253);
  expect(plan.get(1)).toMatchObject({x:72,y:239});
  panel.querySelector("button")!.click();
  expect(plan.get(1)).toMatchObject({x:28,y:16});
});

test("corner resizing, shape, seating, keyboard movement and grid snap are independent", () => {
  const { panel, plan, node, pointer } = setup();
  const select = panel.querySelector("select")!;
  select.value = "oval"; select.dispatchEvent(new Event("change"));
  pointer("pointerdown", 150, 120, node.querySelector(".pos-resize-handle")!);
  pointer("pointermove", 128, 164); pointer("pointerup", 128, 164);
  expect(plan.get(1)).toMatchObject({shape:"oval",width:146,height:180});
  const seats = panel.querySelector<HTMLInputElement>('input[max="1000"]')!;
  for (const value of ["7","0","1001","3.5"]) {
    seats.value = value; seats.dispatchEvent(new Event("change"));
    expect(plan.get(1)?.seats).toBe(7);
  }
  node.dispatchEvent(new KeyboardEvent("keydown", {key:"ArrowLeft",shiftKey:true}));
  expect(plan.get(1)?.x).toBe(27);
  panel.querySelector<HTMLInputElement>('input[type="checkbox"]')!.checked = true;
  pointer("pointerdown", 27, 16); pointer("pointermove", 41, 65); pointer("pointerup", 41, 65);
  expect(plan.get(1)).toMatchObject({x:48, y:64});
});
