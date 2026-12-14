/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import { describeViews } from "../src/client/metadata.js";
import { setClientLanguage } from "../src/client/translate.js";
import { mountPeriodGrid } from "../src/client/period-grid.js";
import type { RpcClient } from "../src/client/transport.js";

function view(edit = true, model = "budget.forecast", withUnit = false, multi = false, money = false) {
  const column = (type: string, label: string) => ({
    type, label, required: true, readonly: false, relation: null, relation_field: null, selection: null,
  });
  const field = (name: string) => ({model, name});
  const node = {kind:"grid", row:field("product"), scope:field("site"), period:field("week"), measure:field("qty"), edit, ...(withUnit && {unit:field("unit")}),
    ...(multi && {interval:"week",lines:[field("opening"),field("qty"),field("ending")],available:field("available")})};
  return describeViews({wire_major:1, registry_version:"r", description_version:"d", model, notices:[],
    fields:{[model]:{product:column("char","Product"),site:column("char","Site"),week:column("date","Week"),qty:column(money ? "monetary" : "float","Units"), ...(multi && {opening:{...column("float","Opening stock"),readonly:true},
      ending:{...column("float","Closing stock"),readonly:true},available:{...column("boolean","Projection available"),readonly:true}}), ...(withUnit && {unit:{...column("many2one","Unit"),relation: money ? "res.currency" : "uom.uom"}})}},
    views:[{identity:{kind:"stored",id:45},type:"grid",renderer:"web.grid",schema_major:1,root:0,nodes:[node]}],
  }, model, "r").views.get("grid")!;
}
const first = {id:2, product:"Gasket", site:"Jakarta", week:"2026-12-07", qty:"1.375"};
type Options = Partial<Pick<Parameters<typeof mountPeriodGrid>[0], "emptyHelp" | "filtered" | "locale" | "context">>;
function mount(records: unknown[], edit = true, model = "budget.forecast", options: Options = {}, withUnit = false, multi = false) {
  const call = vi.fn<RpcClient["call"]>().mockResolvedValueOnce({records,length:records.length});
  let pending: Promise<void> = Promise.resolve();
  const grid = mountPeriodGrid({rpc:{call},view:view(edit, model, withUnit, multi),model,domain:()=>[],context:{},...options,
    run:task=>{pending=task();}});
  return {grid,call,done:()=>pending};
}

test("each site has an independent cell and decimal changes carry the original value", async () => {
  const {grid,call,done} = mount([first, {...first,id:3,site:"Bandung",qty:"2.5"}]);
  await grid.reload();
  const inputs = grid.element.querySelectorAll("input");
  expect(inputs).toHaveLength(2);
  expect(inputs[0]!.getAttribute("aria-label")).toContain("Jakarta");
  call.mockResolvedValueOnce([{id:2,qty:"2.125"}]);
  inputs[0]!.value="2.125";
  inputs[0]!.dispatchEvent(new Event("change"));
  await done();
  expect(call).toHaveBeenLastCalledWith("budget.forecast","web_save",{
    ids:[2],vals:{qty:"2.125"},expected:{qty:"1.375"},specification:{qty:{}},context:{},
  },{write:true});
  expect(inputs[1]!.value).toBe("2.5");
});

test("read-only models retain their values and duplicates fail visibly", async () => {
  const {grid} = mount([first],false,"mrp.forecast");
  await grid.reload();
  expect(grid.element.querySelector("input")).toBeNull();
  expect(grid.element.textContent).toContain("1.375");
  await expect(mount([first,{...first,id:9}]).grid.reload()).rejects.toThrow(/Multiple records/);
});

test("a rejected write retains the original comparison and refresh retrieves the winning edit", async () => {
  const {grid,call,done}=mount([first]);
  await grid.reload();
  const input=grid.element.querySelector("input")!;
  input.value="8";
  call.mockRejectedValueOnce(new Error("Changed by another planner"));
  input.dispatchEvent(new Event("change"));
  await expect(done()).rejects.toThrow(/another planner/);
  expect(input.getAttribute("aria-invalid")).toBe("true");
  call.mockResolvedValueOnce({records:[{...first,qty:7}],length:1});
  await grid.reload();
  expect(grid.element.querySelector("input")?.value).toBe("7");
});

test("an empty grid shows setup guidance and a filtered grid shows search guidance", async () => {
  let filtered = false;
  const {grid,call} = mount([], true, "budget.forecast", {filtered: () => filtered, emptyHelp: "Open the budget plan to create periods."});
  await grid.reload();
  expect(grid.element.querySelector(".period-grid-empty h2")?.textContent).toBe("No periods yet");
  expect(grid.element.textContent).toContain("Open the budget plan");
  expect(grid.element.querySelector(".pager")).toBeNull();
  expect(grid.element.querySelector("table")).toBeNull();
  filtered = true;
  call.mockResolvedValueOnce({records:[],length:0});
  await grid.reload();
  expect(grid.element.querySelector(".period-grid-empty")?.textContent).toContain("No matching records");
  expect(grid.element.textContent).not.toContain("Open the budget plan");
  expect(grid.element.textContent).not.toMatch(/Previous|Next/);
});

