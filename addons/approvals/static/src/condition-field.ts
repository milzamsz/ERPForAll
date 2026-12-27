// SPDX-License-Identifier: MIT OR Apache-2.0
import {
  ClientError, createDomainEditor, registerFieldWidget, registerTranslations, t,
  type ConditionNode, type DomainEditorOptions, type WidgetEnvironment, type WidgetHandle,
} from "@erpforall/client";

registerTranslations("id", {
  "Purchase Match": "Pencocokan pembelian",
  "Matched": "Sesuai",
  "Review purchase items": "Tinjau rincian pembelian",
  "Match unavailable": "Pencocokan tidak tersedia",
  "Not applicable": "Tidak berlaku",
  "Highest reduction from the pricelist (%)": "Penurunan tertinggi dari daftar harga (%)",
});

// The existing tree editor authors literals. Persist data only, never executable source.
export function conditionTokens(node: ConditionNode): unknown[] {
  switch (node.kind) {
    case "and": case "or":
      return [...Array(Math.max(0, node.children.length - 1)).fill(node.kind === "and" ? "&" : "|"),
        ...node.children.flatMap(conditionTokens)];
    case "condition": {
      const value = node.value;
      if (value.kind === "string" || value.kind === "float") return [[node.path, node.operator, value.value]];
      if (value.kind === "integer" && Number.isSafeInteger(Number(value.value))) {
        return [[node.path, node.operator, Number(value.value)]];
      }
      break;
    }
    case "constant":
      if (node.value) return [];
  }
  throw new ClientError("validation", t("Use AND or OR groups of field comparisons."));
}

const fields: DomainEditorOptions["fields"] = model => {
  const field = (name: string, label: string, kind: "float" | "integer" | "selection" = "float") => ({
    name, label, kind, relation: null, relationField: null, readonly: false, required: false,
    selection: name === "purchase_match_status" ? [
      ["matched", t("Matched")], ["review", t("Review purchase items")],
      ["unavailable", t("Match unavailable")], ["not_applicable", t("Not applicable")],
    ] as const : kind === "selection" ? [
      ["out_refund", t("Customer Credit Note")], ["out_invoice", t("Customer Invoice")],
      ["out_receipt", t("Sales Receipt")], ["in_invoice", t("Vendor Bill")], ["in_refund", t("Vendor Credit Note")],
      ["in_receipt", t("Purchase Receipt")], ["entry", t("Journal Entry")],
    ] as const : null,
  });
  const list = [
    field("amount_total", t("Amount in document currency")),
    field("currency_id", t("Currency ID"), "integer"),
    field("partner_id", t("Partner ID"), "integer"),
  ];
  if (model !== "sale.order") list.push(field("company_amount", t("Amount in company currency")));
  if (model === "sale.order") list.push(
    field("discount", t("Highest line or effective discount (%)")),
    field("price_reduction", t("Highest reduction from the pricelist (%)")),
  );
  if (model === "account.move") list.unshift(field("move_type", t("Document type"), "selection"),
    field("purchase_match_status", t("Purchase Match"), "selection"),
    field("journal_id", t("Journal ID"), "integer"), field("company_currency_id", t("Company currency ID"), "integer"));
  return new Map(list.map(item => [item.name, item]));
};

export function conditionField(env: WidgetEnvironment): WidgetHandle {
  if (!env.messages) throw new ClientError("unsupported", t("Approval conditions require the form editor."));
  const operation = env.values?.["method"] ?? env.parentValues?.["method"];
  const model = operation === "button_confirm" ? "purchase.order" : operation === "action_confirm" ? "sale.order" : "account.move";
  const editor = createDomainEditor({
    label: env.field.label, model, fields,
    value: typeof env.value === "string" && env.value.trim() ? env.value : "[]",
    environment: { messages: env.messages, report: env.report, ...(env.signal ? { signal: env.signal } : {}) },
    readonly: env.mode === "read" || env.field.readonly,
    change(result) {
      // Preserve invalid input so that Publish cannot silently use the previous rule.
      if (result.status !== "supported") { env.change(result.source); return; }
      try { env.change(JSON.stringify(conditionTokens(result.tree))); }
      catch (error) { env.change(result.source); env.report(error); }
    },
  });
  void editor.ready.catch(env.report);
  return editor;
}
registerFieldWidget("approvals.condition", { kinds: ["text"], render: conditionField });
