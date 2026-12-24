/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { expect, test } from "vitest";
import { knownMenuIcon, menuIcon } from "../src/client/icons.js";

const read = (file: string) => readFileSync(resolve(process.cwd(), "../addons", file), "utf8");
function xml(file: string) {
  const view = new DOMParser().parseFromString(read(file), "application/xml");
  expect(view.querySelector("parsererror")).toBeNull();
  return view;
}

test.each([
  ["hr_recruitment", "views/menus"],
  ["report_designer", "views/designer"],
  ["reporting", "data/reporting_menus"],
  ["view_editor", "views/designer"],
  ["mass_mailing", "views/mailing"],
  ["link_tracker", "views/links"],
  ["survey", "views/results"],
  ["erx", "views/execution"],
])("%s has its own app tile in the base asset bundle", (addon, file) => {
  const view = xml(`${addon}/${file}.xml`);
  const value = view.querySelector("menuitem:not([parent])")!.getAttribute("web_icon");
  const path = `static/description/icons/${addon}.svg`;
  expect(value).toBe("base," + path);
  expect(menuIcon(value).getAttribute("src")).toBe("/base/" + path);
  expect(JSON.parse(read("base/static/dist/manifest.json")).static_files).toContain(path);
  expect(xml("base/" + path).documentElement.localName).toBe("svg");
});

test("the Dividends branch and all four actions use distinct shipped glyphs", () => {
  const menus = ["dividends", "distribution"].flatMap(file => {
    const view = xml(`account_dividend/views/${file}.xml`);
    return [...view.querySelectorAll("menuitem")].map(menu => {
      const id = menu.getAttribute("id");
      const field = view.querySelector(`record[model="ir.ui.menu"][id="${id}"] > field[name="web_icon"]`);
      return knownMenuIcon(field?.textContent);
    });
  });
  expect(menus).toHaveLength(5);
  expect(menus).not.toContain(null);
  expect(new Set(menus).size).toBe(menus.length);
  expect(read("account_dividend/manifest.toml")).toContain(`icon = "lucide:${menus[0]}"`);
});

test("each Recruitment submenu declares a distinct, shipped glyph", () => {
  const view = xml("hr_recruitment/views/menus.xml");
  const menus = [...view.querySelectorAll("menuitem[parent]")];
  expect(menus.length).toBeGreaterThanOrEqual(4);
  const icons = menus.map(menu => {
    const id = menu.getAttribute("id");
    const field = view.querySelector(`record[model="ir.ui.menu"][id="${id}"] > field[name="web_icon"]`);
    return knownMenuIcon(field?.textContent);
  });
  expect(icons).not.toContain(null);
  expect(new Set(icons).size).toBe(menus.length);
});
