/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { describe, expect, test } from "vitest";
import { Decimal, ExactRatio, formatMoney, parseUserDecimal } from "../src/decimal.js";
import {
  WireValidationError,
  decodeCatalogResponse,
  decodeQuoteResponse,
  decodeReceiptResponse,
  decodeRegisterEventsResponse,
  decodeRestaurantCheckoutResponse,
  decodeRestaurantQuoteBillsResponse,
  decodeSubmitResponse,
  encodeCartPayload,
  encodeRefundPayload,
  encodeRestaurantItem,
  encodeRestaurantCheckoutOptions,
  encodeRestaurantSplit,
} from "../src/wire.js";
import {
  EVENTS_FEED_FIXTURE,
  JAKARTA_CATALOG_FIXTURE,
  JAKARTA_QUOTE_FIXTURE,
  JAKARTA_RECEIPT_FIXTURE,
  JAKARTA_SUBMIT_FIXTURE,
  RESTAURANT_CHECKOUT_FIXTURE,
  RESTAURANT_QUOTE_BILLS_FIXTURE,
} from "./fixtures.js";

describe("Decimal & money formatting", () => {
  test("exact arithmetic and HalfAwayFromZero / Floor rounding match Rust Increment", () => {
    const cent = Decimal.parse("0.01");
    expect(Decimal.parse("1.505").quantize(cent, "half_away_from_zero").toString()).toBe("1.51");
    expect(Decimal.parse("-1.505").quantize(cent, "half_away_from_zero").toString()).toBe("-1.51");
    expect(Decimal.parse("1.509").quantize(cent, "floor").toString()).toBe("1.5");
    expect(Decimal.parse("100000000000.05").add(Decimal.parse("0.95")).toString()).toBe("100000000001");
    expect(ExactRatio.quotient(Decimal.parse("1.01"), Decimal.TWO).quantize(cent).toString()).toBe("0.51");
  });

  test("id-ID currency formatting and user input parsing", () => {
    expect(formatMoney("90000", { locale: "id-ID", symbol: "Rp", rounding: "1" })).toBe("Rp90.000");
    expect(formatMoney("-10000", { locale: "id-ID", symbol: "Rp", rounding: "1" })).toBe("-Rp10.000");
    expect(parseUserDecimal("Rp 50.000", "id-ID")?.toString()).toBe("50000");
    expect(parseUserDecimal("12.500,50", "id-ID")?.toString()).toBe("12500.5");
    expect(parseUserDecimal("1.5", "id-ID")?.toString()).toBe("1.5");
  });
});

