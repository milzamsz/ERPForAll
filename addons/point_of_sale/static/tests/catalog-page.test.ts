/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test } from "vitest";
import { CatalogPage } from "../src/catalog-page.js";
import { paperPreference } from "../src/devices.js";

test("only one page needs pricing, search resets and reaches the entire assortment", () => {
  const grid = document.createElement("div");
  const products = Array.from({length: 10000}, (_, index) => String(index));
  const pages = new CatalogPage();
  let query = "";
  let visible: readonly string[] = [];
  const render = () => {
    grid.replaceChildren();
    visible = pages.show(grid, products.filter(item => item.includes(query)), query, render);
  };
  render();
  expect(visible).toHaveLength(48);
  grid.querySelectorAll("button")[1]!.click();
  expect(visible[0]).toBe("48");
  query = "9999";
  render();
  expect(visible).toEqual(["9999"]);
  expect(grid.childElementCount).toBe(0);
});

test("printer preference is scoped to the register and company", () => {
  try {
    expect(paperPreference(10, 3, 58)).toBe(58);
    expect(paperPreference(10, 3)).toBe(58);
    expect(paperPreference(10, 4)).toBe(80);
    expect(paperPreference(11, 3)).toBe(80);
  } finally { localStorage.removeItem("pos.paper.v1:10:3"); }
});
