/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import type { Field } from "../metadata.js";
import { localToday } from "../datetime-values.js";
import { ClientError } from "../transport.js";
import type { AutocompleteItem, FavoriteItem, FavoriteStore, FilterItem, GroupableField, GroupByCatalogue, GroupByItem, SearchFacet, SearchModelOptions } from "./types.js";

/** The search view's filters the Filters menu offers, and the ones it leaves out with their reasons. */
export interface ViewFilters { filters: readonly FilterItem[]; skipped: readonly { description: string; reason: string }[] }
import { decodeListState, type ListGroupState } from "../list-group-state.js";
import { customDomain, customOperators, isMembership, operatorLabels, picksRecords } from "./custom-filter.js";
import { GROUP_INTERVALS } from "./types.js";

const MAX_PARAM = 2048;
const MAX_ITEMS = 32;
/** Most filters the owner declares (the search view's own and the dashboard cards). */
const MAX_DECLARED = 64;
const MAX_VALUE = 256;
const operators = ["ilike", "=", "!=", ">", "<", ">=", "<="];
const searchableKinds: readonly string[] = ["char", "text", "integer", "selection", "many2one", "one2many", "many2many"];
function defaultOperator(field: Field | undefined): string {
  return field?.kind === "integer" || field?.kind === "selection" ? "=" : "ilike";
}
const groupingUnavailable = (): never => { throw new ClientError("unsupported", "Grouped lists are not available yet."); };
const groupingFromAddress = (): never => { throw new ClientError("unsupported", "Restoring a grouping from the address is not available yet."); };
const GROUP_BY_FACET = "groupby";
const favoritesUnavailable = (): never => { throw new ClientError("unsupported", "Saved favorites are not available for this list."); };
/** The prefix of a favorite in the address's `search_filters`. */
export const FAVORITE_PREFIX = "favorite_";
const invalid = (label: string): never => { throw new ClientError("validation", `Invalid ${label}.`); };
function record(raw: unknown, keys: string[], label: string): Record<string, unknown> {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return invalid(label);
  if (Object.keys(raw).some(key => !keys.includes(key))) return invalid(label);
  return raw as Record<string, unknown>;
}
function items(raw: unknown, label: string): unknown[] {
  if (!Array.isArray(raw) || raw.length > MAX_ITEMS) return invalid(label);
  return raw;
}
function term(raw: unknown, label: string): string {
  if (typeof raw !== "string" || !raw.trim() || raw.length > MAX_VALUE) return invalid(label);
  return raw.trim();
}
/** Join complete prefix expressions, retaining implicit AND inside each operand. */
function orDomains(domains: unknown[][]): unknown[] {
  if (domains.length === 1) return domains[0]!;
  const result: unknown[] = Array(Math.max(0, domains.length - 1)).fill("|");
  for (const domain of domains) {
    let roots = 0;
    for (const token of domain) roots += token === "|" || token === "&" ? -1 : token === "!" ? 0 : 1;
    result.push(...Array(Math.max(0, roots - 1)).fill("&"), ...domain);
  }
  return result;
}

/** Bounded state for the human client's currently supported search subset.
 * Owners enable ordered grouping and temporal intervals; lists also persist grouping in the address.
 * The search view's named filters arrive as declared filters (`search-arch.ts`). Favorites remain milestone work.
 */
export class SearchModel {
  readonly model: string;
  readonly debug: boolean;
  readonly editorLocale: SearchModelOptions["editorLocale"];
  readonly fields: Map<string, Field>;
  readonly viewFields: Field[];
  readonly layout: SearchModelOptions["layout"];
  readonly userId: number;
  readonly companyId: number;
  private facets: SearchFacet[] = [];
  private filters: FilterItem[] = [];
  private declaredFilters: FilterItem[] = [];
  private skippedFilters: { description: string; reason: string }[] = [];
  /** Set when the action preselects search items: an emptied search is then kept in the address as `search_filters=[]`,
   *  so a reload or the way back shows what the user left instead of applying the defaults again. */
  private keepEmpty = false;
  private favoriteStore: FavoriteStore | undefined;
  private favorites: FavoriteItem[] | undefined;
  private favoriteLoad: Promise<void> | undefined;
  private viewFilterLoader: (() => Promise<ViewFilters>) | undefined;
  private viewFiltersLoaded = false;
  private viewFilterLoad: Promise<void> | undefined;
  private listeners: (() => void)[] = [];
  private readonly initialDomain: unknown[];
  private sequence = 0;
  private mutating = false;
  private deferredNotification = false;
  private readonly nameSearch: SearchModelOptions["nameSearch"];
  private readonly groupByLoader: SearchModelOptions["groupBy"];
  private readonly multipleGroupBy: boolean;
  private readonly maxGroupLevels: number;
  private listState: ListGroupState | undefined;
  private catalogue: GroupByCatalogue | undefined;
  private catalogueLoad: Promise<void> | undefined;
  /** Names of the related records picked from suggestions, keyed `field:id`, for their facets. */
  private readonly recordNames = new Map<string, string>();

