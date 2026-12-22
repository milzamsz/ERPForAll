/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { afterEach, expect, test } from "vitest";
import { setClientLanguage } from "../../../web/static/src/client/translate.js";
import { renderBarChart, renderLineChart } from "../src/canvas/canvas-chart.js";
import { renderSurface } from "../src/surface.js";

afterEach(() => {
  setClientLanguage("en_US");
  document.body.replaceChildren();
});

test.each([renderBarChart, renderLineChart])("chart inspection reads full localized values with keyboard and pointer", render => {
  setClientLanguage("id_ID");
  const series = [{label:"Jakarta", value:12345.0625}, {label:"Bandung", value:0}, {label:"Medan", value:-0.0004}];
  const chart = render({title:"Saldo", series, unit:"IDR"});
  document.body.append(chart);
  const svg = chart.querySelector("svg")!;
  const detail = chart.querySelector("output")!;
  const press = (key: string) => svg.dispatchEvent(new KeyboardEvent("keydown", {key, bubbles:true}));
  expect(svg.getAttribute("aria-label")).toBe("Saldo");
  expect(svg.tabIndex).toBe(0);
  svg.focus();
  expect(detail.textContent).toBe("Jakarta · 12.345,0625 IDR");
  press("ArrowRight");
  expect(detail.textContent).toBe("Bandung · 0 IDR");
  press("End");
  press("ArrowRight");
  expect(detail.textContent).toBe("Medan · -0,0004 IDR");
  let escaped = 0;
  chart.onkeydown = event => { if (event.key === "Escape") escaped++; };
  press("Escape");
  expect(detail.textContent).toBe("");
  expect(escaped).toBe(0);
  press("Escape");
  expect(escaped).toBe(1);
  chart.querySelectorAll(".canvas-chart-target")[1]!.dispatchEvent(new MouseEvent("click"));
  expect(detail.textContent).toBe("Bandung · 0 IDR");
  expect(chart.querySelectorAll(".canvas-chart-target.is-active")).toHaveLength(1);
  svg.blur();
  expect(detail.textContent).toBe("");
});

test("compact category comparisons preserve order, tie emphasis and one common scale", () => {
  const series = [{label:"Medan",value:4}, {label:"Bandung",value:8}, {label:"Jakarta",value:8}];
  const panels = [{title:"Contacts", model:"res.partner", domain:[], groupby:["city"], aggregates:["id:count"], order:"", limit:10}];
  const components = [{id:"root", component:"Chart", variant:"bar", panel:0}];
  const records = series.map(({label, value}) => ({city:label, "id:count":value}));
  const root = renderSurface({
    title:"Contacts", data:[{source_model:"res.partner", source_domain:[], dimensions:["city"], records, series, truncated:false}],
    definition: JSON.stringify({surface:{version:"1.0", catalogId:"urn:erpforall:assistant:1", components, panels}}),
  }, {company:1});
  const items = [...root.querySelectorAll<HTMLElement>(".ai-surface-bars div")];
  expect(items.map(item => item.style.getPropertyValue("--bar-width"))).toEqual(["50%", "100%", "100%"]);
  expect(items.filter(item => item.classList.contains("is-peak")).map(item => item.querySelector("dt")!.textContent))
    .toEqual(["Bandung", "Jakarta"]);
  root.dispose();
});

test("short monthly labels stay level and equal peaks keep the same emphasis", () => {
  const series = ["Jan","Feb","Mar","Apr","May","Jun","Jul"].map((label, i) => ({label, value:i % 3}));
  const chart = renderLineChart({series});
  expect(chart.querySelectorAll(".canvas-axis-label[transform]")).toHaveLength(0);
  expect(chart.querySelectorAll(".canvas-line-point.is-peak")).toHaveLength(2);
});
