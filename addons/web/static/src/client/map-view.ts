/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, el } from "./dom.js";
import { icon } from "./icons.js";
import { array, integer, object, type View } from "./metadata.js";
import { t } from "./translate.js";
import type { RpcClient } from "./transport.js";
import { ClientError } from "./transport.js";

const TILE_SIZE = 256;
const MIN_ZOOM = 2;
const MAX_ZOOM = 19;
const MAX_LAT = 85.05112878;
const MAX_CACHED_TILES = 160;
const CLUSTER_RADIUS_PX = 36;
const DEFAULT_CENTER = { lat: -2.5, lon: 118.0, zoom: 5 };

export type MapLayerId = "osm" | "minimal" | "dark";

interface MapLayerSpec {
  readonly id: MapLayerId;
  readonly label: string;
  readonly caption: string;
  readonly tileUrl: (z: number, x: number, y: number) => string;
  readonly attribution: string;
}

const osmTileUrl = (z: number, x: number, y: number): string =>
  `https://tile.openstreetmap.org/${z}/${x}/${y}.png`;

export const MAP_LAYERS: readonly MapLayerSpec[] = [
  {
    id: "osm",
    label: "OpenStreetMap",
    caption: "Standard detailed GIS",
    tileUrl: osmTileUrl,
    attribution: "© OpenStreetMap contributors",
  },
  {
    id: "minimal",
    label: "Light Minimal",
    caption: "High-contrast pin focus",
    tileUrl: osmTileUrl,
    attribution: "© OpenStreetMap contributors",
  },
  {
    id: "dark",
    label: "Dark GIS",
    caption: "Low-glare dark basemap",
    tileUrl: osmTileUrl,
    attribution: "© OpenStreetMap contributors",
  },
];

interface MapRecord {
  readonly id: number;
  readonly name: string;
  readonly lat: number | null;
  readonly lon: number | null;
}

interface LocatedRecord extends MapRecord {
  readonly lat: number;
  readonly lon: number;
}

function isLocated(record: MapRecord): record is LocatedRecord {
  return record.lat !== null && record.lon !== null;
}

function clampLat(lat: number): number {
  return Math.max(-MAX_LAT, Math.min(MAX_LAT, lat));
}

function wrapLon(lon: number): number {
  if (lon === 180 || lon === -180) return lon;
  return ((((lon + 180) % 360) + 360) % 360) - 180;
}

/** Web Mercator (EPSG:3857) projection to world pixels at zoom `z`. */
function project(lat: number, lon: number, zoom: number): { x: number; y: number } {
  const scale = TILE_SIZE * 2 ** zoom;
  const x = ((lon + 180) / 360) * scale;
  const sinLat = Math.sin((clampLat(lat) * Math.PI) / 180);
  const y = (0.5 - Math.log((1 + sinLat) / (1 - sinLat)) / (4 * Math.PI)) * scale;
  return { x, y };
}

function unproject(x: number, y: number, zoom: number): { lat: number; lon: number } {
  const scale = TILE_SIZE * 2 ** zoom;
  const lon = wrapLon((x / scale) * 360 - 180);
  const n = Math.PI - (2 * Math.PI * y) / scale;
  const lat = clampLat((180 / Math.PI) * Math.atan(0.5 * (Math.exp(n) - Math.exp(-n))));
  return { lat, lon };
}

function metersPerPixel(lat: number, zoom: number): number {
  return (156543.03392 * Math.cos((clampLat(lat) * Math.PI) / 180)) / 2 ** zoom;
}

function computeScaleBar(lat: number, zoom: number): { widthPx: number; label: string } {
  const mpp = Math.max(0.01, metersPerPixel(lat, zoom));
  const targetMeters = mpp * 96;
  const pow = 10 ** Math.floor(Math.log10(targetMeters));
  const scaled = targetMeters / pow;
  const nice = scaled >= 5 ? 5 : scaled >= 2 ? 2 : 1;
  const meters = nice * pow;
  const widthPx = Math.max(36, Math.min(130, Math.round(meters / mpp)));
  const label = meters >= 1000 ? `${meters / 1000} km` : `${meters} m`;
  return { widthPx, label };
}

function smallSvgIcon(paths: readonly string[]): SVGSVGElement {
  const node = document.createElementNS("http://www.w3.org/2000/svg", "svg");
  for (const [k, v] of Object.entries({
    viewBox: "0 0 24 24", width: "16", height: "16", fill: "none", stroke: "currentColor",
    "stroke-width": "2", "stroke-linecap": "round", "stroke-linejoin": "round",
    "aria-hidden": "true", focusable: "false", class: "erp-icon",
  })) node.setAttribute(k, v);
  for (const d of paths) {
    const p = document.createElementNS("http://www.w3.org/2000/svg", "path");
    p.setAttribute("d", d);
    node.append(p);
  }
  return node;
}

function defaultLayerId(): MapLayerId {
  if (typeof document !== "undefined" && document.documentElement.dataset["theme"] === "dark") return "dark";
  return "osm";
}

