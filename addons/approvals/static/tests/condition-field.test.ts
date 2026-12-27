/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import { MessageServices, type WidgetEnvironment } from "@erpforall/client";
import { conditionField } from "../src/condition-field.js";

test.each([
  ["action_post", "applies_when", ["purchase_match_status", "!=", "matched"], "Matched"],
  ["action_post", "applies_when", ["move_type", "=", "out_refund"], "Customer Credit Note"],
  ["action_post", "applies_when", ["move_type", "=", "in_receipt"], "Purchase Receipt"],
  ["action_post", "applies_when", ["move_type", "=", "out_receipt"], "Sales Receipt"],
  ["action_post", "include_when", ["company_amount", ">=", 10000000], "Amount in company currency"],
  ["button_confirm", "include_when", ["company_amount", ">=", 50000000], "Amount in company currency"],
  ["action_confirm", "applies_when", ["price_reduction", ">=", 10], "Highest reduction from the pricelist (%)"],
  ["action_confirm", "include_when", ["discount", ">=", 15], "Highest line or effective discount (%)"],
] as const)("the condition editor reopens %s %s for %j", async (method, name, term, label) => {
  const change = vi.fn();
  const report = vi.fn();
  const messages = new MessageServices(document.body, report);
  const editor = conditionField({
    values: name === "applies_when" ? { method } : {}, parentValues: { method },
    field: { name, label: "Condition", kind: "text", readonly: false },
    value: JSON.stringify([term]), mode: "edit", context: {}, change, report, messages,
  } as unknown as WidgetEnvironment);
  document.body.append(editor.node);
  try {
    await vi.waitFor(() => expect((editor.node as HTMLElement).dataset["state"]).toBe("supported"));
    const choice = editor.node.querySelector<HTMLSelectElement>("select[data-tree-value]");
    expect(choice ? choice.selectedOptions[0]?.textContent : editor.node.textContent).toContain(label);
    expect(change).not.toHaveBeenCalled();
    expect(report).not.toHaveBeenCalled();
  } finally {
    editor.dispose();
    messages.dispose();
    document.body.replaceChildren();
  }
});
