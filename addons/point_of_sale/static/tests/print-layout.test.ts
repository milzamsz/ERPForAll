/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test } from "vitest";
import { buildTestReceiptDocument, receiptContentHash, renderReceiptElement } from "../src/receipt.js";

test("receipt art follows the browser reprint but leaves device payloads unchanged", () => {
  const doc = buildTestReceiptDocument("Contoh", "01", "Cashier", (paper, width, data) => {
    const footer = document.createElement("footer");
    footer.textContent = data["storeName"] + " · " + width;
    paper.append(footer);
  });
  const copy = { ...doc, duplicate: true };
  const paper = renderReceiptElement(copy, 58);
  expect(paper.querySelector(".pos-receipt-duplicate")).not.toBeNull();
  expect(paper.lastElementChild?.textContent).toBe("Contoh · 58");
  const device = JSON.parse(JSON.stringify(copy));
  expect(receiptContentHash(copy, 58)).toBe(receiptContentHash(device, 58));
  expect(renderReceiptElement(device, 58).textContent).not.toContain("Contoh · 58");
});
