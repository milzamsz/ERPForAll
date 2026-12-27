/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { describe, expect, test, vi } from "vitest";
import {
  buildReceiptPrintJob,
  BrowserDeviceBridge,
  MockDeviceBridge,
  PrintJobConflictError,
} from "../src/devices.js";
import { buildReceiptDocument, maskMemberCard, renderReceiptElement } from "../src/receipt.js";
import {
  buildBarcodeIndex,
  KeyboardWedgeScanner,
  resolveScannedCode,
  ScanEventDeduplicator,
  verifyGtinCheckDigit,
} from "../src/scanner.js";
import { JAKARTA_CATALOG_FIXTURE, JAKARTA_RECEIPT_FIXTURE } from "./fixtures.js";

describe("Scanner semantics (leading zeros, dedupe, focus isolation, GTIN)", () => {
  const index = buildBarcodeIndex(JAKARTA_CATALOG_FIXTURE.products);

  test("preserves leading zeros, detects ambiguous/unknown/URL/GS1 and validates GTIN", () => {
    const r0 = resolveScannedCode("000123", "item", index);
    expect(r0).toMatchObject({ kind: "product", raw: "000123", product: { product_id: 49 } });

    expect(verifyGtinCheckDigit("8990000000013")).toBe(true);
    expect(verifyGtinCheckDigit("8990000000019")).toBe(false);
    expect(resolveScannedCode("8990000000019", "item", index)).toMatchObject({ kind: "unsupported" });

    expect(resolveScannedCode("https://evil.example/pay", "item", index)).toMatchObject({ kind: "unsupported" });
    expect(resolveScannedCode("0108990000000018\x1d10LOT99", "item", index)).toMatchObject({ kind: "unsupported" });
    expect(resolveScannedCode("999999", "item", index)).toMatchObject({ kind: "not_found", raw: "999999" });

    const dupIndex = buildBarcodeIndex([
      JAKARTA_CATALOG_FIXTURE.products[0]!,
      { ...JAKARTA_CATALOG_FIXTURE.products[1]!, barcode: "8990000000018" },
    ]);
    expect(resolveScannedCode("8990000000018", "item", dupIndex)).toMatchObject({ kind: "ambiguous" });
    expect(resolveScannedCode("V-123", "voucher", index, { offline: true })).toMatchObject({ kind: "unsupported" });
  });

  test("deduplicates retried bridge scan frames while accepting consecutive physical scans", () => {
    const deduper = new ScanEventDeduplicator();
    expect(deduper.admit({ device_id: "hid-1", scan_event_id: "ev-1", value: "000123" })).toBe(true);
    expect(deduper.admit({ device_id: "hid-1", scan_event_id: "ev-1", value: "000123" })).toBe(false);
    expect(deduper.admit({ device_id: "hid-1", scan_event_id: "ev-2", value: "000123" })).toBe(true);
  });

  test("keyboard wedge ignores focused amount inputs and prevents Enter from leaking to Pay button", () => {
    let t = 1000;
    const onScan = vi.fn();
    const scanner = new KeyboardWedgeScanner({ target: document, onScan, now: () => (t += 10) });

    // Focused numeric input must NOT be hijacked
    const amountInput = document.createElement("input");
    document.body.append(amountInput);
    for (const ch of "000123") {
      amountInput.dispatchEvent(new KeyboardEvent("keydown", { key: ch, bubbles: true }));
    }
    amountInput.dispatchEvent(new KeyboardEvent("keydown", { key: "Enter", bubbles: true }));
    expect(onScan).not.toHaveBeenCalled();

    // Non-input target captures scan and cancels Enter so Pay button doesn't fire
    const payClick = vi.fn();
    const payBtn = document.createElement("button");
    payBtn.addEventListener("keydown", payClick);
    document.body.append(payBtn);
    for (const ch of "000123") {
      payBtn.dispatchEvent(new KeyboardEvent("keydown", { key: ch, bubbles: true, cancelable: true }));
    }
    const enter = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
    payBtn.dispatchEvent(enter);
    expect(onScan).toHaveBeenCalledExactlyOnceWith("000123");
    expect(enter.defaultPrevented).toBe(true);

    scanner.dispose();
    amountInput.remove();
    payBtn.remove();
  });
});

