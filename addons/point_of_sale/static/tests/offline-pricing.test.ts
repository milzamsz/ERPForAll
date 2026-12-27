/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { describe, expect, test } from "vitest";
import { Decimal } from "../src/decimal.js";
import { applyCatalogDelta, computeLineTaxes, paymentTotal, quoteOffline } from "../src/offline-pricing.js";
import type { CatalogResponse, CatalogTaxDef } from "../src/wire.js";
import { JAKARTA_CATALOG_FIXTURE } from "./fixtures.js";

describe("Stage 3 · Offline pricing parity with Rust engine", () => {
  test("cash rounding follows the issued catalog without changing tax or mixed payments", () => {
    const product = JAKARTA_CATALOG_FIXTURE.products[1]!;
    const stored = applyCatalogDelta(null, {
      ...JAKARTA_CATALOG_FIXTURE,
      rounding: "0.01",
      cash_rule: { step: "100", method: "HALF-UP" },
      products: [{ ...product, prices: [{ min: "0", unit: "12345" }], taxes: [{ ...product.taxes[0]!, rate: "11" }] }],
    });
    const cart = { key: "coin", lines: [{ key: "1", product_id: 48, qty: "1" }], payments: [{ method_id: 8, amount: "14000" }] };
    const { quote, offlineEligible } = quoteOffline(stored, cart);
    expect(offlineEligible).toBe(true);
    expect(quote).toMatchObject({ total: "13702.95", tax: "1357.95", cash_rounding: "-2.95" });
    const methods = stored.payment_methods;
    expect(paymentTotal(quote, methods, [], 8).toString()).toBe("13700");
    expect(paymentTotal(quote, methods, [], 9).toString()).toBe("13702.95");
    const part = { method_id: 8, amount: "10000" };
    expect(paymentTotal(quote, methods, [part], 9).toString()).toBe("13702.95");
    const mixed = [part, { method_id: 9, amount: "3702.95" }];
    expect(quoteOffline(stored, { ...cart, payments: mixed }).quote.cash_rounding).toBeUndefined();
    expect(paymentTotal(quote, methods, mixed, 8).toString()).toBe("13702.95");
    for (const [method, adjustment] of [["UP", "97.05"], ["DOWN", "-2.95"]] as const) {
      expect(quoteOffline({ ...stored, cash_rule: { method, step: "100" } }, cart).quote.cash_rounding).toBe(adjustment);
    }
    const updated = applyCatalogDelta(stored, {
      ...JAKARTA_CATALOG_FIXTURE, previous_id: stored.catalog_id, catalog_id: 502, rounding: "0.01", products: [],
    });
    expect(quoteOffline(updated, cart).quote.cash_rounding).toBeUndefined();
    expect(quoteOffline(stored, { ...cart, payments: [{ method_id: 8, amount: "13702.95" }] }).offlineEligible).toBe(false);
  });

  test("Jakarta demo: 2 × Kelas Seduh Kopi @ Rp50.000 + DEMO10 -> gross 100.000, disc 10.000, total 90.000", () => {
    const stored = applyCatalogDelta(null, JAKARTA_CATALOG_FIXTURE, 1000);
    const result = quoteOffline(stored, {
      key: "reg-jkt-1",
      lines: [{ key: "line-1", product_id: 47, qty: "2" }],
      code: "DEMO10",
      member_id: 12,
      payments: [{ method_id: 8, amount: "90000" }],
    });
    expect(result.offlineEligible).toBe(true);
    expect(result.blockers).toEqual([]);
    expect(result.quote.total).toBe("90000");
    expect(result.quote.discount).toBe("10000");
    expect(result.quote.tax).toBe("0");
    expect(result.quote.lines[0]?.net).toBe("90000");
    expect(result.quote.promotion.applications).toHaveLength(1);
  });

  test("a quantity with more decimals than its unit keeps is refused before the payment", () => {
    const [first, ...others] = JAKARTA_CATALOG_FIXTURE.products;
    const blockers = (qty: string, digits?: number) => quoteOffline(
      applyCatalogDelta(null, {
        ...JAKARTA_CATALOG_FIXTURE,
        products: [{ ...first!, ...(digits === undefined ? {} : { qty_decimals: digits }) }, ...others],
      }, 1000),
      { key: "weight", lines: [{ key: "l1", product_id: 47, qty }], payments: [] },
    ).blockers;
    expect(blockers("0.255")).toEqual(["Enter the quantity of Kelas Seduh Kopi with at most 2 decimals."]);
    expect(blockers("0.250")).toEqual([]);
    expect(blockers("0.255", 3)).toEqual([]);
    expect(blockers("1.5", 0)).toEqual(["Enter the quantity of Kelas Seduh Kopi with at most 0 decimals."]);
  });

  test("applies quantity price tiers and catalog delta updates atomically", () => {
    const base = applyCatalogDelta(null, JAKARTA_CATALOG_FIXTURE, 1000);
    const tierQuote = quoteOffline(base, {
      key: "tier-1",
      lines: [{ key: "l1", product_id: 48, qty: "3" }], // tier min=3 -> 75000 + 10% excluded tax
      payments: [{ method_id: 8, amount: "247500" }],
    });
    expect(tierQuote.quote.lines[0]?.unit_price).toBe("75000");
    expect(tierQuote.quote.lines[0]?.net).toBe("225000");
    expect(tierQuote.quote.tax).toBe("22500");
    expect(tierQuote.quote.total).toBe("247500");

    // Delta removes product 49 and updates product 47 price
    const delta: CatalogResponse = {
      ...JAKARTA_CATALOG_FIXTURE,
      catalog_id: 502,
      previous_id: 501,
      products: [
        { ...JAKARTA_CATALOG_FIXTURE.products[0]!, prices: [{ min: "0", unit: "55000" }] },
      ],
      removed_product_ids: [49],
    };
    const merged = applyCatalogDelta(base, delta, 2000);
    expect(merged.catalog_id).toBe(502);
    expect(merged.products.map(p => p.product_id)).toEqual([47, 48]);
    expect(merged.products[0]?.prices[0]?.unit).toBe("55000");
    expect(() => applyCatalogDelta(base, { ...delta, previous_id: 999 })).toThrow(/mismatch/);
  });

  test("tax computation matches Rust compute.rs across included, fixed, division, base-affecting & factors", () => {
    const cent = Decimal.parse("0.01");
    const mk = (overrides: Partial<CatalogTaxDef>): CatalogTaxDef => ({
      id: 1,
      seq: 1,
      kind: "percent",
      rate: "10",
      included: false,
      affects: false,
      affected: true,
      factors: ["100"],
      ...overrides,
    });

    // Included fixed 5 + included percent 20 on 105 -> net 83.33, tax 21.67, total 105
    const r1 = computeLineTaxes(
      [
        mk({ id: 1, seq: 1, kind: "fixed", rate: "5", included: true }),
        mk({ id: 2, seq: 2, kind: "percent", rate: "20", included: true }),
      ],
      Decimal.parse("105"),
      Decimal.ONE,
      cent,
    );
    expect([r1.net.toString(), r1.tax.toString(), r1.total.toString()]).toEqual(["83.33", "21.67", "105"]);

    // Adjacent included percents share one divisor: 120 * 10 / 120 = 10 each -> net 100, tax 20
    const r2 = computeLineTaxes(
      [
        mk({ id: 1, seq: 1, rate: "10", included: true }),
        mk({ id: 2, seq: 2, rate: "10", included: true }),
      ],
      Decimal.parse("120"),
      Decimal.ONE,
      cent,
    );
    expect([r2.net.toString(), r2.tax.toString(), r2.total.toString()]).toEqual(["100", "20", "120"]);

    // Base-affecting 10% + 5% on 100 -> 10 + 5.50 = 15.50
    const r3 = computeLineTaxes(
      [
        mk({ id: 1, seq: 1, rate: "10", affects: true }),
        mk({ id: 2, seq: 2, rate: "5", affected: true }),
      ],
      Decimal.parse("100"),
      Decimal.ONE,
      cent,
    );
    expect([r3.net.toString(), r3.tax.toString(), r3.total.toString()]).toEqual(["100", "15.5", "115.5"]);

    // Excluded division 20% on 80 -> 20, total 100
    const r4 = computeLineTaxes([mk({ kind: "division", rate: "20" })], Decimal.parse("80"), Decimal.ONE, cent);
    expect([r4.net.toString(), r4.tax.toString(), r4.total.toString()]).toEqual(["80", "20", "100"]);
  });

  test("awards gift-only product via buy promotion and blocks scarce-quota promo / vouchers / invoices offline", () => {
    const withGiftAndScarce: CatalogResponse = {
      ...JAKARTA_CATALOG_FIXTURE,
      promotion: {
        rules: [
          {
            version: "v-gift",
            uses: 0,
            quantity_used: "0",
            definition: {
              id: 301,
              campaign_id: 80,
              name: "Buy 2 Get Free Mug",
              kind: "buy",
              sequence: 5,
              stack: true,
              products: [47],
              any_product: false,
              min_qty: "2",
              minimum: "0",
              fixed: "0",
              percent: "0",
              max_discount: "0",
              code: "",
              member_only: false,
              methods: [],
              uses_limit: 0,
              quantity_limit: "0",
              gift_id: 99,
              gift_qty: "1",
            },
          },
          {
            version: "v-scarce",
            uses: 1,
            quantity_used: "0",
            definition: {
              id: 302,
              campaign_id: 81,
              name: "Limited Flash Code",
              kind: "percent",
              sequence: 10,
              stack: false,
              products: [],
              any_product: true,
              min_qty: "0",
              minimum: "0",
              fixed: "0",
              percent: "20",
              max_discount: "0",
              code: "FLASH20",
              member_only: false,
              methods: [],
              uses_limit: 50,
              quantity_limit: "0",
              gift_id: null,
              gift_qty: "0",
            },
          },
        ],
      },
    };
    const stored = applyCatalogDelta(null, withGiftAndScarce, 1000);
    const giftRes = quoteOffline(stored, {
      key: "gift-1",
      lines: [{ key: "l1", product_id: 47, qty: "2" }],
      payments: [{ method_id: 8, amount: "100000" }],
    });
    expect(giftRes.offlineEligible).toBe(true);
    expect(giftRes.quote.lines.find(l => l.is_gift)).toMatchObject({
      key: "gift:0",
      product_id: 99,
      name: "Mug Keramik Eksklusif",
      qty: "1",
      total: "0",
    });

    const blocked = quoteOffline(stored, {
      key: "blocked-1",
      lines: [{ key: "l1", product_id: 47, qty: "1" }],
      code: "FLASH20",
      invoice: true,
      payments: [{ method_id: 10, amount: "50000", voucher_id: 4, reservation: "res-1" }],
    });
    expect(blocked.offlineEligible).toBe(false);
    expect(blocked.codeRequiresOnline).toBe(true);
    expect(blocked.blockers.length).toBeGreaterThanOrEqual(3);
  });
});