test("scope groups are named once and localized date columns keep missing values distinct from stored zero", async () => {
  const {grid} = mount([first, {...first,id:3,product:"Seal",week:"2027-01-04",qty:0},
    {...first,id:4,site:"Bandung"}], true, "budget.forecast", {locale:"id-ID"});
  await grid.reload();
  const table = grid.element.querySelector("table")!;
  expect([...table.querySelectorAll('[scope="rowgroup"]')].map(node=>node.textContent)).toEqual(["SiteJakarta","SiteBandung"]);
  expect(table.tBodies).toHaveLength(2);
  expect([...table.querySelectorAll('[scope="colgroup"]')].map(node=>node.textContent)).toEqual(["Desember 2026","Januari 2027"]);
  expect(table.querySelector<HTMLTimeElement>('time[datetime="2027-01-04"]')?.title).toContain("4 Januari 2027");
  expect(table.querySelectorAll(".period-grid-missing")).toHaveLength(3);
  expect([...table.querySelectorAll("input")].map(node=>node.value)).toContain("0");
  expect(grid.element.querySelector(".pager")).toBeNull();
  expect(grid.element.querySelector(".period-grid-scroll")?.getAttribute("tabindex")).toBe("0");
});

test("row units are taken from the declared relation and ambiguous quantity labels are refused", async () => {
  const kg = {id:10,display_name:"kg"}, litre = {id:12,display_name:"L"};
  const {grid,call} = mount([{...first,unit:kg},{...first,id:3,product:"Paint",unit:litre}],true,"budget.forecast",{},true);
  await grid.reload();
  expect([...grid.element.querySelectorAll(".period-grid-unit")].map(node=>node.textContent)).toEqual(["kg","L"]);
  expect(grid.element.querySelector("input")?.getAttribute("aria-label")).toContain("kg");
  const spec = (call.mock.calls[0]![2] as {specification: Record<string, unknown>}).specification;
  expect(spec["unit"]).toEqual({fields:{display_name:{}}});
  call.mockResolvedValueOnce({records:[{...first,unit:kg},{...first,id:5,week:"2026-12-14",unit:litre}],length:2});
  await expect(grid.reload()).rejects.toThrow(/different units/);
});

test("only multi-page grids show the native pager and a shrinking result restores the last valid page", async () => {
  const {grid,call,done} = mount([]);
  call.mockReset().mockResolvedValueOnce({records:[first],length:97});
  await grid.reload();
  expect(grid.element.querySelector(".pager-count")?.textContent).toBe("1-96 / 97");
  call.mockResolvedValueOnce({records:[{...first,id:100}],length:97});
  grid.element.querySelector<HTMLButtonElement>('[aria-label="Next page"]')!.click();
  await done();
  expect(call.mock.calls.at(-1)?.[2]).toMatchObject({offset:96});
  expect(grid.element.querySelector(".pager-count")?.textContent).toBe("97-97 / 97");
  call.mockResolvedValueOnce({records:[],length:0}).mockResolvedValueOnce({records:[],length:0});
  grid.element.querySelector<HTMLButtonElement>(".period-grid-refresh")!.click();
  await done();
  expect(call.mock.calls.at(-1)?.[2]).toMatchObject({offset:0});
  expect(grid.element.querySelector(".pager")).toBeNull();
});

test("arrow navigation crosses a scope heading and Escape restores the displayed value", async () => {
  const {grid} = mount([first,{...first,id:9,site:"Bandung"}]);
  document.body.append(grid.element);
  try {
    await grid.reload();
    const [origin,destination] = grid.element.querySelectorAll("input");
    origin!.focus();
    origin!.dispatchEvent(new KeyboardEvent("keydown",{key:"ArrowDown",bubbles:true}));
    expect(document.activeElement).toBe(destination);
    destination!.value = "22";
    destination!.dispatchEvent(new KeyboardEvent("keydown",{key:"Escape",bubbles:true}));
    expect(destination!.value).toBe("1.375");
  } finally { grid.dispose(); grid.element.remove(); }
});

test("a weekly schedule anchors product quantity units and aligns labelled metrics across an ISO year boundary", async () => {
  const model = "budget.forecast", unit = {id:10,display_name:"kg"};
  const {grid} = mount([{...first,week:"2026-12-28",unit,opening:9,ending:-2,available:true},
    {...first,id:3,week:"2027-01-04",unit,opening:-2,ending:3,available:true}],
    true,model,{locale:"en-GB"},true,true);
  await grid.reload();
  const table = grid.element.querySelector("table")!;
  expect([...table.querySelectorAll("thead time")].map(node=>node.textContent)).toEqual(["Week 53","Week 1"]);
  expect(table.querySelector(".period-grid-week-range")?.textContent).toMatch(/28 Dec.*3 Jan/);
  expect([...table.querySelectorAll("tbody .period-grid-line-heading")].map(node=>node.textContent)).toEqual(["Opening stock","Units","Closing stock"]);
  expect(table.querySelector(".period-grid-row")?.getAttribute("rowspan")).toBe("3");
  expect(table.querySelectorAll("input")).toHaveLength(2);
  expect(table.querySelector(".period-grid-closing .period-grid-negative")?.textContent).toBe("-2");
  expect(table.querySelector(".period-grid-week-range")?.textContent).not.toBe("");
  const headers = table.querySelector(".period-grid-closing td")!.getAttribute("headers")!.split(" ");
  expect(headers.map(id=>table.querySelector("#"+id)?.textContent)).toEqual([
    "SiteJakarta","Gasketkg","Closing stock",expect.stringContaining("Week 53")]);
});