describe("Receipt rendering & Device bridge print semantics", () => {
  test("masks member card, renders 58mm & 80mm thermal HTML with DUPLICATE banner, and never opens drawer on reprint", async () => {
    expect(maskMemberCard("SAHABAT-0001")).toBe("********0001");

    const doc = buildReceiptDocument({
      storeName: "Gerai Jakarta",
      registerCode: "JKT-01",
      cashierName: "Rina Wijaya",
      referenceKey: "reg-jkt-6c425ac0",
      receipt: JAKARTA_RECEIPT_FIXTURE,
      paymentMethods: JAKARTA_CATALOG_FIXTURE.payment_methods,
      memberCard: "SAHABAT-0001",
    });

    const el58 = renderReceiptElement(doc, 58);
    expect(el58.getAttribute("data-paper-width")).toBe("58");
    expect(el58.textContent).toContain("Rp90.000");
    expect(el58.textContent).toContain("********0001");
    expect(el58.textContent).not.toContain("SAHABAT-0001");

    const rounded = buildReceiptDocument({
      storeName: "Contoh", registerCode: "JKT", cashierName: "Contoh", referenceKey: "coins",
      receipt: { ...JAKARTA_RECEIPT_FIXTURE, signed_total: "13702.95", rounding: "0.01", cash_rounding: "-2.95", change: "300" },
      paymentMethods: JAKARTA_CATALOG_FIXTURE.payment_methods,
    });
    for (const width of [58, 80] as const) {
      const slip = renderReceiptElement(rounded, width).textContent;
      expect(slip).toContain("-Rp2,95");
      expect(slip).toContain("Rp13.700,00");
      expect(slip).toContain("Rp300,00");
    }

    const dupDoc = { ...doc, duplicate: true, duplicateReason: "Paper jammed" };
    const el80 = renderReceiptElement(dupDoc, 80);
    expect(el80.textContent).toContain("DUPLICATE");
    expect(el80.textContent).toContain("Paper jammed");

    const bridge = new MockDeviceBridge();
    const origJob = buildReceiptPrintJob({
      registerId: 7,
      printerId: "receipt-80",
      documentId: 81,
      receipt: doc,
      widthMm: 80,
      copyStatus: "original",
      attemptKey: "orig",
      openDrawer: true,
    });
    const print = vi.fn().mockImplementationOnce(() => { throw new Error("Dialog unavailable"); });
    const bridgeAndroid = new BrowserDeviceBridge();
    const dialog = vi.spyOn(window, "print").mockImplementation(() => {});
    try {
      expect((await bridgeAndroid.submitPrint(origJob)).status).toBe("handed_off");
      expect(document.querySelector(".pos-print-root")).not.toBeNull();
      // The slip of a second station waits for the open dialog instead of failing.
      const next = bridgeAndroid.submitPrint({ ...origJob, job_id: "other" });
      await new Promise(resolve => setTimeout(resolve, 0));
      expect(dialog).toHaveBeenCalledOnce();
      window.dispatchEvent(new Event("afterprint"));
      expect((await next).status).toBe("handed_off");
      expect(dialog).toHaveBeenCalledTimes(2);
      window.dispatchEvent(new Event("afterprint"));
      expect(document.querySelector(".pos-print-root")).toBeNull();
      expect((await bridgeAndroid.submitPrint(origJob)).status).toBe("handed_off");
      expect(dialog).toHaveBeenCalledTimes(2);
    } finally {
      dialog.mockRestore();
      bridgeAndroid.dispose();
    }
    const browser = new BrowserDeviceBridge(print);
    expect((await browser.submitPrint(origJob)).status).toBe("failed_before_send");
    expect((await browser.submitPrint(origJob)).status).toBe("handed_off");
    expect((await browser.submitPrint(origJob)).status).toBe("handed_off");
    expect(print).toHaveBeenCalledTimes(2);
    browser.dispose();

    const res1 = await bridge.submitPrint(origJob);
    expect(res1.status).toBe("confirmed");
    expect(res1.open_drawer_executed).toBe(true);

    // Retry same job_id + hash returns existing without re-executing
    const res1Retry = await bridge.submitPrint(origJob);
    expect(res1Retry.job_id).toBe(res1.job_id);
    expect(bridge.executedJobs).toHaveLength(1);

    // Same job_id with altered content hash raises conflict
    await expect(bridge.submitPrint({ ...origJob, content_hash: "deadbeef" })).rejects.toThrow(PrintJobConflictError);

    // Reprint never opens cash drawer even if caller passes openDrawer=true
    const dupJob = buildReceiptPrintJob({
      registerId: 7,
      printerId: "receipt-80",
      documentId: 81,
      receipt: dupDoc,
      widthMm: 80,
      copyStatus: "duplicate",
      attemptKey: "dup-1",
      openDrawer: true,
    });
    const resDup = await bridge.submitPrint(dupJob);
    expect(resDup.open_drawer_executed).toBe(false);

    // Paper out and disconnect-after-spool statuses
    bridge.setPrinterStatus("receipt-80", { paperStatus: "out" });
    const outJob = await bridge.submitPrint({ ...dupJob, job_id: "out-1" });
    expect(outJob.status).toBe("failed_before_send");

    bridge.setPrinterStatus("receipt-80", { paperStatus: "ok" });
    bridge.setDisconnectAfterSpool("receipt-80", true);
    const uncJob = await bridge.submitPrint({ ...dupJob, job_id: "unc-1" });
    expect(uncJob.status).toBe("uncertain");
    bridge.dispose();
  });
});
