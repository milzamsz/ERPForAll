/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import { columnFilter } from "../src/client/list-filter.js";
import type { Field } from "../src/client/metadata.js";
import { PopoverService } from "../src/client/popover.js";
import { SearchModel } from "../src/client/search/search-model.js";
import { createSearchBar } from "../src/client/search/search-bar.js";

const fields = new Map<string, Field>();
for (const kind of ["char", "date", "datetime", "monetary"] as const) fields.set(kind, {
  name: kind, label: kind, kind, required: false, readonly: false, relationField: null, selection: null, relation: null
});
const model = () => new SearchModel({ model: "test.order", fields, initialDomain: [["company_id", "=", 7]] });

test("column filters join action domain, local days and currency comparisons, survive reload and leave through chips", () => {
  const search = model(), apply = vi.fn(), bar = createSearchBar(search, apply);
  const host = document.createElement("div"); document.body.append(host);
  const popovers = new PopoverService(host);
  try {
    host.append(bar.element);
    const add = (name: string, value: string, to?: string, operator?: string) => {
      const trigger = columnFilter(fields.get(name)!, search, popovers, {
        tz: "Asia/Jakarta", lang: "id_ID", date_format: "%d/%m/%Y", time_format: "%H:%M:%S"
      }, { decimal_point: ",", thousands_sep: ".", grouping: [3, 0] }, apply)!;
      host.append(trigger); trigger.click();
      const form = host.querySelector<HTMLFormElement>(".list-input-panel")!;
      const inputs = form.querySelectorAll("input");
      inputs[0]!.value = value;
      if (to) inputs[1]!.value = to;
      if (operator) form.querySelector("select")!.value = operator;
      form.requestSubmit();
      expect(host.querySelector(".list-input-panel")).toBeNull();
    };
    add("char", "Contoh");
    add("date", "2026-01-01", "2026-01-31");
    add("datetime", "2026-01-01", "2026-01-31");
    add("monetary", "25.000,50", undefined, ">");
    expect(search.getDomain()).toEqual([["company_id", "=", 7], ["char", "ilike", "Contoh"], ["date", ">=", "2026-01-01"],
      ["date", "<=", "2026-01-31"], ["datetime", ">=", "2025-12-31 17:00:00"], ["datetime", "<=", "2026-01-31 16:59:59"], ["monetary", ">", 25000.5]]);
    expect(apply).toHaveBeenCalledTimes(4);
    const params = new URLSearchParams(); search.serializeToUrlParams(params);
    const restored = model(); restored.loadFromUrlParams(params);
    expect(restored.getDomain()).toEqual(search.getDomain());
    const chips = bar.element.querySelectorAll<HTMLButtonElement>(".chip-remove-btn");
    expect(chips).toHaveLength(6);
    chips[0]!.click(); expect(search.getDomain()).not.toContainEqual(["char", "ilike", "Contoh"]);
  } finally { bar.dispose(); popovers.dispose(); host.remove(); }
});

test("both date bounds are refused together when the search has only one slot left", () => {
  const search = model();
  for (let i = 0; i < 31; i++) search.addCustomFilter("char", "ilike", String(i));
  const domain = search.getDomain();
  expect(() => search.addCustomFilters("date", [{ operator: ">=", value: "2026-01-01" }, { operator: "<=", value: "2026-02-01" }])).toThrow(/32 facets/);
  expect(search.getDomain()).toEqual(domain);
});
