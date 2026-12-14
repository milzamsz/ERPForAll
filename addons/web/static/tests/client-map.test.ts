/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import { describeViews } from "../src/client/metadata.js";
import { readStoredMap } from "../src/client/map-view.js";

const field = (name: string) => ({ model: "res.partner", name });
const node = { kind: "map", latitude: field("lat"), longitude: field("lon") };
const metadata = { type: "float", label: "Coordinate", required: false, readonly: false, relation: null, relation_field: null, selection: null };
const read = (root: typeof node & { located?: ReturnType<typeof field> } = node) => describeViews({
  wire_major: 1, registry_version: "r", description_version: "d", model: "res.partner",
  fields: { "res.partner": { lat: metadata, lon: metadata, located: { ...metadata, type: "boolean" } } }, notices: [],
  views: [{ identity: { kind: "stored", id: 3 }, type: "map", schema_major: 1, renderer: "web.map", root: 0, nodes: [root] }]
}, "res.partner", "r").views.get("map")!;

test("one bounded record read plots OSM tiles and stored coordinates, including zero and the antimeridian", async () => {
  const domain = [["map_located", "=", true], ["name", "ilike", "Port"]], context = { allowed_company_ids: [7] };
  const call = vi.fn(async () => ({ length: 4, records: [
    { id: 3, display_name: "Port A", lat: 0, lon: 0 },
    { id: 5, display_name: "Port B", lat: -10, lon: 180 },
    { id: 9, display_name: "Port C", lat: null, lon: 0 }
  ] }));
  const open = vi.fn();
  const view = await readStoredMap({ call }, "res.partner", read(), domain, context, open);
  expect(call).toHaveBeenCalledTimes(1);
  expect(call).toHaveBeenCalledWith("res.partner", "web_search_read", { domain, context, specification: { display_name: {}, lat: {}, lon: {} }, limit: 80, order: "id asc" });
  const pins = [...view.querySelectorAll<HTMLButtonElement>(".stored-map-pin")];
  expect(pins.map(p => [p.dataset["recordId"], p.dataset["lat"], p.dataset["lon"]])).toEqual([["3", "0", "0"], ["5", "-10", "180"]]);
  const tiles = [...view.querySelectorAll<HTMLImageElement>("img.stored-map-tile")];
  expect(tiles.length).toBeGreaterThan(0);
  expect(tiles[0]!.src).toContain("tile.openstreetmap.org/");
  expect(view.textContent).toContain("Coordinates unavailable");
  expect(view.textContent).toContain("Showing 3 of 4");

  // Direct Open button in directory list opens the partner record.
  view.querySelector<HTMLButtonElement>('li[data-record-id="5"] .stored-map-item-open')!.click();
  expect(open).toHaveBeenCalledWith(5);
});

test("supports zoom in/out, layer switching to OpenStreetMap Standard, pin popup, and directory search filter", async () => {
  const call = vi.fn(async () => ({ length: 2, records: [
    { id: 10, display_name: "PT Nusantara Jakarta", lat: -6.2088, lon: 106.8456 },
    { id: 11, display_name: "Gerai Bandung", lat: -6.9175, lon: 107.6191 }
  ] }));
  const open = vi.fn();
  const view = await readStoredMap({ call }, "res.partner", read(), [], {}, open);

  // Zoom controls update zoom badge & tile zoom level.
  const zoomBadge = view.querySelector<HTMLElement>(".stored-map-zoom-badge")!;
  const initialZoom = Number(zoomBadge.textContent!.slice(1));
  view.querySelector<HTMLButtonElement>('[aria-label="Zoom in"]')!.click();
  expect(zoomBadge.textContent).toBe(`z${initialZoom + 1}`);
  view.querySelector<HTMLButtonElement>('[aria-label="Zoom out"]')!.click();
  expect(zoomBadge.textContent).toBe(`z${initialZoom}`);

  // Switch basemap layer to Light Minimal and Dark GIS (all backed by OpenStreetMap tiles).
  view.querySelector<HTMLButtonElement>('[aria-label="Switch map style"]')!.click();
  view.querySelector<HTMLButtonElement>('[data-layer-id="minimal"]')!.click();
  expect(view.dataset["layer"]).toBe("minimal");
  expect(view.querySelector<HTMLImageElement>("img.stored-map-tile")!.src).toContain("tile.openstreetmap.org/");

  // Clicking a directory item focuses the pin and opens the floating popup with Open Contact & Directions.
  view.querySelector<HTMLButtonElement>('li[data-record-id="10"] .stored-map-item-main')!.click();
  const popup = view.querySelector<HTMLElement>(".stored-map-popup")!;
  expect(popup).not.toBeNull();
  expect(popup.textContent).toContain("PT Nusantara Jakarta");
  expect(popup.querySelector<HTMLAnchorElement>(".stored-map-popup-link")?.href).toContain("openstreetmap.org/directions");
  popup.querySelector<HTMLButtonElement>(".stored-map-popup-primary")!.click();
  expect(open).toHaveBeenCalledWith(10);

  // Sidebar filter narrows visible locations.
  const search = view.querySelector<HTMLInputElement>(".stored-map-search-input")!;
  search.value = "Bandung";
  search.dispatchEvent(new Event("input"));
  expect(view.querySelectorAll(".stored-map-item")).toHaveLength(1);
  expect(view.querySelector(".stored-map-item-name")?.textContent).toBe("Gerai Bandung");
});

test("missing and duplicate coordinate field handles fail during admission", () => {
  expect(() => read({ ...node, latitude: field("private") })).toThrow();
  expect(() => read({ ...node, latitude: field("lon") })).toThrow("Invalid map coordinate fields");
});

test("a location flag filters before the cap without changing the list search or excluding zero", async () => {
  const domain = ["|", ["customer_rank", ">", 0], ["supplier_rank", ">", 0]];
  const call = vi.fn(async () => ({ length: 1, records: [{ id: 7, display_name: "Port", lat: 0, lon: 0 }] }));
  const map = await readStoredMap({ call }, "res.partner", read({ ...node, located: field("located") }), domain, {});
  expect(domain).toHaveLength(3);
  expect(call).toHaveBeenCalledWith("res.partner", "web_search_read", expect.objectContaining({
    domain: [...domain, ["located", "=", true]], limit: 80,
  }));
  expect(map.querySelector('.stored-map-pin[data-record-id="7"]')).not.toBeNull();
  expect(() => read({ ...node, located: field("lat") })).toThrow("Invalid map location flag");
});
