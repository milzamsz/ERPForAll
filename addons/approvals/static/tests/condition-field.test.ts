/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test, vi } from "vitest";
import { MessageServices, type WidgetEnvironment } from "@erpforall/client";
import { conditionField } from "../src/condition-field.js";

test.each([
  ["action_post", "applies_when", ["move_type", "=", "out_refund"], "Document type"],
  ["action_post", "include_when", ["company_amount", ">=", 10000000], "Amount in company currency"],
  ["button_confirm", "include_when", ["company_amount", ">=", 50000000], "Amount in company currency"],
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
    expect(editor.node.textContent).toContain(label);
    expect(change).not.toHaveBeenCalled();
    expect(report).not.toHaveBeenCalled();
  } finally {
    editor.dispose();
    messages.dispose();
    document.body.replaceChildren();
  }
});
