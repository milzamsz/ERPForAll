/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { expect, test } from "vitest";
import { buildTestReceiptDocument, printedAt, receiptContentHash, renderReceiptElement } from "../src/receipt.js";

test("slips print the wall clock of the user, also past midnight", () => {
  expect(printedAt("Asia/Jakarta", new Date("2026-12-26T12:30:05Z"))).toBe("2026-12-26 19:30:05");
  expect(printedAt("Asia/Jakarta", new Date("2026-12-26T17:05:00Z"))).toBe("2026-12-27 00:05:00");
  const doc = buildTestReceiptDocument("Contoh", "01", "Cashier", "Asia/Jakarta");
  const again = renderReceiptElement({ ...doc, duplicate: true, duplicateAt: "2026-12-26 20:05:00" });
  expect(again.querySelector(".pos-receipt-duplicate")?.textContent).toContain("2026-12-26 20:05:00");
});

test("receipt art follows the browser reprint but leaves device payloads unchanged", () => {
  const doc = buildTestReceiptDocument("Contoh", "01", "Cashier", "Asia/Jakarta", (paper, width, data) => {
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
