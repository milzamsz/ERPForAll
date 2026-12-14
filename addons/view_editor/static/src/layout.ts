/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
export type Kind = "form" | "list" | "wizard";
export type State = "draft" | "published" | "retired";
export interface Entry {
  id: number;
  model: string;
  name: string;
  kind: Kind;
  state: State | null;
}
export interface Revision {
  id: number;
  revision: number;
  state: State;
}
export interface Props {
  order?: number[];
  label?: string;
  widget?: string;
  help?: string;
  placeholder?: string;
  rows?: number;
  width?: number;
  visibility?: "show" | "hide" | "fixed";
  columns?: number;
  span?: number;
}
export interface Item extends Props {
  kind: string;
  movable: boolean;
  name?: string;
  caption?: string;
  type?: string;
  widgets?: string[];
  required?: boolean;
  readonly?: boolean;
  conditional?: boolean;
}
export interface Source {
  root: number;
  digest: string;
  nodes: Item[];
  history: Revision[];
  company: number;
}
export type Changes = Record<number, Props>;
export const title = (s: string) => s.replaceAll("_", " ").replace(/(^| )\w/g, (x) => x.toUpperCase());
export const label = (n: Item) => n.label || n.caption || title(n.name || n.kind);
export const viewName = (entry: Entry) =>
  entry.name.includes(".") ? title(entry.model.replaceAll(".", " ")) : entry.name;
export const status = (state: State | null) =>
  state === "published" ? "Published" : state === "draft" ? "Draft" : "Original";

export class Layout {
  readonly parents = new Map<number, number>();
  private past: Changes[] = [];
  private future: Changes[] = [];
  private saved: Changes;
  private current: Changes = {};
  get changes() {
    return this.current;
  }
  private set changes(value: Changes) {
    this.current = value;
    this.parents.clear();
    this.source.nodes.forEach((node, i) =>
      (value[i]?.order ?? node.order)?.forEach((child) => this.parents.set(child, i)),
    );
  }
  constructor(
    readonly source: Source,
    initial: Changes = {},
  ) {
    this.saved = this.changes = initial;
  }
  get dirty() {
    return JSON.stringify(this.saved) !== JSON.stringify(this.changes);
  }
  get canUndo() {
    return this.past.length > 0;
  }
  get canRedo() {
    return this.future.length > 0;
  }
  get revision() {
    return this.source.history[0]?.revision ?? 0;
  }
  node(id: number): Item {
    const base = this.source.nodes[id];
    if (!base) throw new Error("View component unavailable.");
    return { ...base, ...this.changes[id] };
  }
  replace(next: Changes, coalesce = false) {
    if (JSON.stringify(next) === JSON.stringify(this.changes)) return;
    if (!coalesce) {
      if (this.past.length >= 60) this.past.shift();
      this.past.push(this.changes);
    }
    this.future = [];
    this.changes = next;
  }
  undo() {
    const previous = this.past.pop();
    if (previous) {
      this.future.push(this.changes);
      this.changes = previous;
    }
  }
  redo() {
    const next = this.future.pop();
    if (next) {
      this.past.push(this.changes);
      this.changes = next;
    }
  }
  discard() {
    this.changes = this.saved;
    this.past = [];
    this.future = [];
  }
  savedAs(revision: Revision) {
    this.saved = this.changes;
    this.source.history.unshift(revision);
    this.source.history.length = Math.min(50, this.source.history.length);
  }
  update(id: number, props: Props | null, coalesce = false) {
    const next = { ...this.changes };
    if (!props && next[id]?.order) {
      // Reset all linked orders together to keep transferred fields unique.
      for (const [key, value] of Object.entries(next)) {
        if (!value.order) continue;
        const rest = { ...value };
        delete rest.order;
        if (Object.keys(rest).length) next[Number(key)] = rest;
        else delete next[Number(key)];
      }
    }
    const base = this.source.nodes[id]!;
    const edits: Props = props ? { ...next[id], ...props } : {};
    for (const k of Object.keys(edits) as (keyof Props)[]) {
      if (edits[k] === undefined || JSON.stringify(edits[k]) === JSON.stringify(base[k])) delete edits[k];
    }
    if (Object.keys(edits).length) next[id] = edits;
    else delete next[id];
    this.replace(next, coalesce);
  }
  peers(id: number): number[] {
    const parent = this.parents.get(id);
    if (parent === undefined || !this.node(id).movable) return [];
    return this.node(parent).order!.filter((i) => this.node(i).movable);
  }
  neighbor(id: number, step: number) {
    const peers = this.peers(id);
    return peers[peers.indexOf(id) + step];
  }
  destinations(id: number): number[] {
    const group = this.parents.get(id);
    if (group === undefined || this.node(id).kind !== "field" || this.node(group).kind !== "group") return [];
    const order = this.node(group).order!;
    if (order.length < 2 || !order.every((i) => this.node(i).kind === "field")) return [];
    return this.peers(group).filter((i) => {
      const n = this.node(i);
      return (
        i !== group && n.kind === "group" && n.order?.length && n.order.every((f) => this.node(f).kind === "field")
      );
    });
  }
  move(id: number, target: number) {
    const parent = this.parents.get(id),
      peers = this.peers(id);
    if (parent === undefined || id === target) return false;
    if (!peers.includes(target)) {
      const to = this.node(target).kind === "group" ? target : this.parents.get(target);
      if (to === undefined || !this.destinations(id).includes(to)) return false;
      const next = { ...this.changes },
        order = [...this.node(to).order!];
      order.splice(target === to ? order.length : order.indexOf(target), 0, id);
      next[parent] = { ...next[parent], order: this.node(parent).order!.filter((i) => i !== id) };
      next[to] = { ...next[to], order };
      this.replace(next);
      return true;
    }
    const start = peers.indexOf(id),
      end = peers.indexOf(target);
    peers.splice(start, 1);
    peers.splice(end, 0, id);
    let slot = 0;
    const order = this.node(parent).order!.map((i) => (this.node(i).movable ? peers[slot++]! : i));
    this.update(parent, { order });
    return true;
  }
}
