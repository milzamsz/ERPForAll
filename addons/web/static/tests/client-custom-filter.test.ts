/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import type { Field } from "../src/client/metadata.js";
import { customFilterForm } from "../src/client/search/custom-filter-form.js";
import { SearchModel } from "../src/client/search/search-model.js";

const kinds = ["char", "text", "integer", "float", "monetary", "date", "datetime", "selection",
  "boolean", "many2one", "one2many", "many2many"] as const;
function model(debug = false): SearchModel {
  const fields = new Map<string, Field>();
  for (const kind of kinds) fields.set(kind, {
    name: kind, kind, label: kind === "many2one" ? "Customer" : kind, required: false, readonly: false,
    relation: kind.includes("many") ? "res.partner" : null, relationField: null,
    selection: kind === "selection" ? [["0", "Low"], ["1", "High"]] : null,
  });
  return new SearchModel({ model: "x.order", fields, debug,
    editorLocale: { lang: "en_US", tz: "Asia/Jakarta", date_format: "%m/%d/%Y", time_format: "%H:%M:%S" },
    nameSearch: async (relation, name) => {
      expect(relation).toBe("res.partner");
      return [{ id: name === "Azure" ? 2 : 3, display_name: name }];
    } });
}
function reload(search: SearchModel): SearchModel {
  const params = new URLSearchParams();
  search.serializeToUrlParams(params);
  const restored = model(search.debug);
  expect(restored.loadFromUrlParams(params)).toBe(true);
  expect(restored.getDomain()).toEqual(search.getDomain());
  expect(restored.getFacets().map(f => f.title)).toEqual(search.getFacets().map(f => f.title));
  return restored;
}
function setup(debug = false) {
  const search = model(debug), applied = vi.fn(), form = customFilterForm(search, applied);
  const field = form.querySelector<HTMLSelectElement>(".erp-custom-field-select")!;
  const operator = form.querySelector<HTMLSelectElement>(".erp-custom-op-select")!;
  function change(select: HTMLSelectElement, value: string): void {
    select.value = value;
    select.dispatchEvent(new Event("change"));
  }
  function type(value: string): void {
    const input = form.querySelector("input")!;
    input.value = value;
    input.dispatchEvent(new Event("input"));
  }
  function submit(): void { form.dispatchEvent(new Event("submit", { cancelable: true })); }
  return { form, search, applied, type, submit, operator, field: (name: string) => change(field, name), op: (op: string) => change(operator, op) };
}

test("custom filter operators and value controls match each field kind", () => {
  const { form, operator, field, op } = setup();
  const operators = () => [...operator.options].map(option => option.value);
  const equal = ["=", "!="], presence = ["set", "unset"], list = ["in", "not in"], text = ["ilike", "not ilike"];
  for (const kind of ["char", "text"]) { field(kind); expect(operators()).toEqual([...text, ...equal, ...list, ...presence]); }
  field("many2one"); expect(operators()).toEqual([...list, ...equal, ...text, ...presence]);
  for (const kind of ["one2many", "many2many"]) {
    field(kind); expect(operators()).toEqual([...list, ...text, ...presence]);
    op("not ilike"); expect(form.querySelector("input")!.type).toBe("text");
  }
  for (const kind of ["integer", "float", "monetary", "date", "datetime"]) {
    field(kind); expect(operators()).toEqual([...equal, ">", "<", ">=", "<=", ...presence]);
    expect(form.querySelector("input")!.type).toBe(kind === "datetime" ? "datetime-local" : kind === "date" ? "date" : "number");
    op("set"); expect(form.querySelector(".erp-custom-val-input")).toBeNull();
  }
  field("selection"); expect(operators()).toEqual([...equal, ...list, ...presence]);
  op("not in"); expect(form.querySelector("select[multiple]")?.textContent).toBe("LowHigh");
  field("boolean"); expect(operators()).toEqual(equal);
  expect(form.querySelector(".erp-custom-val-input")?.textContent).toBe("YesNo");
  expect(form.querySelector("textarea")).toBeNull();
});

