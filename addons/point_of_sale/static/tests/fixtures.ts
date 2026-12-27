/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/**
 * Shared golden wire fixtures matching ERPForAll `point_of_sale` (1.1.0), `promotion`,
 * `membership`, and `pos_restaurant` contracts and demo data (`JKT-01`, `BDG-01`).
 */
import type {
  CatalogResponse,
  CatalogProduct,
  QuoteResponse,
  ReceiptResponse,
  RegisterEventsResponse,
  RestaurantCheckoutResponse,
  RestaurantQuoteBillsResponse,
  SubmitResponse,
} from "../src/wire.js";

export const JAKARTA_CATALOG_FIXTURE: CatalogResponse = {
  version: 1,
  catalog_id: 501,
  previous_id: null,
  business_date: "2026-11-29",
  currency_id: 12,
  rounding: "1",
  products: [
    {
      product_id: 47,
      name: "Kelas Seduh Kopi",
      uom_id: 1,
      storable: false,
      tax_ids: [],
      taxes: [],
      barcode: "8990000000018",
      prices: [{ min: "0", unit: "50000" }],
    },
    {
      product_id: 48,
      name: "Kopi Sangrai Nusantara 200 g",
      uom_id: 1,
      storable: true,
      tax_ids: [15],
      taxes: [
        {
          id: 15,
          seq: 10,
          kind: "percent",
          rate: "10",
          included: false,
          affects: false,
          affected: true,
          factors: ["100"],
        },
      ],
      barcode: "8990000000025",
      prices: [
        { min: "0", unit: "80000" },
        { min: "3", unit: "75000" },
      ],
    },
    {
      product_id: 49,
      name: "Filter Kertas V60",
      uom_id: 1,
      storable: true,
      tax_ids: [16],
      taxes: [
        {
          id: 16,
          seq: 10,
          kind: "percent",
          rate: "10",
          included: true,
          affects: false,
          affected: true,
          factors: ["50", "50"],
        },
      ],
      barcode: "000123",
      prices: [{ min: "0", unit: "11000" }],
    },
  ],
  gift_products: [
    {
      product_id: 99,
      name: "Mug Keramik Eksklusif",
      uom_id: 1,
      storable: true,
      tax_ids: [],
      taxes: [],
      barcode: null,
      prices: [],
    },
  ],
  removed_product_ids: [],
  payment_methods: [
    { id: 8, code: "CASH", name: "Tunai", kind: "cash" },
    { id: 9, code: "QRIS", name: "QRIS", kind: "bank" },
    { id: 10, code: "VOUCHER", name: "Voucher Sahabat", kind: "voucher" },
  ],
  promotion: {
    version: 1,
    store_code: "JKT-01",
    date: "2026-11-29",
    rules: [
      {
        version: "a1b2c3d4",
        uses: 0,
        quantity_used: "0",
        definition: {
          id: 201,
          campaign_id: 71,
          name: "Diskon Sambutan 10%",
          kind: "percent",
          sequence: 10,
          stack: false,
          products: [],
          any_product: true,
          min_qty: "0",
          minimum: "0",
          fixed: "0",
          percent: "10",
          max_discount: "0",
          code: "DEMO10",
          member_only: false,
          methods: [],
          uses_limit: 0,
          quantity_limit: "0",
          gift_id: null,
          gift_qty: "0",
        },
      },
    ],
  },
};

export const JAKARTA_QUOTE_FIXTURE: QuoteResponse = {
  version: 1,
  business_date: "2026-11-29",
  rounding: "1",
  partner_id: 101,
  lines: [
    {
      key: "line-1",
      product_id: 47,
      name: "Kelas Seduh Kopi",
      uom_id: 1,
      qty: "2",
      unit_price: "50000",
      discount: "10000",
      net: "90000",
      tax: "0",
      total: "90000",
      is_gift: false,
      barcode: "8990000000018",
      storable: false,
    },
  ],
  total: "90000",
  tax: "0",
  discount: "10000",
  promotion: {
    applications: [
      {
        rule_id: 201,
        campaign_id: 71,
        name: "Diskon Sambutan 10%",
        version: "a1b2c3d4",
        qty: "2",
        discount: "10000",
        uses_remaining: null,
        qty_remaining: null,
      },
    ],
    rejected: [],
    total: "90000",
    discount: "10000",
  },
};

