/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { createHotkeyBoundary } from "@erpforall/elang";
import { reportHotkeyError } from "../../../../../../web/src/runtime/hotkeys.js";
import { icon } from "../icons.js";
import type { SearchModel } from "./search-model.js";
import { GROUP_INTERVALS } from "./types.js";

let menuSequence = 0;
export function createSearchMenuPanel(model: SearchModel, onUpdate: () => void, trigger?: HTMLButtonElement): {
  element: HTMLElement;
  open(): void;
  close(): void;
  isOpen(): boolean;
  toggle(): void;
  dispose(): void;
} {
  const panel = document.createElement("div");
  panel.className = "erp-search-menu-panel";
  panel.setAttribute("popover", "manual");
  panel.setAttribute("role", "dialog");
  panel.setAttribute("aria-label", "Search filters");
  panel.tabIndex = -1;
  panel.id = `search-menu-${++menuSequence}`;
  if (trigger) {
    trigger.setAttribute("aria-haspopup", "dialog");
    trigger.setAttribute("aria-controls", panel.id);
    trigger.setAttribute("aria-expanded", "false");
  }
  panel.style.display = "none";

  let customFilterOpen = false;
  const errorNotice = document.createElement("p");
  errorNotice.setAttribute("role", "alert");
  errorNotice.hidden = true;
  const apply = (change: () => void): void => {
    try { change(); errorNotice.hidden = true; render(); onUpdate(); }
    catch (error) {
      errorNotice.hidden = false;
      errorNotice.textContent = error instanceof Error ? error.message : "Unable to update this filter.";
    }
  };

  const render = (): void => {
    panel.replaceChildren();

    const container = document.createElement("div");
    container.className = "erp-search-menu-sections";

    // 1. FILTERS SECTION
    const filtersSection = document.createElement("div");
    filtersSection.className = "erp-search-section erp-filters-section";

    const filterHeader = document.createElement("div");
    filterHeader.className = "erp-search-section-header";
    filterHeader.innerHTML = `
      <svg class="erp-section-icon" viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
        <path fill="currentColor" d="M10 18h4v-2h-4v2zM3 6v2h18V6H3zm3 7h12v-2H6v2z"/>
      </svg>
      <span>Filters</span>
    `;
    filtersSection.append(filterHeader);

    const filterList = document.createElement("div");
    filterList.className = "erp-search-section-list";

    for (const filter of model.getFilters()) {
      if (filter.type === "dateFilter" && filter.dateOptions) {
        // Date filter with options
        const dateGroup = document.createElement("div");
        dateGroup.className = "erp-search-item erp-search-item-group";

        const title = document.createElement("div");
        title.className = "erp-search-item-title";
        title.textContent = filter.description;
        dateGroup.append(title);

        for (const opt of filter.dateOptions) {
          const optRow = document.createElement("button");
          optRow.type = "button";
          optRow.className = `erp-search-menu-item ${opt.isActive ? "active" : ""}`;
          optRow.setAttribute("role", "checkbox");
          optRow.setAttribute("aria-checked", String(opt.isActive));

          const check = document.createElement("span");
          check.className = "erp-check-icon";
          check.classList.toggle("is-on", opt.isActive);

          const label = document.createElement("span");
          label.className = "erp-item-label";
          label.textContent = opt.label;

          optRow.append(check, label);
          optRow.addEventListener("click", () => {
            apply(() => model.toggleDateOption(filter.id, opt.id));
          });
          dateGroup.append(optRow);
        }
        filterList.append(dateGroup);
      } else {
        const itemRow = document.createElement("button");
        itemRow.type = "button";
        itemRow.className = `erp-search-menu-item ${filter.isActive ? "active" : ""}`;
        itemRow.setAttribute("role", "checkbox");
        itemRow.setAttribute("aria-checked", String(filter.isActive));

        const check = document.createElement("span");
        check.className = "erp-check-icon";
        check.classList.toggle("is-on", filter.isActive);

        const label = document.createElement("span");
        label.className = "erp-item-label";
        label.textContent = filter.description;

        itemRow.append(check, label);
        itemRow.addEventListener("click", () => {
          apply(() => model.toggleFilter(filter.id));
        });
        filterList.append(itemRow);
      }
    }

    // Custom Filter Toggle & Form
    const divider1 = document.createElement("hr");
    divider1.className = "erp-menu-divider";
    filterList.append(divider1);

    const customFilterToggle = document.createElement("button");
    customFilterToggle.type = "button";
    customFilterToggle.className = "erp-search-toggle-form-btn";
    customFilterToggle.textContent = customFilterOpen ? "− Custom Filter" : "+ Add Custom Filter";
    customFilterToggle.addEventListener("click", () => {
      customFilterOpen = !customFilterOpen;
      render();
    });
    filterList.append(customFilterToggle);

    if (customFilterOpen) {
      const customForm = document.createElement("form");
      customForm.className = "erp-custom-filter-form";

      const fieldSelect = document.createElement("select");
      fieldSelect.className = "erp-custom-field-select";
      fieldSelect.setAttribute("aria-label", "Custom filter field");
      for (const [name, field] of model.fields.entries()) {
        const opt = new Option(field.label || name, name);
        fieldSelect.append(opt);
      }

      const opSelect = document.createElement("select");
      opSelect.className = "erp-custom-op-select";
      opSelect.setAttribute("aria-label", "Custom filter operator");
      opSelect.append(
        new Option("contains", "ilike"),
        new Option("is equal to", "="),
        new Option("is not equal to", "!="),
        new Option("greater than", ">"),
        new Option("less than", "<"),
        new Option("greater or equal", ">="),
        new Option("less or equal", "<=")
      );

      const valInput = document.createElement("input");
      valInput.className = "erp-custom-val-input";
      valInput.type = "text";
      valInput.placeholder = "Value…";
      valInput.setAttribute("aria-label", "Custom filter value");

      const applyBtn = document.createElement("button");
      applyBtn.type = "submit";
      applyBtn.className = "erp-btn erp-btn-sm erp-btn-primary";
      applyBtn.textContent = "Apply";

      const note = document.createElement("p");
      note.className = "erp-custom-filter-note muted";
      note.hidden = true;

      customForm.append(fieldSelect, opSelect, valInput, applyBtn, note);
      customForm.addEventListener("submit", e => {
        e.preventDefault();
        e.stopPropagation();
        const fieldName = fieldSelect.value;
        const op = opSelect.value;
        const val = valInput.value.trim();
        if (fieldName && val) {
          try {
            model.addCustomFilter(fieldName, op, val);
            customFilterOpen = false;
            render();
            onUpdate();
          } catch (error) {
            note.setAttribute("role", "alert");
            note.hidden = false;
            note.textContent = error instanceof Error ? error.message : "Unable to apply this filter.";
          }
        }
      });
      filterList.append(customForm);
    }
    if (!model.viewFiltersReady()) {
      const status = document.createElement("p");
      status.className = "erp-search-section-status muted";
      status.setAttribute("role", "status");
      status.textContent = viewFiltersLoading ? "Loading the search view's filters…" : "The search view's filters are unavailable.";
      filterList.append(status);
    }
    const skippedFilters = model.getSkippedFilters();
    if (skippedFilters.length) {
      const note = document.createElement("p");
      note.className = "erp-search-section-status muted";
      note.textContent = `Not offered here: ${skippedFilters.map(item => `${item.description} (${item.reason})`).join("; ")}.`;
      filterList.append(note);
    }

    filtersSection.append(filterList);
    container.append(filtersSection);
    if (model.hasGroupBy()) container.append(groupBySection());
    if (model.hasFavorites()) container.append(favoritesSection());

    panel.append(container, errorNotice);
  };

  // The Group By section: the search view's declared items, then "Add Custom Group". The catalogue is loaded
  // the first time the menu opens, so a list that is never grouped costs no request.
  let groupByLoading = false;
  const groupBySection = (): HTMLElement => {
    const section = document.createElement("div");
    section.className = "erp-search-section erp-groupby-section";
    const header = document.createElement("div");
    header.className = "erp-search-section-header";
    header.innerHTML = `
      <svg class="erp-section-icon" viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
        <path fill="currentColor" d="M3 13h2v-2H3v2zm0 4h2v-2H3v2zm0-8h2V7H3v2zm4 4h14v-2H7v2zm0 4h14v-2H7v2zM7 7v2h14V7H7z"/>
      </svg>
      <span>Group By</span>
    `;
    section.append(header);
    const list = document.createElement("div");
    list.className = "erp-search-section-list";
    section.append(list);
    if (!model.groupByReady()) {
      const status = document.createElement("p");
      status.className = "erp-search-section-status muted";
      status.setAttribute("role", "status");
      status.textContent = groupByLoading ? "Loading group-by choices…" : "Group-by choices are unavailable.";
      list.append(status);
      return section;
    }
    for (const item of model.getGroupBys()) {
      const row = document.createElement("button");
      row.type = "button";
      row.className = `erp-search-menu-item ${item.isActive ? "active" : ""}`;
      row.setAttribute("role", "checkbox");
      row.setAttribute("aria-checked", String(item.isActive));
      const check = document.createElement("span");
      check.className = "erp-check-icon";
      check.classList.toggle("is-on", item.isActive);
      const label = document.createElement("span");
      label.className = "erp-item-label";
      label.textContent = item.description;
      row.append(check, label);
      row.addEventListener("click", () => apply(() => model.toggleGroupBy(item.id)));
      list.append(row);
    }
    const fields = model.getGroupableFields();
    if (fields.length) {
      const select = document.createElement("select");
      select.className = "erp-custom-group-select";
      select.setAttribute("aria-label", "Add custom group");
      select.append(new Option("Add Custom Group", ""));
      for (const field of fields) {
        // A date field offers intervals when its owner enables temporal grouping.
        if (model.hasGroupByIntervals() && ((field.kind as string) === "date" || (field.kind as string) === "datetime")) {
          const dates = document.createElement("optgroup");
          dates.label = field.label;
          for (const [interval, label] of GROUP_INTERVALS) dates.append(new Option(label, `${field.name}:${interval}`));
          select.append(dates);
        } else select.append(new Option(field.label, field.name));
      }
      select.addEventListener("change", () => {
        const chosen = select.value;
        select.value = "";
        if (chosen) apply(() => model.addCustomGroupBy(chosen));
      });
      list.append(select);
    }
    const skipped = model.getSkippedGroupBys();
    if (skipped.length) {
      const note = document.createElement("p");
      note.className = "erp-search-section-status muted";
      note.textContent = `Not offered here: ${skipped.map(item => `${item.description} (${item.reason})`).join("; ")}.`;
      list.append(note);
    }
    return section;
  };
  // The Favorites section: the saved searches of this list, then "Save current search". Read on the first open, like Group By.
  let favoritesLoading = false, saveOpen = false;
  const favoritesSection = (): HTMLElement => {
    const section = document.createElement("div");
    section.className = "erp-search-section erp-favorites-section";
    const header = document.createElement("div");
    header.className = "erp-search-section-header";
    header.innerHTML = `
      <svg class="erp-section-icon" viewBox="0 0 24 24" width="16" height="16" aria-hidden="true">
        <path fill="currentColor" d="M12 17.27L18.18 21l-1.64-7.03L22 9.24l-7.19-.61L12 2 9.19 8.63 2 9.24l5.46 4.73L5.82 21z"/>
      </svg>
      <span>Favorites</span>
    `;
    const list = document.createElement("div");
    list.className = "erp-search-section-list";
    section.append(header, list);
    if (!model.favoritesReady()) {
      const status = document.createElement("p");
      status.className = "erp-search-section-status muted";
      status.setAttribute("role", "status");
      status.textContent = favoritesLoading ? "Loading favorites…" : "Favorites are unavailable.";
      list.append(status);
      return section;
    }
    for (const item of model.getFavorites()) {
      const line = document.createElement("div");
      line.className = "erp-favorite-line";
      const row = document.createElement("button");
      row.type = "button";
      row.className = `erp-search-menu-item ${item.isActive ? "active" : ""}`;
      row.setAttribute("role", "checkbox");
      row.setAttribute("aria-checked", String(item.isActive));
      row.disabled = item.problem !== undefined;
      const check = document.createElement("span");
      check.className = "erp-check-icon";
      check.classList.toggle("is-on", item.isActive);
      const label = document.createElement("span");
      label.className = "erp-item-label";
      const marks = [item.isDefault ? "default" : "", item.isShared ? "shared" : ""].filter(Boolean);
      label.textContent = marks.length ? `${item.name} (${marks.join(", ")})` : item.name;
      row.append(check, label);
      row.addEventListener("click", () => apply(() => model.toggleFavorite(item.id)));
      line.append(row);
      if (item.isOwn) {
        const remove = document.createElement("button");
        remove.type = "button";
        remove.className = "erp-favorite-delete";
        remove.setAttribute("aria-label", `Delete favorite ${item.name}`);
        remove.append(icon("x"));
        remove.addEventListener("click", () => run(model.deleteFavorite(item.id), "Unable to delete this favorite."));
        line.append(remove);
      }
      const note = item.problem ? `Cannot be applied: ${item.problem}.` : item.sort.length && !model.layout ? "Its list order is not applied." : "";
      if (note) {
        const muted = document.createElement("p");
        muted.className = "erp-search-section-status muted";
        muted.textContent = note;
        line.append(muted);
      }
      list.append(line);
    }
    const toggle = document.createElement("button");
    toggle.type = "button";
    toggle.className = "erp-search-toggle-form-btn";
    toggle.textContent = saveOpen ? "− Save current search" : "+ Save current search";
    toggle.addEventListener("click", () => { saveOpen = !saveOpen; render(); });
    list.append(toggle);
    if (saveOpen) {
      const form = document.createElement("form");
      form.className = "erp-save-favorite-form";
      const name = document.createElement("input");
      name.type = "text"; name.required = true; name.maxLength = 256;
      name.className = "erp-favorite-name";
      name.setAttribute("aria-label", "Favorite name");
      name.placeholder = "Name…";
      const option = (text: string, className: string): HTMLInputElement => {
        const box = document.createElement("input");
        box.type = "checkbox"; box.className = className;
        const wrap = document.createElement("label");
        wrap.append(box, ` ${text}`);
        form.append(wrap);
        return box;
      };
      form.append(name);
      const asDefault = option("Default filter", "erp-favorite-default"), shared = option("Shared", "erp-favorite-shared");
      const layout = model.layout ? option("Include columns and sort", "erp-favorite-layout") : undefined;
      if (layout) layout.checked = true;
      const save = document.createElement("button");
      save.type = "submit";
      save.className = "erp-btn erp-btn-sm erp-btn-primary";
      save.textContent = "Save";
      form.append(save);
      form.addEventListener("submit", event => {
        event.preventDefault(); event.stopPropagation();
        if (!name.value.trim()) return;
        saveOpen = false;
        run(model.saveFavorite(name.value, asDefault.checked, shared.checked, layout?.checked), "Unable to save this favorite.");
      });
      list.append(form);
    }
    return section;
  };
  /** Finish an asynchronous change: redraw and refresh the list, or show why it failed. */
  const run = (change: Promise<unknown>, fallback: string): void => {
    change.then(() => { errorNotice.hidden = true; if (isOpen()) render(); onUpdate(); }, error => {
      errorNotice.hidden = false;
      errorNotice.textContent = error instanceof Error ? error.message : fallback;
      if (isOpen()) render();
    });
  };
  const loadFavorites = (): void => {
    if (!model.hasFavorites() || model.favoritesReady() || favoritesLoading) return;
    favoritesLoading = true;
    model.loadFavorites().then(() => undefined, error => {
      errorNotice.hidden = false;
      errorNotice.textContent = error instanceof Error ? error.message : "Unable to load the favorites.";
    }).finally(() => { favoritesLoading = false; if (isOpen()) render(); });
  };
  let viewFiltersLoading = false;
  const loadViewFilters = (): void => {
    if (model.viewFiltersReady() || viewFiltersLoading) return;
    viewFiltersLoading = true;
    model.loadViewFilters().then(() => undefined, error => {
      errorNotice.hidden = false;
      errorNotice.textContent = error instanceof Error ? error.message : "Unable to load the search view's filters.";
    }).finally(() => { viewFiltersLoading = false; if (isOpen()) render(); });
  };
  const loadGroupBy = (): void => {
    if (!model.hasGroupBy() || model.groupByReady() || groupByLoading) return;
    groupByLoading = true;
    errorNotice.hidden = true;
    model.loadGroupByCatalogue().then(() => undefined, error => {
      errorNotice.hidden = false;
      errorNotice.textContent = error instanceof Error ? error.message : "Unable to load the group-by choices.";
    }).finally(() => { groupByLoading = false; if (isOpen()) render(); });
  };

  const handleDocumentClick = (e: MouseEvent): void => {
    if (panel.style.display !== "none" && !e.composedPath().includes(panel)) {
      // Check if click target was the toggler button
      const target = e.target as HTMLElement;
      if (!target.closest(".search-menu-toggle")) {
        close();
      }
    }
  };

  let hotkeys: ReturnType<typeof createHotkeyBoundary> | undefined;

  const fitViewport = (): void => {
    const anchor = panel.parentElement?.getBoundingClientRect();
    if (!anchor) return;
    // The top layer escapes the toolbar's backdrop filter and clipping while preserving
    // form ownership and keyboard navigation. Clear the popover's default centred inset.
    panel.style.position = "fixed";
    panel.style.inset = "auto";
    panel.style.margin = "0";
    panel.style.removeProperty("--search-menu-space");
    const { width, height } = panel.getBoundingClientRect();
    const left = Math.max(16, Math.min(anchor.right - width, window.innerWidth - width - 16));
    const below = window.innerHeight - anchor.bottom - 6 - 16;
    const above = anchor.top - 6 - 16;
    const upwards = height > below && above > below;
    const allowance = Math.max(0, upwards ? above : below);
    const top = upwards ? anchor.top - 6 - Math.min(height, allowance) : anchor.bottom + 6;
    panel.style.setProperty("--search-menu-space", `${allowance}px`);
    panel.style.left = `${left}px`;
    panel.style.top = `${Math.max(16, top)}px`;
  };

  // A toolbar can reflow after viewport resize (fonts, facets and adjacent tools).
  // Fit after its actual layout change as well as the window event.
  const anchorResize = typeof ResizeObserver === "function" ? new ResizeObserver(() => {
    if (panel.style.display !== "none") fitViewport();
  }) : undefined;
  const open = (): void => {
    hotkeys?.dispose(); hotkeys = undefined;
    loadGroupBy();
    loadViewFilters();
    loadFavorites();
    render();
    panel.style.display = "block";
    if (panel.isConnected) panel.showPopover?.();
    trigger?.setAttribute("aria-expanded", "true");
    try { hotkeys = createHotkeyBoundary(panel, { report: reportHotkeyError, onEscape: () => { close(); trigger?.focus(); } }); }
    catch (error) { close(); throw error; }
    fitViewport();
    panel.focus({ preventScroll: true });
    window.addEventListener("resize", fitViewport);
    window.addEventListener("scroll", fitViewport, true);
    if (panel.parentElement) anchorResize?.observe(panel.parentElement);
    document.addEventListener("click", handleDocumentClick);

  };

  // A chip removed (or the search cleared) while the menu is open must uncheck its item.
  const unsubscribe = model.subscribe(() => { if (isOpen()) render(); });
  const close = (): void => {
    if (panel.isConnected) panel.hidePopover?.();
    panel.style.display = "none";
    trigger?.setAttribute("aria-expanded", "false");
    window.removeEventListener("resize", fitViewport);
    window.removeEventListener("scroll", fitViewport, true);
    anchorResize?.disconnect();
    document.removeEventListener("click", handleDocumentClick);
    hotkeys?.dispose(); hotkeys = undefined;
  };

  const isOpen = (): boolean => panel.style.display !== "none";

  const toggle = (): void => {
    if (isOpen()) close();
    else open();
  };

  const dispose = (): void => {
    unsubscribe();
    close();
    panel.remove();
  };

  return { element: panel, open, close, isOpen, toggle, dispose };
}