  constructor(options: SearchModelOptions) {
    this.addDeclaredFilters(options.filters ?? []);
    this.model = options.model;
    this.debug = options.debug === true;
    this.editorLocale = options.editorLocale;
    this.fields = options.fields;
    this.viewFields = options.viewFields ?? [...options.fields.values()];
    this.layout = options.layout;
    this.userId = options.userId ?? 0;
    this.companyId = options.companyId ?? 0;
    this.initialDomain = options.initialDomain ?? [];
    this.nameSearch = options.nameSearch;
    this.groupByLoader = options.groupBy;
    this.multipleGroupBy = options.groupBy?.multiple === true;
    this.maxGroupLevels = options.groupBy?.maxLevels ?? 6;
    if (this.fields.get("active")?.kind === "boolean") {
      this.filters.push(
        { id: "filter_active", description: "Active", domain: [["active", "=", true]], isActive: false, groupNumber: 1 },
        { id: "filter_archived", description: "Archived", domain: [["active", "=", false]], isActive: false, groupNumber: 1 }
      );
    }
    let groupNumber = 2;
    for (const field of this.fields.values()) {
      if (field.kind !== "date" && field.kind !== "datetime") continue;
      this.filters.push({ id: `filter_date_${field.name}`, fieldName: field.name, description: field.label,
        domain: [], isActive: false, groupNumber: groupNumber++, type: "dateFilter",
        dateOptions: [ ["month", "This Month"], ["quarter", "This Quarter"], ["year", "This Year"], ["last_year", "Last Year"] ].map(([period, label]) => ({
          id: `date_${field.name}_${period}`, label: label!, domain: [], isActive: false
        }))
      });
    }
    this.refreshDates();
  }

  private refreshDates(): void {
    if (!this.filters.some(filter => filter.dateOptions)) return;
    // Both the current period and its midnight boundaries belong to the user's zone.
    const today = this.editorLocale ? localToday(this.editorLocale) : undefined;
    const now = new Date();
    const year = today?.year ?? now.getFullYear();
    const month = today ? today.month - 1 : now.getMonth();
    const quarter = Math.floor(month / 3) * 3;
    const bounds = [[year, month, year, month + 1], [year, quarter, year, quarter + 3], [year, 0, year + 1, 0], [year - 1, 0, year, 0]];
    for (const filter of this.filters) {
      if (!filter.dateOptions || !filter.fieldName) continue;
      const field = this.fields.get(filter.fieldName)!;
      const format = (y: number, m: number): string => {
        const date = new Date(y, m, 1);
        // For a datetime field the server reads a plain day as midnight in the user's time zone.
        return `${date.getFullYear()}-${String(date.getMonth() + 1).padStart(2, "0")}-01`;
      };
      filter.dateOptions.forEach((option, index) => {
        const b = bounds[index]!;
        option.domain = [[field.name, ">=", format(b[0]!, b[1]!)], [field.name, "<", format(b[2]!, b[3]!)]];
        const facet = this.facets.find(f => f.filterId === filter.id && f.optionId === option.id);
        if (facet) facet.domain = option.domain;
      });
    }
  }