export const JAKARTA_SUBMIT_FIXTURE: SubmitResponse = {
  order_id: 81,
  receipt: "POS/10/31/reg-jkt-6c425ac0",
  state: "paid",
  total: "90000",
  change: "0",
};

export const JAKARTA_RECEIPT_FIXTURE: ReceiptResponse = {
  order_id: 81,
  receipt: "POS/10/31/reg-jkt-6c425ac0",
  state: "paid",
  currency_id: 12,
  business_date: "2026-11-29",
  rounding: "1",
  partner_id: 101,
  lines: JAKARTA_QUOTE_FIXTURE.lines,
  total: "90000",
  signed_total: "90000",
  tax: "0",
  discount: "10000",
  change: "0",
  payments: [{ method_id: 8, amount: "90000" }],
  promotion: JAKARTA_QUOTE_FIXTURE.promotion,
};

export const EVENTS_FEED_FIXTURE: RegisterEventsResponse = {
  version: 1,
  events: [
    {
      event_id: "pos/7/41",
      sequence: 41,
      type: "shift.opened",
      company_id: 10,
      config_id: 7,
      session_id: 31,
      occurred_at_ms: 1795910000000,
      resource: { model: "pos.session", id: 31 },
    },
    {
      event_id: "pos/7/42",
      sequence: 42,
      type: "receipt.paid",
      company_id: 10,
      config_id: 7,
      session_id: 31,
      occurred_at_ms: 1795910400000,
      resource: { model: "pos.order", id: 81 },
    },
  ],
  next_cursor: 42,
  has_more: false,
};

export const RESTAURANT_QUOTE_BILLS_FIXTURE: RestaurantQuoteBillsResponse = {
  revision: 3,
  quote: {
    version: 1,
    business_date: "2026-11-29",
    rounding: "1",
    partner_id: null,
    lines: [
      {
        key: "item-41",
        product_id: 47,
        name: "Kelas Seduh Kopi",
        uom_id: 1,
        qty: "2",
        unit_price: "50000",
        discount: "0",
        net: "100000",
        tax: "0",
        total: "100000",
        is_gift: false,
      },
    ],
    total: "100000",
    tax: "0",
    discount: "0",
    promotion: { applications: [], rejected: [], total: "100000", discount: "0" },
  },
  bills: [
    { items: { "item-41": "1" }, lines: { "item-41": { qty: "1", total: "50000", tax: "0", discount: "0" } }, total: "50000", tax: "0", net: "50000", discount: "0" },
    { items: { "item-41": "1" }, lines: { "item-41": { qty: "1", total: "50000", tax: "0", discount: "0" } }, total: "50000", tax: "0", net: "50000", discount: "0" },
  ],
};

export const RESTAURANT_CHECKOUT_FIXTURE: RestaurantCheckoutResponse = {
  order_id: 92,
  bill_ids: [301, 302],
};

const ordinary = JAKARTA_CATALOG_FIXTURE.products[0]!;
const component: CatalogProduct = {
  ...ordinary,
  product_id: 50,
  name: "Mouse",
  prices: [{ min: "0", unit: "100" }],
};
const keyboard: CatalogProduct = {
  ...ordinary,
  product_id: 51,
  name: "Keyboard",
  prices: [{ min: "0", unit: "200" }],
  tax_ids: [2],
  taxes: [
    {
      id: 2,
      seq: 1,
      kind: "percent",
      rate: "10",
      included: false,
      affects: false,
      affected: true,
      factors: ["100"],
    },
  ],
};
export const OFFICE_BUNDLE_FIXTURE: CatalogProduct = {
  ...ordinary,
  product_id: 60,
  barcode: "8990000000148",
  name: "Paket Kantor",
  prices: [{ min: "0", unit: "300" }],
  bundle: {
    version: 1,
    mode: "pick",
    pricing: "parent",
    returns: "component",
    slots: [
      {
        id: 11,
        name: "Keyboards",
        qty: "1",
        default_product_id: 51,
        options: [{ product_id: 51, extra: "0", weight: "0", item: keyboard }],
      },
      {
        id: 12,
        name: "Mouse",
        qty: "2",
        default_product_id: 50,
        options: [
          { product_id: 50, extra: "0", weight: "0", item: component },
          {
            product_id: 52,
            extra: "5",
            weight: "0",
            item: { ...component, product_id: 52, name: "Premium mouse" },
          },
        ],
      },
    ],
  },
};
