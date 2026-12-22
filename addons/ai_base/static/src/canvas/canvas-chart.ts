/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { clientLanguage, languageTag, t } from "@erpforall/client";

export type ChartPoint = {
  label: string;
  value: number;
  color?: string;
  axisLabel?: string;
  detail?: string;
};

export type ChartSpec = {
  type?: "bar" | "donut" | "line";
  title?: string;
  series: unknown;
  integer?: boolean;
  lang?: string;
  unit?: string;
};

const SVG_NS = "http://www.w3.org/2000/svg";

/** Cohesive analytical palette aligned with ERPForAll Graph View tokens (`--accent` + `--palette-N`). */
const PALETTE = [
  "var(--accent)",
  "var(--palette-4)",
  "var(--palette-11)",
  "var(--palette-10)",
  "var(--palette-2)",
  "var(--palette-9)",
  "var(--palette-7)",
  "var(--palette-8)",
  "var(--palette-5)",
  "var(--palette-3)",
  "var(--palette-1)",
];

let gradientCounter = 0;

function svgEl<K extends keyof SVGElementTagNameMap>(
  tag: K,
  attrs?: Record<string, string | number>,
  className?: string,
): SVGElementTagNameMap[K] {
  const node = document.createElementNS(SVG_NS, tag);
  if (attrs) {
    for (const [key, val] of Object.entries(attrs)) {
      node.setAttribute(key, String(val));
    }
  }
  if (className) node.setAttribute("class", className);
  return node;
}

/** Reserve rounding for axis labels. Detail always uses the full value in the reader's language. */
function chartNumbers(unit?: string, lang = clientLanguage()) {
  const locale = languageTag(lang);
  const exact = new Intl.NumberFormat(locale, {maximumSignificantDigits: 17});
  const compact = new Intl.NumberFormat(locale, {notation: "compact", maximumFractionDigits: 1});
  const small = new Intl.NumberFormat(locale, {maximumSignificantDigits: 4});
  return {
    full: (value: number) => exact.format(value) + (unit ? " " + unit : ""),
    label: (value: number) => (Math.abs(value) >= 1e4 ? compact : small).format(value),
  };
}

function truncateLabel(label: string, maxChars: number): string {
  return label.length > maxChars ? `${label.slice(0, maxChars - 1)}…` : label;
}

/** Clean 1 / 2 / 5 × 10^n tick interval matching ERPForAll Graph View. */
function niceStep(rawStep: number): number {
  if (!Number.isFinite(rawStep) || rawStep <= 0) return 1;
  const power = Math.pow(10, Math.floor(Math.log10(rawStep)));
  const fraction = rawStep / power;
  const nice = fraction <= 1 ? 1 : fraction <= 2 ? 2 : fraction <= 5 ? 5 : 10;
  return nice * power;
}

export function normalizeSeries(input: unknown): ChartPoint[] {
  if (Array.isArray(input)) {
    return input.map((item, idx) => {
      if (typeof item === "object" && item !== null) {
        const obj = item as Record<string, unknown>;
        const label = String(obj["label"] ?? obj["name"] ?? obj["key"] ?? obj["category"] ?? `Item ${idx + 1}`);
        const val = Number(obj["value"] ?? obj["val"] ?? obj["amount"] ?? obj["total"] ?? obj["count"] ?? 0);
        const color = typeof obj["color"] === "string" ? obj["color"] : undefined;
        const axisLabel = typeof obj["axisLabel"] === "string" ? obj["axisLabel"] : undefined;
        const detail = typeof obj["detail"] === "string" ? obj["detail"] : undefined;
        return { label, value: Number.isFinite(val) ? val : 0, color, axisLabel, detail };
      }
      return { label: `Item ${idx + 1}`, value: Number(item) || 0 };
    });
  }
  if (typeof input === "object" && input !== null) {
    return Object.entries(input as Record<string, unknown>).map(([k, v]) => ({
      label: k,
      value: Number.isFinite(Number(v)) ? Number(v) : 0,
    }));
  }
  return [];
}

interface AxisGeometry {
  plotLeft: number;
  plotTop: number;
  plotWidth: number;
  plotHeight: number;
  svgWidth: number;
  svgHeight: number;
  minVal: number;
  maxVal: number;
  ticks: number[];
  yAt: (value: number) => number;
  angled: boolean;
}