  subscribe(listener: () => void): () => void {
    this.listeners.push(listener);
    return () => { this.listeners = this.listeners.filter(l => l !== listener); };
  }
  private notify(): void {
    if (this.mutating) { this.deferredNotification = true; return; }
    for (const listener of this.listeners) listener();
  }
  getFacets(): SearchFacet[] { return structuredClone(this.facets); }
  /** Register bounded admitted definitions before URL state is loaded; `skipped` are the declared filters the menu
   *  leaves out, each with its reason. */
  addDeclaredFilters(filters: readonly FilterItem[], skipped: readonly { description: string; reason: string }[] = []): void {
    if (this.declaredFilters.length + filters.length > MAX_DECLARED || filters.some(f => this.filters.some(old => old.id === f.id)) || new Set(filters.map(f => f.id)).size !== filters.length) invalid("Duplicate or excessive declared filters.");
    this.declaredFilters.push(...structuredClone(filters));
    this.filters.push(...structuredClone(filters));
    this.skippedFilters.push(...structuredClone(skipped));
  }
  /** Declared filters the Filters menu leaves out, each with its reason. */
  getSkippedFilters(): { description: string; reason: string }[] { return structuredClone(this.skippedFilters); }
  /** Name where the search view's own filters come from. They are read the first time the Filters menu opens, an
   *  address names one, or the action preselects one, so a list that needs none costs no request. */
  declareViewFilters(load: () => Promise<ViewFilters>): void {
    if (this.viewFilterLoader) throw new ClientError("validation", "The search view's filters are already declared.");
    this.viewFilterLoader = load;
  }
  /** True when the search view's filters are known: read, or none were declared. */
  viewFiltersReady(): boolean { return !this.viewFilterLoader || this.viewFiltersLoaded; }
  /** Read and register the search view's filters once; a failure is returned to the caller and the next call tries again. */
  loadViewFilters(): Promise<void> {
    const loader = this.viewFilterLoader;
    if (!loader || this.viewFiltersLoaded) return Promise.resolve();
    this.viewFilterLoad ??= loader().then(({ filters, skipped }) => {
      this.addDeclaredFilters(filters, skipped);
      this.viewFiltersLoaded = true;
    }, error => { this.viewFilterLoad = undefined; throw error; });
    return this.viewFilterLoad;
  }
  /** Keep an emptied search in the address (see `keepEmpty`). */
  keepEmptySearch(): void { this.keepEmpty = true; }
  getFilters(): FilterItem[] { this.refreshDates(); return structuredClone(this.filters); }
  /** True when the owner groups by several fields and by date intervals (the pivot view). */
  hasGroupByIntervals(): boolean { return this.multipleGroupBy; }
  /** True when this list can be grouped (the owner supplied a catalogue loader). */
  hasGroupBy(): boolean { return this.groupByLoader !== undefined; }
  /** True once the Group By catalogue is loaded; `getGroupBys` lists the declared items only from then on. */
  groupByReady(): boolean { return this.catalogue !== undefined; }
  /** Load the Group By catalogue once; a failure is returned to the caller and the next call tries again. */
  loadGroupByCatalogue(): Promise<void> {
    const loader = this.groupByLoader;
    if (!loader) return Promise.reject(new ClientError("unsupported", "Grouped lists are not available yet."));
    this.catalogueLoad ??= loader.load().then(catalogue => {
      const names = new Set(catalogue.fields.map(field => field.name));
      if (catalogue.items.some(item => !names.has(item.fieldName))) invalid("group by catalogue");
      this.catalogue = catalogue;
    }, error => { this.catalogueLoad = undefined; throw error; });
    return this.catalogueLoad;
  }
  private activeGroupBy(): SearchFacet | undefined { return this.facets.find(f => f.type === "groupBy"); }
  /** The search view's declared group-by items, then the active custom one, each with its active state. */
  getGroupBys(): GroupByItem[] {
    const active = this.activeGroupBy(), ids = active?.groupByIds ?? [];
    const result: GroupByItem[] = (this.catalogue?.items ?? []).map(item => ({ ...item, isActive: ids.includes(item.id) }));
    ids.forEach((id, index) => { if (id.startsWith("custom:")) result.push({ id, description: active!.values[index]!, fieldName: active!.groupByFields![index]!, isActive: true, custom: true }); });
    return result;
  }
  /** The fields "Add Custom Group" offers: the ones the server reports as groupable. */
  getGroupableFields(): GroupableField[] { return structuredClone(this.catalogue?.fields ?? []); }
  /** One groupable field by name, once the catalogue is loaded. */
  getGroupableField(name: string): GroupableField | undefined {
    const found = this.catalogue?.fields.find(field => field.name === name);
    return found && structuredClone(found);
  }
  /** Declared group-by items the menu leaves out, each with its reason. */
  getSkippedGroupBys(): { description: string; reason: string }[] { return structuredClone(this.catalogue?.skipped ?? []); }
  /** Name where this list's favorites are kept; without a store the list offers none. */
  declareFavorites(store: FavoriteStore): void {
    if (this.favoriteStore) throw new ClientError("validation", "The favorites of this list are already declared.");
    this.favoriteStore = store;
  }
  hasFavorites(): boolean { return this.favoriteStore !== undefined; }
  favoritesReady(): boolean { return this.favorites !== undefined; }
  /** Read the favorites once; a failure is returned to the caller and the next call tries again. */
  loadFavorites(): Promise<void> {
    const store = this.favoriteStore;
    if (!store) return Promise.reject(new ClientError("unsupported", "Saved favorites are not available for this list."));
    if (this.favorites) return Promise.resolve();
    this.favoriteLoad ??= store.load().then(items => { this.favorites = items.map(item => ({ ...item, isActive: false })); this.notify(); },
      error => { this.favoriteLoad = undefined; throw error; });
    return this.favoriteLoad;
  }
  /** The favorites, each marked active when its facet is in the search. */
  getFavorites(): FavoriteItem[] {
    const active = new Set(this.facets.flatMap(facet => facet.favoriteId === undefined ? [] : [facet.favoriteId]));
    return (this.favorites ?? []).map(item => ({ ...structuredClone(item), isActive: active.has(item.id) }));
  }
  /** The caller's default favorite; none when there is none, and a refusal when the store marks several. */
  defaultFavorite(): FavoriteItem | undefined {
    const defaults = (this.favorites ?? []).filter(item => item.isDefault && item.isOwn);
    if (defaults.length > 1) throw new ClientError("validation", `Several of your favorites are marked as the default (${defaults.map(item => item.name).join(", ")}); none was applied. Save one of them as the default again.`);
    return defaults[0] && structuredClone(defaults[0]);
  }
  clearListState(): void { this.listState = undefined; }
  getListState(): ListGroupState | undefined { return this.listState && structuredClone(this.listState); }
  setListState(state: ListGroupState): void { this.listState = decodeListState(state); }
  getGroupAggregates() { return structuredClone(this.catalogue?.aggregates ?? []); }
  /** The groupings, outermost first: `field`, or `field:interval` for a date grouped by an interval. One at most unless the owner groups by several. */
  getGroupBy(): string[] { return [...this.activeGroupBy()?.groupByFields ?? this.facets.find(facet => facet.type === "favorite" && facet.groupByFields?.length)?.groupByFields ?? []]; }
  private activateGroupBy(id: string, spec: string, label: string): void {
    const active = this.activeGroupBy();
    if (active?.groupByFields?.includes(spec)) return;
    this.listState = undefined;
    if (!active) {
      this.checkCapacity();
      this.facets.push({ id: GROUP_BY_FACET, type: "groupBy", title: "Group By", values: [label], separator: ">", groupByField: spec, groupById: id, groupByFields: [spec], groupByIds: [id] });
    } else {
      if (!this.multipleGroupBy) throw new ClientError("unsupported", "Grouping by more than one field (nested groups) is not available yet. Remove the current grouping first.");
      if (active.groupByIds!.length >= this.maxGroupLevels) invalid(`group by: at most ${this.maxGroupLevels} fields`);
      active.groupByIds!.push(id); active.groupByFields!.push(spec); active.values.push(label);
    }
    this.notify();
  }
  /** Turn a declared item on or off. */
  toggleGroupBy(id: string): void {
    if (!this.groupByLoader) return groupingUnavailable();
    this.commitMutation(() => {
      const active = this.activeGroupBy(), at = active?.groupByIds?.indexOf(id) ?? -1;
      if (active && at >= 0) {
        this.listState = undefined;
        if (active.groupByIds!.length === 1) { this.removeFacet(active.id); return; }
        for (const list of [active.groupByIds!, active.groupByFields!, active.values]) list.splice(at, 1);
        active.groupById = active.groupByIds![0]; active.groupByField = active.groupByFields![0];
        this.notify(); return;
      }
      const item = this.catalogue?.items.find(candidate => candidate.id === id);
      if (!item) return invalid("group by item");
      this.activateGroupBy(item.id, item.interval ? `${item.fieldName}:${item.interval}` : item.fieldName, item.description);
    });
  }
  /** Group by one groupable field chosen from the field list; a date field may carry its interval as `field:interval`. */
  addCustomGroupBy(spec: string): void {
    if (!this.groupByLoader) return groupingUnavailable();
    this.commitMutation(() => {
      const [fieldName, interval, ...rest] = spec.split(":");
      const field = this.catalogue?.fields.find(candidate => candidate.name === fieldName);
      const intervalLabel = GROUP_INTERVALS.find(([key]) => key === interval)?.[1];
      const dated = (field?.kind as string) === "date" || (field?.kind as string) === "datetime";
      if (!field || rest.length || (this.groupByLoader?.persist && dated && interval === undefined) || (interval !== undefined && !(this.multipleGroupBy && dated && intervalLabel))) return invalid("group by field");
      if (this.activeGroupBy()?.groupByIds?.includes(`custom:${spec}`)) return;
      this.activateGroupBy(`custom:${spec}`, spec, intervalLabel ? `${field.label}: ${intervalLabel}` : field.label);
    });
  }
  private favorite(id: string): FavoriteItem {
    const found = this.favorites?.find(item => item.id === id);
    if (!found) return invalid("favorite");
    if (found.problem) throw new ClientError("unsupported", `The favorite “${found.name}” cannot be applied: ${found.problem}.`);
    return found;
  }
  /** Add one favorite's facet next to the others (an address restores it this way). */
  private addFavoriteFacet(item: FavoriteItem): void {
    if (this.facets.some(facet => facet.favoriteId === item.id)) return;
    for (const token of item.domain) {
      if (!Array.isArray(token) || typeof token[0] !== "string") continue;
      const name = token[0].split(".")[0]!, field = this.fields.get(name);
      if (name !== "id" && !field) throw new ClientError("unsupported", `The favorite “${item.name}” requires an unavailable filter field. Check the view or your permissions.`);
      if (token[1] === "=" && token[2] === "@me" && field?.kind === "many2one") this.value(name, "=", "@me");
    }
    this.checkCapacity();
    this.listState = undefined;
    this.facets.push({ id: `${FAVORITE_PREFIX}${item.id}`, type: "favorite", title: "Favorite", values: [item.name], separator: "or",
      domain: structuredClone(item.domain), favoriteId: item.id, ...(item.groupBy.length ? { groupByFields: [...item.groupBy] } : {}) });
    this.notify();
  }
  /** Apply a favorite in place of the current search, or remove it when it is applied. */
  toggleFavorite(id: string): void {
    if (!this.favoriteStore) return favoritesUnavailable();
    this.commitMutation(() => {
      const facet = this.facets.find(candidate => candidate.favoriteId === id);
      if (facet) { this.removeFacet(facet.id); return; }
      const item = this.favorite(id);
      this.resetFacets();
      this.addFavoriteFacet(item);
    });
  }
  /** Save the current search (its facets' domain and grouping) as a favorite, then show the search as that favorite. */
  async saveFavorite(name: string, isDefault: boolean, isShared: boolean, includeLayout = true): Promise<FavoriteItem> {
    const store = this.favoriteStore;
    if (!store) return favoritesUnavailable();
    const saved = await store.save({ ...(includeLayout && this.layout?.()), name, domain: this.facetDomain(), groupBy: this.getGroupBy(), isDefault, isShared });
    const others = (this.favorites ?? []).filter(item => item.id !== saved.id).map(item => saved.isDefault && item.isOwn ? { ...item, isDefault: false } : item);
    this.favorites = [...others, { ...saved, isActive: false }];
    this.commitMutation(() => { this.resetFacets(); this.addFavoriteFacet(saved); });
    return structuredClone(saved);
  }
  /** Delete one of the caller's own favorites; its facet leaves the search. */
  async deleteFavorite(id: string): Promise<void> {
    const store = this.favoriteStore;
    if (!store) return favoritesUnavailable();
    const item = this.favorites?.find(candidate => candidate.id === id);
    if (!item?.isOwn) return invalid("favorite to delete");
    await store.remove(id);
    this.favorites = this.favorites!.filter(candidate => candidate.id !== id);
    const facet = this.facets.find(candidate => candidate.favoriteId === id);
    if (facet) this.removeFacet(facet.id); else this.notify();
  }

