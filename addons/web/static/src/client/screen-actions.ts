/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/** Local, reversible controls only. Keep the wire vocabulary in sync with assistant_turn/screen.rs. */
export type ScreenActionId =
  | "view_list" | "view_pivot" | "view_graph" | "view_calendar" | "view_kanban"
  | "view_gantt" | "view_grid" | "view_map" | "view_activity" | "view_hierarchy"
  | "focus_search" | "focus_chatter" | "check_form" | "customize_dashboard"
  | "report_fold" | "report_unfold" | "report_show_zero" | "report_hide_zero";

export interface ScreenAction {
  readonly id: ScreenActionId;
  readonly label: string;
  /** Local identity of this exact binding. A conversation must never retain the target DOM tree. */
  readonly token: symbol;
  invoke(): boolean;
}

interface Binding {
  id: ScreenActionId;
  label: string;
  enabled?(): boolean;
  run(): void;
}

const bindings = new WeakMap<HTMLElement, readonly (Binding & { token: symbol })[]>();

/** Register controls on their owner. Rebinding invalidates outstanding proposals immediately. */
export function bindScreenActions(owner: HTMLElement, actions: readonly Binding[]): void {
  owner.toggleAttribute("data-screen-controls", actions.length > 0);
  bindings.set(owner, actions.map(action => ({ ...action, token: Symbol(action.id) })));
}

function available(owner: HTMLElement): boolean {
  return owner.isConnected && !owner.matches(":disabled") && !owner.closest('[hidden], [inert], [aria-disabled="true"]')
    && (typeof owner.checkVisibility !== "function" || owner.checkVisibility({ visibilityProperty: true }));
}

/** The marker alone never grants a control. Only the mounted component can supply its handler. */
export function screenActions(root: HTMLElement, active: () => boolean): ScreenAction[] {
  if (!active()) return [];
  const unique = new Map<ScreenActionId, ScreenAction | null>();
  for (const owner of root.querySelectorAll<HTMLElement>("[data-screen-controls]")) {
    const group = bindings.get(owner);
    if (!group || !available(owner)) continue;
    for (const action of group) {
      if (action.enabled && !action.enabled()) continue;
      // Ambiguous targets (for example two search bars) require a choice in the component.
      unique.set(action.id, unique.has(action.id) ? null : {
        id: action.id, label: action.label, token: action.token,
        invoke() {
          if (!active() || !root.contains(owner) || !available(owner) || bindings.get(owner) !== group
              || (action.enabled && !action.enabled())) return false;
          action.run();
          return true;
        }
      });
    }
  }
  return [...unique.values()].filter((value): value is ScreenAction => value !== null);
}