function computeCartesianGeometry(series: ChartPoint[], integer = false): AxisGeometry {
  let rawMin = 0;
  let rawMax = 0;
  for (const point of series) {
    rawMin = Math.min(rawMin, point.value);
    rawMax = Math.max(rawMax, point.value);
  }
  if (rawMax === rawMin) rawMax = rawMin + 1;

  const span = rawMax - rawMin;
  const step = Math.max(integer ? 1 : 0, niceStep(span / 4));
  const minVal = rawMin < 0 ? Math.floor(rawMin / step) * step : 0;
  const maxVal = rawMax > 0 ? Math.ceil(rawMax / step) * step : 0;

  const ticks: number[] = [];
  const limit = maxVal + step * 1e-6;
  for (let t = minVal; t <= limit; t += step) {
    // Snap near-zero floating point drift back to exact 0
    const snapped = Math.abs(t) < step * 1e-6 ? 0 : Number(t.toPrecision(10));
    ticks.push(snapped);
    if (ticks.length > 10) break;
  }

  const plotLeft = 64;
  const plotRightPad = series.length === 1 ? plotLeft : 24;
  const plotTop = 26;
  const angled = series.some(p => (p.axisLabel ?? p.label).length > (series.length > 6 ? 6 : 10)) && series.length > 4;
  const plotBottomPad = (angled ? 82 : 36) + (rawMin < 0 ? 18 : 0);
  const plotHeight = 212;

  const minBandWidth = series.length > 8 ? 64 : 76;
  const svgWidth = Math.max(680, plotLeft + plotRightPad + series.length * minBandWidth);
  const plotWidth = svgWidth - plotLeft - plotRightPad;
  const svgHeight = plotTop + plotHeight + plotBottomPad;

  const denom = maxVal - minVal || 1;
  const yAt = (value: number): number => {
    const ratio = (value - minVal) / denom;
    return Number((plotTop + plotHeight - ratio * plotHeight).toFixed(2));
  };

  return {
    plotLeft,
    plotTop,
    plotWidth,
    plotHeight,
    svgWidth,
    svgHeight,
    minVal,
    maxVal,
    ticks,
    yAt,
    angled,
  };
}

function appendUnitBadge(container: HTMLElement, unit?: string): void {
  if (!unit) return;
  const meta = document.createElement("div");
  meta.className = "canvas-chart-meta";
  const badge = document.createElement("span");
  badge.className = "canvas-chart-unit";
  badge.textContent = unit;
  meta.append(badge);
  container.append(meta);
}

/**
 * Draw horizontal gridlines + zero baseline + Y-axis ticks.
 * Keeps the zero baseline as the FIRST `<line>` element so signed-bar tests can read `querySelector("line")`.
 */
function drawCartesianAxes(
  svg: SVGSVGElement,
  geom: AxisGeometry,
  series: ChartPoint[],
  labelFor: (value: number) => string,
): { baseline: number; band: number } {
  const baseline = geom.yAt(0);
  const rightEdge = geom.plotLeft + geom.plotWidth;

  // Non-zero gridlines rendered as `<path>` so `<line>` uniquely identifies the zero baseline.
  for (const tick of geom.ticks) {
    if (tick === 0) continue;
    const y = geom.yAt(tick);
    svg.append(
      svgEl(
        "path",
        { d: `M ${geom.plotLeft} ${y} H ${rightEdge}` },
        "canvas-grid-line",
      ),
    );
  }

  // Zero baseline (first `<line>` in the SVG)
  svg.append(
    svgEl(
      "line",
      { x1: geom.plotLeft, y1: baseline, x2: rightEdge, y2: baseline },
      "canvas-axis-zero",
    ),
  );

  // Y-axis tick labels
  for (const tick of geom.ticks) {
    const y = geom.yAt(tick);
    const label = svgEl(
      "text",
      { x: geom.plotLeft - 10, y: y + 4, "text-anchor": "end" },
      "canvas-axis-tick",
    );
    label.textContent = labelFor(tick);
    svg.append(label);
  }

  // X-axis category labels
  const band = geom.plotWidth / Math.max(series.length, 1);
  const axisBottom = geom.plotTop + geom.plotHeight + (geom.minVal < 0 ? 18 : 0);
  series.forEach((point, i) => {
    const cx = geom.plotLeft + band * (i + 0.5);
    const cy = axisBottom + (geom.angled ? 14 : 20);
    const attrs: Record<string, string | number> = geom.angled
      ? { x: cx, y: cy, "text-anchor": "end", transform: `rotate(-30 ${cx} ${cy})` }
      : { x: cx, y: cy, "text-anchor": "middle" };
    const textLabel = svgEl("text", attrs, "canvas-axis-label");
    textLabel.textContent = truncateLabel(point.axisLabel ?? point.label, geom.angled ? 11 : Math.min(24, Math.floor(band / 9)));
    svg.append(textLabel);
  });

  return { baseline, band };
}