  getSearchableFields(): Field[] {
    const seen = new Set<string>();
    const pick = (list: Iterable<Field>): Field[] => [...list].filter(f => {
      if (seen.has(f.name) || !searchableKinds.includes(f.kind)) return false;
      seen.add(f.name); return true;
    });
    // The view's own fields in its order; a view that declares none searchable falls back to the model's.
    const declared = pick(this.viewFields);
    return declared.length ? declared : pick(this.fields.values());
  }
  /** One label per field for the selector, the suggestions and the chip: the view's wording wins. */
  fieldLabel(name: string): string {
    const field = this.viewFields.find(f => f.name === name) ?? this.fields.get(name);
    return field?.label || name;
  }
  /**
   *  Suggestions for typed text, in the view's field order. A selection offers its options whose
   *  label matches; a many2one row expands into the matching records (`loadChildren`); relational
   *  rows search the related records' names. `preferredField` (the field picked in the search bar)
   *  comes first, so Enter searches it; an empty one means no preference, an unknown one is an error.
   */
  getAutocompleteItems(searchTerm: string, preferredField?: string): AutocompleteItem[] {
    if (!searchTerm.trim()) return [];
    const value = term(searchTerm, "search value"), lower = value.toLowerCase();
    const searchable = this.getSearchableFields();
    const preferred = preferredField ? searchable.find(f => f.name === preferredField) ?? invalid("search field") : undefined;
    const ordered = preferred ? [preferred, ...searchable.filter(f => f !== preferred)] : searchable;
    const result: AutocompleteItem[] = [];
    for (const field of ordered) {
      const base = { fieldName: field.name, fieldLabel: this.fieldLabel(field.name) };
      if (field.kind === "integer") {
        if (/^-?\d+$/.test(value) && Number.isSafeInteger(Number(value))) result.push({ ...base, id: `auto_${field.name}`, label: `Search ${base.fieldLabel} for: "${value}"`, searchTerm: value, operator: "=" });
      } else if (field.kind === "selection") {
        for (const [key, label] of field.selection ?? []) {
          if (label.toLowerCase().includes(lower)) result.push({ ...base, id: `auto_${field.name}_${key}`, label: `Search ${base.fieldLabel} for: "${label}"`, searchTerm: key, operator: "=", display: label });
        }
      } else {
        result.push({ ...base, id: `auto_${field.name}`, label: `Search ${base.fieldLabel} for: "${value}"`, searchTerm: value, operator: "ilike",
          ...(field.kind === "many2one" && this.nameSearch ? { isParent: true } : {}) });
      }
    }
    return result;
  }
  /** The records an expandable many2one row stands for, as rows that search that one record. */
  async loadChildren(item: AutocompleteItem): Promise<AutocompleteItem[]> {
    const field = this.fields.get(item.fieldName);
    if (!item.isParent || !this.nameSearch || field?.kind !== "many2one" || !field.relation) return invalid("expandable search row");
    const records = await this.nameSearch(field.relation, item.searchTerm);
    return records.map(found => ({ id: `${item.id}_${found.id}`, label: found.display_name, fieldName: field.name, fieldLabel: this.fieldLabel(field.name),
      searchTerm: String(found.id), operator: "=", display: found.display_name, isChild: true, parentId: item.id }));
  }
  /** How a facet value reads: a selection's label, a picked record's name. */
  valueLabel(fieldName: string, operator: string, value: string): string {
    const field = this.fields.get(fieldName);
    if (field?.kind === "selection") return field.selection?.find(([key]) => key === value)?.[1] ?? value;
    if (field?.kind === "many2one" && operator === "=") return this.recordNames.get(`${fieldName}:${value}`) ?? `#${value}`;
    return value;
  }