function osmLink(lat: number, lon: number): string {
  return `https://www.openstreetmap.org/?mlat=${lat.toFixed(6)}&mlon=${lon.toFixed(6)}#map=16/${lat.toFixed(6)}/${lon.toFixed(6)}`;
}

function osmDirectionsLink(lat: number, lon: number): string {
  return `https://www.openstreetmap.org/directions?route=%3B${lat.toFixed(6)}%2C${lon.toFixed(6)}`;
}

/** Interactive OpenStreetMap / GIS map view with zoom, pan, clustering, layer switcher, scale bar, and searchable directory. */
export function storedMap(view: View, rawRecords: Record<string, unknown>[], open?: (id: number) => void): HTMLElement {
  const fields = view.nodes[0];
  if (fields?.kind !== "map") throw new ClientError("server", "The map has no coordinate fields.");

  const records: MapRecord[] = rawRecords.map(row => {
    const id = integer(row["id"], "map record id");
    const name = typeof row["display_name"] === "string" && row["display_name"] ? row["display_name"] : `#${id}`;
    const rawLat = row[fields.latitude.name], rawLon = row[fields.longitude.name];
    const valid = typeof rawLat === "number" && Number.isFinite(rawLat) && Math.abs(rawLat) <= 90
      && typeof rawLon === "number" && Number.isFinite(rawLon) && Math.abs(rawLon) <= 180;
    return { id, name, lat: valid ? rawLat : null, lon: valid ? rawLon : null };
  });
  const located = records.filter(isLocated);

  let layerId: MapLayerId = defaultLayerId();
  let centerLat = DEFAULT_CENTER.lat;
  let centerLon = DEFAULT_CENTER.lon;
  let zoom = DEFAULT_CENTER.zoom;
  let selectedId: number | null = null;
  let hoveredId: number | null = null;
  let filterText = "";
  let sidebarOpen = true;
  let layersOpen = false;
  let fullscreen = false;
  let userLocation: { lat: number; lon: number } | null = null;

  const root = el("section", undefined, "stored-map");
  root.dataset["layer"] = layerId;

  // --- Map Stage (left / primary pane) ---
  const stage = el("div", undefined, "stored-map-stage");
  const canvas = el("div", undefined, "stored-map-canvas");
  canvas.tabIndex = 0;
  canvas.setAttribute("role", "application");
  canvas.setAttribute("aria-label", t("Interactive contact map. Use plus and minus keys to zoom, arrow keys to pan."));

  const tileLayer = el("div", undefined, "stored-map-tiles");
  tileLayer.setAttribute("aria-hidden", "true");
  const markerLayer = el("div", undefined, "stored-map-markers");
  const popupHost = el("div", undefined, "stored-map-popup-host");
  canvas.append(tileLayer, markerLayer, popupHost);

  // Floating Top-Left Status Chip
  const statusChip = el("div", undefined, "stored-map-chip stored-map-status");
  const statusPin = icon("map-pin");
  const statusText = el("span", `${located.length} ${located.length === 1 ? "location" : "locations"}`);
  statusChip.append(statusPin, statusText);

  // Floating Top-Right GIS Control Stack
  const controls = el("div", undefined, "stored-map-controls");
  controls.setAttribute("role", "toolbar");
  controls.setAttribute("aria-label", "Map controls");

  const zoomGroup = el("div", undefined, "stored-map-control-group");
  const zoomInBtn = button("", () => setZoom(zoom + 1), "stored-map-ctrl");
  zoomInBtn.append(icon("plus"));
  zoomInBtn.title = "Zoom in (+)";
  zoomInBtn.setAttribute("aria-label", "Zoom in");

  const zoomReadout = el("span", `${zoom}`, "stored-map-zoom-badge");
  zoomReadout.setAttribute("aria-live", "polite");
  zoomReadout.title = "Current zoom level";

  const zoomOutBtn = button("", () => setZoom(zoom - 1), "stored-map-ctrl");
  zoomOutBtn.append(smallSvgIcon(["M5 12h14"]));
  zoomOutBtn.title = "Zoom out (-)";
  zoomOutBtn.setAttribute("aria-label", "Zoom out");
  zoomGroup.append(zoomInBtn, zoomReadout, zoomOutBtn);

  const navGroup = el("div", undefined, "stored-map-control-group");
  const fitBtn = button("", () => { fitBounds(); renderMap(); }, "stored-map-ctrl");
  fitBtn.append(icon("globe"));
  fitBtn.title = "Fit all locations (0)";
  fitBtn.setAttribute("aria-label", "Fit all locations");

  const locateBtn = button("", () => requestUserLocation(), "stored-map-ctrl");
  locateBtn.append(icon("navigation"));
  locateBtn.title = "Center on my location";
  locateBtn.setAttribute("aria-label", "Center on my location");
  if (typeof navigator === "undefined" || !("geolocation" in navigator)) locateBtn.hidden = true;

  const layersWrap = el("div", undefined, "stored-map-layers-wrap");
  const layersBtn = button("", () => {
    layersOpen = !layersOpen;
    layersBtn.setAttribute("aria-expanded", String(layersOpen));
    layerMenu.hidden = !layersOpen;
  }, "stored-map-ctrl");
  layersBtn.append(icon("layers"));
  layersBtn.title = "Switch map style";
  layersBtn.setAttribute("aria-label", "Switch map style");
  layersBtn.setAttribute("aria-expanded", "false");

  const layerMenu = el("div", undefined, "stored-map-layer-menu");
  layerMenu.setAttribute("role", "radiogroup");
  layerMenu.setAttribute("aria-label", "Map basemap layers");
  layerMenu.hidden = true;
  const layerButtons = new Map<MapLayerId, HTMLButtonElement>();
  for (const spec of MAP_LAYERS) {
    const item = button("", () => {
      layerId = spec.id;
      root.dataset["layer"] = layerId;
      layersOpen = false;
      layersBtn.setAttribute("aria-expanded", "false");
      layerMenu.hidden = true;
      updateLayerSelection();
      tileCache.clear();
      tileLayer.replaceChildren();
      renderMap();
    }, "stored-map-layer-option");
    item.setAttribute("role", "radio");
    item.dataset["layerId"] = spec.id;
    const title = el("span", spec.label, "stored-map-layer-title");
    const desc = el("span", spec.caption, "stored-map-layer-desc");
    item.append(title, desc);
    layerButtons.set(spec.id, item);
    layerMenu.append(item);
  }
  layersWrap.append(layersBtn, layerMenu);

  const fullscreenBtn = button("", () => toggleFullscreen(), "stored-map-ctrl");
  fullscreenBtn.append(icon("maximize"));
  fullscreenBtn.title = "Toggle fullscreen map";
  fullscreenBtn.setAttribute("aria-label", "Toggle fullscreen map");
  fullscreenBtn.setAttribute("aria-pressed", "false");

  const sidebarToggleBtn = button("", () => {
    sidebarOpen = !sidebarOpen;
    root.classList.toggle("stored-map-sidebar-collapsed", !sidebarOpen);
    sidebarToggleBtn.setAttribute("aria-expanded", String(sidebarOpen));
    sidebarToggleBtn.replaceChildren(icon(sidebarOpen ? "chevron-right" : "chevron-left"));
    queueMicrotask(() => renderMap());
  }, "stored-map-ctrl stored-map-sidebar-toggle");
  sidebarToggleBtn.append(icon("chevron-right"));
  sidebarToggleBtn.title = "Toggle locations list";
  sidebarToggleBtn.setAttribute("aria-label", "Toggle locations list");
  sidebarToggleBtn.setAttribute("aria-expanded", "true");

  navGroup.append(fitBtn, locateBtn, layersWrap, fullscreenBtn, sidebarToggleBtn);
  controls.append(zoomGroup, navGroup);

  // Bottom-Left Metric Scale Bar + Coordinate Readout
  const hudBottomLeft = el("div", undefined, "stored-map-hud-bl");
  const scaleWrap = el("div", undefined, "stored-map-scale");
  const scaleBar = el("span", undefined, "stored-map-scale-bar");
  const scaleLabel = el("span", "100 km", "stored-map-scale-label");
  scaleWrap.append(scaleBar, scaleLabel);
  const coordReadout = el("span", `${centerLat.toFixed(4)}, ${centerLon.toFixed(4)}`, "stored-map-coords");
  hudBottomLeft.append(scaleWrap, coordReadout);

  // Bottom-Right OSM Attribution Pill
  const attribution = el("div", undefined, "stored-map-attribution");
  const attrLink = document.createElement("a");
  attrLink.href = "https://www.openstreetmap.org/copyright";
  attrLink.target = "_blank";
  attrLink.rel = "noopener noreferrer";
  attrLink.textContent = "© OpenStreetMap";
  const attrExtra = el("span", " · CARTO");
  attribution.append(attrLink, attrExtra);

  stage.append(canvas, statusChip, controls, hudBottomLeft, attribution);

  // --- Right Directory Sidebar ---
  const sidebar = el("aside", undefined, "stored-map-sidebar");
  sidebar.setAttribute("aria-label", "Locations directory");

  const sideHeader = el("div", undefined, "stored-map-sidebar-head");
  const sideTitleRow = el("div", undefined, "stored-map-sidebar-title-row");
  sideTitleRow.append(el("h3", t("Locations"), "stored-map-sidebar-title"));
  const unlocatedCount = records.length - located.length;
  const countPill = el("span", `${located.length}/${records.length}`, "stored-map-count-pill");
  countPill.title = unlocatedCount > 0 ? `${located.length} located, ${unlocatedCount} without coordinates` : `${located.length} located`;
  sideTitleRow.append(countPill);

  const searchWrap = el("div", undefined, "stored-map-search");
  searchWrap.append(icon("search"));
  const searchInput = document.createElement("input");
  searchInput.type = "search";
  searchInput.className = "stored-map-search-input";
  searchInput.placeholder = t("Filter contacts…");
  searchInput.setAttribute("aria-label", t("Filter map locations"));
  searchInput.addEventListener("input", () => {
    filterText = searchInput.value.trim().toLowerCase();
    renderList();
  });
  searchWrap.append(searchInput);
  sideHeader.append(sideTitleRow, searchWrap);

  const list = el("ul", undefined, "stored-map-records");
  const emptyListMsg = el("p", t("No locations match this search."), "stored-map-empty-msg");
  emptyListMsg.hidden = true;
  sidebar.append(sideHeader, list, emptyListMsg);

  root.append(stage, sidebar);

  // --- Tile Cache & Viewport State ---
  const tileCache = new Map<string, HTMLImageElement>();

  function viewportSize(): { w: number; h: number } {
    const rect = canvas.getBoundingClientRect();
    return { w: rect.width > 0 ? rect.width : 720, h: rect.height > 0 ? rect.height : 520 };
  }

  function currentLayer(): MapLayerSpec {
    return MAP_LAYERS.find(spec => spec.id === layerId) ?? MAP_LAYERS[0]!;
  }

  function updateLayerSelection(): void {
    const spec = currentLayer();
    for (const [id, btn] of layerButtons) {
      const active = id === spec.id;
      btn.classList.toggle("is-active", active);
      btn.setAttribute("aria-checked", String(active));
    }
    attrExtra.textContent = " contributors";
  }

  function fitBounds(): void {
    if (!located.length) {
      centerLat = DEFAULT_CENTER.lat;
      centerLon = DEFAULT_CENTER.lon;
      zoom = DEFAULT_CENTER.zoom;
      return;
    }
    if (located.length === 1) {
      centerLat = located[0]!.lat;
      centerLon = located[0]!.lon;
      zoom = 14;
      return;
    }
    let minLat = 90, maxLat = -90, minLon = 180, maxLon = -180;
    for (const rec of located) {
      if (rec.lat < minLat) minLat = rec.lat;
      if (rec.lat > maxLat) maxLat = rec.lat;
      if (rec.lon < minLon) minLon = rec.lon;
      if (rec.lon > maxLon) maxLon = rec.lon;
    }
    centerLat = clampLat((minLat + maxLat) / 2);
    centerLon = wrapLon((minLon + maxLon) / 2);
    const { w, h } = viewportSize();
    const padW = Math.max(120, w - 128);
    const padH = Math.max(120, h - 128);
    let chosen = MIN_ZOOM;
    for (let z = 16; z >= MIN_ZOOM; z--) {
      const nw = project(maxLat, minLon, z);
      const se = project(minLat, maxLon, z);
      const dx = Math.abs(se.x - nw.x);
      const dy = Math.abs(se.y - nw.y);
      if (dx <= padW && dy <= padH) { chosen = z; break; }
    }
    zoom = chosen;
  }

  function setZoom(nextZoom: number, anchorClientX?: number, anchorClientY?: number): void {
    const clamped = Math.max(MIN_ZOOM, Math.min(MAX_ZOOM, Math.round(nextZoom)));
    if (clamped === zoom) return;
    const { w, h } = viewportSize();
    if (anchorClientX !== undefined && anchorClientY !== undefined) {
      const rect = canvas.getBoundingClientRect();
      const ox = anchorClientX - rect.left - w / 2;
      const oy = anchorClientY - rect.top - h / 2;
      const beforeCenter = project(centerLat, centerLon, zoom);
      const anchorGeo = unproject(beforeCenter.x + ox, beforeCenter.y + oy, zoom);
      zoom = clamped;
      const afterAnchor = project(anchorGeo.lat, anchorGeo.lon, zoom);
      const nextCenter = unproject(afterAnchor.x - ox, afterAnchor.y - oy, zoom);
      centerLat = nextCenter.lat;
      centerLon = nextCenter.lon;
    } else {
      zoom = clamped;
    }
    renderMap();
  }

  function panByPixels(dx: number, dy: number): void {
    const c = project(centerLat, centerLon, zoom);
    const next = unproject(c.x - dx, c.y - dy, zoom);
    centerLat = next.lat;
    centerLon = next.lon;
    renderMap();
  }

  function focusRecord(rec: LocatedRecord, minZoomLevel = 14): void {
    selectedId = rec.id;
    centerLat = rec.lat;
    centerLon = rec.lon;
    if (zoom < minZoomLevel) zoom = minZoomLevel;
    renderMap();
    renderList();
  }

  function requestUserLocation(): void {
    if (typeof navigator === "undefined" || !("geolocation" in navigator)) return;
    locateBtn.classList.add("is-loading");
    navigator.geolocation.getCurrentPosition(
      pos => {
        locateBtn.classList.remove("is-loading");
        userLocation = { lat: clampLat(pos.coords.latitude), lon: wrapLon(pos.coords.longitude) };
        centerLat = userLocation.lat;
        centerLon = userLocation.lon;
        if (zoom < 14) zoom = 14;
        renderMap();
      },
      () => { locateBtn.classList.remove("is-loading"); },
      { enableHighAccuracy: false, timeout: 8000 }
    );
  }

  function toggleFullscreen(): void {
    fullscreen = !fullscreen;
    root.classList.toggle("stored-map-fullscreen", fullscreen);
    fullscreenBtn.setAttribute("aria-pressed", String(fullscreen));
    queueMicrotask(() => renderMap());
  }

  function renderTiles(w: number, h: number, centerPx: { x: number; y: number }): void {
    const spec = currentLayer();
    const maxTile = 2 ** zoom;
    const minTileX = Math.floor((centerPx.x - w / 2) / TILE_SIZE) - 1;
    const maxTileX = Math.floor((centerPx.x + w / 2) / TILE_SIZE) + 1;
    const minTileY = Math.max(0, Math.floor((centerPx.y - h / 2) / TILE_SIZE) - 1);
    const maxTileY = Math.min(maxTile - 1, Math.floor((centerPx.y + h / 2) / TILE_SIZE) + 1);

    const activeKeys = new Set<string>();
    const frag = document.createDocumentFragment();
    for (let tx = minTileX; tx <= maxTileX; tx++) {
      const wrappedX = ((tx % maxTile) + maxTile) % maxTile;
      for (let ty = minTileY; ty <= maxTileY; ty++) {
        const key = `${spec.id}/${zoom}/${tx}/${ty}`;
        activeKeys.add(key);
        let img = tileCache.get(key);
        if (!img) {
          img = document.createElement("img");
          img.className = "stored-map-tile";
          img.alt = "";
          img.draggable = false;
          img.decoding = "async";
          img.referrerPolicy = "origin";
          img.width = TILE_SIZE;
          img.height = TILE_SIZE;
          img.addEventListener("load", () => img!.classList.add("is-loaded"), { once: true });
          img.addEventListener("error", () => img!.classList.add("is-error"), { once: true });
          img.src = spec.tileUrl(zoom, wrappedX, ty);
          tileCache.set(key, img);
        }
        const left = Math.round(tx * TILE_SIZE - (centerPx.x - w / 2));
        const top = Math.round(ty * TILE_SIZE - (centerPx.y - h / 2));
        img.style.transform = `translate3d(${left}px, ${top}px, 0)`;
        if (!img.isConnected) frag.append(img);
      }
    }
    if (frag.childNodes.length) tileLayer.append(frag);
    for (const child of [...tileLayer.children]) {
      const match = [...tileCache.entries()].find(([, elNode]) => elNode === child);
      if (!match || !activeKeys.has(match[0])) child.remove();
    }
    if (tileCache.size > MAX_CACHED_TILES) {
      for (const [k, img] of tileCache) {
        if (!activeKeys.has(k) && !img.isConnected) tileCache.delete(k);
        if (tileCache.size <= MAX_CACHED_TILES) break;
      }
    }
  }

  function screenPos(lat: number, lon: number, w: number, h: number, centerPx: { x: number; y: number }): { x: number; y: number } {
    const worldSize = TILE_SIZE * 2 ** zoom;
    const p = project(lat, lon, zoom);
    let dx = p.x - centerPx.x;
    if (dx > worldSize / 2) dx -= worldSize;
    if (dx < -worldSize / 2) dx += worldSize;
    return { x: w / 2 + dx, y: h / 2 + (p.y - centerPx.y) };
  }

  function renderPopup(w: number, h: number, centerPx: { x: number; y: number }): void {
    popupHost.replaceChildren();
    if (selectedId === null) return;
    const rec = located.find(item => item.id === selectedId);
    if (!rec) return;
    const pos = screenPos(rec.lat, rec.lon, w, h, centerPx);
    if (pos.x < -80 || pos.x > w + 80 || pos.y < -80 || pos.y > h + 80) return;

    const popup = el("div", undefined, "stored-map-popup");
    popup.setAttribute("role", "dialog");
    popup.setAttribute("aria-label", rec.name);

    const head = el("div", undefined, "stored-map-popup-head");
    const title = el("strong", rec.name, "stored-map-popup-title");
    const closeBtn = button("", () => {
      selectedId = null;
      renderMap();
      renderList();
    }, "stored-map-popup-close");
    closeBtn.append(icon("x"));
    closeBtn.setAttribute("aria-label", "Close popup");
    head.append(title, closeBtn);

    const coordRow = el("div", undefined, "stored-map-popup-coords");
    const coordStr = `${rec.lat.toFixed(5)}, ${rec.lon.toFixed(5)}`;
    coordRow.append(el("span", coordStr, "stored-map-popup-coord-val"));
    const copyBtn = button("", () => {
      void navigator.clipboard?.writeText(coordStr);
      copyBtn.classList.add("is-copied");
      copyBtn.title = "Copied!";
      setTimeout(() => { copyBtn.classList.remove("is-copied"); copyBtn.title = "Copy coordinates"; }, 1400);
    }, "stored-map-popup-copy");
    copyBtn.append(smallSvgIcon(["M9 9h10v10H9z", "M5 15H4a2 2 0 0 1-2-2V4a2 2 0 0 1 2-2h9a2 2 0 0 1 2 2v1"]));
    copyBtn.title = "Copy coordinates";
    copyBtn.setAttribute("aria-label", "Copy coordinates");
    coordRow.append(copyBtn);

    const actions = el("div", undefined, "stored-map-popup-actions");
    if (open) {
      const openBtn = button(t("Open Contact"), () => open(rec.id), "stored-map-popup-primary");
      actions.append(openBtn);
    }
    const dirLink = document.createElement("a");
    dirLink.className = "stored-map-popup-link";
    dirLink.href = osmDirectionsLink(rec.lat, rec.lon);
    dirLink.target = "_blank";
    dirLink.rel = "noopener noreferrer";
    dirLink.append(icon("route"), el("span", t("Directions")));
    actions.append(dirLink);

    const extLink = document.createElement("a");
    extLink.className = "stored-map-popup-ext";
    extLink.href = osmLink(rec.lat, rec.lon);
    extLink.target = "_blank";
    extLink.rel = "noopener noreferrer";
    extLink.title = "Open in OpenStreetMap";
    extLink.setAttribute("aria-label", "Open in OpenStreetMap");
    extLink.append(icon("external-link"));
    actions.append(extLink);

    popup.append(head, coordRow, actions);
    const popupWidth = 256;
    const clampedX = Math.max(popupWidth / 2 + 12, Math.min(w - popupWidth / 2 - 12, pos.x));
    const placeBelow = pos.y < 150;
    popup.classList.toggle("is-below", placeBelow);
    popup.style.left = `${Math.round(clampedX)}px`;
    popup.style.top = `${Math.round(placeBelow ? pos.y + 18 : pos.y - 42)}px`;
    popupHost.append(popup);
  }

  function renderMarkers(w: number, h: number, centerPx: { x: number; y: number }): void {
    markerLayer.replaceChildren();
    const visible: { rec: LocatedRecord; x: number; y: number }[] = [];
    for (const rec of located) {
      const pos = screenPos(rec.lat, rec.lon, w, h, centerPx);
      if (pos.x >= -48 && pos.x <= w + 48 && pos.y >= -48 && pos.y <= h + 48) {
        visible.push({ rec, x: pos.x, y: pos.y });
      }
    }

    // Simple greedy screen-space clustering when zoomed out (< 18); always split selected marker.
    const clusters: { items: LocatedRecord[]; x: number; y: number }[] = [];
    const shouldCluster = zoom < 18 && visible.length > 1;
    for (const pt of visible) {
      if (!shouldCluster || pt.rec.id === selectedId) {
        clusters.push({ items: [pt.rec], x: pt.x, y: pt.y });
        continue;
      }
      const match = clusters.find(c =>
        c.items.every(i => i.id !== selectedId)
        && Math.hypot(c.x - pt.x, c.y - pt.y) < CLUSTER_RADIUS_PX
      );
      if (match) {
        const n = match.items.length;
        match.x = (match.x * n + pt.x) / (n + 1);
        match.y = (match.y * n + pt.y) / (n + 1);
        match.items.push(pt.rec);
      } else {
        clusters.push({ items: [pt.rec], x: pt.x, y: pt.y });
      }
    }

    for (const cluster of clusters) {
      if (cluster.items.length > 1) {
        const avgLat = cluster.items.reduce((s, r) => s + r.lat, 0) / cluster.items.length;
        const avgLon = cluster.items.reduce((s, r) => s + r.lon, 0) / cluster.items.length;
        const clusterBtn = button(String(cluster.items.length), () => {
          centerLat = avgLat;
          centerLon = avgLon;
          setZoom(Math.min(MAX_ZOOM, zoom + 2));
        }, "stored-map-cluster");
        clusterBtn.setAttribute("aria-label", `${cluster.items.length} locations — zoom in`);
        clusterBtn.title = cluster.items.slice(0, 5).map(r => r.name).join(", ") + (cluster.items.length > 5 ? "…" : "");
        clusterBtn.style.left = `${Math.round(cluster.x)}px`;
        clusterBtn.style.top = `${Math.round(cluster.y)}px`;
        markerLayer.append(clusterBtn);
      } else {
        const rec = cluster.items[0]!;
        const pin = button("", () => {
          selectedId = selectedId === rec.id ? null : rec.id;
          renderMap();
          renderList();
        }, "stored-map-pin");
        pin.dataset["recordId"] = String(rec.id);
        pin.dataset["lat"] = String(rec.lat);
        pin.dataset["lon"] = String(rec.lon);
        pin.setAttribute("aria-label", rec.name);
        pin.title = `${rec.name} (${rec.lat.toFixed(4)}, ${rec.lon.toFixed(4)})`;
        if (rec.id === selectedId) pin.classList.add("is-selected");
        if (rec.id === hoveredId) pin.classList.add("is-hovered");
        pin.style.left = `${Math.round(cluster.x)}px`;
        pin.style.top = `${Math.round(cluster.y)}px`;
        pin.append(icon("map-pin"));
        pin.addEventListener("mouseenter", () => { hoveredId = rec.id; pin.classList.add("is-hovered"); highlightListItem(rec.id, true); });
        pin.addEventListener("mouseleave", () => { if (hoveredId === rec.id) hoveredId = null; pin.classList.remove("is-hovered"); highlightListItem(rec.id, false); });
        markerLayer.append(pin);
      }
    }

    if (userLocation) {
      const pos = screenPos(userLocation.lat, userLocation.lon, w, h, centerPx);
      if (pos.x >= -24 && pos.x <= w + 24 && pos.y >= -24 && pos.y <= h + 24) {
        const dot = el("span", undefined, "stored-map-user-dot");
        dot.title = "Your location";
        dot.style.left = `${Math.round(pos.x)}px`;
        dot.style.top = `${Math.round(pos.y)}px`;
        markerLayer.append(dot);
      }
    }
  }

  function highlightListItem(id: number, active: boolean): void {
    list.querySelector<HTMLElement>(`li[data-record-id="${id}"]`)?.classList.toggle("is-hovered", active);
  }

  function renderMap(): void {
    const { w, h } = viewportSize();
    const centerPx = project(centerLat, centerLon, zoom);
    renderTiles(w, h, centerPx);
    renderMarkers(w, h, centerPx);
    renderPopup(w, h, centerPx);

    zoomReadout.textContent = `z${zoom}`;
    zoomInBtn.disabled = zoom >= MAX_ZOOM;
    zoomOutBtn.disabled = zoom <= MIN_ZOOM;
    const scale = computeScaleBar(centerLat, zoom);
    scaleBar.style.width = `${scale.widthPx}px`;
    scaleLabel.textContent = scale.label;
    coordReadout.textContent = `${centerLat.toFixed(4)}, ${centerLon.toFixed(4)}`;
  }

  function renderList(): void {
    list.replaceChildren();
    const matched = filterText
      ? records.filter(rec => rec.name.toLowerCase().includes(filterText))
      : records;
    emptyListMsg.hidden = matched.length > 0;
    for (const rec of matched) {
      const entry = el("li", undefined, "stored-map-item");
      entry.dataset["recordId"] = String(rec.id);
      if (rec.id === selectedId) entry.classList.add("is-selected");
      if (!isLocated(rec)) entry.classList.add("is-unlocated");

      const body = button("", () => {
        if (isLocated(rec)) focusRecord(rec);
        else open?.(rec.id);
      }, "stored-map-item-main");
      const dot = el("span", undefined, `stored-map-item-dot${isLocated(rec) ? "" : " is-muted"}`);
      const textWrap = el("span", undefined, "stored-map-item-text");
      textWrap.append(
        el("span", rec.name, "stored-map-item-name"),
        el("span", isLocated(rec) ? `${rec.lat.toFixed(4)}, ${rec.lon.toFixed(4)}` : t("Coordinates unavailable"), "stored-map-item-meta")
      );
      body.append(dot, textWrap);
      entry.append(body);

      if (open) {
        const openRecBtn = button("", () => open(rec.id), "stored-map-item-open");
        openRecBtn.append(icon("external-link"));
        openRecBtn.title = `Open ${rec.name}`;
        openRecBtn.setAttribute("aria-label", `Open ${rec.name}`);
        entry.append(openRecBtn);
      }

      if (isLocated(rec)) {
        entry.addEventListener("mouseenter", () => {
          hoveredId = rec.id;
          markerLayer.querySelector<HTMLElement>(`.stored-map-pin[data-record-id="${rec.id}"]`)?.classList.add("is-hovered");
        });
        entry.addEventListener("mouseleave", () => {
          if (hoveredId === rec.id) hoveredId = null;
          markerLayer.querySelector<HTMLElement>(`.stored-map-pin[data-record-id="${rec.id}"]`)?.classList.remove("is-hovered");
        });
      }
      list.append(entry);
    }
  }

  // --- Pointer Pan, Wheel Zoom, Double-Click Zoom, Pinch Zoom & Keyboard ---
  let dragPointerId: number | null = null;
  let lastX = 0, lastY = 0;
  let dragged = false;
  const activeTouches = new Map<number, { x: number; y: number }>();
  let pinchStartDist = 0;
  let pinchStartZoom = zoom;

  canvas.addEventListener("pointerdown", event => {
    const target = event.target;
    if (target instanceof HTMLElement && target.closest(".stored-map-pin,.stored-map-cluster,.stored-map-popup,.stored-map-controls")) return;
    if (event.button !== 0 && event.pointerType === "mouse") return;
    if (layersOpen) { layersOpen = false; layersBtn.setAttribute("aria-expanded", "false"); layerMenu.hidden = true; }
    activeTouches.set(event.pointerId, { x: event.clientX, y: event.clientY });
    if (activeTouches.size === 2) {
      const [a, b] = [...activeTouches.values()];
      pinchStartDist = Math.hypot(a!.x - b!.x, a!.y - b!.y);
      pinchStartZoom = zoom;
      dragPointerId = null;
      return;
    }
    dragPointerId = event.pointerId;
    lastX = event.clientX;
    lastY = event.clientY;
    dragged = false;
    canvas.classList.add("is-dragging");
    canvas.setPointerCapture?.(event.pointerId);
  });

  canvas.addEventListener("pointermove", event => {
    if (activeTouches.has(event.pointerId)) {
      activeTouches.set(event.pointerId, { x: event.clientX, y: event.clientY });
    }
    if (activeTouches.size === 2 && pinchStartDist > 0) {
      const [a, b] = [...activeTouches.values()];
      const dist = Math.hypot(a!.x - b!.x, a!.y - b!.y);
      const delta = Math.log2(dist / pinchStartDist);
      setZoom(pinchStartZoom + delta, (a!.x + b!.x) / 2, (a!.y + b!.y) / 2);
      return;
    }
    if (dragPointerId === event.pointerId) {
      const dx = event.clientX - lastX;
      const dy = event.clientY - lastY;
      if (Math.abs(dx) > 2 || Math.abs(dy) > 2) dragged = true;
      lastX = event.clientX;
      lastY = event.clientY;
      panByPixels(dx, dy);
      return;
    }
    // Live cursor coordinate readout on mouse hover
    const rect = canvas.getBoundingClientRect();
    if (rect.width > 0 && rect.height > 0) {
      const c = project(centerLat, centerLon, zoom);
      const geo = unproject(c.x + (event.clientX - rect.left - rect.width / 2), c.y + (event.clientY - rect.top - rect.height / 2), zoom);
      coordReadout.textContent = `${geo.lat.toFixed(4)}, ${geo.lon.toFixed(4)}`;
    }
  });

  const endPointer = (event: PointerEvent): void => {
    activeTouches.delete(event.pointerId);
    if (activeTouches.size < 2) pinchStartDist = 0;
    if (dragPointerId !== event.pointerId) return;
    dragPointerId = null;
    canvas.classList.remove("is-dragging");
    if (!dragged && selectedId !== null) {
      selectedId = null;
      renderMap();
      renderList();
    }
  };
  canvas.addEventListener("pointerup", endPointer);
  canvas.addEventListener("pointercancel", endPointer);

  let wheelAccum = 0;
  canvas.addEventListener("wheel", event => {
    event.preventDefault();
    wheelAccum += event.deltaY;
    if (Math.abs(wheelAccum) >= 48) {
      const step = wheelAccum < 0 ? 1 : -1;
      wheelAccum = 0;
      setZoom(zoom + step, event.clientX, event.clientY);
    }
  }, { passive: false });

  canvas.addEventListener("dblclick", event => {
    if (event.target instanceof HTMLElement && event.target.closest(".stored-map-pin,.stored-map-cluster,.stored-map-popup")) return;
    event.preventDefault();
    setZoom(zoom + 1, event.clientX, event.clientY);
  });

  canvas.addEventListener("keydown", event => {
    if (event.key === "+" || event.key === "=") { event.preventDefault(); setZoom(zoom + 1); }
    else if (event.key === "-" || event.key === "_") { event.preventDefault(); setZoom(zoom - 1); }
    else if (event.key === "0") { event.preventDefault(); fitBounds(); renderMap(); }
    else if (event.key === "ArrowUp") { event.preventDefault(); panByPixels(0, 80); }
    else if (event.key === "ArrowDown") { event.preventDefault(); panByPixels(0, -80); }
    else if (event.key === "ArrowLeft") { event.preventDefault(); panByPixels(80, 0); }
    else if (event.key === "ArrowRight") { event.preventDefault(); panByPixels(-80, 0); }
    else if (event.key === "Escape") {
      if (layersOpen) { layersOpen = false; layersBtn.setAttribute("aria-expanded", "false"); layerMenu.hidden = true; }
      else if (selectedId !== null) { selectedId = null; renderMap(); renderList(); }
      else if (fullscreen) toggleFullscreen();
    }
  });

  if (typeof ResizeObserver !== "undefined") {
    const observer = new ResizeObserver(() => {
      if (canvas.isConnected) renderMap();
    });
    observer.observe(canvas);
  }

  updateLayerSelection();
  fitBounds();
  renderMap();
  renderList();
  // Re-fit once attached to real layout so actual pixel dimensions determine ideal zoom.
  if (typeof requestAnimationFrame === "function") {
    requestAnimationFrame(() => {
      if (canvas.isConnected) { fitBounds(); renderMap(); }
    });
  }

  return root;
}

export async function readStoredMap(rpc: Pick<RpcClient, "call">, model: string, view: View, domain: unknown[], context: Record<string, unknown>, open?: (id: number) => void): Promise<HTMLElement> {
  const fields = view.nodes[0];
  if (fields?.kind !== "map") throw new ClientError("server", "Invalid map view.");
  const limit = view.pageLimit ?? 80;
  const raw = object(await rpc.call(model, "web_search_read", {
    domain: fields.located ? [...domain, [fields.located.name, "=", true]] : domain,
    specification: { display_name: {}, [fields.latitude.name]: {}, [fields.longitude.name]: {} }, limit, order: "id asc", context,
  }));
  const records = array(raw["records"], "map records").map(row => object(row));
  const length = integer(raw["length"], "map count");
  if (records.length > limit || length < records.length) throw new ClientError("server", "Invalid number of map records.");
  const map = storedMap(view, records, open);
  if (length > records.length) {
    const notice = el("p", `Showing ${records.length} of ${length} records. Narrow the search to see the rest.`, "stored-map-truncation");
    map.prepend(notice);
  }
  return map;
}