/** One tab stop per chart. Every category, including a zero-height bar, has a full-width hit target. */
function appendPlot(
  container: HTMLElement, svg: SVGSVGElement, geom: AxisGeometry, series: ChartPoint[], full: (value: number) => string,
) {
  const scroll = document.createElement("div");
  scroll.className = "canvas-chart-scroll";
  const detail = document.createElement("output");
  detail.className = "canvas-chart-detail";
  scroll.append(svg);
  container.append(scroll, detail);

  const band = geom.plotWidth / series.length;
  let index = 0;
  const targets = series.map((_, i) => {
    const x = geom.plotLeft + band * (i + 0.5);
    const target = svgEl("path", {d: `M ${x} 0 V ${geom.svgHeight}`, "stroke-width": band}, "canvas-chart-target");
    target.onpointerenter = () => show(i);
    target.onclick = () => show(i);
    svg.append(target);
    return target;
  });
  function hide() {
    targets[index]!.classList.remove("is-active");
    detail.textContent = "";
  }
  function show(next: number) {
    targets[index]!.classList.remove("is-active");
    index = next;
    const point = series[index]!;
    targets[index]!.classList.add("is-active");
    detail.classList.toggle("at-start", index >= series.length / 2);
    detail.textContent = `${point.label} · ${point.detail ?? full(point.value)}`;
  }
  svg.setAttribute("tabindex", "0");
  svg.setAttribute("aria-keyshortcuts", "ArrowLeft ArrowRight Home End Escape");
  svg.onfocus = () => show(index);
  svg.onblur = hide;
  svg.onpointerleave = () => { if (!svg.matches(":focus-visible")) hide(); };
  svg.onkeydown = event => {
    if (event.altKey || event.ctrlKey || event.metaKey) return;
    switch (event.key) {
      case "Escape":
        if (detail.textContent) {
          event.preventDefault();
          event.stopPropagation();
          hide();
        }
        return;
      case "ArrowLeft": show(Math.max(index - 1, 0)); break;
      case "ArrowRight": show(Math.min(index + 1, series.length - 1)); break;
      case "Home": show(0); break;
      case "End": show(series.length - 1); break;
      default: return;
    }
    event.preventDefault();
    if (scroll.scrollWidth > scroll.clientWidth) {
      targets[index]!.scrollIntoView({block: "nearest", inline: "center"});
    }
  };
}

/**
 * Render a proportionate Graph-View-aligned SVG Bar Chart with Y-axis gridlines and tooltips.
 */
export function renderBarChart(spec: ChartSpec): HTMLElement {
  const container = document.createElement("div");
  container.className = "canvas-chart canvas-bar-chart";

  const series = normalizeSeries(spec.series);
  const unit = spec.unit;
  if (!series.length) {
    container.textContent = t("No data to display.");
    return container;
  }

  appendUnitBadge(container, unit);

  const geom = computeCartesianGeometry(series, spec.integer);
  const svg = svgEl(
    "svg",
    {
      viewBox: `0 0 ${geom.svgWidth} ${geom.svgHeight}`,
      width: "100%",
      preserveAspectRatio: "xMidYMid meet",
      role: "img",
      "aria-label": spec.title || t("Bar"),
    },
    "canvas-chart-svg",
  );
  if (series.length > 8) {
    svg.style.minWidth = `${geom.svgWidth}px`;
  }

  const numbers = chartNumbers(unit, spec.lang);
  const { baseline, band } = drawCartesianAxes(svg, geom, series, numbers.label);
  const peak = series.reduce((maximum, point) => Math.max(maximum, point.value), 0);
  const barWidth = Math.min(44, Math.max(16, band * 0.54));
  const showValueLabels = series.length <= 10;

  series.forEach((point, i) => {
    const cx = geom.plotLeft + band * (i + 0.5);
    const x = Number((cx - barWidth / 2).toFixed(2));
    const valueY = geom.yAt(point.value);
    const barHeight = Number(Math.abs(valueY - baseline).toFixed(2));
    const y = point.value < 0 ? baseline : valueY;
    const color = point.color || (point.value < 0 ? "var(--palette-1)" : point.value === peak ? "var(--accent)" : "var(--chart-secondary)");

    const rect = svgEl(
      "rect",
      {
        x,
        y,
        width: Number(barWidth.toFixed(2)),
        height: barHeight,
        rx: barHeight > 4 ? 4 : 0,
        fill: color,
      },
      "canvas-bar",
    );

    const title = svgEl("title");
    title.textContent = `${point.label} · ${point.detail ?? numbers.full(point.value)}`;
    rect.append(title);
    svg.append(rect);

    if (showValueLabels) {
      const textVal = svgEl(
        "text",
        {
          x: Number(cx.toFixed(2)),
          y: Number((point.value < 0 ? valueY + 14 : valueY - 7).toFixed(2)),
          "text-anchor": "middle",
        },
        "canvas-bar-value",
      );
      textVal.textContent = numbers.label(point.value);
      svg.append(textVal);
    }
  });

  appendPlot(container, svg, geom, series, numbers.full);
  return container;
}