  private value(fieldName: string, operator: string, raw: unknown): string | number | boolean {
    const field = this.fields.get(fieldName);
    if (!field) throw new ClientError("validation", `Unknown field '${fieldName}'.`);
    if (!operators.includes(operator)) throw new ClientError("validation", `Unsupported operator '${operator}'.`);
    if (operator === "ilike" && !["char", "text", "many2one", "one2many", "many2many"].includes(field.kind)) return invalid(`operator for ${field.label}`);
    // A related record's name (`ilike`) searches the comodel's display names on the server.
    if (operator === "ilike" && field.kind !== "char" && field.kind !== "text") return term(raw, `value for ${field.label}`);
    if (field.kind === "boolean") {
      if (!["=", "!="].includes(operator)) return invalid(`operator for ${field.label}`);
      if (raw === true || raw === "true") return true;
      if (raw === false || raw === "false") return false;
      return invalid(`boolean value for ${field.label}`);
    }
    if (field.kind === "many2one" && raw === "@me") {
      if (field.relation !== "res.users" || operator !== "=" || this.userId < 1) throw new ClientError("validation", "@me requires a user field and a signed-in user.");
      return raw;
    }
    if (["integer", "float", "monetary", "many2one"].includes(field.kind)) {
      const decimal = field.kind === "float" || field.kind === "monetary";
      if (typeof raw !== "number" && typeof raw !== "string" || String(raw).trim() === "" || String(raw).length > MAX_VALUE) return invalid(`number for ${field.label}`);
      const numeric = String(raw).trim();
      if (!(decimal ? /^-?(?:\d+(?:\.\d*)?|\.\d+)(?:[eE][+-]?\d+)?$/ : /^-?\d+$/).test(numeric)) return invalid(`number for ${field.label}`);
      const value = Number(raw);
      if (!Number.isFinite(value) || !decimal && !Number.isSafeInteger(value) || field.kind === "many2one" && value <= 0) return invalid(`number for ${field.label}`);
      return value;
    }
    if (!["char", "text", "selection", "date", "datetime"].includes(field.kind)) {
      throw new ClientError("unsupported", `Searching ${field.kind} fields is not supported.`);
    }
    const value = term(raw, `value for ${field.label}`);
    if (field.kind === "selection" && !field.selection?.some(([key]) => key === value)) return invalid(`selection for ${field.label}`);
    if (field.kind === "date" || field.kind === "datetime") {
      const pattern = field.kind === "date" ? /^\d{4}-\d{2}-\d{2}$/ : /^\d{4}-\d{2}-\d{2} \d{2}:\d{2}:\d{2}$/;
      const parsed = new Date(value.replace(" ", "T") + (field.kind === "datetime" ? "Z" : "T00:00:00Z"));
      if (!pattern.test(value) || !Number.isFinite(parsed.getTime()) || parsed.toISOString().slice(0, field.kind === "date" ? 10 : 19).replace("T", " ") !== value) return invalid(`date for ${field.label}`);
    }
    return value;
  }
  private fieldDomain(field: string, values: string[], operator: string): unknown[] {
    return orDomains(values.map(v => [[field, operator, this.value(field, operator, v)]]));
  }
  /** Roll back failed admission before any subscriber can observe a new domain or chip. */
  private commitMutation(change: () => void): void {
    const before = structuredClone({facets:this.facets,filters:this.filters,sequence:this.sequence,listState:this.listState});
    let notify = false;
    this.mutating = true; this.deferredNotification = false;
    try {
      change();
      // The owner folds every open group on any search change, so the address is checked without them: a filter is not refused for the groups it closes.
      const kept = this.listState; this.listState = undefined;
      try { const params = new URLSearchParams(); this.serializeToUrlParams(params); this.groupByLoader?.accept?.(params); }
      finally { this.listState = kept; }
      notify = this.deferredNotification;
    } catch (error) {
      this.facets = before.facets; this.filters = before.filters; this.sequence = before.sequence; this.listState = before.listState;
      throw error;
    } finally { this.mutating = false; this.deferredNotification = false; }
    if (notify) this.notify();
  }
  private checkCapacity(): void { if (this.facets.length >= MAX_ITEMS) invalid("search: at most 32 facets"); }
  addFieldFacet(fieldName: string, value: string, operator = defaultOperator(this.fields.get(fieldName)), display?: string): void {
    this.commitMutation(() => this.pushFieldValue(fieldName, value, operator, display));
  }
  /** Add one value to the field's facet (or a new facet); the caller commits. */
  private pushFieldValue(fieldName: string, value: string, operator: string, display?: string): void {
    const field = this.fields.get(fieldName);
    let trimmed = term(value, "search value");
    // A typed selection label means its key, as the autocomplete rows do.
    if (field?.kind === "selection" && !field.selection?.some(([key]) => key === trimmed)) {
      trimmed = field.selection?.find(([, label]) => label.toLowerCase() === trimmed.toLowerCase())?.[0] ?? trimmed;
    }
    if (display !== undefined && field?.kind === "many2one" && operator === "=") this.recordNames.set(`${fieldName}:${trimmed}`, display);
    this.value(fieldName, operator, trimmed);
    const existing = this.facets.find(f => f.type === "field" && f.fieldName === fieldName && f.operator === operator);
    if (existing) {
      if (existing.values.includes(trimmed)) return;
      if (existing.values.length >= MAX_ITEMS) invalid("search values: at most 32");
      const values = [...existing.values, trimmed];
      existing.domain = this.fieldDomain(fieldName, values, operator); existing.values = values;
    } else {
      this.checkCapacity();
      this.facets.push({ id: `field_${++this.sequence}`, type: "field", title: this.fieldLabel(fieldName), values: [trimmed], separator: "or", fieldName, operator, domain: this.fieldDomain(fieldName, [trimmed], operator) });
    }
    this.notify();
  }
  /**
   *  Move one value of a typed-text facet to another field, in one change: `oldValue` leaves its
   *  facet (the facet goes when it was the last value), `value` is searched on `fieldName`.
   *  A chosen value (a record or an option, operator `=`) holds an id or key, not text, so it
   *  cannot move.
   */
  moveFieldFacet(id: string, oldValue: string, fieldName: string, value: string): void {
    this.commitMutation(() => {
      const facet = this.facets.find(f => f.id === id);
      if (!facet || facet.type !== "field" || !facet.fieldName || !facet.operator || !facet.values.includes(oldValue)) return invalid("field facet");
      const typedInteger = facet.operator === "=" && this.fields.get(facet.fieldName)?.kind === "integer";
      if (facet.operator !== "ilike" && !typedInteger) throw new ClientError("validation", `A chosen ${facet.title} cannot move to another field. Remove it and search again.`);
      const kept = facet.values.filter(v => v !== oldValue);
      if (kept.length) { facet.values = kept; facet.domain = this.fieldDomain(facet.fieldName, kept, facet.operator); }
      else this.facets = this.facets.filter(f => f.id !== id);
      this.pushFieldValue(fieldName, value, defaultOperator(this.fields.get(fieldName)));
      // Removing the source changes the domain even when the destination already has this value.
      this.notify();
    });
  }
  editFieldFacet(id: string, value: string): void {
    this.commitMutation(() => {
      const facet = this.facets.find(f => f.id === id);
      if (!facet || facet.type !== "field" || !facet.fieldName || !facet.operator) return invalid("field facet");
      if (!value.trim()) { this.removeFacet(id); return; }
      const values = [term(value, "search value")];
      facet.domain = this.fieldDomain(facet.fieldName, values, facet.operator); facet.values = values; this.notify();
    });
  }
  removeFacet(id: string): void {
    const facet = this.facets.find(f => f.id === id);
    if (!facet) return;
    this.facets = this.facets.filter(f => f.id !== id);
    const filter = this.filters.find(f => f.id === facet.filterId);
    if (filter) {
      if (facet.optionId) {
        const option = filter.dateOptions?.find(o => o.id === facet.optionId);
        if (option) option.isActive = false;
        filter.isActive = !!filter.dateOptions?.some(o => o.isActive);
      } else filter.isActive = false;
      if (filter.custom) this.filters = this.filters.filter(f => f !== filter);
    }
    this.notify();
  }
  removeLastFacet(): SearchFacet | null {
    const last = this.facets.at(-1);
    if (!last) return null;
    this.removeFacet(last.id); return structuredClone(last);
  }
  toggleFilter(id: string): void {
    this.commitMutation(() => {
      const filter = this.filters.find(f => f.id === id);
      if (!filter || filter.dateOptions) return invalid("filter");
      if (filter.isActive) { this.removeFacet(id); return; }
      this.checkCapacity(); filter.isActive = true;
      this.facets.push({ id, filterId: id, type: "filter", title: filter.description, values: [filter.description], separator: "or", domain: filter.domain });
      this.notify();
    });
  }
  toggleDateOption(filterId: string, optionId: string): void {
    this.commitMutation(() => {
      this.refreshDates();
      const filter = this.filters.find(f => f.id === filterId), option = filter?.dateOptions?.find(o => o.id === optionId);
      if (!filter || !option) return invalid("date option");
      const id = `${filterId}:${optionId}`;
      if (option.isActive) { this.removeFacet(id); return; }
      this.checkCapacity(); option.isActive = true; filter.isActive = true;
      this.facets.push({ id, filterId, optionId, type: "filter", title: `${filter.description}: ${option.label}`, values: [option.label], separator: "or", domain: option.domain });
      this.notify();
    });
  }
  async customRecords(name: string, query: string): Promise<{ id: number; display_name: string }[]> {
    const field = this.fields.get(name);
    if (!field?.relation || !picksRecords(field.kind, "in") || !this.nameSearch) {
      throw new ClientError("unsupported", "Record lookup is unavailable for this field.");
    }
    return this.nameSearch(field.relation, term(query, "search value"));
  }

