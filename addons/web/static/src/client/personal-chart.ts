/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { DialogService } from "./dialog-service.js";
import { button, el, errorMessage, labelled } from "./dom.js";
import { chartFromView, measuresOf, newSeries, readChart, recommend, type PersonalChart, type PersonalChartSource } from "./personal-chart-data.js";
import { drawChart } from "./personal-chart-view.js";
import { PIVOT_INTERVALS, PIVOT_MAX_MEASURES, resolveSpec } from "./pivot.js";
import { t } from "./translate.js";

export type { PersonalChart, PersonalChartSource } from "./personal-chart-data.js";

export async function mountPersonalChart(host: HTMLElement, source: PersonalChartSource, chart: PersonalChart): Promise<() => void> {
  const plots = await readChart(source, chart);
  if (source.signal?.aborted) return () => {};
  return drawChart(host, source, chart, plots);
}

function choose<T extends string>(name: string, value: T, choices: [T, string][], changed: (value: T) => void): HTMLElement {
  const select = el("select");
  for (const [id, label] of choices) select.add(new Option(label, id));
  select.value = value;
  select.addEventListener("change", () => changed(select.value as T));
  return labelled(name, select);
}

/** Work on a private copy. Only a successful preview enables applying the complete descriptor. */
export async function editPersonalChart(source: PersonalChartSource, chart?: PersonalChart): Promise<PersonalChart | undefined> {
  if (source.signal?.aborted) return undefined;
  let draft = chart ? structuredClone(chart) : chartFromView(source);
  const measures = measuresOf(source), groupable = source.catalogue.groupable;
  const original = new Set([...draft.groups, ...draft.details]);
  const periods = { day: t("Day"), week: t("Week"), month: t("Month"), quarter: t("Quarter"), year: t("Year") };
  const specs: [string, string][] = [];
  for (const field of groupable.values()) {
    if (field.kind === "date" || field.kind === "datetime") {
      for (const period of PIVOT_INTERVALS) specs.push([`${field.name}:${period}`, `${field.label} · ${periods[period]}`]);
    } else specs.push([field.name, field.label]);
  }
  specs.sort((a, b) => a[1].localeCompare(b[1]));
  const labelOf = (spec: string): string => specs.find(([id]) => id === spec)?.[1] ?? spec;
  const controls = el("div", undefined, "pc-controls"), preview = el("div", undefined, "pc-preview");
  const body = el("div", undefined, "pc-editor"), message = el("p", undefined, "pc-feedback"), footer = el("div", undefined, "actions");
  message.setAttribute("role", "alert");
  const retry = button(t("Retry"), () => { cached = undefined; refresh(); });
  const pane = el("div", undefined, "pc-pane");
  pane.tabIndex = -1;
  const jump = button(t("Preview"), () => { pane.focus(); pane.scrollIntoView?.({ block: "start" }); }, "pc-jump");
  pane.append(el("strong", t("Preview")), message, retry, preview);
  body.append(controls, pane);
  let generation = 0, clean: (() => void) | undefined, result: PersonalChart | undefined;
  // Recolouring a series or changing a label must not generate new reads.
  let cached: { key: string; result: Promise<unknown> } | undefined;
  const context: PersonalChartSource = { ...source, open: undefined, call: request => {
    const key = JSON.stringify([request.groupingSets, request.aggregates]);
    if (cached?.key !== key) cached = { key, result: source.call(request) };
    return cached.result;
  } };
  const apply = button(t("Apply chart"), () => { if (!apply.disabled) { result = draft; handle.close(); } }, "primary");
  apply.setAttribute("data-default-action", "");
  footer.append(button(t("Cancel"), () => handle.close()), apply);

  const refresh = () => {
    const current = ++generation;
    apply.disabled = retry.hidden = true;
    message.textContent = "";
    clean?.(); clean = undefined;
    preview.replaceChildren(el("p", t("Loading…")));
    const snapshot = structuredClone(draft);
    void readChart(context, snapshot).then(plots => {
      if (current !== generation) return;
      clean = drawChart(preview, context, snapshot, plots);
      apply.disabled = false;
    }).catch(error => {
      if (current !== generation) return;
      preview.replaceChildren(); message.textContent = errorMessage(error); retry.hidden = false;
    });
  };

  const update = () => {
    const focus = [...controls.querySelectorAll("select,input,button")].indexOf(document.activeElement!);
    const suggestion = recommend(source, draft);
    const hint = el("div", undefined, "pc-hint");
    hint.append(el("p", suggestion.reason), button(t("Use recommendation"), () => { draft = recommend(source, draft).chart; update(); }), jump);
    const dimensions = el("div", undefined, "pc-fields");
    const dimension = (index: number) => choose(index ? t("Split series by") : t("Category"), draft.groups[index] ?? "",
      [["", t("None")], ...specs.filter(([id]) => id !== draft.groups[1 - index])], value => {
        const previous = draft.groups[index];
        if (value) draft.groups[index] = value;
        else draft.groups.splice(index, 1);
        if (previous && original.has(previous) && resolveSpec(previous, groupable).name !== value.split(":")[0] && !draft.details.includes(previous)) draft.details.push(previous);
        draft.details = draft.details.filter(spec => !draft.groups.includes(spec));
        if (draft.groups.length && draft.mode === "kpi") draft = recommend(source, draft).chart;
        update();
      });
    dimensions.append(dimension(0));
    if (draft.groups.length) dimensions.append(dimension(1));
    dimensions.append(
      choose(t("Presentation"), draft.mode, [["plot", t("Bars and lines")], ["split", t("Separate charts")], ["pie", t("Pie")], ["kpi", t("Totals (KPI)")]],
        mode => { draft.mode = mode; update(); }),
      choose(t("Legend"), draft.legend, [["top", t("Top")], ["bottom", t("Bottom")], ["none", t("Hidden")]], legend => { draft.legend = legend; refresh(); }),
      choose(t("Order by first series"), draft.order, [["default", t("Group order")], ["asc", t("Ascending")], ["desc", t("Descending")]], order => { draft.order = order; refresh(); })
    );
    controls.replaceChildren(hint, dimensions);
    if (draft.details.length) {
      const details = el("div", undefined, "pc-order");
      details.append(el("span", t("Group underlying records by")));
      for (const spec of draft.details) {
        const remove = button(labelOf(spec) + " ×", () => {
          draft.details = draft.details.filter(item => item !== spec); update();
        });
        remove.setAttribute("aria-label", t("Remove {name} from record details", { name: labelOf(spec) }));
        details.append(remove);
      }
      controls.append(details);
    }
    const selected = new Set(draft.series.map(s => s.measure));
    const available = [...measures.values()].filter(m => !selected.has(m.id));
    draft.series.forEach((series, index) => {
      const set = el("fieldset", undefined, "pc-series"), grid = el("div", undefined, "pc-fields");
      const name = el("input"); name.value = series.label; name.maxLength = 80;
      name.placeholder = measures.get(series.measure)?.label ?? series.measure;
      name.addEventListener("input", () => { series.label = name.value; refresh(); });
      const color = el("input"); color.type = "color"; color.value = series.color;
      color.addEventListener("input", () => { series.color = color.value; refresh(); });
      const choices = [...measures.values()].filter(m => m.id === series.measure || !selected.has(m.id));
      grid.append(choose(t("Measure"), series.measure, choices.map(m => [m.id, m.id === "__count" ? m.label : t("Sum") + " · " + m.label]), id => {
        const next = newSeries(measures.get(id)!, index);
        series.measure = id; series.digits = next.digits; update();
      }), labelled(t("Label"), name));
      if (draft.mode === "plot" || draft.mode === "split") grid.append(
        choose(t("Style"), series.kind, [["bar", t("Bar")], ["line", t("Line")]], kind => { series.kind = kind; refresh(); }),
        choose(t("Axis"), series.axis, [["left", t("Left")], ["right", t("Right")]], axis => { series.axis = axis; refresh(); })
      );
      grid.append(labelled(t("Color"), color));
      if (measures.get(series.measure)?.kind === "float") {
        grid.append(choose(t("Decimal places"), String(series.digits), Array.from({ length: 7 }, (_, n) => [String(n), String(n)]),
          digits => { series.digits = Number(digits); refresh(); }));
      }
      set.append(el("legend", t("Series") + " " + (index + 1)), grid);
      if (draft.series.length > 1) {
        const order = el("div", undefined, "pc-order");
        const move = (to: number) => { draft.series.splice(index, 1); draft.series.splice(to, 0, series); update(); };
        if (index > 0) order.append(button(t("Move up"), () => move(index - 1)));
        if (index + 1 < draft.series.length) order.append(button(t("Move down"), () => move(index + 1)));
        order.append(button(t("Remove"), () => { draft.series.splice(index, 1); update(); }));
        set.append(order);
      }
      controls.append(set);
    });
    if (available.length && draft.series.length < PIVOT_MAX_MEASURES) {
      controls.append(button(t("Add series"), () => {
        const next = newSeries(available[0]!, draft.series.length);
        draft.series.push(next);
        const proposed = recommend(source, draft).chart;
        Object.assign(next, proposed.series.at(-1));
        if (draft.mode === "pie" || (draft.mode === "plot" && proposed.mode === "split")) draft.mode = proposed.mode;
        update();
      }));
    }
    if (focus >= 0) controls.querySelectorAll<HTMLElement>("select,input,button")[focus]?.focus();
    refresh();
  };
  let close!: () => void;
  const closed = new Promise<void>(resolve => { close = resolve; });
  const dialogs = source.dialogs ?? new DialogService(error => { message.textContent = errorMessage(error); });
  update();
  const handle = dialogs.open({ body, title: t("Edit chart"), footer, size: "xl", signal: source.signal,
    onClose: () => { generation++; clean?.(); close(); } });
  await closed;
  return result;
}
