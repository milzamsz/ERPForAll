/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { bindScreenActions } from "../screen-actions.js";
import { icon } from "../icons.js";
import { attachMenuDropdown } from "../menu-dropdown.js";
import type { AutocompleteItem } from "./types.js";
import type { SearchModel } from "./search-model.js";
import { createSearchMenuPanel } from "./search-menu-panel.js";

export function createSearchBar(
  model: SearchModel,
  onSearchChange: () => void | Promise<void>
): {
  element: HTMLElement;
  input: HTMLInputElement;
  form: HTMLFormElement;
  /** The field picker: a styled dropdown whose `value` is the chosen field name (as a select's would be).
   *  Setting `value` from code does not reorder open suggestions; picking an option does. */
  fieldSelect: HTMLElement & { value: string };
  render(): void;
  dispose(): void;
} {
  const form = document.createElement("form");
  form.className = "search-form erp-search-view";
  form.setAttribute("role", "search");

  const errorNotice = document.createElement("p");
  errorNotice.setAttribute("role", "alert");
  errorNotice.hidden = true;
  const showError = (error: unknown): void => {
    errorNotice.hidden = false;
    errorNotice.textContent = error instanceof Error ? error.message : "Unable to update this search.";
  };
  const notifySearchChange = (): void => {
    errorNotice.hidden = true;
    try { Promise.resolve(onSearchChange()).catch(showError); }
    catch (error) { showError(error); }
  };

  const inputContainer = document.createElement("div");
  inputContainer.className = "erp-search-input-container";

  // Search magnifying glass icon
  const iconWrapper = document.createElement("span");
  iconWrapper.className = "erp-search-icon-wrapper";
  iconWrapper.append(icon("search"));

  const chipsContainer = document.createElement("div");
  chipsContainer.className = "search-chips erp-search-chips";
  chipsContainer.setAttribute("role", "list");
  chipsContainer.setAttribute("aria-label", "Search filters");

  const input = document.createElement("input");
  input.type = "search";
  input.className = "search-input o_searchview_input";
  input.placeholder = "Search…";
  input.setAttribute("role", "searchbox");
  input.setAttribute("aria-label", "Search records");
  input.autocomplete = "off";
  bindScreenActions(input, [{ id: "focus_search", label: "Search records", run: () => input.focus() }]);
  input.maxLength = 256;
  // The chip being edited and the value of it shown in the input.
  let editingFacetId: string | undefined;
  let editingValue = "";

  // Search field picker: the shared menu dropdown, not a native select. Same labels as the chips.
  const fieldSelect = Object.assign(document.createElement("div"), { value: "" });
  fieldSelect.className = "search-field-select nav-dropdown";
  const fieldTrigger = document.createElement("button");
  fieldTrigger.type = "button";
  fieldTrigger.className = "search-field-trigger";
  fieldTrigger.setAttribute("aria-label", "Search field");
  const fieldMenu = document.createElement("div");
  fieldMenu.className = "nav-dropdown-menu search-field-menu";
  fieldMenu.setAttribute("aria-label", "Search field");
  const fieldOptions = new Map<string, HTMLButtonElement>();
  let fieldValue = "";
  const setField = (name: string): void => {
    if (!fieldOptions.has(name)) return;
    fieldValue = name;
    // The accessible name contains the visible name (WCAG 2.5.3).
    fieldTrigger.setAttribute("aria-label", `Search field: ${model.fieldLabel(name)}`);
    fieldTrigger.replaceChildren(Object.assign(document.createElement("span"), { textContent: model.fieldLabel(name) }), icon("chevron-down"));
    for (const [key, option] of fieldOptions) option.setAttribute("aria-checked", String(key === name));
  };
  Object.defineProperty(fieldSelect, "value", { get: () => fieldValue, set: setField });
  const fieldDropdown = attachMenuDropdown({ trigger: fieldTrigger, menu: fieldMenu, mode: "class-open" });
  for (const field of model.getSearchableFields()) {
    const option = document.createElement("button");
    option.type = "button";
    option.className = "dropdown-item search-field-option";
    option.setAttribute("role", "menuitemradio");
    option.dataset["field"] = field.name;
    option.textContent = model.fieldLabel(field.name);
    // Back to the input with the suggestions reordered, so Enter searches the picked field.
    // `refreshAutocomplete` is declared below; this handler only runs after construction.
    option.addEventListener("click", () => {
      setField(field.name);
      fieldDropdown.close(false);
      errorNotice.hidden = true;
      input.focus();
      refreshAutocomplete();
    });
    fieldOptions.set(field.name, option);
    fieldMenu.append(option);
  }
  fieldSelect.append(fieldTrigger, fieldMenu);
  const firstField = model.getSearchableFields()[0];
  setField(model.fields.has("name") && fieldOptions.has("name") ? "name" : firstField?.name ?? "");
  fieldSelect.hidden = fieldOptions.size < 2;

  inputContainer.append(iconWrapper, chipsContainer, input);

  // Clear button (shown when filters exist or user wants quick reset)
  const clearBtn = document.createElement("button");
  clearBtn.type = "button";
  clearBtn.className = "search-clear-btn";
  clearBtn.textContent = "Clear";
  clearBtn.setAttribute("aria-label", "Clear search filters");
  clearBtn.style.display = "none";
  clearBtn.addEventListener("click", () => {
    input.value = "";
    editingFacetId = undefined;
    model.clearAll();
    closeAutocomplete();
    renderFacets();
    notifySearchChange();
  });

  // Search Menu Toggle Button (Filters / Group By / Favorites)
  const menuToggle = document.createElement("button");
  menuToggle.type = "button";
  menuToggle.className = "search-menu-toggle o_searchview_dropdown_toggler";
  menuToggle.setAttribute("aria-label", "Toggle search filters");
  menuToggle.title = "Filters";
  menuToggle.append(icon("chevron-down"));
  // A panel with nothing to offer gets no toggle.
  menuToggle.hidden = model.fields.size === 0 && model.getFilters().length === 0;

  // Hidden submit button for native form submission
  const submitBtn = document.createElement("button");
  submitBtn.type = "submit";
  submitBtn.className = "search-submit-btn";
  submitBtn.style.display = "none";
  submitBtn.textContent = "Search";

  form.append(fieldSelect, inputContainer, clearBtn, menuToggle, submitBtn, errorNotice);

  // Search Menu Panel
  const menuPanel = createSearchMenuPanel(model, () => {
    renderFacets();
    notifySearchChange();
  }, menuToggle);
  form.append(menuPanel.element);

  menuToggle.addEventListener("click", e => {
    e.stopPropagation();
    menuPanel.toggle();
  });

  // Autocomplete Dropdown
  const autocompleteList = document.createElement("div");
  autocompleteList.className = "erp-search-autocomplete o_searchview_autocomplete";
  autocompleteList.setAttribute("role", "listbox");
  autocompleteList.tabIndex = -1;
  autocompleteList.style.display = "none";
  form.append(autocompleteList);

  let activeIndex = -1;
  let currentAutocompleteItems: (AutocompleteItem & { isExpanded?: boolean })[] = [];
  const closeAutocomplete = (): void => {
    autocompleteList.style.display = "none";
    autocompleteList.replaceChildren();
    activeIndex = -1;
    currentAutocompleteItems = [];
  };

  const renderAutocomplete = (rawItems: AutocompleteItem[]): void => {
    currentAutocompleteItems = rawItems;
    autocompleteList.replaceChildren();
    if (!currentAutocompleteItems.length) {
      autocompleteList.style.display = "none";
      activeIndex = -1;
      return;
    }

    currentAutocompleteItems.forEach((item, index) => {
      const row = document.createElement("div");
      row.className = `erp-autocomplete-item ${item.isChild ? "erp-autocomplete-child" : ""} ${index === activeIndex ? "active" : ""}`;
      row.setAttribute("role", "option");
      row.setAttribute("aria-selected", String(index === activeIndex));

      const labelSpan = document.createElement("span");
      labelSpan.className = "erp-autocomplete-label";
      if (item.isChild) {
        labelSpan.innerHTML = `<i>${escapeHtml(item.label)}</i>`;
      } else {
        labelSpan.innerHTML = `Search <b>${escapeHtml(item.fieldLabel)}</b> for: <i class="text-primary">${escapeHtml(item.display ?? item.searchTerm)}</i>`;
      }
      if (item.isParent) {
        const toggle = document.createElement("button");
        toggle.type = "button";
        toggle.className = "erp-autocomplete-expand";
        toggle.setAttribute("aria-label", `${item.isExpanded ? "Hide" : "Show"} matching ${item.fieldLabel} records`);
        toggle.setAttribute("aria-expanded", String(Boolean(item.isExpanded)));
        toggle.textContent = item.isExpanded ? "▾" : "▸";
        toggle.addEventListener("mousedown", event => event.preventDefault());
        toggle.addEventListener("click", event => { event.stopPropagation(); activeIndex = index; void toggleChildren(item); });
        row.append(toggle);
      } else if (item.isChild) {
        row.append(Object.assign(document.createElement("span"), { className: "erp-autocomplete-indent" }));
      }
      row.append(labelSpan);

      row.addEventListener("mouseenter", () => {
        activeIndex = index;
        updateActiveRow();
      });

      row.addEventListener("click", () => {
        selectAutocompleteItem(item);
      });

      autocompleteList.append(row);
    });

    autocompleteList.style.display = "block";
  };

  let childGeneration = 0;
  const toggleChildren = async (item: AutocompleteItem & { isExpanded?: boolean }): Promise<void> => {
    if (item.isExpanded) {
      item.isExpanded = false;
      renderAutocomplete(currentAutocompleteItems.filter(other => other.parentId !== item.id));
      return;
    }
    const request = ++childGeneration, typed = input.value;
    try {
      const children = await model.loadChildren(item);
      if (request !== childGeneration || input.value !== typed || !currentAutocompleteItems.includes(item)) return;
      item.isExpanded = true;
      const at = currentAutocompleteItems.indexOf(item);
      const shown = children.length ? children : [{ ...item, id: `${item.id}_none`, label: "No matching records.", isParent: false, isChild: true, parentId: item.id, searchTerm: "" }];
      renderAutocomplete([...currentAutocompleteItems.slice(0, at + 1), ...shown, ...currentAutocompleteItems.slice(at + 1)]);
    } catch (error) { showError(error); }
  };

  const updateActiveRow = (): void => {
    const rows = autocompleteList.querySelectorAll<HTMLElement>(".erp-autocomplete-item");
    rows.forEach((row, i) => {
      if (i === activeIndex) {
        row.classList.add("active");
        row.setAttribute("aria-selected", "true");
        if (typeof row.scrollIntoView === "function") {
          row.scrollIntoView({ block: "nearest" });
        }
      } else {
        row.classList.remove("active");
        row.setAttribute("aria-selected", "false");
      }
    });
  };

  const selectAutocompleteItem = (item: AutocompleteItem): void => {
    if (item.isChild && item.searchTerm === "") return;
    try { model.addFieldFacet(item.fieldName, item.searchTerm, item.operator, item.display); }
    catch (error) { showError(error); return; }
    input.value = "";
    closeAutocomplete();
    renderFacets();
    notifySearchChange();
  };

  const renderFacets = (): void => {
    chipsContainer.replaceChildren();
    const facets = model.getFacets();
    clearBtn.style.display = facets.length ? "inline-block" : "none";

    for (const facet of facets) {
      const chip = document.createElement("span");
      chip.className = `search-facet-chip erp-facet-chip erp-facet-${facet.type}`;
      chip.tabIndex = 0;
      chip.setAttribute("role", "listitem");

      // Label or icon badge
      const badge = document.createElement("span");
      badge.className = "erp-facet-badge";

      if (facet.type === "filter") {
        badge.innerHTML = `
          <svg class="erp-chip-icon" viewBox="0 0 24 24" width="12" height="12" aria-hidden="true">
            <path fill="currentColor" d="M10 18h4v-2h-4v2zM3 6v2h18V6H3zm3 7h12v-2H6v2z"/>
          </svg>
        `;
      } else if (facet.type === "groupBy") {
        badge.innerHTML = `
          <svg class="erp-chip-icon" viewBox="0 0 24 24" width="12" height="12" aria-hidden="true">
            <path fill="currentColor" d="M3 13h2v-2H3v2zm0 4h2v-2H3v2zm0-8h2V7H3v2zm4 4h14v-2H7v2zm0 4h14v-2H7v2zM7 7v2h14V7H7z"/>
          </svg>
        `;
      } else if (facet.type === "favorite") {
        badge.innerHTML = `
          <svg class="erp-chip-icon" viewBox="0 0 24 24" width="12" height="12" aria-hidden="true">
            <path fill="currentColor" d="M12 17.27L18.18 21l-1.64-7.03L22 9.24l-7.19-.61L12 2 9.19 8.63 2 9.24l5.46 4.73L5.82 21z"/>
          </svg>
        `;
      }

      // Values joined with separator
      const valuesText = document.createElement("span");
      valuesText.className = "chip-text erp-facet-values";

      if (facet.type === "field") {
        // e.g. Name: "Meeting" or "Meeting" or "Project"
        valuesText.textContent = `${facet.title}: ${facet.values.map(v => `"${model.valueLabel(facet.fieldName!, facet.operator ?? "ilike", v)}"`).join(` ${facet.separator} `)}`;
      } else if (facet.type === "groupBy") {
        // Words, not only the icon: a grouping chip must read as one without colour or icon.
        valuesText.textContent = `Group by ${facet.values.join(` ${facet.separator} `)}`;
      } else {
        valuesText.textContent = facet.values.join(` ${facet.separator} `);
      }

      if (facet.type === "field" && facet.fieldName) {
        chip.style.cursor = "pointer";
        chip.title = "Click to edit filter";
        chip.addEventListener("click", e => {
          const target = e.target as HTMLElement;
          if (target.closest(".chip-remove-btn")) return;
          const oldVal = facet.values[facet.values.length - 1] || "";
          editingFacetId = facet.id;
          editingValue = oldVal;
          fieldSelect.value = facet.fieldName!;
          closeAutocomplete();
          input.value = oldVal;
          input.focus();
          renderFacets();
        });
      }

      // Remove button ✕
      const removeBtn = document.createElement("button");
      removeBtn.type = "button";
      removeBtn.className = "chip-remove-btn erp-facet-remove";
      removeBtn.setAttribute("aria-label", facet.type === "groupBy" ? `Remove grouping by ${facet.values.join(" > ")}` : "Remove filter");
      removeBtn.textContent = "✕";
      removeBtn.addEventListener("click", e => {
        e.stopPropagation();
        model.removeFacet(facet.id);
        renderFacets();
        notifySearchChange();
      });

      // A field facet reads once as `Label: "value"`; the badge is only the icon of filter, group and favourite facets.
      if (badge.hasChildNodes()) chip.append(badge);
      chip.append(valuesText, removeBtn);
      chipsContainer.append(chip);
    }
    // One line, never a wrap: the chips scroll and the newest stays in view.
    chipsContainer.scrollLeft = chipsContainer.scrollWidth;
  };

  // The suggestions for the typed text, the picked field first. A row is preselected only when it
  // searches the picked field; otherwise Enter searches the picked field itself (and a value it
  // cannot take is shown as an error), never silently another field.
  const refreshAutocomplete = (): void => {
    const term = input.value.trim();
    if (editingFacetId) return;
    if (term) {
      try {
        const items = model.getAutocompleteItems(term, fieldSelect.value);
        activeIndex = items[0] && items[0].fieldName === fieldSelect.value ? 0 : -1;
        renderAutocomplete(items);
      } catch (error) { closeAutocomplete(); showError(error); }
    } else {
      closeAutocomplete();
    }
  };

  // Keyboard and Input event handlers
  input.addEventListener("input", refreshAutocomplete);
  // Leaving an emptied input ends the edit of a chip, so later typing starts a new search.
  input.addEventListener("blur", () => { if (!input.value.trim()) editingFacetId = undefined; });

  input.addEventListener("keydown", e => {
    // Keys that confirm an IME composition belong to the composition, not to the search.
    if (e.isComposing || e.keyCode === 229) return;
    if (e.key === "Backspace" && input.value === "") {
      // Backspace on empty input removes the last facet
      const removed = model.removeLastFacet();
      if (removed) {
        renderFacets();
        notifySearchChange();
      }
      return;
    }

    if (autocompleteList.style.display !== "none" && currentAutocompleteItems.length) {
      // The arrows pass through "no row" (-1), where Enter searches the picked field.
      if (e.key === "ArrowDown") {
        e.preventDefault();
        activeIndex = activeIndex + 1 >= currentAutocompleteItems.length ? -1 : activeIndex + 1;
        updateActiveRow();
        return;
      }
      if (e.key === "ArrowUp") {
        e.preventDefault();
        activeIndex = activeIndex <= -1 ? currentAutocompleteItems.length - 1 : activeIndex - 1;
        updateActiveRow();
        return;
      }
      const active = currentAutocompleteItems[activeIndex] as (AutocompleteItem & { isExpanded?: boolean }) | undefined;
      if ((e.key === "ArrowRight" && active?.isParent && !active.isExpanded) || (e.key === "ArrowLeft" && active?.isParent && active.isExpanded)) {
        e.preventDefault();
        void toggleChildren(active);
        return;
      }
      if (e.key === "Enter" || e.key === "Tab") {
        const selected = currentAutocompleteItems[activeIndex];
        if (selected) {
          e.preventDefault();
          selectAutocompleteItem(selected);
        } else if (e.key === "Enter") {
          e.preventDefault();
          submitTyped();
        } else {
          closeAutocomplete();
        }
        return;
      }
      if (e.key === "Escape") {
        e.preventDefault();
        closeAutocomplete();
        input.value = "";
        return;
      }
    } else if (e.key === "Enter") {
      // Handled here, not left to implicit form submission, so every Enter takes the same path.
      e.preventDefault();
      submitTyped();
    } else if (e.key === "Escape") {
      editingFacetId = undefined;
      input.value = "";
      menuPanel.close();
    }
  });

  // The typed text as a search on the picked field (or the edited chip). A chip value whose field
  // was changed in the picker moves to the new field. Declared after the keydown handler that
  // calls it; event handlers only run after construction.
  const submitTyped = (): void => {
    const term = input.value.trim();
    if (!term) return;

    const activeItem = currentAutocompleteItems[activeIndex];
    if (autocompleteList.style.display !== "none" && activeItem) {
      selectAutocompleteItem(activeItem);
      return;
    }

    // Determine target field from fieldSelect or default
    let fieldName = fieldSelect.value;
    if (!fieldName || !model.fields.has(fieldName)) {
      const searchable = model.getSearchableFields();
      const targetField = searchable.find(f => f.name === "name" || f.name === "display_name") || searchable[0];
      fieldName = targetField ? targetField.name : "name";
    }

    try {
      const edited = editingFacetId === undefined ? undefined : model.getFacets().find(f => f.id === editingFacetId);
      if (edited && edited.fieldName === fieldName) model.editFieldFacet(edited.id, term);
      else if (edited) model.moveFieldFacet(edited.id, editingValue, fieldName, term);
      else model.addFieldFacet(fieldName, term);
    } catch (error) { showError(error); return; }
    editingFacetId = undefined;
    input.value = "";
    closeAutocomplete();
    renderFacets();
    notifySearchChange();
  };

  form.addEventListener("submit", e => {
    e.preventDefault();
    submitTyped();
  });

  // Document click listener to close autocomplete when clicking outside
  const handleDocClick = (e: MouseEvent): void => {
    if (!form.contains(e.target as globalThis.Node)) {
      closeAutocomplete();
    }
  };
  document.addEventListener("click", handleDocClick);

  const unsubscribe = model.subscribe(() => {
    renderFacets();
  });

  // Initial render
  renderFacets();

  const dispose = (): void => {
    document.removeEventListener("click", handleDocClick);
    unsubscribe();
    fieldDropdown.dispose();
    menuPanel.dispose();
    form.remove();
  };

  return { element: form, input, form, fieldSelect, render: renderFacets, dispose };
}

function escapeHtml(str: string): string {
  return str
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;")
    .replace(/'/g, "&#039;");
}
