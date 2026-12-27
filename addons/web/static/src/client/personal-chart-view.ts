/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { t } from "./translate.js";
import { button, el } from "./dom.js";
import { svg } from "./graph-view.js";
import { formatNumeric, type NumericLocale } from "./numeric-values.js";
import { palette, type Line, type PersonalChart, type PersonalChartSource, type Plot, type Point } from "./personal-chart-data.js";

type Open = (line: Line, point: Point) => void;
const title = (line: Line, point: Point): string => [line.name, point.label, point.display].join(" · ");
const sliceColor = (line: Line, index: number): string => index ? palette[index % palette.length]! : line.color;
const shorten = (text: string, length: number): string => text.length <= length ? text : text.slice(0, length - 1) + "…";

function swatch(color: string): SVGSVGElement {
  const icon = svg("svg", { width: 12, height: 12, "aria-hidden": "true" });
  icon.append(svg("rect", { width: 12, height: 12, rx: 3, fill: color }));
  return icon;
}

function mark(shape: SVGElement, line: Line, point: Point, open?: Open): SVGElement {
  const hint = svg("title", {});
  hint.textContent = title(line, point);
  shape.append(hint);
  if (open) {
    shape.setAttribute("aria-label", hint.textContent);
    shape.setAttribute("role", "button");
    shape.setAttribute("tabindex", "0");
    shape.addEventListener("click", () => open(line, point));
    shape.addEventListener("keydown", event => {
      if (event.key === "Enter" || event.key === " ") { event.preventDefault(); open(line, point); }
    });
  }
  return shape;
}

function pie(line: Line, open?: Open): SVGSVGElement {
  const chart = svg("svg", { viewBox: "0 0 200 200", role: open ? "group" : "img", "aria-label": line.name }, "pc-pie");
  // Ratios of non-negative leaves only. Normalizing first avoids overflow and loss of small totals.
  const largest = line.points.reduce((max, p) => Math.max(max, p.value), 0);
  if (largest === 0) {
    const text = svg("text", { x: 100, y: 104, "text-anchor": "middle" }); text.textContent = t("All values are zero"); chart.append(text);
    return chart;
  }
  const total = line.points.reduce((sum, p) => sum + p.value / largest, 0);
  let angle = -Math.PI / 2;
  line.points.forEach((point, index) => {
    if (point.value === 0) return;
    const share = point.value / largest / total;
    const xy = (t: number): string => `${100 + 95 * Math.cos(t)},${100 + 95 * Math.sin(t)}`;
    const end = angle + share * 2 * Math.PI, fill = sliceColor(line, index);
    const shape = share === 1 ? svg("circle", { cx: 100, cy: 100, r: 95, fill }) :
      svg("path", { d: `M100 100 L${xy(angle)} A95 95 0 ${share > 0.5 ? 1 : 0} 1 ${xy(end)}Z`, fill });
    chart.append(mark(shape, line, point, open));
    angle = end;
  });
  return chart;
}

function tickLabel(value: number, locale: NumericLocale): string {
  const abs = Math.abs(value);
  if (abs && abs < 0.001) return value.toExponential(1).replace(".", locale.decimal_point);
  const scale = abs >= 1e12 ? 1e12 : abs >= 1e9 ? 1e9 : abs >= 1e6 ? 1e6 : abs >= 1e3 ? 1e3 : 1;
  const suffix = scale === 1 ? "" : scale === 1e3 ? "K" : scale === 1e6 ? "M" : scale === 1e9 ? "B" : "T";
  return formatNumeric(Number((value / scale).toPrecision(3)), "float", locale) + suffix;
}

