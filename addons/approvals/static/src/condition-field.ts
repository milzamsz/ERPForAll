// SPDX-License-Identifier: MIT OR Apache-2.0
import {
  ClientError, createDomainEditor, registerFieldWidget, t,
  type ConditionNode, type DomainEditorOptions, type WidgetEnvironment, type WidgetHandle,
} from "@erpforall/client";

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
    selection: kind === "selection" ? [
      ["out_refund", t("Customer Credit Note")], ["out_invoice", t("Customer Invoice")],
      ["in_invoice", t("Vendor Bill")], ["in_refund", t("Vendor Credit Note")], ["entry", t("Journal Entry")],
    ] as const : null,
  });
  const list = [
    field("amount_total", t("Amount in document currency")),
    field("currency_id", t("Currency ID"), "integer"),
    field("partner_id", t("Partner ID"), "integer"),
  ];
  if (model !== "sale.order") list.push(field("company_amount", t("Amount in company currency")));
  if (model === "sale.order") list.push(field("discount", t("Highest line or effective discount (%)")));
  if (model === "account.move") list.unshift(field("move_type", t("Document type"), "selection"),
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
