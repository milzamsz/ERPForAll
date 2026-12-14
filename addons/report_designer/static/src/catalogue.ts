/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, el, icon } from "@erpforall/client";
import { action } from "./controls.js";
import type { Installed } from "./native.js";
import type { Revision } from "./store.js";

export const statusLabel = { draft: "Draft", published: "Published", retired: "Retired" };
const kinds = ["All", "Installed", "Custom layouts", "POS receipts"] as const;
export interface Filter {
  kind: (typeof kinds)[number];
  query: string;
}
interface Options {
  company: string;
  reports: Installed[];
  revisions: Revision[];
  filter: Filter;
  create(): void;
  importFile(): void;
  open(entry: Installed | Revision): void;
}

export function catalogue({ company, reports, revisions, filter, create, importFile, open }: Options): HTMLElement {
  const area = el("section", undefined, "rd-catalogue");
  const head = el("header");
  const brand = el("div", undefined, "rd-brand");
  const title = el("div");
  title.append(el("strong", "Report Designer"), el("small", company));
  brand.append(icon("printer"), title);
  head.append(
    brand,
    action("Import JSON", importFile, "folder-open"),
    action("New layout", create, "plus", "rd-primary"),
  );

  const count = el("span", undefined, "rd-count");
  count.setAttribute("role", "status");
  const tools = el("div", undefined, "rd-find");
  const search = el("input");
  search.type = "search";
  search.placeholder = "Search by name, model or report ID";
  search.setAttribute("aria-label", "Search reports");
  search.value = filter.query;
  const box = el("label");
  box.append(icon("search"), search);
  tools.append(el("h2", "Reports"), count, box);
  const filters = el("div", undefined, "rd-filters");
  filters.setAttribute("role", "group");
  filters.setAttribute("aria-label", "Report type");
  const labels = el("div", undefined, "rd-columns");
  labels.setAttribute("aria-hidden", "true");
  for (const name of ["Report", "Model", "Type", "Status"]) labels.append(el("span", name));
  const list = el("div", undefined, "rd-results");
  const entries = [...revisions, ...reports]
    .sort((a, b) => a.name.localeCompare(b.name))
    .map((entry) => {
      const installed = "report" in entry;
      const model = installed ? entry.model : entry.target;
      const receipt = model === "pos.receipt";
      const kind = installed ? "Installed" : receipt ? "POS receipts" : "Custom layouts";
      const detail = installed ? entry.report : receipt ? entry.series + " mm" : "";
      const terms = [entry.name, model, detail, kind, installed ? "" : statusLabel[entry.state]]
        .join(" ")
        .toLowerCase();
      return { entry, model, kind, detail, terms };
    });

  const tabs = kinds.map((kind) =>
    action(kind, () => {
      filter.kind = kind;
      show();
    }),
  );
  filters.append(...tabs);
  function show() {
    const query = filter.query.trim().toLowerCase();
    tabs.forEach((btn, i) => btn.setAttribute("aria-pressed", String(kinds[i] === filter.kind)));
    const rows = document.createDocumentFragment();
    for (const { entry, model, kind, detail, terms } of entries) {
      if ((filter.kind !== "All" && filter.kind !== kind) || !terms.includes(query)) continue;
      const row = button("", () => open(entry), "rd-report");
      const caption = el("span", undefined, "rd-caption");
      const name = el("span");
      name.append(el("strong", entry.name));
      if (detail) name.append(el("small", detail));
      caption.append(
        icon(kind === "Installed" ? "file-text" : kind === "POS receipts" ? "receipt" : "layout-grid"),
        name,
      );
      const type = kind === "Installed" ? "Print report" : kind === "POS receipts" ? "POS receipt" : "Custom layout";
      const version = "report" in entry ? "Installed" : `${statusLabel[entry.state]} · v${entry.revision}`;
      row.append(
        caption,
        el("span", model, "rd-model"),
        el("span", type, "rd-type"),
        el("span", version, "rd-revision" + ("state" in entry ? " rd-" + entry.state : "")),
        icon("chevron-right"),
      );
      row.title = "Open " + entry.name;
      rows.append(row);
    }
    count.textContent = String(rows.childElementCount);
    if (!rows.childElementCount) {
      const empty = el("div", undefined, "rd-empty");
      if (query || filter.kind !== "All") {
        empty.append(
          el("strong", "No matching reports"),
          action("Clear filters", () => {
            search.value = filter.query = "";
            filter.kind = "All";
            show();
            search.focus();
          }),
        );
      } else
        empty.append(
          el("strong", "No reports available"),
          el("span", "Create a layout or import a JSON file to get started."),
        );
      rows.append(empty);
    }
    list.replaceChildren(rows);
    area.scrollTop = 0;
  }
  search.oninput = () => {
    filter.query = search.value;
    show();
  };
  show();
  area.append(head, tools, filters, labels, list);
  return area;
}
