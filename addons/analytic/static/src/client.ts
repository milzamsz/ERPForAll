/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import {
  registerFieldWidget,
  t,
  type WidgetEnvironment,
} from "@erpforall/client";
import {
  relationId,
  allocations,
  distribution,
  percentUnits,
} from "./distribution.js";

import { tag, button, dimensionControls } from "./dimension-controls.js";

export function allocationWidget(env: WidgetEnvironment) {
  let held = env.value;
  let saved = allocations(held);
  const readonly =
    env.field.readonly || env.mode === "read" || env.viewContext === "card";
  const summary = () =>
    saved.length
      ? saved.length +
        " " +
        (saved.length === 1 ? t("allocation") : t("allocations"))
      : readonly
        ? t("Default allocation")
        : t("Set dimensions");
  const trigger = button(summary(), () => env.run(open));
  trigger.classList.add("analytic-allocation-trigger");
  trigger.setAttribute("aria-haspopup", "dialog");
  const owner = new AbortController();
  let modal: HTMLDialogElement | undefined;
  let session: AbortController | undefined;
  function close() {
    session?.abort();
    session = undefined;
    modal?.close();
    modal?.remove();
    modal = undefined;
    trigger.disabled = false;
    if (trigger.isConnected) trigger.focus();
  }
  env.signal?.addEventListener("abort", close, {
    signal: owner.signal,
    once: true,
  });

  async function open() {
    if (modal || owner.signal.aborted) return;
    if (env.value !== held) {
      // The form has computed another allocation since this was drawn.
      held = env.value;
      saved = allocations(held);
      trigger.textContent = summary();
    }
    const dialog = (modal = tag("dialog"));
    const activity = (session = new AbortController());
    const signal = activity.signal;
    const rows = saved.map((row) => ({
      accounts: [...row.accounts],
      percent: row.percent,
    }));
    trigger.disabled = true;
    dialog.className = "analytic-allocation-dialog";
    dialog.setAttribute("aria-label", t("Analytic distribution"));
    const heading = tag("h2", t("Analytic distribution"));
    const body = tag("div");
    body.className = "analytic-allocation-body";
    const status = tag("p");
    status.className = "analytic-allocation-status";
    status.setAttribute("role", "status");
    status.textContent = t("Loading dimensions…");
    const footer = tag("footer");
    const cancel = button(readonly ? t("Close") : t("Cancel"), close);
    footer.append(cancel);
    dialog.append(heading, body, status, footer);
    dialog.addEventListener("cancel", (e) => {
      e.preventDefault();
      close();
    });
    document.body.append(dialog);
    dialog.showModal();
    try {
      const { plans, values, selector } = await dimensionControls(env, signal, [
        ...new Set(rows.flatMap((row) => row.accounts)),
      ]);
      const total = tag("output");
      total.setAttribute("aria-label", t("Total allocated"));
      const add = button(t("Add allocation"), () => {
        const used = rows.reduce(
          (sum, r) => sum + (percentUnits(r.percent) ?? 0),
          0,
        );
        rows.push({
          accounts: [],
          percent: String(Math.max(0, 100000000 - used) / 1000000),
        });
        render();
        body
          .querySelectorAll<HTMLInputElement>('input[type="number"]')
          .item(rows.length - 1)
          ?.focus();
      });
      add.classList.add("analytic-allocation-add");
      const apply = button(
        t("Apply"),
        () => {
          try {
            const mapped = distribution(rows, plans, values);
            env.change(mapped);
            saved = allocations(mapped);
            trigger.textContent = summary();
            close();
          } catch (error) {
            status.textContent =
              error instanceof Error
                ? t(error.message)
                : t("Invalid allocation.");
          }
        },
        true,
      );
      function updateTotal() {
        const sum = rows.reduce(
          (n, r) => n + (percentUnits(r.percent) ?? 0),
          0,
        );
        total.textContent = t("Total allocated") + " " + sum / 1000000 + "%";
        total.dataset.status = !rows.length
          ? "empty"
          : sum === 100000000
            ? "complete"
            : sum > 100000000
              ? "excess"
              : "partial";
        status.textContent = "";
      }
      function render() {
        body.replaceChildren();
        for (const [index, row] of rows.entries()) {
          const set = tag("fieldset"),
            legend = tag("legend", t("Allocation") + " " + (index + 1));
          set.append(legend);
          const axes = tag("div");
          axes.className = "analytic-allocation-axes";
          for (const p of plans) {
            if (
              p.default_applicability !== "unavailable" ||
              row.accounts.some(
                (id) => relationId(values.get(id)?.plan_id) === p.id,
              )
            )
              axes.append(selector(p, row, index, readonly, updateTotal));
          }
          const percent = tag("input");
          percent.type = "number";
          percent.min = "0.000001";
          percent.max = "100";
          percent.step = "any";
          percent.value = row.percent;
          percent.readOnly = readonly;
          percent.addEventListener("input", () => {
            row.percent = percent.value;
            updateTotal();
          });
          const label = tag("label", t("Share (%)"));
          label.append(percent);
          axes.append(label);
          set.append(axes);
          if (!readonly) {
            const remove = button(t("Remove allocation"), () => {
              rows.splice(index, 1);
              render();
            });
            remove.classList.add("analytic-allocation-remove");
            set.append(remove);
          }
          body.append(set);
        }
        if (!rows.length)
          body.append(
            tag("p", t("Uses the source document’s default allocation.")),
          );
        if (!readonly) body.append(add);
        updateTotal();
      }
      footer.prepend(total);
      if (!readonly) footer.append(apply);
      render();
    } catch (error) {
      if (!signal.aborted) {
        status.textContent = t("Could not load the analytic distribution.");
        env.report(error);
      }
    }
  }
  return {
    node: trigger,
    dispose() {
      owner.abort();
      close();
    },
  };
}
registerFieldWidget("analytic_distribution", {
  kinds: ["text"],
  render: allocationWidget,
});