  /** Build a condition without mutating search state, including for a developer's live preview. */
  customCondition(name: string, operator: string, raw: unknown, labels?: string[]): Pick<FilterItem, "domain" | "custom" | "description"> {
    const field = this.fields.get(name);
    if (!field) throw new ClientError("validation", `Unknown field '${name}'.`);
    if (field.options?.password || !customOperators(field.kind).includes(operator)) throw new ClientError("validation", `Unsupported operator '${operator}'.`);
    if (labels && !picksRecords(field.kind, operator)) return invalid("record labels");
    const title = `${this.fieldLabel(name)} ${operatorLabels[operator]}`;
    if (operator === "set" || operator === "unset") {
      if (raw !== null) return invalid("presence filter");
      return { domain: [[name, operator === "set" ? "!=" : "=", false]], description: title, custom: { field: name, operator, value: null } };
    }
    const list = isMembership(operator);
    const values = list ? items(raw, "filter values").map(item => {
      if (picksRecords(field.kind, operator)) {
        if (typeof item !== "number" || !Number.isSafeInteger(item) || item < 1) return invalid(`record for ${field.label}`);
        return item;
      }
      return this.value(name, "=", item) as string;
    }) : [this.value(name, operator === "not ilike" ? "ilike" : operator, raw)];
    if (!values.length || new Set(values).size !== values.length) return invalid(`values for ${field.label}`);
    if (labels && labels.length !== values.length) return invalid("record labels");
    const display = values.map((item, index) => {
      if (labels) return term(labels[index], "record label");
      if (typeof item === "boolean") return item ? "Yes" : "No";
      if (picksRecords(field.kind, operator)) return item === "@me" ? "@me" : `#${item}`;
      return this.valueLabel(name, operator, String(item));
    });
    const value = list ? values as (string | number)[] : values[0]!;
    return { domain: [[name, operator, value]], description: `${title} ${display.join(", ")}`,
      custom: { field: name, operator, value, ...(labels && { labels: display }) } };
  }