function cartesian(plot: Plot, width: number, height: number, locale: NumericLocale, open?: Open): SVGSVGElement {
  const left = plot.lines.filter(line => line.series.axis === "left");
  const right = plot.lines.filter(line => line.series.axis === "right");
  const columns = plot.lines.filter(line => line.series.kind === "bar").length;
  const gutter = width < 280 ? 46 : width < 440 ? 50 : 70;
  const margin = left.length ? gutter : 12, end = right.length ? gutter : 12;
  const categories = [...plot.categories];
  const band = Math.max(width < 280 ? 30 : 44, columns * 14, (width - margin - end) / categories.length);
  const span = band * categories.length;
  const chart = svg("svg", { width: margin + span + end, height, role: open ? "group" : "img", "aria-label": t("Chart by category") });
  const text = (value: string, x: number, y: number, anchor = "middle") => {
    const node = svg("text", { x, y, "text-anchor": anchor }); node.textContent = value; chart.append(node);
  };
  const axis = (lines: Line[]) => {
    let min = 0, max = 0;
    for (const line of lines) for (const p of line.points) { min = Math.min(min, p.value); max = Math.max(max, p.value); }
    return { min, max, lines };
  };
  const a = axis(left), b = axis(right);
  // Both axes use the same baseline, including when one series is a loss and the other is a gain.
  const negative = a.min < 0 || b.min < 0, positive = a.max > 0 || b.max > 0 || !negative;
  const top = 14, bottom = height - 30, zero = negative ? positive ? (top + bottom) / 2 : top : bottom;
  const steps = height >= 220 ? 4 : 2;
  for (let i = 0; i <= steps; i++) {
    const y = top + (bottom - top) * i / steps;
    chart.append(svg("line", { x1: margin, x2: margin + span, y1: y, y2: y, stroke: y === zero ? "var(--muted)" : "var(--line)" }));
  }
  const scale = ({ min, max, lines }: typeof a, isLeft: boolean) => {
    const bound = Math.max(max, -min) || 1;
    if (lines.length) {
      for (let i = 0; i <= steps; i++) {
        const y = top + (bottom - top) * i / steps;
        const fraction = (zero - y) / Math.max(zero - top, bottom - zero);
        text(tickLabel(fraction * bound, locale), isLeft ? margin - 6 : margin + span + 6, y + 4, isLeft ? "end" : "start");
      }
    }
    return (value: number) => zero - value / bound * Math.max(zero - top, bottom - zero);
  };
  const scales = { left: scale(a, true), right: scale(b, false) };
  const index = new Map(categories.map(([key], i) => [key, i]));
  categories.forEach(([, label], i) => text(shorten(label, Math.floor(band / 7)), margin + (i + 0.5) * band, height - 8));
  let column = 0;
  // Paint lines above bars regardless of their order in the legend.
  for (const line of [...plot.lines].sort((x, y) => Number(x.series.kind === "line") - Number(y.series.kind === "line"))) {
    const y = scales[line.series.axis], bar = line.series.kind === "bar";
    const path = svg("path", { fill: "none", stroke: line.color, "stroke-width": 2 });
    if (!bar) chart.append(path);
    let previous = -2, d = "";
    const w = band * 0.76 / Math.max(columns, 1);
    for (const point of line.points) {
      const i = index.get(point.category)!, x = margin + (i + 0.5) * band, cy = y(point.value);
      if (bar) {
        chart.append(mark(svg("rect", { x: x - band * 0.38 + column * w, y: Math.min(cy, zero), width: w - 1,
          height: Math.max(1, Math.abs(cy - zero)), rx: 2, fill: line.color }), line, point, open));
      } else {
        d += `${previous + 1 === i ? "L" : "M"}${x} ${cy} `;
        previous = i;
        chart.append(mark(svg("circle", { cx: x, cy, r: 4, fill: line.color }), line, point, open));
      }
    }
    if (bar) column++; else path.setAttribute("d", d);
  }
  return chart;
}