describe("Stage 0 · POS Wire contracts & golden fixtures", () => {
  test("decodes all valid golden fixtures cleanly", () => {
    expect(decodeCatalogResponse(JAKARTA_CATALOG_FIXTURE).catalog_id).toBe(501);
    expect(decodeQuoteResponse(JAKARTA_QUOTE_FIXTURE).total).toBe("90000");
    expect(decodeSubmitResponse(JAKARTA_SUBMIT_FIXTURE).receipt).toBe("POS/10/31/reg-jkt-6c425ac0");
    expect(decodeReceiptResponse(JAKARTA_RECEIPT_FIXTURE).signed_total).toBe("90000");
    expect(decodeRegisterEventsResponse(EVENTS_FEED_FIXTURE).next_cursor).toBe(42);
    expect(decodeRestaurantQuoteBillsResponse(RESTAURANT_QUOTE_BILLS_FIXTURE).bills).toHaveLength(2);
    expect(decodeRestaurantCheckoutResponse(RESTAURANT_CHECKOUT_FIXTURE).order_id).toBe(92);
  });

  test("cash adjustments survive the quote, order, return and restaurant contracts", () => {
    const cash_rule = { method: "HALF-UP", step: "100" };
    const cash_rounding = "-2.95";
    expect(decodeCatalogResponse({ ...JAKARTA_CATALOG_FIXTURE, cash_rule }).cash_rule).toEqual(cash_rule);
    expect(() => decodeCatalogResponse({ ...JAKARTA_CATALOG_FIXTURE, cash_rule: { ...cash_rule, method: "unknown" } })).toThrow(WireValidationError);
    expect(decodeQuoteResponse({ ...JAKARTA_QUOTE_FIXTURE, cash_rule, cash_rounding })).toMatchObject({ cash_rule, cash_rounding });
    expect(decodeSubmitResponse({ ...JAKARTA_SUBMIT_FIXTURE, cash_rounding }).cash_rounding).toBe(cash_rounding);
    expect(decodeReceiptResponse({ ...JAKARTA_RECEIPT_FIXTURE, state: "refund", cash_rounding: "2.95" }).cash_rounding).toBe("2.95");
    const expected = { expected_total: "13702.95", expected_cash_rounding: cash_rounding };
    expect(JSON.parse(encodeRestaurantCheckoutOptions(expected))).toEqual({ ...expected, payments: [] });
    expect(JSON.parse(encodeCartPayload({ ...expected, key: "coin", lines: [{ key: "1", product_id: 47, qty: "1" }], payments: [] }))).toMatchObject(expected);
  });

  test("preserves the selected lot or serial when a draft is sent to the register", () => {
    const cart = { key: "cart-a", lines: [{ key: "k1", product_id: 47, qty: "1", lot_name: "SN-021" }], payments: [] };
    expect(JSON.parse(encodeCartPayload(cart)).lines[0].lot_name).toBe("SN-021");
    expect(() => encodeCartPayload({ ...cart, lines: [{ ...cart.lines[0]!, lot_name: "" }] })).toThrow(WireValidationError);
  });

  test("encodes canonical cart and refund payloads and rejects malformed inputs", () => {
    const encoded = encodeCartPayload({
      key: "reg-jkt-6c425ac0",
      lines: [{ key: "line-1", product_id: 47, qty: "2" }],
      member_id: 12,
      code: "DEMO10",
      payments: [{ method_id: 8, amount: "90000" }],
      expected_total: "90000",
    });
    expect(JSON.parse(encoded)).toEqual({
      key: "reg-jkt-6c425ac0",
      lines: [{ key: "line-1", product_id: 47, qty: "2" }],
      payments: [{ method_id: 8, amount: "90000" }],
      member_id: 12,
      code: "DEMO10",
      expected_total: "90000",
    });

    // Rejects invalid key, duplicate line keys, duplicate voucher, unknown field, non-positive ID
    expect(() => encodeCartPayload({
      key: "bad key!",
      lines: [{ key: "l1", product_id: 1, qty: "1" }],
      payments: [],
    })).toThrow(WireValidationError);

    expect(() => encodeCartPayload({
      key: "k1",
      lines: [
        { key: "dup", product_id: 1, qty: "1" },
        { key: "dup", product_id: 2, qty: "1" },
      ],
      payments: [],
    })).toThrow(WireValidationError);

    expect(() => encodeCartPayload({
      key: "k1",
      lines: [{ key: "l1", product_id: 1, qty: "1" }],
      payments: [
        { method_id: 10, amount: "500", voucher_id: 7, reservation: "r1" },
        { method_id: 10, amount: "500", voucher_id: 7, reservation: "r1" },
      ],
    })).toThrow(WireValidationError);

    expect(() => decodeSubmitResponse({ ...JAKARTA_SUBMIT_FIXTURE, unexpected: true })).toThrow(WireValidationError);
    expect(() => decodeSubmitResponse({ ...JAKARTA_SUBMIT_FIXTURE, order_id: 0 })).toThrow(WireValidationError);
    expect(() => decodeCatalogResponse({ ...JAKARTA_CATALOG_FIXTURE, version: 3 })).toThrow(WireValidationError);
  });

  test("validates refund and restaurant payload encoders", () => {
    const ref = encodeRefundPayload({
      key: "ret-1",
      session_id: 31,
      reason: "Customer changed mind",
      lines: [{ line_id: 11, qty: "1" }],
      payments: [],
      refund_method_id: 8,
    });
    expect(JSON.parse(ref)).toMatchObject({ refund_method_id: 8, reason: "Customer changed mind" });

    expect(() => encodeRefundPayload({
      key: "ret-2",
      session_id: 31,
      reason: "Conflict",
      lines: [{ line_id: 11, qty: "1" }],
      payments: [{ method_id: 8, amount: "50000" }],
      issue_voucher: true,
    })).toThrow(WireValidationError);

    expect(JSON.parse(encodeRestaurantItem({
      product_id: 47,
      station_id: 1,
      course: 2,
      qty: "1.5000",
      note: "Less ice",
    }))).toEqual({ product_id: 47, station_id: 1, course: 2, qty: "1.5", note: "Less ice" });

    expect(JSON.parse(encodeRestaurantSplit({ amounts: ["40000", "60000"] }))).toEqual({
      amounts: ["40000", "60000"],
    });
  });
});