  private pushCustom({ domain, description, custom }: Pick<FilterItem, "domain" | "custom" | "description">): void {
    // A repeated submission must still produce a URL the loader accepts.
    const identity = JSON.stringify(custom);
    if (this.filters.some(filter => filter.isActive && filter.custom && JSON.stringify(filter.custom) === identity)) return;
    this.checkCapacity();
    const id = `custom_${++this.sequence}`;
    this.filters.push({ id, description, domain, isActive: true, custom });
    this.facets.push({ id, filterId: id, type: "filter", title: description, values: [description], separator: "or", domain });
  }

  addCustomFilter(fieldName: string, operator: string, raw: unknown, labels?: string[]): void {
    this.addCustomFilters(fieldName, [{ operator, value: raw, labels }]);
  }
  /** Admit both bounds of a range together. A rejected second bound must not broaden the search. */
  addCustomFilters(fieldName: string, bounds: readonly { operator: string; value: unknown; labels?: string[] }[]): void {
    this.commitMutation(() => {
      for (const bound of bounds) this.pushCustom(this.customCondition(fieldName, bound.operator, bound.value, bound.labels));
      this.notify();
    });
  }

  addCustomDomain(source: string): void {
    if (!source.trim() || source.length > MAX_PARAM) return invalid("domain source");
    const domain = customDomain(source, (name, operator, raw) => {
      // The implicit primary key is available even when it isn't a column of the current view.
      if (name === "id") {
        const list = isMembership(operator), values = list ? items(raw, "ids") : [raw];
        if ((!list && !operators.includes(operator)) || operator === "ilike" || !values.length ||
          values.some(id => typeof id !== "number" || !Number.isSafeInteger(id) || id < 1)) return invalid("id condition");
        return [name, operator, raw];
      }
      const field = this.fields.get(name);
      const presence = raw === false && field?.kind !== "boolean" && (operator === "=" || operator === "!=");
      const condition = presence ? this.customCondition(name, operator === "=" ? "unset" : "set", null)
        : this.customCondition(name, operator, raw);
      return condition.domain[0] as unknown[];
    });
    this.commitMutation(() => {
      this.pushCustom({ domain, description: source, custom: { source } });
      this.notify();
    });
  }
  /** A dashboard may override user facets, never the initial action restrictions. */
  userFilter?: (facets: unknown[]) => unknown[];
  getDomain(): unknown[] {
    // Bind only for this query. Saving, re-saving and copying the search keep the marker.
    const domain = this.facetDomain();
    let mine = false;
    for (const token of domain) {
      if (!Array.isArray(token) || token[1] !== "=" || token[2] !== "@me") continue;
      const field = this.fields.get(token[0]);
      if (field?.kind !== "many2one") continue;
      this.value(field.name, "=", token[2]);
      token[2] = this.userId;
      mine = true;
    }
    const effective = this.userFilter?.(domain) ?? domain;
    if (mine && this.fields.get("company_id")?.relation === "res.company") {
      if (this.companyId < 1) throw new ClientError("validation", "@me requires an active company.");
      effective.push(["company_id", "=", this.companyId]);
    }
    return [...structuredClone(this.initialDomain), ...effective];
  }
  /** The domain of the facets alone, without the owner's initial domain: what a favorite saves. */
  private facetDomain(): unknown[] {
    this.refreshDates();
    const domain: unknown[] = [], groups = new Map<number | string, unknown[][]>();
    for (const facet of this.facets) {
      if (!facet.domain?.length) continue;
      const filter = this.filters.find(f => f.id === facet.filterId);
      if (!filter) domain.push(...facet.domain);
      else {
        const key = filter.groupNumber ?? filter.id;
        const group = groups.get(key) ?? []; group.push(facet.domain); groups.set(key, group);
      }
    }
    for (const group of groups.values()) domain.push(...orDomains(group));
    return structuredClone(domain);
  }
  clearAll(): void { this.resetFacets(); this.notify(); }
  private resetFacets(): void {
    this.listState = undefined;
    this.facets = []; this.filters = this.filters.filter(f => !f.custom);
    for (const filter of this.filters) { filter.isActive = false; for (const option of filter.dateOptions ?? []) option.isActive = false; }
  }

