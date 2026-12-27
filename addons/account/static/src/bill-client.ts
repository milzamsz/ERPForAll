/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import {
  registerFieldWidget,
  t,
  type WidgetEnvironment,
} from "@erpforall/client";
import {
  dimensionControls,
  tag,
  button,
} from "../../../analytic/static/src/dimension-controls.js";
import { billDimensionNames, relationLabel, type DimensionLabel } from "./bill-summary.js";
import { relationId } from "../../../analytic/static/src/distribution.js";
import {
  allocationDraft,
  allocationTotals,
  draftDocument,
  decimalFormatter,
  percentageAmounts,
  percentageShares,
  type BillAllocation,
  type BillAssignment,
} from "./bill-dimensions.js";

export function billDimensions(env: WidgetEnvironment) {
  const node = tag("div");
  node.className = "bill-dimensions";
  const lifetime = new AbortController(),
    signal = lifetime.signal;
  let modal: HTMLDialogElement | undefined;
  function close() {
    modal?.close();
    modal?.remove();
    modal = undefined;
  }
  function dispose() {
    lifetime.abort();
    close();
  }
  env.signal?.addEventListener("abort", dispose, { once: true, signal });
  // The form may change while this is shown: an editor opens on what it holds then.
  const stored = () =>
    allocationDraft(
      env.value,
      env.values?.["analytic_distribution"],
      env.values?.["analytic_account_id"],
    );
  const draft = stored();
  const locked =
    env.field.readonly ||
    env.mode === "read" ||
    env.viewContext === "card" ||
    (env.viewContext === "list" && env.mode !== "edit");
  const clearOnly = env.values?.["bill_dimension_clear_only"] === true;
  const readonly = locked || clearOnly;
  const summary =
    draft.rows.length === 0
      ? t("Unassigned")
      : draft.rows.length === 1
        ? t("1 assignment")
        : draft.rows.length + " " + t("assignments");
  const lineSubtotal = () => {
    const value = env.values?.["price_subtotal"];
    return typeof value === "string" || typeof value === "number"
      ? String(value)
      : "";
  };
  const currency = () =>
    relationLabel(env.values?.["currency_id"]) ||
    relationLabel(env.parentValues?.["currency_id"]);
  const decimalText = decimalFormatter(env.editorLocale?.lang);
  const formatValue = (value: string, percent: boolean) =>
    percent
      ? decimalText(value) + "%"
      : [decimalText(value), currency()].filter(Boolean).join(" ");
  let load: ReturnType<typeof dimensionControls> | undefined;
  function catalog() {
    if (!load)
      load = dimensionControls(env, signal, [
        ...new Set(draft.rows.flatMap((r) => r.accounts)),
      ]).catch((error) => {
        load = undefined;
        throw error;
      });
    return load;
  }
  const inline = tag("div");
  inline.className = "bill-inline-editor";
  const axes = tag("div");
  axes.className = "analytic-allocation-axes";
  const split = button(t("Split Dimensions"), () => env.run(() => open()));
  split.setAttribute("aria-haspopup", "dialog");
  const compact = env.viewContext === "list" || readonly;
  const single = !readonly && draft.rows.length <= 1;
  const chip = button(
    draft.rows.length ? summary : t("Assign dimensions"),
    () => {
      if (single) {
        if (!inline.hidden) collapse();
        else
          env.run(async () => {
            try {
              await showSingle(true);
            } catch (error) {
              if (!signal.aborted) {
                collapse();
                throw error;
              }
            }
          });
      } else env.run(() => open(stored(), chip));
    },
  );
  chip.className = "bill-assignment-trigger";
  chip.setAttribute("aria-haspopup", "dialog");
  if (single) chip.setAttribute("aria-expanded", "false");
  const collapse = () => {
    inline.hidden = true;
    inline.replaceChildren();
    chip.setAttribute("aria-expanded", "false");
    chip.focus();
  };
  async function showSingle(inCell: boolean) {
    const draft = stored();
    if (draft.rows.length > 1) return inCell ? open(draft, chip) : undefined;
    if (inCell) {
      inline.hidden = false;
      chip.setAttribute("aria-expanded", "true");
      inline.replaceChildren(tag("span", t("Loading dimensions…")));
    }
    const controls = await catalog();
    if (signal.aborted || (inCell && inline.hidden)) return;
    const row: BillAssignment = {
      accounts: [...(draft.rows[0]?.accounts ?? [])],
      value:
        draft.rows[0]?.value ??
        (draft.mode === "percent" ? "100" : lineSubtotal().replace(/^-/, "")),
    };
    const current = (): BillAllocation => ({
      mode: draft.mode,
      rows: row.accounts.length ? [row] : [],
    });
    const apply = () => env.change(draftDocument(current()));
    axes.replaceChildren();
    for (const plan of controls.plans) {
      if (
        plan.default_applicability !== "unavailable" ||
        row.accounts.some(
          (id) => relationId(controls.values.get(id)?.plan_id) === plan.id,
        )
      ) {
        axes.append(
          controls.selector(plan, row, 0, false, inCell ? () => {} : apply),
        );
      }
    }
    if (!axes.childElementCount)
      axes.append(
        tag("span", t("No dimension plans are available for this bill.")),
      );
    inline.replaceChildren(axes);
    if (!inCell) return;
    const actions = tag("div");
    actions.className = "bill-inline-actions";
    const more = button(t("Split Dimensions"), () =>
      env.run(() => open(current(), more)),
    );
    more.setAttribute("aria-haspopup", "dialog");
    actions.append(
      button(
        t("Apply"),
        () => {
          const value = draftDocument(current());
          collapse();
          env.change(value);
        },
        true,
      ),
      button(t("Cancel"), collapse),
      more,
    );
    inline.append(actions);
    (axes.querySelector<HTMLElement>("select,input") ?? more).focus();
  }
  if (compact) {
    if (readonly && !draft.rows.length) node.append(tag("span", summary));
    else {
      node.append(chip);
      if (single) {
        inline.hidden = true;
        inline.setAttribute("role", "dialog");
        inline.setAttribute("aria-label", t("Assign dimensions"));
        node.append(inline);
        inline.addEventListener("keydown", (event) => {
          if (event.key !== "Escape" || event.defaultPrevented) return;
          event.preventDefault();
          event.stopPropagation();
          collapse();
        });
      }
      if (draft.rows.length)
        env.run(async () => {
          const shown = draft.rows.slice(0, 2);
          let names: Map<number, DimensionLabel>;
          try {
            names = await billDimensionNames(
              env,
              shown.flatMap((row) => row.accounts.slice(0, 3)),
            );
          } catch {
            if (!signal.aborted)
              chip.title = t(
                "Dimension labels could not be loaded. Open the assignment for details.",
              );
            return;
          }
          if (signal.aborted) return;
          const parts = shown.map((row) => {
            const ids = row.accounts.slice(0, 3);
            const members = ids.flatMap((id) => names.get(id) ?? []);
            if (members.length !== ids.length) return undefined;
            const badge = tag("span");
            badge.className = "bill-combination";
            const label =
              members.map((m) => m.name).join(" / ") +
              (row.accounts.length > ids.length
                ? " +" + (row.accounts.length - ids.length)
                : "");
            const share = formatValue(row.value, draft.mode === "percent");
            badge.append(tag("span", label), tag("strong", share));
            badge.title =
              members
                .map((m) => (m.plan ? m.plan + " · " + m.name : m.name))
                .join(" / ") +
              " · " +
              share;
            return badge;
          });
          if (parts.some((badge) => badge === undefined)) return;
          chip.replaceChildren(
            ...parts.filter((badge): badge is HTMLSpanElement => !!badge),
          );
          if (draft.rows.length > shown.length)
            chip.append(tag("small", "+" + (draft.rows.length - shown.length)));
          let status = "";
          const subtotal = lineSubtotal();
          if (draft.mode === "percent" || subtotal) {
            const { remaining } = allocationTotals(draft, subtotal);
            if (remaining !== "0") {
              const over = remaining.startsWith("-");
              status =
                formatValue(
                  remaining.replace(/^-/, ""),
                  draft.mode === "percent",
                ) +
                " " +
                (over ? t("over-allocated") : t("unallocated"));
              const mark = tag("small", status);
              mark.className = over ? "bill-excess" : "bill-incomplete";
              chip.append(mark);
            }
          }
          chip.setAttribute(
            "aria-label",
            [
              single ? t("Edit assignment") : t("Bill Dimensions"),
              ...parts.map((badge) => badge!.title),
              status,
            ]
              .filter(Boolean)
              .join(" · "),
          );
        });
    }
  } else {
    if (single) {
      node.append(inline);
      env.run(() => showSingle(false));
    } else node.append(tag("span", summary));
    node.append(split);
  }

  if (clearOnly && !locked) {
    const clear = button(t("Clear allocation"), () => env.change(null));
    clear.title = t("Remove the previous assignment from this draft.");
    node.append(clear);
  }

  async function open(
    initial: BillAllocation = stored(),
    origin: HTMLElement = split,
  ) {
    if (modal || signal.aborted) return;
    const subtotal = lineSubtotal();
    const dialog = (modal = tag("dialog"));
    dialog.className = "analytic-allocation-dialog bill-split-dialog";
    const title = readonly ? t("Bill Dimensions") : t("Split Dimensions");
    dialog.setAttribute("aria-label", title);
    const heading = tag("h2", title),
      body = tag("div"),
      info = tag("p", t("Loading dimensions…"));
    info.setAttribute("role", "status");
    const footer = tag("footer");
    const dismiss = () => {
      close();
      if (origin.isConnected) origin.focus();
    };
    footer.append(button(readonly ? t("Close") : t("Cancel"), dismiss));
    dialog.append(heading, body, info, footer);
    dialog.addEventListener("cancel", (event) => {
      event.preventDefault();
      dismiss();
    });
    document.body.append(dialog);
    dialog.showModal();
    try {
      const currencyId =
        relationId(env.values?.["currency_id"]) ??
        relationId(env.parentValues?.["currency_id"]);
      const [controls, monetary] = await Promise.all([
        catalog(),
        currencyId
          ? env.rpc.call(
              "res.currency",
              "web_read",
              {
                ids: [currencyId],
                specification: { rounding: {} },
                context: env.context,
              },
              { signal },
            )
          : Promise.resolve([]),
      ]);
      if (signal.aborted || modal !== dialog) return;
      let increment = "";
      if (currencyId) {
        const step = Array.isArray(monetary) && monetary[0]?.rounding;
        if (typeof step !== "number" && typeof step !== "string")
          throw new Error(t("Currency precision is unavailable."));
        increment = String(step);
      }
      const editing: BillAllocation = {
        mode: initial.mode,
        rows: initial.rows.map((r) => ({ ...r, accounts: [...r.accounts] })),
      };
      const mode = tag("select");
      for (const [value, name] of [
        ["percent", t("Percentage")],
        ["amount", t("Document amount")],
      ] as const) {
        const option = tag("option", name);
        option.value = value;
        mode.append(option);
      }
      mode.value = editing.mode;
      mode.disabled = readonly;
      const modeLabel = tag("label", t("Allocate by"));
      modeLabel.append(mode);
      const totals = tag("output");
      totals.className = "bill-split-totals";
      totals.setAttribute("aria-live", "polite");
      const coverage = tag("dl");
      coverage.className = "bill-plan-totals";
      coverage.setAttribute("aria-label", t("Allocation by dimension"));
      const rows = tag("div");
      const rowAmounts: HTMLElement[] = [];
      const add = button(t("Add assignment"), () => {
        let next = "";
        try {
          const { remaining } = allocationTotals(editing, subtotal);
          if (remaining !== "0" && !remaining.startsWith("-")) next = remaining;
        } catch {
          /* An incomplete input keeps the new row blank. */
        }
        editing.rows.push({ accounts: [], value: next });
        render();
        rows.lastElementChild
          ?.querySelector<HTMLElement>("select,input")
          ?.focus();
      });
      function updateTotals() {
        info.textContent = "";
        totals.replaceChildren();
        coverage.replaceChildren();
        delete totals.dataset.status;
        for (const amount of rowAmounts) amount.textContent = "—";
        function metric(label: string, value: string) {
          const item = tag("span");
          item.append(tag("small", label), tag("strong", value));
          totals.append(item);
        }
        metric(
          t("Bill item subtotal"),
          subtotal ? formatValue(subtotal, false) : "—",
        );
        try {
          const { allocated, remaining } = allocationTotals(editing, subtotal);
          let sums = { allocated, remaining };
          const percentage = editing.mode === "percent";
          const hasCurrencyAmounts = Boolean(
            percentage && increment && subtotal,
          );
          if (hasCurrencyAmounts) {
            sums = percentageAmounts(subtotal, allocated, increment);
            const shares = percentageShares(subtotal, editing.rows, increment);
            for (const [i, value] of shares.entries())
              rowAmounts[i]!.textContent = formatValue(value, false);
          }
          const amountText = (amount: string, pct: string) =>
            hasCurrencyAmounts
              ? formatValue(amount, false) + " (" + formatValue(pct, true) + ")"
              : formatValue(amount, percentage);
          metric(t("Allocated"), amountText(sums.allocated, allocated));
          const over = remaining.startsWith("-");
          metric(
            over ? t("Over-allocated") : t("Undistributed"),
            amountText(
              sums.remaining.replace(/^-/, ""),
              remaining.replace(/^-/, ""),
            ),
          );
          totals.dataset.status =
            remaining === "0" ? "complete" : over ? "excess" : "partial";
          const rowsByPlan = new Map<number, BillAssignment[]>();
          for (const row of editing.rows) {
            for (const account of row.accounts) {
              const planId = relationId(controls.values.get(account)?.plan_id);
              if (planId === undefined) continue;
              const members = rowsByPlan.get(planId);
              if (members) members.push(row);
              else rowsByPlan.set(planId, [row]);
            }
          }
          for (const plan of controls.plans) {
            const assignedRows = rowsByPlan.get(plan.id) ?? [];
            if (plan.default_applicability === "unavailable" && !assignedRows.length)
              continue;
            const covered = allocationTotals(
              { mode: editing.mode, rows: assignedRows },
              subtotal,
            );
            const item = tag("div");
            item.append(
              tag("dt", plan.name),
              tag("dd", formatValue(covered.allocated, percentage)),
            );
            if (
              plan.default_applicability === "mandatory" &&
              covered.remaining !== "0"
            ) {
              item.className = "bill-incomplete";
              item.append(tag("dd", t("Required")));
            }
            coverage.append(item);
          }
          if (!readonly && editing.rows.length && remaining !== "0")
            info.textContent = over
              ? t("Reduce the excess before posting.")
              : t(
                  "You can save this draft and finish allocating before posting.",
                );
        } catch {
          metric(t("Undistributed"), "—");
          info.textContent = t(
            "Enter an amount for each assignment to see the remainder.",
          );
        }
      }
      function render() {
        rows.replaceChildren();
        rowAmounts.length = 0;
        editing.rows.forEach((row: BillAssignment, i) => {
          const group = tag("fieldset");
          group.append(tag("legend", t("Assignment") + " " + (i + 1)));
          const axes = tag("div");
          axes.className = "analytic-allocation-axes";
          for (const plan of controls.plans)
            if (
              plan.default_applicability !== "unavailable" ||
              row.accounts.some(
                (id) =>
                  relationId(controls.values.get(id)?.plan_id) === plan.id,
              )
            )
              axes.append(
                controls.selector(plan, row, i, readonly, updateTotals),
              );
          const label = tag(
            "label",
            editing.mode === "percent"
              ? t("Share (%)")
              : [t("Amount"), currency].filter(Boolean).join(" · "),
          );
          const input = tag("input");
          input.type = "text";
          input.inputMode = "decimal";
          const decimalPoint = env.numericLocale?.decimal_point ?? ".";
          input.value = row.value.replace(".", decimalPoint);
          input.readOnly = readonly;
          input.oninput = () => {
            row.value = input.value.replace(decimalPoint, ".");
            updateTotals();
          };
          label.append(input);
          axes.append(label);
          if (editing.mode === "percent") {
            const measure = tag("div"),
              amount = tag("strong", "—");
            measure.className = "bill-row-amount";
            measure.append(tag("span", t("Document amount")), amount);
            axes.append(measure);
            rowAmounts.push(amount);
          }
          group.append(axes);
          if (!readonly)
            group.append(
              button(t("Remove assignment"), () => {
                editing.rows.splice(i, 1);
                render();
              }),
            );
          rows.append(group);
        });
        updateTotals();
      }
      mode.onchange = () => {
        editing.mode = mode.value === "amount" ? "amount" : "percent";
        // Units change; retaining "60" would silently reinterpret 60% as 60 rupiah.
        for (const row of editing.rows) row.value = "";
        render();
        if (editing.rows.length)
          info.textContent = t("Enter the values in the selected unit.");
      };
      body.append(modeLabel, totals, coverage, rows);
      if (!readonly) {
        body.append(add);
        footer.append(
          button(
            t("Apply"),
            () => {
              try {
                const value = draftDocument(editing);
                dismiss();
                env.change(value);
              } catch (error) {
                info.textContent =
                  error instanceof Error
                    ? t(error.message)
                    : t("Invalid assignment.");
              }
            },
            true,
          ),
        );
      }
      render();
      if (
        document.activeElement === document.body ||
        dialog.contains(document.activeElement)
      )
        mode.focus();
    } catch (error) {
      if (signal.aborted || modal !== dialog) return;
      info.textContent = t("Could not load the dimension values.");
      env.report(error);
    }
  }
  return { node, dispose };
}

registerFieldWidget("account.bill_dimension_allocation", {
  editableLineCell: true,
  kinds: ["text"],
  render: billDimensions,
});
