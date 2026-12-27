/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import {
  el,
  registerFieldWidget,
  t,
  type WidgetEnvironment,
} from "@erpforall/client";
import { relationLabel } from "./bill-summary.js";
import { button } from "../../../analytic/static/src/dimension-controls.js";
import { relationId } from "../../../analytic/static/src/distribution.js";
import { decimalFormatter, remainingAmount } from "./bill-dimensions.js";

interface Candidate {
  id: number;
  name: string;
  ref: string | false;
  partner_id: unknown;
  currency_id: unknown;
  amount_residual: number | string;
  invoice_date_due: string | false;
}
const pageSize = 15;
const fields = [
  "name",
  "ref",
  "partner_id",
  "currency_id",
  "amount_residual",
  "invoice_date_due",
];

function magnitude(value: unknown): string {
  if (
    (typeof value !== "number" && typeof value !== "string") ||
    (typeof value === "number" && Math.abs(value) > Number.MAX_SAFE_INTEGER)
  ) {
    throw new Error(
      t("The monetary amount could not be read at its original precision."),
    );
  }
  const raw = String(value).replace(/^-/, "");
  if (!/^\d+(\.\d+)?$/.test(raw))
    throw new Error(t("Invalid monetary amount."));
  return raw;
}

export function candidateDomain(
  company: number,
  bankCurrency: number,
  companyCurrency: number | undefined,
  outflow: boolean,
  search: string,
) {
  const domain: unknown[] = [
    ["company_id", "=", company],
    ["state", "=", "posted"],
    ["payment_state", "in", ["not_paid", "partial"]],
    [
      "move_type",
      "in",
      outflow ? ["in_invoice", "out_refund", "in_receipt"] : ["out_invoice", "in_refund", "out_receipt"],
    ],
  ];
  // The reconciliation service admits exchange against company currency. Two unrelated foreign currencies cannot settle.
  if (companyCurrency && bankCurrency !== companyCurrency)
    domain.push(["currency_id", "in", [bankCurrency, companyCurrency]]);
  if (search.trim())
    domain.push(
      "|",
      "|",
      ...["name", "ref", "partner_id.name"].map((field) => [
        field,
        "ilike",
        search.trim(),
      ]),
    );
  return domain;
}

export function matchPreview(
  bankAmount: unknown,
  bankCurrency: number,
  candidate: Candidate,
  format: (s: string) => string,
): string {
  const currency = relationLabel(candidate.currency_id);
  if (relationId(candidate.currency_id) !== bankCurrency)
    return t(
      "Different currencies. The final match uses the statement-date exchange rate.",
    );
  const difference = remainingAmount(
    magnitude(candidate.amount_residual),
    magnitude(bankAmount),
  );
  if (difference === "0") return t("Exact match");
  return difference.startsWith("-")
    ? t("Unapplied statement amount") +
        " · " +
        format(difference.slice(1)) +
        " " +
        currency
    : t("Remaining on document") + " · " + format(difference) + " " + currency;
}