/**
 * Render a proportionate Graph-View-aligned SVG Trend Line Chart with subtle area gradient.
 */
export function renderLineChart(spec: ChartSpec): HTMLElement {
  const container = document.createElement("div");
  container.className = "canvas-chart canvas-line-chart";

  const series = normalizeSeries(spec.series);
  const unit = spec.unit;
  if (!series.length) {
    container.textContent = t("No data to display.");
    return container;
  }

  appendUnitBadge(container, unit);

  const geom = computeCartesianGeometry(series, spec.integer);
  const svg = svgEl(
    "svg",
    {
      viewBox: `0 0 ${geom.svgWidth} ${geom.svgHeight}`,
      width: "100%",
      preserveAspectRatio: "xMidYMid meet",
      role: "img",
      "aria-label": spec.title || t("Line"),
    },
    "canvas-chart-svg",
  );
  if (series.length > 8) {
    svg.style.minWidth = `${geom.svgWidth}px`;
  }

  const gradId = `canvas-area-grad-${++gradientCounter}`;
  const defs = svgEl("defs");
  const linearGrad = svgEl("linearGradient", { id: gradId, x1: "0", y1: "0", x2: "0", y2: "1" });
  linearGrad.append(
    svgEl("stop", { offset: "0%", "stop-color": "var(--accent)", "stop-opacity": "0.18" }),
    svgEl("stop", { offset: "100%", "stop-color": "var(--accent)", "stop-opacity": "0.01" }),
  );
  defs.append(linearGrad);
  svg.append(defs);

  const numbers = chartNumbers(unit, spec.lang);
  const { baseline, band } = drawCartesianAxes(svg, geom, series, numbers.label);

  const points = series.map((point, i) => ({
    x: Number((geom.plotLeft + band * (i + 0.5)).toFixed(2)),
    y: geom.yAt(point.value),
    point,
  }));

  if (points.length > 1) {
    const lineD = points.map((p, i) => `${i === 0 ? "M" : "L"} ${p.x} ${p.y}`).join(" ");
    const first = points[0]!;
    const last = points[points.length - 1]!;
    const areaD = `${lineD} L ${last.x} ${baseline} L ${first.x} ${baseline} Z`;

    svg.append(svgEl("path", { d: areaD, fill: `url(#${gradId})` }, "canvas-line-area"));
    svg.append(
      svgEl(
        "path",
        {
          d: lineD,
          fill: "none",
          stroke: "var(--accent)",
          "stroke-width": "2.5",
          "stroke-linecap": "round",
          "stroke-linejoin": "round",
        },
        "canvas-line-path",
      ),
    );
  }

  const peak = series.reduce((best, point) => Math.max(best, point.value), -Infinity);
  const showPointLabels = series.length <= 10;
  points.forEach(({ x, y, point }) => {
    const circle = svgEl(
      "circle",
      {
        cx: x,
        cy: y,
        r: "4.5",
        fill: point.color || "var(--accent)",
        stroke: "var(--surface)",
        "stroke-width": "2",
      },
      "canvas-line-point",
    );

    const title = svgEl("title");
    title.textContent = `${point.label} · ${point.detail ?? numbers.full(point.value)}`;
    if (point.value === peak && series.length > 1) circle.classList.add("is-peak");
    circle.append(title);
    svg.append(circle);

    if (showPointLabels) {
      const textVal = svgEl(
        "text",
        {
          x,
          y: Number((point.value < 0 ? y + 16 : y - 10).toFixed(2)),
          "text-anchor": "middle",
        },
        "canvas-bar-value",
      );
      textVal.textContent = numbers.label(point.value);
      svg.append(textVal);
    }
  });

  appendPlot(container, svg, geom, series, numbers.full);
  return container;
}