test("editing one period refreshes later balances in place while the next forecast stays focused", async () => {
  const {grid,call,done} = mount([{...first,opening:9,ending:7,available:true},
    {...first,id:3,week:"2026-12-14",opening:7,ending:4,available:true}],
    true,"budget.forecast",{context:{allowed_company_ids:[15]}},false,true);
  document.body.append(grid.element);
  try {
    await grid.reload();
    const [before,after] = grid.element.querySelectorAll("input");
    call.mockResolvedValueOnce([{id:2,qty:"5"}]).mockResolvedValueOnce([
      {id:2,opening:9,ending:4,available:true},{id:3,opening:4,ending:1,available:true}]);
    before!.value = "5";
    before!.dispatchEvent(new Event("change"));
    after!.focus();
    await done();
    expect(call.mock.calls.at(-1)).toEqual(["budget.forecast","web_read",{
      ids:[2,3],specification:{opening:{},ending:{},available:{}},context:{allowed_company_ids:[15]}}]);
    expect([...grid.element.querySelectorAll(".period-grid-closing td")].map(node=>node.textContent)).toEqual(["4","1"]);
    expect(document.activeElement).toBe(after);
  } finally { grid.dispose(); grid.element.remove(); }
});

test("an unavailable historical projection keeps its demand editable and labels derived cells as unavailable", async () => {
  const {grid} = mount([{...first,available:false,opening:0,ending:0}],
    true,"budget.forecast",{},false,true);
  await grid.reload();
  expect(grid.element.querySelector("input")?.value).toBe("1.375");
  expect(grid.element.querySelectorAll('[aria-label="Projection unavailable for this period"]')).toHaveLength(2);
  expect(grid.element.querySelector(".period-grid-closing td")?.textContent).toBe("—");
});

test("a late projection from a previous result set cannot overwrite the new search", async () => {
  const {grid,call,done} = mount([{...first,opening:9,ending:7,available:true}],
    true,"budget.forecast",{},false,true);
  await grid.reload();
  let finish!: (records: unknown) => void;
  call.mockResolvedValueOnce([{id:2,qty:"5"}]).mockImplementationOnce(() => new Promise(resolve=>{finish=resolve;}));
  const input = grid.element.querySelector("input")!;
  input.value = "5";
  input.dispatchEvent(new Event("change"));
  await vi.waitFor(()=>expect(finish).toBeTypeOf("function"));
  call.mockResolvedValueOnce({length:1,records:[{...first,id:17,site:"Medan",qty:2,opening:4,ending:2,available:true}]});
  await grid.reload();
  finish([{id:2,opening:9,ending:-90,available:true}]);
  await done();
  expect(grid.element.querySelector(".period-grid-closing td")?.textContent).toBe("2");
  expect(grid.element.querySelector(".period-grid-scope")?.textContent).toContain("Medan");
});

test("the Indonesian catalog translates grid states, period headers and unavailable measures", async () => {
  try {
    setClientLanguage("id_ID");
    const {grid,call} = mount([], true, "budget.forecast", {locale:"id-ID"},false,true);
    await grid.reload();
    expect(grid.element.querySelector(".period-grid-empty h2")?.textContent).toBe("Belum ada periode");
    expect(grid.element.querySelector(".period-grid-refresh")?.getAttribute("aria-label")).toBe("Muat Ulang");
    call.mockResolvedValueOnce({length:1,records:[{...first,opening:0,ending:0,available:false}]});
    await grid.reload();
    expect(grid.element.querySelector("time")?.textContent).toBe("Minggu 50");
    expect(grid.element.querySelector(".period-grid-line-heading")?.textContent).toBe("Ukuran");
    expect(grid.element.querySelector('[title="Proyeksi tidak tersedia untuk periode ini"]')).not.toBeNull();
  } finally {
    setClientLanguage("en_US");
  }
});

test("monetary grids need a currency and cannot edit the target inline", () => {
  expect(view(false, "crm.quota", true, false, true).nodes[0]).toMatchObject({
    edit: false, unit: {relation: "res.currency"}, measure: {kind: "monetary"},
  });
  expect(() => view(true, "crm.quota", true, false, true)).toThrow();
  expect(() => view(false, "crm.quota", false, false, true)).toThrow();
});