  serializeToUrlParams(params: URLSearchParams): void {
    const fields = this.facets.filter(f => f.type === "field").map(f => ({ field: f.fieldName, values: f.values, operator: f.operator }));
    const filters = this.facets.filter(f => f.type === "filter" || f.type === "favorite").map(f => {
      if (f.type === "favorite") return `${FAVORITE_PREFIX}${f.favoriteId}`;
      const filter = this.filters.find(item => item.id === f.filterId)!;
      return filter.custom ?? (f.optionId ? `${f.filterId}:${f.optionId}` : f.filterId);
    });
    const entries = [["search_facets", fields], ["search_filters", filters]] as const;
    const encoded = entries.map(([key, value]) => [key, value.length || this.keepEmpty && key === "search_filters" ? JSON.stringify(value) : ""] as const);
    for (const [key, value] of encoded) if (value.length > MAX_PARAM) invalid(`${key}: exceeds 2048 characters`);
    for (const [key, value] of encoded) { if (value) params.set(key, value); else params.delete(key); }
    // A favorite's grouping comes back with the favorite: only a Group By facet is kept in search_groupby.
    const grouping = [...this.activeGroupBy()?.groupByFields ?? []];
    if (this.groupByLoader?.persist && grouping.length) {
      const state = this.listState ? { ...this.listState, by: grouping } : grouping;
      const value = JSON.stringify(state);
      if (value.length > MAX_PARAM) invalid("search_groupby: exceeds 2048 characters");
      params.set("search_groupby", value);
    } else params.delete("search_groupby");
    params.delete("search");
  }

  /** Validate everything in isolation before replacing state or notifying subscribers. */
  loadFromUrlParams(params: URLSearchParams): boolean {
    const keys = ["search_facets", "search_filters", "search_groupby"];
    if (!keys.some(key => params.has(key))) return false;
    const staging = new SearchModel({ ...(this.editorLocale ? { editorLocale: this.editorLocale } : {}), model: this.model, userId: this.userId, companyId: this.companyId, fields: this.fields, viewFields: this.viewFields, initialDomain: this.initialDomain, groupBy: this.groupByLoader, filters: this.declaredFilters });
    staging.catalogue = this.catalogue;
    staging.favoriteStore = this.favoriteStore; staging.favorites = this.favorites;
    for (const key of keys) {
      const raw = params.get(key);
      if (raw === null) continue;
      if (params.getAll(key).length !== 1 || !raw || raw.length > MAX_PARAM) invalid(key);
      let data: unknown;
      try { data = JSON.parse(raw); } catch { return invalid(key); }
      try {
        if (key === "search_groupby") {
          if (!this.groupByLoader?.persist) { if (!Array.isArray(data) || data.length) groupingFromAddress(); continue; }
          const state = decodeListState(data);
          for (const spec of state.by) {
            const declared = this.catalogue?.items.find(item => (item.interval ? `${item.fieldName}:${item.interval}` : item.fieldName) === spec);
            if (declared) staging.toggleGroupBy(declared.id); else staging.addCustomGroupBy(spec);
          }
          staging.listState = state; continue;
        }
        const values = items(data, key);
        const seen = new Set<string>();
        for (const item of values) {
          const identity = JSON.stringify(item);
          if (seen.has(identity)) invalid(key); seen.add(identity);
          if (key === "search_facets") {
            const entry = record(item, ["field", "values", "operator"], key);
            const field = term(entry["field"], key), operator = entry["operator"] === undefined ? "ilike" : term(entry["operator"], key);
            const terms = items(entry["values"], key);
            if (!terms.length || new Set(terms).size !== terms.length) invalid(key);
            for (const value of terms) staging.addFieldFacet(field, term(value, key), operator);
          } else if (typeof item === "string" && item.startsWith(FAVORITE_PREFIX)) {
            staging.addFavoriteFacet(staging.favorite(item.slice(FAVORITE_PREFIX.length)));
          } else if (typeof item === "string") {
            const parts = item.split(":");
            if (parts.length === 1) staging.toggleFilter(item);
            else if (parts.length === 2) staging.toggleDateOption(parts[0]!, parts[1]!);
            else invalid(key);
          } else {
            if (item && typeof item === "object" && "source" in item) {
              const source = record(item, ["source"], key)["source"];
              if (typeof source !== "string") return invalid(key);
              staging.addCustomDomain(source);
            } else {
              const entry = record(item, ["field", "operator", "value", "labels"], key);
              const labels = entry["labels"] === undefined ? undefined : items(entry["labels"], key).map(label => term(label, key));
              staging.addCustomFilter(term(entry["field"], key), term(entry["operator"], key), entry["value"], labels);
            }
          }
        }
      } catch (error) {
        if (error instanceof ClientError && error.kind === "unsupported") throw error;
        if (error instanceof ClientError) return invalid(key);
        throw error;
      }
    }
    this.facets = staging.facets; this.filters = staging.filters; this.sequence = staging.sequence; this.listState = staging.listState;
    this.notify(); return true;
  }
}
