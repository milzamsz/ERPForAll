/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { csvCell } from "./csv.js";
import { clientLanguage, icon } from "@erpforall/client";
import { numberFormatter, compareNumeric } from "./numeric.js";
import { translator } from "../surface-i18n.js";

export type ColumnItem =
  | string
  | {
      key?: string;
      label?: string;
      name?: string;
      title?: string;
      field?: string;
      dataIndex?: string;
    };

export type TableSpec = {
  formats?: unknown;
  allowExport?: boolean;
  lang?: string;
  title?: string;
  columns?: ColumnItem[];
  rows?: unknown[];
  records?: Record<string, unknown>[];
};

interface NormalizedColumn {
  key: string;
  label: string;
}

export function renderRichTable(spec: TableSpec): HTMLElement {
  const t = translator(spec.lang);
  const container = document.createElement("div");
  container.className = "canvas-table-container";

  const rawInputRows: unknown[] = Array.isArray(spec.rows)
    ? spec.rows
    : Array.isArray(spec.records)
    ? spec.records
    : [];

  // Normalize column definitions from strings, objects, or keys
  let normalizedCols: NormalizedColumn[] = [];
  if (Array.isArray(spec.columns) && spec.columns.length > 0) {
    normalizedCols = spec.columns.map((col, idx) => {
      if (typeof col === "string") {
        return { key: col, label: col };
      }
      if (typeof col === "object" && col !== null) {
        const obj = col as Record<string, unknown>;
        const key = String(
          obj["key"] ??
            obj["name"] ??
            obj["field"] ??
            obj["dataIndex"] ??
            obj["id"] ??
            obj["label"] ??
            `col_${idx}`
        );
        const label = String(
          obj["label"] ??
            obj["title"] ??
            obj["header"] ??
            obj["name"] ??
            obj["key"] ??
            t("Col {index}", {index:idx + 1})
        );
        return { key, label };
      }
      return { key: String(col), label: String(col) };
    });
  }

  // If columns are empty or not specified, derive from the first row object's keys
  if (!normalizedCols.length && rawInputRows.length > 0) {
    const first = rawInputRows[0];
    if (typeof first === "object" && first !== null && !Array.isArray(first)) {
      normalizedCols = Object.keys(first).map(k => ({ key: k, label: k }));
    }
  }

  if (!normalizedCols.length) {
    container.textContent = rawInputRows.length ? t("No columns defined.") : t("No data to display.");
    return container;
  }

  // Use relation labels for sorting, filtering and export. Keep numeric values unformatted.
  function scalar(cell: unknown) {
    if (Array.isArray(cell) && cell.length === 2) {
      if (cell[1] === false) return null;
      if (typeof cell[1] === "string") return cell[1];
    }
    if (cell == null || typeof cell === "number" || typeof cell === "boolean") return cell ?? null;
    return String(cell);
  }
  const rawRows: (string | number | boolean | null)[][] = rawInputRows.map(row => {
    if (Array.isArray(row)) {
      return row.map(scalar);
    }
    if (typeof row === "object" && row !== null) {
      const rec = row as Record<string, unknown>;
      return normalizedCols.map(col => {
        const k = col.key;
        const l = col.label;
        const kLow = k.toLowerCase();
        const lLow = l.toLowerCase();
        const val =
          rec[k] ??
          rec[l] ??
          rec[kLow] ??
          rec[lLow] ??
          rec[k.replace(/ /g, "_").toLowerCase()] ??
          rec[l.replace(/ /g, "_").toLowerCase()];
        return scalar(val);
      });
    }
    return [scalar(row)];
  });

  const formats = spec.formats && typeof spec.formats === "object" ? spec.formats as Record<string, unknown> : {};
  const format = numberFormatter(spec.lang ?? clientLanguage());
  const columns = normalizedCols.map(({key}) => {
    const hint = Object.hasOwn(formats, key) ? formats[key] : undefined;
    const currency = hint && typeof hint === "object" && "currency_field" in hint ? hint.currency_field : undefined;
    return {hint, currency: currency ? normalizedCols.findIndex(col => col.key === currency) : -1};
  });
  const numericColumns = normalizedCols.map((_, index) => {
    if (columns[index]?.hint) return true;
    const values = rawRows.map(row => row[index]).filter(value => value != null && value !== "");
    return values.length > 0 && values.every(value => typeof value === "number" ||
      (typeof value === "string" && /^[-+]?\d[\d.,]*$/.test(value)));
  });

  // Keep the scale fixed when the reader searches or sorts the report.
  const countColumn = normalizedCols.findIndex(col => col.key === "id:count");
  const maximum = countColumn < 0 || rawRows.length < 2 ? 0 :
    rawRows.reduce((peak, row) => Math.max(peak, Number(row[countColumn])), 0);
  let sortColIndex = -1;
  let sortAsc = true;
  let filterText = "";
  let displayRows = [...rawRows];

  // Toolbar (Filter & CSV Export)
  const toolbar = document.createElement("div");
  toolbar.className = "canvas-table-toolbar";

  const searchBox = document.createElement("input");
  searchBox.type = "search";
  searchBox.placeholder = t("Search this table…");
  searchBox.setAttribute("aria-label", t("Search this table"));
  searchBox.className = "canvas-table-search";

  const exportBtn = document.createElement("button");
  exportBtn.type = "button";
  exportBtn.className = "erp-button erp-button-secondary canvas-table-export";
  exportBtn.textContent = t("Export CSV");

  const countBadge = document.createElement("span");
  countBadge.className = "canvas-table-count";

  toolbar.append(searchBox);
  if (spec.allowExport !== false) toolbar.append(exportBtn);
  toolbar.append(countBadge);

  // Table element
  const scrollWrapper = document.createElement("div");
  scrollWrapper.className = "canvas-table-scroll";

  const table = document.createElement("table");
  table.className = "list-table list-auto-layout canvas-data-table";

  const thead = table.createTHead();
  const headerRow = thead.insertRow();

  normalizedCols.forEach((col, idx) => {
    const th = document.createElement("th");
    th.scope = "col";
    th.className = "canvas-th-sortable";
    th.classList.toggle("list-number", numericColumns[idx] === true);
    th.setAttribute("aria-sort", "none");
    th.tabIndex = 0;

    const labelSpan = document.createElement("span");
    labelSpan.textContent = col.label;

    const sortIndicator = document.createElement("span");
    sortIndicator.className = "canvas-sort-indicator";

    th.append(labelSpan, sortIndicator);

    const sortColumn = () => {
      if (sortColIndex === idx) {
        sortAsc = !sortAsc;
      } else {
        sortColIndex = idx;
        sortAsc = true;
      }
      renderRows();
    };
    th.addEventListener("click", sortColumn);
    th.addEventListener("keydown", event => {
      if (event.key === "Enter" || event.key === " ") {
        event.preventDefault();
        sortColumn();
      }
    });

    headerRow.append(th);
  });

  const tbody = table.createTBody();
  function displayCell(row: unknown[], index: number) {
    const value = row[index], col = columns[index];
    if (value == null) return "—";
    if (normalizedCols[index]?.key === "id") return String(value);
    if (col?.hint || typeof value === "number") return format(value, col?.hint, row[col?.currency ?? -1]);
    return String(value);
  }

  function updateDisplayRows() {
    let rows = [...rawRows];
    if (filterText.trim()) {
      const q = filterText.toLowerCase();
      rows = rows.filter(r =>
        r.some((cell, i) => cell !== null && (String(cell).toLowerCase().includes(q) || displayCell(r, i).toLowerCase().includes(q)))
      );
    }
    if (sortColIndex >= 0) {
      rows.sort((a, b) => {
        const valA = Array.isArray(a) ? a[sortColIndex] : null;
        const valB = Array.isArray(b) ? b[sortColIndex] : null;
        if (valA === valB) return 0;
        if (valA === null || valA === undefined) return 1;
        if (valB === null || valB === undefined) return -1;
        if (columns[sortColIndex]?.hint) {
          const order = compareNumeric(valA, valB);
          if (order !== undefined) return sortAsc ? order : -order;
        }
        if (typeof valA === "number" && typeof valB === "number") {
          return sortAsc ? valA - valB : valB - valA;
        }
        const strA = String(valA);
        const strB = String(valB);
        return sortAsc ? strA.localeCompare(strB) : strB.localeCompare(strA);
      });
    }
    displayRows = rows;
    const count = displayRows.length;
    countBadge.textContent = count === 1 ? t("{count} row", {count}) : t("{count} rows", {count});
  }

  function renderRows() {
    updateDisplayRows();

    // Update header sort indicators
    headerRow.querySelectorAll("th").forEach((th, idx) => {
      const indicator = th.querySelector(".canvas-sort-indicator");
      if (idx === sortColIndex) {
        th.setAttribute("aria-sort", sortAsc ? "ascending" : "descending");
        th.classList.add("active-sort");
        indicator?.replaceChildren(icon("chevron-down"));
      } else {
        th.setAttribute("aria-sort", "none");
        th.classList.remove("active-sort");
        indicator?.replaceChildren();
      }
    });

    tbody.replaceChildren();
    if (!displayRows.length) {
      const emptyTr = tbody.insertRow();
      const emptyTd = emptyTr.insertCell();
      emptyTd.colSpan = normalizedCols.length;
      emptyTd.className = "canvas-td-empty";
      emptyTd.textContent = t("No rows match your search.");
      return;
    }

    displayRows.forEach(row => {
      const tr = tbody.insertRow();
      const cells = Array.isArray(row) ? row : [row];
      cells.forEach((val, index) => {
        const td = tr.insertCell();
        td.classList.toggle("list-number", numericColumns[index] === true);
        if (index === countColumn && maximum > 0 && Number.isSafeInteger(Number(val)) && val != null && Number(val) >= 0) {
          td.classList.add("ai-count");
          td.classList.toggle("is-peak", Number(val) === maximum);
          td.style.setProperty("--count-width", 100 * (Number(val) / maximum) + "%");
        }
        td.textContent = displayCell(cells, index);
        if (val === null || val === undefined || (val === false && columns[index]?.hint)) {
          td.classList.add("cell-null");
        } else if (typeof val === "number" || columns[index]?.hint) {
          td.classList.add("cell-numeric");
        }
      });
    });
  }

  searchBox.addEventListener("input", () => {
    filterText = searchBox.value;
    renderRows();
  });

  exportBtn.addEventListener("click", () => {
    const title = spec.title || t("table-export");
    const csvLines = [
      normalizedCols.map(c => csvCell(c.label)).join(","),
      ...displayRows.map(r =>
        (Array.isArray(r) ? r : [r]).map(csvCell).join(",")
      ),
    ];
    const blob = new Blob([csvLines.join("\n")], { type: "text/csv;charset=utf-8;" });
    const url = URL.createObjectURL(blob);
    const a = document.createElement("a");
    a.href = url;
    a.download = `${title.toLowerCase().replace(/[^a-z0-9_-]/g, "_")}-${Date.now()}.csv`;
    a.click();
    URL.revokeObjectURL(url);
  });

  scrollWrapper.append(table);
  container.append(toolbar, scrollWrapper);
  renderRows();
  return container;
}