test("record names, empty values, money and local time survive reload with typed operands", async () => {
  const { form, search, field, op, type, submit } = setup();
  field("many2one"); op("in");
  for (const name of ["Azure", "Deco"]) {
    type(name);
    await vi.waitFor(() => expect(form.querySelector(".erp-search-menu-item")?.textContent).toBe(name));
    form.querySelector<HTMLButtonElement>(".erp-search-menu-item")!.click();
  }
  submit();
  expect(search.getFacets()[0]?.title).toBe("Customer is in Azure, Deco");
  field("text"); op("unset"); submit();
  field("monetary"); op(">"); type("105.25"); submit();
  field("datetime"); type("2026-02-12T08:30"); submit();
  expect(reload(search).getDomain()).toEqual([["many2one", "in", [2, 3]], ["text", "=", false],
    ["monetary", ">", 105.25], ["datetime", "=", "2026-02-12 01:30:00"]]);
});

test("developer preview and hand-edited domains share field validation, URL and favorite handling", async () => {
  const { form, search, applied, type, submit } = setup(true);
  const box = form.querySelector("textarea")!;
  type("Azure");
  expect(box.value).toBe('[["char", "ilike", "Azure"]]');
  box.value = '[("id", "in", [2, 3, 4])]'; submit();
  const ids = [["id", "in", [2, 3, 4]]];
  for (const value of ['["|", ("char", "=", "a")]', '[("denied", "=", 1)]', '[("boolean", ">", 0)]', '[("id", "in", [1, "2"])]']) {
    box.value = value; submit();
    expect(form.querySelector('[role="alert"]')?.textContent).toBeTruthy();
    expect(search.getDomain()).toEqual(ids);
    expect(applied).toHaveBeenCalledTimes(1);
  }
  box.value = '["|", ("char", "ilike", "azure"), ("text", "=", False)]'; submit();
  const restored = reload(search);
  const or = ["|", ["char", "ilike", "azure"], ["text", "=", false]];
  expect(restored.getDomain()).toEqual([...ids, ...or]);
  restored.removeFacet(restored.getFacets()[0]!.id);
  expect(restored.getDomain()).toEqual(or);
  restored.addCustomFilter("selection", "in", ["1"]);
  const save = vi.fn(async (draft: import("../src/client/search/types.js").FavoriteDraft) =>
    ({ ...draft, id: "1", isOwn: true, isActive: false, sort: [] }));
  restored.declareFavorites({ load: async () => [], save, remove: async () => {} });
  await restored.loadFavorites();
  await restored.saveFavorite("Query", false, false);
  expect(save.mock.calls[0]![0].domain).toEqual([...or, ["selection", "in", ["1"]]]);
  expect(restored.getDomain()).toEqual([...or, ["selection", "in", ["1"]]]);
});

test("submitting a typed filter or domain twice keeps the address reloadable", () => {
  const search = model(true);
  for (let i = 0; i < 2; i++) {
    search.addCustomFilter("selection", "in", ["1"]);
    search.addCustomDomain('[("id", "in", [2, 3])]');
  }
  expect(reload(search).getFacets()).toHaveLength(2);
});

test("malformed custom filters from the URL leave the existing search intact", () => {
  const search = model();
  search.addCustomFilter("many2many", "not ilike", "Test");
  for (const entry of [{ field: "many2one", operator: ">", value: 1 }, { field: "one2many", operator: "in", value: [0] },
    { field: "text", operator: "set", value: "x" }, { source: '[("denied", "=", 1)]' }]) {
    expect(() => search.loadFromUrlParams(new URLSearchParams({ search_filters: JSON.stringify([entry]) }))).toThrow(/search_filters/);
  }
  expect(reload(search).getDomain()).toEqual([["many2many", "not ilike", "Test"]]);
});