/**
 * Render a clean Graph-View-aligned SVG Donut Chart with tabular percentage legend.
 */
export function renderDonutChart(spec: ChartSpec): HTMLElement {
  const container = document.createElement("div");
  container.className = "canvas-chart canvas-donut-chart";

  const series = normalizeSeries(spec.series);
  const unit = spec.unit;
  if (!series.length) {
    container.textContent = t("No data to display.");
    return container;
  }

  const numbers = chartNumbers(unit, spec.lang);
  const percent = new Intl.NumberFormat(languageTag(spec.lang ?? clientLanguage()), {style: "percent", minimumFractionDigits: 1});
  const total = series.reduce((acc, p) => acc + Math.max(0, p.value), 0);
  const size = 216;
  const radius = 78;
  const circumference = 2 * Math.PI * radius;
  const center = size / 2;

  const svg = svgEl(
    "svg",
    {
      viewBox: `0 0 ${size} ${size}`,
      width: size,
      height: size,
      role: "img",
      "aria-label": spec.title || t("Donut"),
    },
    "canvas-donut-svg",
  );

  // Subtle background track ring
  svg.append(
    svgEl(
      "circle",
      {
        cx: center,
        cy: center,
        r: radius,
        fill: "none",
        stroke: "var(--line)",
        "stroke-width": "22",
      },
      "canvas-donut-track",
    ),
  );

  let accumulated = 0;
  series.forEach((point, i) => {
    const val = Math.max(0, point.value);
    const fraction = total > 0 ? val / total : 0;
    const strokeDash = fraction * circumference;
    const offset = -accumulated * circumference;
    const color = point.color || PALETTE[i % PALETTE.length] || "var(--accent)";

    const circle = svgEl(
      "circle",
      {
        cx: center,
        cy: center,
        r: radius,
        fill: "none",
        stroke: color,
        "stroke-width": "22",
        "stroke-dasharray": `${strokeDash} ${circumference}`,
        "stroke-dashoffset": offset,
        transform: `rotate(-90 ${center} ${center})`,
      },
      "canvas-donut-segment",
    );

    const titleEl = svgEl("title");
    titleEl.textContent = `${point.label}: ${point.detail ?? numbers.full(val)} (${percent.format(fraction)})`;
    circle.append(titleEl);

    svg.append(circle);
    accumulated += fraction;
  });

  // Center summary
  const centerLabel = svgEl(
    "text",
    { x: center, y: center - 8, "text-anchor": "middle" },
    "canvas-donut-total-label",
  );
  centerLabel.textContent = "Total";

  const totalText = svgEl(
    "text",
    { x: center, y: center + 14, "text-anchor": "middle" },
    "canvas-donut-total-value",
  );
  totalText.textContent = numbers.label(total);
  const totalTip = svgEl("title");
  totalTip.textContent = numbers.full(total);
  totalText.append(totalTip);

  svg.append(centerLabel, totalText);

  if (unit) {
    const unitText = svgEl(
      "text",
      { x: center, y: center + 30, "text-anchor": "middle" },
      "canvas-donut-total-unit",
    );
    unitText.textContent = truncateLabel(unit, 12);
    svg.append(unitText);
  }

  // Tabular legend list with percentage share
  const legend = document.createElement("ul");
  legend.className = "canvas-donut-legend";
  series.forEach((p, i) => {
    const val = Math.max(0, p.value);
    const pct = percent.format(total > 0 ? val / total : 0);

    const li = document.createElement("li");
    const dot = document.createElement("span");
    dot.className = "canvas-legend-dot";
    dot.style.background = p.color || PALETTE[i % PALETTE.length] || "var(--accent)";

    const labelSpan = document.createElement("span");
    labelSpan.className = "canvas-legend-label";
    labelSpan.textContent = p.label;
    labelSpan.title = p.label;

    const valSpan = document.createElement("strong");
    valSpan.className = "canvas-legend-value";
    valSpan.textContent = p.detail ?? numbers.full(p.value);

    const pctSpan = document.createElement("span");
    pctSpan.className = "canvas-legend-pct";
    pctSpan.textContent = pct;

    li.append(dot, labelSpan, valSpan, pctSpan);
    legend.append(li);
  });

  container.append(svg, legend);
  return container;
}