function tableFor(plot: Plot, open?: Open): HTMLElement {
  const details = el("details"), table = el("table"), head = table.createTHead().insertRow();
  details.append(el("summary", t("Show values")), table);
  for (const key of [t("Category"), t("Series"), t("Value")]) head.append(el("th", key));
  // Large charts need the table DOM only when a reader asks for the figures.
  details.addEventListener("toggle", () => {
    if (!details.open || table.tBodies.length) return;
    const body = table.createTBody();
    for (const line of plot.lines) for (const point of line.points) {
      const row = body.insertRow(); row.insertCell().textContent = point.label; row.insertCell().textContent = line.name;
      const cell = row.insertCell();
      if (open) {
        const drill = button(point.display, () => open(line, point));
        drill.setAttribute("aria-label", title(line, point)); cell.append(drill);
      } else cell.textContent = point.display;
    }
  });
  return details;
}

/** Refit geometry only on resize. Never re-read the server when resizing a dashboard card. */
export function drawChart(host: HTMLElement, source: PersonalChartSource, chart: PersonalChart, plots: Plot[]): () => void {
  const root = el("div", undefined, "personal-chart");
  let disposed = false;
  const node = source.view.nodes[0];
  const disabled = (node?.kind === "graph" || node?.kind === "pivot") && node.disableLinking;
  const open: Open | undefined = source.open && !disabled ? (line, point) => {
    if (!disposed && !source.signal?.aborted) source.open?.([...source.domain, ...point.extraDomain], [line.name, point.label], chart.details);
  } : undefined;
  const painters = new Map<HTMLElement, () => void>();
  for (const plot of plots) {
    const figure = el("figure");
    if (plot.title) figure.append(el("figcaption", plot.title));
    root.append(figure);
    if (chart.mode === "kpi") {
      const totals = el("div", undefined, "pc-totals");
      for (const line of plot.lines) {
        const point = line.points[0]!;
        const total = open ? button("", () => open(line, point)) : el("div");
        total.append(swatch(line.color), el("span", line.name), el("strong", point.display));
        totals.append(total);
      }
      figure.append(totals);
      continue;
    }
    const legend = el("div", undefined, "pc-legend");
    const item = (color: string, label: string) => {
      const key = el("span"); key.append(swatch(color), document.createTextNode(label)); legend.append(key);
    };
    if (chart.mode === "pie") {
      const line = plot.lines[0]!;
      figure.append(el("strong", line.name));
      line.points.forEach((p, index) => item(sliceColor(line, index), p.label));
    } else {
      const axes = el("div", undefined, "pc-axes");
      for (const side of ["left", "right"]) {
        const labels = [...new Set(plot.lines.filter(l => l.series.axis === side).map(l => l.unit))];
        const axis = el("span", labels.join(" / "));
        axis.title = axis.textContent ?? ""; axes.append(axis);
      }
      figure.append(axes);
      for (const line of plot.lines) item(line.color, `${line.name} (${line.series.axis === "left" ? t("Left") : t("Right")})`);
    }
    if (chart.legend === "top") figure.append(legend);
    const area = el("div", undefined, "pc-area");
    figure.append(area);
    if (chart.mode === "pie") area.append(pie(plot.lines[0]!, open));
    else {
      let width = 0, height = 0;
      painters.set(area, () => {
        const w = area.clientWidth || 440, h = area.clientHeight || 220;
        if (disposed || (width === w && height === h)) return;
        width = w; height = h;
        area.replaceChildren(cartesian(plot, w, h, source.locale, open));
      });
    }
    if (chart.legend === "bottom") figure.append(legend);
    figure.append(tableFor(plot, open));
  }
  if (!plots.length) root.append(el("p", t("No values for these filters.")));
  host.replaceChildren(root);
  const observer = typeof ResizeObserver === "undefined" ? undefined : new ResizeObserver(entries => {
    for (const entry of entries) painters.get(entry.target as HTMLElement)?.();
  });
  for (const [area, paint] of painters) { paint(); observer?.observe(area); }
  return () => { disposed = true; observer?.disconnect(); root.remove(); };
}