export function bankDocumentMatch(env: WidgetEnvironment) {
  const node = el("div", undefined, "bank-document-match");
  const lifetime = new AbortController();
  const selectedId = relationId(env.value);
  const readOnly =
    env.field.readonly ||
    env.mode === "read" ||
    env.values?.["is_reconciled"] === true;
  const format = decimalFormatter(env.editorLocale?.lang);
  let dialog: HTMLDialogElement | undefined;

  function dispose() {
    lifetime.abort();
    dialog?.close();
    dialog?.remove();
  }
  env.signal?.addEventListener("abort", dispose, {
    once: true,
    signal: lifetime.signal,
  });
  if (selectedId) {
    const name = relationLabel(env.value) || "#" + selectedId;
    if (env.openRecord)
      node.append(
        button(name, () =>
          env.run(() => env.openRecord!("account.move", selectedId)),
        ),
      );
    else node.append(el("strong", name));
  }
  if (readOnly) {
    if (!selectedId) node.append(el("span", t("No matched document")));
    return { node, dispose };
  }
  const status = el("p", undefined, "bank-match-status");
  status.setAttribute("role", "status");
  const context = env.context;
  const choose = button(
    selectedId ? t("Change match") : t("Find invoice or bill"),
    () => env.run(async () => openSearch()),
  );
  choose.setAttribute("aria-haspopup", "dialog");
  choose.dataset["focusKey"] = env.field.name;
  node.append(choose);
  if (selectedId) {
    const clear = button(t("Clear match"), () => env.change(false));
    clear.dataset["focusReturn"] = env.field.name;
    node.append(clear);
  }
  node.append(status);
  /** What the form holds now; says in the status what a search still misses. */
  function currentLine() {
    status.textContent = "";
    const values = env.values ?? {};
    const companyId = relationId(
      values["company_id"] ?? env.parentValues?.["company_id"],
    );
    const currencyId = relationId(values["currency_id"]);
    const bankAmount = values["amount"];
    if (
      !companyId ||
      !currencyId ||
      bankAmount == null ||
      bankAmount === false ||
      /^-?0(?:\.0+)?$/.test(String(bankAmount))
    ) {
      status.textContent = t(
        "Choose a journal and enter a nonzero statement amount to find a match.",
      );
      return undefined;
    }
    try {
      const amount =
        format(magnitude(bankAmount)) + " " + relationLabel(values["currency_id"]);
      const outflow = String(bankAmount).startsWith("-");
      return { companyId, currencyId, bankAmount, amount, outflow };
    } catch (error) {
      status.textContent =
        error instanceof Error ? error.message : t("Invalid monetary amount.");
      return undefined;
    }
  }
  const drawn = currentLine();
  if (drawn && selectedId) {
    const { companyId, currencyId, bankAmount, outflow } = drawn;
    status.textContent = t("Checking open amount…");
    void env.rpc
      .call(
        "account.move",
        "search_read",
        {
          domain: [
            ["id", "=", selectedId],
            ...candidateDomain(companyId, currencyId, undefined, outflow, ""),
          ],
          fields,
          limit: 1,
          context,
        },
        { signal: lifetime.signal },
      )
      .then((raw) => {
        if (lifetime.signal.aborted) return;
        const row = (raw as Candidate[])[0];
        status.textContent = row
          ? matchPreview(bankAmount, currencyId, row, format)
          : t(
              "This document is no longer open for this statement. Choose another match.",
            );
      })
      .catch((error) => {
        if (!lifetime.signal.aborted)
          status.textContent = String(
            error instanceof Error ? error.message : error,
          );
      });
  }
  function openSearch() {
    if (dialog?.open || lifetime.signal.aborted) return;
    const line = currentLine();
    if (!line) return;
    const { companyId, currencyId, bankAmount, amount, outflow } = line;
    const modal = el("dialog", undefined, "bank-match-dialog");
    dialog = modal;
    modal.setAttribute("aria-label", t("Find invoice or bill"));
    const title = el("h2", t("Find invoice or bill"));
    const statement = el(
      "p",
      (outflow ? t("Money out") : t("Money in")) + " · " + amount,
    );
    const inputLabel = el("label", t("Document number, reference or partner"));
    const search = el("input");
    search.type = "search";
    search.maxLength = 120;
    inputLabel.append(search);
    const message = el("p", undefined, "bank-match-status");
    message.setAttribute("role", "status");
    const choices = el("fieldset", undefined, "bank-match-candidates");
    const summary = el("p");
    summary.setAttribute("role", "status");
    const footer = el("footer");
    const pageActions = el("div", undefined, "bank-match-page");
    const previous = button(t("Previous"), () => {
      offset -= pageSize;
      void load();
    });
    const next = button(t("Next"), () => {
      offset += pageSize;
      void load();
    });
    pageActions.append(previous, next);
    const apply = button(
      t("Use selected document"),
      () => {
        if (!selected) return;
        const value = { id: selected.id, display_name: selected.name };
        close();
        env.change(value);
      },
      true,
    );
    const dismiss = button(t("Cancel"), () => close());
    const decisions = el("div", undefined, "bank-match-decisions");
    decisions.append(dismiss, apply);
    footer.append(summary, pageActions, decisions);
    const retry = button(t("Retry search"), () => void load());
    retry.hidden = true;
    modal.append(title, statement);
    if (selectedId)
      modal.append(
        el(
          "p",
          t("Current match") + " · " + (relationLabel(env.value) || "#" + selectedId),
        ),
      );
    modal.append(inputLabel, message, retry, choices, footer);
    let offset = 0,
      companyCurrency: number | undefined,
      selected: Candidate | undefined;
    let current: AbortController | undefined,
      timer: ReturnType<typeof setTimeout> | undefined;
    function reset() {
      selected = undefined;
      choices.replaceChildren(el("legend", t("Open documents")));
      summary.textContent = "";
      apply.disabled = true;
      previous.disabled = true;
      next.disabled = true;
      pageActions.hidden = true;
      retry.hidden = true;
    }
    function close() {
      cancelRequest();
      lifetime.signal.removeEventListener("abort", cancelRequest);
      modal.close();
      modal.remove();
      dialog = undefined;
      if (choose.isConnected) choose.focus();
    }
    modal.addEventListener("cancel", (event) => {
      event.preventDefault();
      close();
    });
    function cancelRequest() {
      current?.abort();
      clearTimeout(timer);
    }
    lifetime.signal.addEventListener("abort", cancelRequest, { once: true });
    async function load() {
      clearTimeout(timer);
      current?.abort();
      const request = new AbortController();
      current = request;
      const signal = request.signal;
      reset();
      message.textContent = t("Searching open documents…");
      try {
        if (!companyCurrency) {
          const companies = (await env.rpc.call(
            "res.company",
            "search_read",
            {
              context,
              domain: [["id", "=", companyId]],
              fields: ["currency_id"],
              limit: 1,
            },
            { signal },
          )) as { currency_id: unknown }[];
          if (signal.aborted) return;
          companyCurrency = relationId(companies[0]?.currency_id);
          if (!companyCurrency)
            throw new Error(
              t("The statement company's currency is unavailable."),
            );
        }
        const rows = (await env.rpc.call(
          "account.move",
          "search_read",
          {
            domain: candidateDomain(
              companyId,
              currencyId,
              companyCurrency,
              outflow,
              search.value,
            ),
            context,
            fields,
            order: "invoice_date_due, id",
            offset,
            limit: pageSize + 1,
          },
          { signal },
        )) as Candidate[];
        if (signal.aborted) return;
        const shown = rows.slice(0, pageSize);
        message.textContent = shown.length
          ? t("Documents") + " " + (offset + 1) + "–" + (offset + shown.length)
          : t("No matching open documents.");
        previous.disabled = offset === 0;
        next.disabled = rows.length <= pageSize;
        pageActions.hidden = previous.disabled && next.disabled;
        for (const row of shown) {
          const line = el("label", undefined, "bank-match-candidate");
          const radio = el("input");
          radio.type = "radio";
          radio.name = "bank-match-candidate";
          const body = el("span");
          body.append(
            el("strong", row.name),
            el(
              "span",
              [relationLabel(row.partner_id), row.ref || "", row.invoice_date_due || ""]
                .filter(Boolean)
                .join(" · "),
            ),
          );
          const due = el(
            "span",
            format(magnitude(row.amount_residual)) +
              " " +
              relationLabel(row.currency_id),
          );
          line.append(radio, body, due);
          const select = () => {
            selected = row;
            summary.textContent = matchPreview(
              bankAmount,
              currencyId,
              row,
              format,
            );
            apply.disabled = false;
          };
          radio.addEventListener("change", select);
          if (row.id === selectedId) {
            radio.checked = true;
            select();
          }
          choices.append(line);
        }
      } catch (error) {
        if (!signal.aborted) {
          reset();
          message.textContent =
            error instanceof Error
              ? error.message
              : t("Could not search open documents.");
          retry.hidden = false;
        }
      }
    }
    search.addEventListener("input", () => {
      clearTimeout(timer);
      current?.abort();
      offset = 0;
      reset();
      message.textContent = t("Searching open documents…");
      timer = setTimeout(() => void load(), 200);
    });
    search.addEventListener("keydown", (event) => {
      if (event.key === "Enter") {
        event.preventDefault();
        event.stopPropagation();
        offset = 0;
        void load();
      }
    });
    document.body.append(modal);
    modal.showModal();
    search.focus();
    void load();
  }
  return { node, dispose };
}

registerFieldWidget("account.bank_document_match", {
  kinds: ["many2one"],
  render: bankDocumentMatch,
});
