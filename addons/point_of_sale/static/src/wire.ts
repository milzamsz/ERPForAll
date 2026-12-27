/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/**
 * Versioned wire schemas, strict decoders, and canonical payload encoders for
 * ERPForAll `point_of_sale`, `membership`, `promotion`, and `pos_restaurant` JSON-2 contracts.
 */
import { Decimal } from "./decimal.js";

export const MAX_PAYLOAD_BYTES = 256 * 1024;
export const MAX_CART_LINES = 256;
export const MAX_TENDERS = 16;
export const MAX_KEY_LENGTH = 96;
export const KEY_PATTERN = /^[A-Za-z0-9._-]{1,96}$/;
export const ISO_DATE_PATTERN = /^\d{4}-\d{2}-\d{2}$/;

const MAX_DECIMAL_VALUE = Decimal.fromInt(1_000_000_000_000);
const UTF8 = new TextEncoder();

export class WireValidationError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "WireValidationError";
  }
}

function fail(message: string): never {
  throw new WireValidationError(message);
}

export function asObject(raw: unknown, label: string, allowed?: readonly string[]): Record<string, unknown> {
  if (raw === null || typeof raw !== "object" || Array.isArray(raw)) {
    fail(`Expected an object for ${label}.`);
  }
  const obj = raw as Record<string, unknown>;
  if (allowed) {
    for (const key of Object.keys(obj)) {
      if (!allowed.includes(key)) {
        fail(`Unknown field "${key}" in ${label}.`);
      }
    }
  }
  return obj;
}

export function asPositiveId(raw: unknown, label: string): number {
  if (typeof raw !== "number" || !Number.isSafeInteger(raw) || raw <= 0) {
    fail(`Expected a positive safe integer ID for ${label}.`);
  }
  return raw;
}

export function asOptionalId(raw: unknown, label: string): number | null {
  if (raw === undefined || raw === null || raw === false) return null;
  return asPositiveId(raw, label);
}

export function asNonNegativeInt(raw: unknown, label: string): number {
  if (typeof raw !== "number" || !Number.isSafeInteger(raw) || raw < 0) {
    fail(`Expected a nonnegative integer for ${label}.`);
  }
  return raw;
}

export function asInt(raw: unknown, label: string): number {
  if (typeof raw !== "number" || !Number.isSafeInteger(raw)) {
    fail(`Expected an integer for ${label}.`);
  }
  return raw;
}

export function asString(raw: unknown, label: string, maxLen = 4096): string {
  if (typeof raw !== "string" || raw.length > maxLen) {
    fail(`Expected a string (<= ${maxLen} chars) for ${label}.`);
  }
  return raw;
}

export function asNonEmptyString(raw: unknown, label: string, maxLen = 4096): string {
  const value = asString(raw, label, maxLen);
  if (!value.trim()) fail(`Expected a non-empty string for ${label}.`);
  return value;
}

export function asOptionalString(raw: unknown, label: string, maxLen = 4096): string | null {
  if (raw === undefined || raw === null || raw === false) return null;
  return asString(raw, label, maxLen);
}

export function asBoolean(raw: unknown, label: string): boolean {
  if (typeof raw !== "boolean") fail(`Expected a boolean for ${label}.`);
  return raw;
}

export function asDecimalString(raw: unknown, label: string): string {
  if (typeof raw !== "string") fail(`Expected a decimal string for ${label}.`);
  const parsed = Decimal.tryParse(raw);
  if (!parsed) fail(`Invalid decimal string for ${label}: "${raw.slice(0, 32)}".`);
  return raw;
}

export function asPositiveDecimalString(raw: unknown, label: string): string {
  const text = asDecimalString(raw, label);
  const parsed = Decimal.parse(text);
  if (!parsed.isPositive() || parsed.gt(MAX_DECIMAL_VALUE) || parsed.scale > 12) {
    fail(`${label} must be positive, <= 1,000,000,000,000 and scale <= 12.`);
  }
  return text;
}

export function asIsoDate(raw: unknown, label: string): string {
  const s = asString(raw, label, 32);
  if (!ISO_DATE_PATTERN.test(s)) fail(`Expected ISO date YYYY-MM-DD for ${label}.`);
  return s;
}

export function asKey(raw: unknown, label: string): string {
  if (typeof raw !== "string" || !KEY_PATTERN.test(raw)) {
    fail(`${label} must be 1–96 ASCII letters, digits, dots, underscores or hyphens.`);
  }
  return raw;
}

export function asArray(raw: unknown, label: string, maxLen: number): readonly unknown[] {
  if (!Array.isArray(raw) || raw.length > maxLen) {
    fail(`Expected an array of at most ${maxLen} items for ${label}.`);
  }
  return raw;
}

// ---------------------------------------------------------------------------
// Catalog types & decoder (pos.session.catalog_v1 / catalog_changes_v1)
// ---------------------------------------------------------------------------

export interface CatalogPriceTier {
  readonly min: string;
  readonly unit: string;
}

export type TaxKind = "percent" | "fixed" | "division";

export interface CatalogTaxDef {
  readonly id: number;
  readonly seq: number;
  readonly kind: TaxKind;
  readonly rate: string;
  readonly included: boolean;
  readonly affects: boolean;
  readonly affected: boolean;
  readonly factors: readonly string[];
}

export interface BundleSelection {
  readonly version: 1;
  readonly slots: readonly { readonly slot_id: number; readonly product_id: number }[];
}
export interface CatalogBundle {
  readonly version: 1;
  readonly tracking_required?: boolean;
  readonly bundle_free_qty?: string;
  readonly mode: "pick" | "stock";
  readonly pricing: "parent" | "components";
  readonly returns: "whole" | "component";
  readonly slots: readonly {
    readonly id: number;
    readonly name: string;
    readonly qty: string;
    readonly default_product_id: number;
    readonly options: readonly { product_id: number; extra: string; weight: string; item: CatalogProduct }[];
  }[];
}
export interface ReceiptBundle {
  returns: "whole" | "component";
  key: string;
  name: string;
  qty: string;
  unit_price: string;
  contents: readonly { name: string; qty: string }[];
}

function decodeSelection(raw: unknown): BundleSelection {
  const obj = asObject(raw, "bundle", ["version", "slots"]);
  if (obj["version"] !== 1) fail("Unsupported bundle selection version.");
  const seen = new Set<number>();
  const slots = asArray(obj["slots"], "slots", 64).map(v => {
    const slot = asObject(v, "slot", ["slot_id", "product_id"]);
    const id = asPositiveId(slot["slot_id"], "slot_id");
    if (seen.has(id)) fail("Duplicate bundle slot.");
    seen.add(id);
    return { slot_id: id, product_id: asPositiveId(slot["product_id"], "product_id") };
  });
  if (!slots.length) fail("Choose the bundle contents.");
  return { version: 1, slots };
}

function decodeBundle(raw: unknown): CatalogBundle {
  const b = asObject(raw, "bundle");
  const mode = b["mode"],
    pricing = b["pricing"],
    returns = b["returns"];
  if (
    b["version"] !== 1 ||
    (mode !== "pick" && mode !== "stock") ||
    (pricing !== "parent" && pricing !== "components") ||
    (returns !== "whole" && returns !== "component")
  )
    fail("Unknown bundle catalog format.");
  const slots = asArray(b["slots"], "bundle slots", 64).map(value => {
    const s = asObject(value, "bundle slot");
    const options = asArray(s["options"], "bundle options", 256).map(rawOpt => {
      const opt = asObject(rawOpt, "bundle option"),
        item = asObject(opt["item"], "component");
      if (item["bundle"] !== undefined) fail("Nested bundles cannot be sold.");
      return {
        product_id: asPositiveId(opt["product_id"], "component id"),
        extra: asDecimalString(opt["extra"], "surcharge"),
        weight: asDecimalString(opt["weight"], "allocation weight"),
        item: decodeCatalogProduct(item, "component", true),
      };
    });
    const defaultProduct = asPositiveId(s["default_product_id"], "default product");
    const optionIds = new Set(options.map(option => option.product_id));
    if (optionIds.size !== options.length || !optionIds.has(defaultProduct)) fail("Invalid default or duplicate bundle option.");
    if (options.some(option => option.item.product_id !== option.product_id)) fail("Mismatched component in bundle catalog.");
    if (mode === "stock" && (options.length !== 1 || returns !== "whole")) fail("A packed SKU requires one fixed configuration and whole-package returns.");
    return {
      id: asPositiveId(s["id"], "slot id"),
      name: asNonEmptyString(s["name"], "slot name"),
      qty: asPositiveDecimalString(s["qty"], "component quantity"),
      default_product_id: defaultProduct,
      options,
    };
  });
  if (slots.length === 0 || new Set(slots.map(slot => slot.id)).size !== slots.length) fail("Bundle slots must be present and unique.");
  return {
    version: 1,
    mode,
    pricing,
    returns,
    slots,
    ...(b["tracking_required"] === undefined
      ? {}
      : { tracking_required: asBoolean(b["tracking_required"], "tracking") }),
    ...(b["bundle_free_qty"] === undefined
      ? {}
      : { bundle_free_qty: asDecimalString(b["bundle_free_qty"], "available quantity") }),
  };
}

function decodeReceiptBundle(raw: unknown): ReceiptBundle {
  const b = asObject(raw, "receipt bundle");
  const policy = b["returns"];
  if (policy !== "whole" && policy !== "component") fail("Unknown bundle return policy.");
  return {
    returns: policy,
    key: asKey(b["key"], "bundle key"),
    name: asNonEmptyString(b["name"], "bundle name"),
    qty: asPositiveDecimalString(b["qty"], "bundle quantity"),
    unit_price: asDecimalString(b["unit_price"], "bundle price"),
    contents: asArray(b["contents"], "components", 64).map(v => {
      const c = asObject(v, "component");
      return {
        name: asNonEmptyString(c["name"], "component name"),
        qty: asPositiveDecimalString(c["qty"], "component quantity"),
      };
    }),
  };
}

export interface CatalogProduct {
  readonly tracking?: "none" | "lot" | "serial";
  readonly bundle_unavailable?: string;
  readonly bundle_free_qty?: string;
  readonly bundle?: CatalogBundle;
  readonly tracking_required?: boolean;
  /** Decimals that a quantity of this product may have. */
  readonly qty_decimals?: number;
  readonly product_id: number;
  readonly name: string;
  readonly uom_id: number;
  readonly storable: boolean;
  readonly tax_ids: readonly number[];
  readonly taxes: readonly CatalogTaxDef[];
  readonly barcode: string | null;
  readonly prices: readonly CatalogPriceTier[];
}

export type PaymentMethodKind = "cash" | "bank" | "voucher";

export interface CatalogPaymentMethod {
  readonly id: number;
  readonly code: string;
  readonly name: string;
  readonly kind: PaymentMethodKind;
}

export type PromotionKind = "percent" | "fixed" | "buy" | "spend" | "member" | "payment";

export interface PromotionRuleDefinition {
  readonly id: number;
  readonly campaign_id: number;
  readonly name: string;
  readonly kind: PromotionKind;
  readonly sequence: number;
  readonly stack: boolean;
  readonly products: readonly number[];
  readonly any_product: boolean;
  readonly min_qty: string;
  readonly minimum: string;
  readonly fixed: string;
  readonly percent: string;
  readonly max_discount: string;
  readonly code: string;
  readonly member_only: boolean;
  readonly methods: readonly string[];
  readonly uses_limit: number;
  readonly quantity_limit: string;
  readonly gift_id: number | null;
  readonly gift_qty: string;
}

export interface PromotionSnapshotRule {
  readonly version: string;
  readonly uses: number;
  readonly quantity_used: string;
  readonly definition: PromotionRuleDefinition;
}

export interface PromotionCatalogSnapshot {
  readonly version?: number;
  readonly store_code?: string;
  readonly date?: string;
  readonly rules: readonly PromotionSnapshotRule[];
}

export interface CashRule {
  readonly step: string;
  readonly method: "HALF-UP" | "UP" | "DOWN";
}

function decodeCashRule(raw: unknown): CashRule {
  const rule = asObject(raw, "cash_rule", ["step", "method"]);
  const method = rule["method"];
  if (method !== "HALF-UP" && method !== "UP" && method !== "DOWN") fail("Invalid cash rounding method.");
  return { step: asPositiveDecimalString(rule["step"], "cash_rule.step"), method };
}

export interface CatalogResponse {
  readonly cash_rule?: CashRule;
  readonly version: 1 | 2;
  readonly catalog_id: number;
  readonly previous_id: number | null;
  readonly business_date: string;
  readonly currency_id: number;
  readonly rounding: string;
  readonly products: readonly CatalogProduct[];
  readonly gift_products: readonly CatalogProduct[];
  readonly removed_product_ids: readonly number[];
  readonly payment_methods: readonly CatalogPaymentMethod[];
  readonly promotion: PromotionCatalogSnapshot;
}

function decodeTaxDef(raw: unknown, label: string): CatalogTaxDef {
  const o = asObject(raw, label, ["id", "seq", "kind", "rate", "included", "affects", "affected", "factors"]);
  const kind = asString(o["kind"], `${label}.kind`, 32);
  if (kind !== "percent" && kind !== "fixed" && kind !== "division") {
    fail(`Unsupported tax kind "${kind}" in ${label}.`);
  }
  const factors = asArray(o["factors"], `${label}.factors`, 128).map((f, i) => asDecimalString(f, `${label}.factors[${i}]`));
  if (factors.length === 0) fail(`${label}.factors must not be empty.`);
  return {
    id: asPositiveId(o["id"], `${label}.id`),
    seq: asInt(o["seq"], `${label}.seq`),
    kind,
    rate: asDecimalString(o["rate"], `${label}.rate`),
    included: asBoolean(o["included"], `${label}.included`),
    affects: asBoolean(o["affects"], `${label}.affects`),
    affected: asBoolean(o["affected"], `${label}.affected`),
    factors,
  };
}

function decodeCatalogProduct(raw: unknown, label: string, requirePrices: boolean): CatalogProduct {
  const o = asObject(raw, label);
  const taxIds = asArray(o["tax_ids"], `${label}.tax_ids`, 128).map((t, i) => asPositiveId(t, `${label}.tax_ids[${i}]`));
  const taxes = asArray(o["taxes"], `${label}.taxes`, 128).map((t, i) => decodeTaxDef(t, `${label}.taxes[${i}]`));
  const tracking = o["tracking"];
  if (tracking !== undefined && tracking !== "none" && tracking !== "lot" && tracking !== "serial")
    fail(`Unsupported tracking mode in ${label}.`);
  const rawPrices = o["prices"];
  let prices: CatalogPriceTier[] = [];
  if (rawPrices !== undefined && rawPrices !== null) {
    prices = asArray(rawPrices, `${label}.prices`, 128).map((tier, i) => {
      const t = asObject(tier, `${label}.prices[${i}]`, ["min", "unit"]);
      return {
        min: asDecimalString(t["min"], `${label}.prices[${i}].min`),
        unit: asDecimalString(t["unit"], `${label}.prices[${i}].unit`),
      };
    });
  } else if (requirePrices) {
    fail(`Missing prices in ${label}.`);
  }
  return {
    product_id: asPositiveId(o["product_id"], `${label}.product_id`),
    name: asNonEmptyString(o["name"], `${label}.name`, 512),
    uom_id: asPositiveId(o["uom_id"], `${label}.uom_id`),
    storable: asBoolean(o["storable"], `${label}.storable`),
    ...(tracking === undefined ? {} : { tracking }),
    ...(o["qty_decimals"] === undefined
      ? {}
      : { qty_decimals: asNonNegativeInt(o["qty_decimals"], `${label}.qty_decimals`) }),
    tax_ids: taxIds,
    taxes,
    barcode: asOptionalString(o["barcode"], `${label}.barcode`, 128),
    prices,
    ...(o["bundle_unavailable"] === undefined
      ? {}
      : { bundle_unavailable: asNonEmptyString(o["bundle_unavailable"], "unavailable bundle reason") }),
    ...(o["bundle_free_qty"] === undefined
      ? {}
      : { bundle_free_qty: asDecimalString(o["bundle_free_qty"], "available quantity") }),
    ...(o["bundle"] === undefined ? {} : { bundle: decodeBundle(o["bundle"]) }),
    ...(o["tracking_required"] === undefined
      ? {}
      : { tracking_required: asBoolean(o["tracking_required"], "tracking_required") }),
  };
}

function decodePaymentMethod(raw: unknown, label: string): CatalogPaymentMethod {
  const o = asObject(raw, label, ["id", "code", "name", "kind"]);
  const kind = asString(o["kind"], `${label}.kind`, 32);
  if (kind !== "cash" && kind !== "bank" && kind !== "voucher") {
    fail(`Unsupported payment method kind "${kind}" in ${label}.`);
  }
  return {
    id: asPositiveId(o["id"], `${label}.id`),
    code: asNonEmptyString(o["code"], `${label}.code`, 96),
    name: asNonEmptyString(o["name"], `${label}.name`, 256),
    kind,
  };
}

function decodePromotionRule(raw: unknown, label: string): PromotionSnapshotRule {
  const o = asObject(raw, label);
  const def = asObject(o["definition"], `${label}.definition`);
  const kind = asString(def["kind"], `${label}.definition.kind`, 32);
  if (!["percent", "fixed", "buy", "spend", "member", "payment"].includes(kind)) {
    fail(`Unsupported promotion kind "${kind}" in ${label}.`);
  }
  return {
    version: asNonEmptyString(o["version"], `${label}.version`, 128),
    uses: asNonNegativeInt(o["uses"], `${label}.uses`),
    quantity_used: asDecimalString(o["quantity_used"], `${label}.quantity_used`),
    definition: {
      id: asPositiveId(def["id"], `${label}.definition.id`),
      campaign_id: asPositiveId(def["campaign_id"], `${label}.definition.campaign_id`),
      name: asNonEmptyString(def["name"], `${label}.definition.name`, 256),
      kind: kind as PromotionKind,
      sequence: asInt(def["sequence"], `${label}.definition.sequence`),
      stack: asBoolean(def["stack"], `${label}.definition.stack`),
      products: asArray(def["products"], `${label}.definition.products`, 100_000).map((p, i) =>
        asPositiveId(p, `${label}.definition.products[${i}]`),
      ),
      any_product: asBoolean(def["any_product"], `${label}.definition.any_product`),
      min_qty: asDecimalString(def["min_qty"], `${label}.definition.min_qty`),
      minimum: asDecimalString(def["minimum"], `${label}.definition.minimum`),
      fixed: asDecimalString(def["fixed"], `${label}.definition.fixed`),
      percent: asDecimalString(def["percent"], `${label}.definition.percent`),
      max_discount: asDecimalString(def["max_discount"], `${label}.definition.max_discount`),
      code: asString(def["code"], `${label}.definition.code`, 128),
      member_only: asBoolean(def["member_only"], `${label}.definition.member_only`),
      methods: asArray(def["methods"], `${label}.definition.methods`, 128).map((m, i) =>
        asString(m, `${label}.definition.methods[${i}]`, 96),
      ),
      uses_limit: asNonNegativeInt(def["uses_limit"], `${label}.definition.uses_limit`),
      quantity_limit: asDecimalString(def["quantity_limit"], `${label}.definition.quantity_limit`),
      gift_id: asOptionalId(def["gift_id"], `${label}.definition.gift_id`),
      gift_qty: asDecimalString(def["gift_qty"], `${label}.definition.gift_qty`),
    },
  };
}

export function decodeCatalogResponse(raw: unknown): CatalogResponse {
  const o = asObject(raw, "catalog_v1", [
    "version",
    "catalog_id",
    "previous_id",
    "business_date",
    "currency_id",
    "rounding",
    "cash_rule",
    "products",
    "gift_products",
    "removed_product_ids",
    "payment_methods",
    "promotion",
  ]);
  if (o["version"] !== 1 && o["version"] !== 2) fail(`Unsupported catalog version: ${String(o["version"])}.`);
  const rounding = asPositiveDecimalString(o["rounding"], "catalog_v1.rounding");
  const promoObj = asObject(o["promotion"], "catalog_v1.promotion");
  const rules = asArray(promoObj["rules"], "catalog_v1.promotion.rules", 10_000).map((r, i) =>
    decodePromotionRule(r, `catalog_v1.promotion.rules[${i}]`),
  );
  return {
    version: o["version"],
    catalog_id: asPositiveId(o["catalog_id"], "catalog_v1.catalog_id"),
    previous_id: asOptionalId(o["previous_id"], "catalog_v1.previous_id"),
    business_date: asIsoDate(o["business_date"], "catalog_v1.business_date"),
    currency_id: asPositiveId(o["currency_id"], "catalog_v1.currency_id"),
    rounding,
    ...(o["cash_rule"] !== undefined ? { cash_rule: decodeCashRule(o["cash_rule"]) } : {}),
    products: asArray(o["products"], "catalog_v1.products", 20_000).map((p, i) =>
      decodeCatalogProduct(p, `catalog_v1.products[${i}]`, true),
    ),
    gift_products: asArray(o["gift_products"], "catalog_v1.gift_products", 20_000).map((p, i) =>
      decodeCatalogProduct(p, `catalog_v1.gift_products[${i}]`, false),
    ),
    removed_product_ids: asArray(o["removed_product_ids"], "catalog_v1.removed_product_ids", 20_000).map((id, i) =>
      asPositiveId(id, `catalog_v1.removed_product_ids[${i}]`),
    ),
    payment_methods: asArray(o["payment_methods"], "catalog_v1.payment_methods", 128).map((m, i) =>
      decodePaymentMethod(m, `catalog_v1.payment_methods[${i}]`),
    ),
    promotion: {
      ...(typeof promoObj["version"] === "number" ? { version: promoObj["version"] } : {}),
      ...(typeof promoObj["store_code"] === "string" ? { store_code: promoObj["store_code"] } : {}),
      ...(typeof promoObj["date"] === "string" ? { date: promoObj["date"] } : {}),
      rules,
    },
  };
}

// ---------------------------------------------------------------------------
// Cart payload builder & validator (quote_v1 / submit_v1)
// ---------------------------------------------------------------------------

export interface CartLineInput {
  readonly lot_name?: string;
  readonly bundle?: BundleSelection;
  readonly key: string;
  readonly product_id: number;
  readonly qty: string;
}

export interface TenderInput {
  readonly method_id: number;
  readonly amount: string;
  readonly voucher_id?: number;
  readonly reservation?: string;
}

export interface CartPayloadInput {
  readonly key: string;
  readonly lines: readonly CartLineInput[];
  readonly payments: readonly TenderInput[];
  readonly member_id?: number | null;
  readonly partner_id?: number | null;
  readonly code?: string | null;
  readonly invoice?: boolean;
  readonly catalog_id?: number | null;
  readonly expected_total?: string | null;
  readonly expected_cash_rounding?: string;
}

export function validateTenders(payments: readonly TenderInput[], label = "payments"): readonly TenderInput[] {
  if (!Array.isArray(payments) || payments.length > MAX_TENDERS) {
    fail(`${label} supports at most ${MAX_TENDERS} tenders.`);
  }
  const seenVouchers = new Set<number>();
  const normalized: TenderInput[] = [];
  for (let i = 0; i < payments.length; i++) {
    const p = asObject(payments[i], `${label}[${i}]`, ["method_id", "amount", "voucher_id", "reservation"]);
    const method_id = asPositiveId(p["method_id"], `${label}[${i}].method_id`);
    const amount = asPositiveDecimalString(p["amount"], `${label}[${i}].amount`);
    const voucher_id = asOptionalId(p["voucher_id"], `${label}[${i}].voucher_id`);
    const reservation = p["reservation"] === undefined ? undefined : asNonEmptyString(p["reservation"], `${label}[${i}].reservation`, 96);
    if (voucher_id !== null) {
      if (seenVouchers.has(voucher_id)) {
        fail("Consolidate each voucher into one tender per receipt.");
      }
      seenVouchers.add(voucher_id);
      if (!reservation) fail("Provide the reservation reference for voucher tender.");
    }
    normalized.push({
      method_id,
      amount,
      ...(voucher_id !== null ? { voucher_id } : {}),
      ...(reservation !== undefined ? { reservation } : {}),
    });
  }
  return normalized;
}

/**
 * Validate and canonically serialize a POS cart payload JSON string (deterministic field order).
 */
export function encodeCartPayload(input: CartPayloadInput): string {
  const key = asKey(input.key, "cart.key");
  if (!Array.isArray(input.lines) || input.lines.length === 0 || input.lines.length > MAX_CART_LINES) {
    fail(`Cart must contain 1–${MAX_CART_LINES} lines.`);
  }
  const seenKeys = new Set<string>();
  const lines = input.lines.map((line, i) => {
    const o = asObject(line, `cart.lines[${i}]`, ["key", "product_id", "qty", "bundle", "lot_name"]);
    const lineKey = asKey(o["key"], `cart.lines[${i}].key`);
    if (seenKeys.has(lineKey)) fail(`Duplicate line key "${lineKey}".`);
    seenKeys.add(lineKey);
    return {
      key: lineKey,
      ...(o["lot_name"] === undefined ? {} : { lot_name: asNonEmptyString(o["lot_name"], "lot or serial number", 256) }),
      ...(o["bundle"] === undefined ? {} : { bundle: decodeSelection(o["bundle"]) }),
      product_id: asPositiveId(o["product_id"], `cart.lines[${i}].product_id`),
      qty: asPositiveDecimalString(o["qty"], `cart.lines[${i}].qty`),
    };
  });
  const payments = validateTenders(input.payments, "cart.payments");

  const payload: Record<string, unknown> = { key, lines, payments };
  const memberId = asOptionalId(input.member_id, "cart.member_id");
  if (memberId !== null) payload["member_id"] = memberId;
  const partnerId = asOptionalId(input.partner_id, "cart.partner_id");
  if (partnerId !== null) payload["partner_id"] = partnerId;
  if (input.code !== undefined && input.code !== null && input.code !== "") {
    payload["code"] = asString(input.code, "cart.code", 96);
  }
  if (input.invoice !== undefined) {
    payload["invoice"] = asBoolean(input.invoice, "cart.invoice");
  }
  const catalogId = asOptionalId(input.catalog_id, "cart.catalog_id");
  if (catalogId !== null) payload["catalog_id"] = catalogId;
  if (input.expected_total !== undefined && input.expected_total !== null) {
    const expected = asDecimalString(input.expected_total, "cart.expected_total");
    if (Decimal.parse(expected).isNegative()) fail("cart.expected_total must be nonnegative.");
    payload["expected_total"] = expected;
  }
  if (input.expected_cash_rounding !== undefined) {
    payload["expected_cash_rounding"] = asDecimalString(input.expected_cash_rounding, "cart.expected_cash_rounding");
  }

  const encoded = JSON.stringify(payload);
  if (UTF8.encode(encoded).byteLength > MAX_PAYLOAD_BYTES) {
    fail("The POS request exceeds 256 KiB.");
  }
  return encoded;
}

// ---------------------------------------------------------------------------
// Quote & Receipt decoders (quote_v1 / receipt_v1 / submit_v1)
// ---------------------------------------------------------------------------

export interface QuotedLine {
  readonly lot_name?: string;
  readonly bundle_group?: ReceiptBundle;
  readonly key: string;
  readonly product_id: number;
  readonly name: string;
  readonly uom_id: number;
  readonly qty: string;
  readonly unit_price: string;
  readonly discount: string;
  readonly net: string;
  readonly tax: string;
  readonly total: string;
  readonly is_gift: boolean;
  readonly barcode?: string | null;
  readonly storable?: boolean;
  readonly original_line_id?: number | null;
}

export interface PromotionApplication {
  readonly rule_id: number;
  readonly campaign_id: number;
  readonly name: string;
  readonly version: string;
  readonly qty: string;
  readonly discount: string;
  readonly uses_remaining: number | null;
  readonly qty_remaining: string | null;
}

export type PromotionRejectionReason =
  | "online_quota_required"
  | "member_required"
  | "code_required"
  | "quota_exhausted"
  | "target_or_threshold_not_met"
  | "eligible_payment_required"
  | "no_eligible_payment_or_subtotal"
  | "no_reward";

export interface PromotionRejection {
  readonly rule_id: number;
  readonly reason: PromotionRejectionReason | string;
  readonly uses_remaining: number | null;
  readonly qty_remaining: string | null;
}

export interface PromotionQuoteSummary {
  readonly applications: readonly PromotionApplication[];
  readonly rejected: readonly PromotionRejection[];
  readonly total: string;
  readonly discount: string;
}

export interface QuoteResponse {
  readonly cash_rule?: CashRule;
  readonly cash_rounding?: string;
  readonly version: 1;
  readonly business_date: string;
  readonly rounding: string;
  readonly partner_id: number | null;
  readonly lines: readonly QuotedLine[];
  readonly total: string;
  readonly tax: string;
  readonly discount: string;
  readonly promotion: PromotionQuoteSummary;
}

function decodeQuotedLine(raw: unknown, label: string): QuotedLine {
  const o = asObject(raw, label);
  return {
    key: asNonEmptyString(o["key"], `${label}.key`, 128),
    ...(o["bundle_group"] === undefined ? {} : { bundle_group: decodeReceiptBundle(o["bundle_group"]) }),
    product_id: asPositiveId(o["product_id"], `${label}.product_id`),
    name: asNonEmptyString(o["name"], `${label}.name`, 512),
    uom_id: asPositiveId(o["uom_id"], `${label}.uom_id`),
    qty: asDecimalString(o["qty"], `${label}.qty`),
    unit_price: asDecimalString(o["unit_price"], `${label}.unit_price`),
    discount: asDecimalString(o["discount"], `${label}.discount`),
    net: asDecimalString(o["net"], `${label}.net`),
    tax: asDecimalString(o["tax"], `${label}.tax`),
    total: asDecimalString(o["total"], `${label}.total`),
    is_gift: asBoolean(o["is_gift"], `${label}.is_gift`),
    ...(o["barcode"] !== undefined ? { barcode: asOptionalString(o["barcode"], `${label}.barcode`, 128) } : {}),
    ...(typeof o["storable"] === "boolean" ? { storable: o["storable"] } : {}),
    ...(o["lot_name"] == null ? {} : { lot_name: asNonEmptyString(o["lot_name"], "lot or serial number", 256) }),
    ...(o["original_line_id"] !== undefined
      ? { original_line_id: asOptionalId(o["original_line_id"], `${label}.original_line_id`) }
      : {}),
  };
}

function decodePromotionSummary(raw: unknown, label: string): PromotionQuoteSummary {
  const o = asObject(raw, label);
  const applications = asArray(o["applications"] ?? [], `${label}.applications`, 512).map((item, i) => {
    const a = asObject(item, `${label}.applications[${i}]`);
    return {
      rule_id: asPositiveId(a["rule_id"], `${label}.applications[${i}].rule_id`),
      campaign_id: asPositiveId(a["campaign_id"], `${label}.applications[${i}].campaign_id`),
      name: asNonEmptyString(a["name"], `${label}.applications[${i}].name`, 256),
      version: asString(a["version"], `${label}.applications[${i}].version`, 128),
      qty: asDecimalString(a["qty"], `${label}.applications[${i}].qty`),
      discount: asDecimalString(a["discount"], `${label}.applications[${i}].discount`),
      uses_remaining: a["uses_remaining"] === null || a["uses_remaining"] === undefined
        ? null
        : asNonNegativeInt(a["uses_remaining"], `${label}.applications[${i}].uses_remaining`),
      qty_remaining: a["qty_remaining"] === null || a["qty_remaining"] === undefined
        ? null
        : asDecimalString(a["qty_remaining"], `${label}.applications[${i}].qty_remaining`),
    };
  });
  const rejected = asArray(o["rejected"] ?? [], `${label}.rejected`, 512).map((item, i) => {
    const r = asObject(item, `${label}.rejected[${i}]`);
    return {
      rule_id: asPositiveId(r["rule_id"], `${label}.rejected[${i}].rule_id`),
      reason: asNonEmptyString(r["reason"], `${label}.rejected[${i}].reason`, 128),
      uses_remaining: r["uses_remaining"] === null || r["uses_remaining"] === undefined
        ? null
        : asNonNegativeInt(r["uses_remaining"], `${label}.rejected[${i}].uses_remaining`),
      qty_remaining: r["qty_remaining"] === null || r["qty_remaining"] === undefined
        ? null
        : asDecimalString(r["qty_remaining"], `${label}.rejected[${i}].qty_remaining`),
    };
  });
  return {
    applications,
    rejected,
    total: asDecimalString(o["total"] ?? "0", `${label}.total`),
    discount: asDecimalString(o["discount"] ?? "0", `${label}.discount`),
  };
}

export function decodeQuoteResponse(raw: unknown): QuoteResponse {
  const o = asObject(raw, "quote_v1");
  if (o["version"] !== 1) fail(`Unsupported quote version: ${String(o["version"])}.`);
  return {
    version: 1,
    business_date: asIsoDate(o["business_date"], "quote_v1.business_date"),
    rounding: asPositiveDecimalString(o["rounding"], "quote_v1.rounding"),
    ...(o["cash_rule"] !== undefined ? { cash_rule: decodeCashRule(o["cash_rule"]) } : {}),
    ...(o["cash_rounding"] !== undefined ? { cash_rounding: asDecimalString(o["cash_rounding"], "quote_v1.cash_rounding") } : {}),
    partner_id: asOptionalId(o["partner_id"], "quote_v1.partner_id"),
    lines: asArray(o["lines"], "quote_v1.lines", 512).map((l, i) => decodeQuotedLine(l, `quote_v1.lines[${i}]`)),
    total: asDecimalString(o["total"], "quote_v1.total"),
    tax: asDecimalString(o["tax"], "quote_v1.tax"),
    discount: asDecimalString(o["discount"], "quote_v1.discount"),
    promotion: decodePromotionSummary(o["promotion"], "quote_v1.promotion"),
  };
}

export type OrderState = "paid" | "refund" | "review";

export interface IssuedVoucher {
  readonly id: number;
  readonly code: string;
}

export interface SubmitResponse {
  readonly order_id: number;
  readonly receipt: string;
  readonly state: OrderState;
  readonly total: string;
  readonly change: string;
  readonly cash_rounding?: string;
  readonly issued_voucher?: IssuedVoucher;
}

export function decodeSubmitResponse(raw: unknown): SubmitResponse {
  const o = asObject(raw, "submit_v1", ["order_id", "receipt", "state", "total", "change", "cash_rounding", "issued_voucher"]);
  const state = asString(o["state"], "submit_v1.state", 32);
  if (state !== "paid" && state !== "refund" && state !== "review") {
    fail(`Unexpected receipt state "${state}".`);
  }
  let issued_voucher: IssuedVoucher | undefined;
  if (o["issued_voucher"] !== undefined && o["issued_voucher"] !== null) {
    const v = asObject(o["issued_voucher"], "submit_v1.issued_voucher", ["id", "code"]);
    issued_voucher = {
      id: asPositiveId(v["id"], "submit_v1.issued_voucher.id"),
      code: asNonEmptyString(v["code"], "submit_v1.issued_voucher.code", 128),
    };
  }
  return {
    order_id: asPositiveId(o["order_id"], "submit_v1.order_id"),
    receipt: asNonEmptyString(o["receipt"], "submit_v1.receipt", 256),
    state,
    total: asDecimalString(o["total"], "submit_v1.total"),
    change: asDecimalString(o["change"], "submit_v1.change"),
    ...(o["cash_rounding"] !== undefined ? { cash_rounding: asDecimalString(o["cash_rounding"], "submit_v1.cash_rounding") } : {}),
    ...(issued_voucher ? { issued_voucher } : {}),
  };
}

export interface ReceiptPaymentLine {
  readonly method_id: number;
  readonly amount: string;
}

export interface ReceiptResponse {
  readonly order_id: number;
  readonly receipt: string;
  readonly state: OrderState;
  readonly currency_id: number;
  readonly business_date: string;
  readonly rounding: string;
  readonly partner_id: number | null;
  readonly lines: readonly QuotedLine[];
  readonly total: string;
  readonly signed_total: string;
  readonly tax: string;
  readonly discount: string;
  readonly change: string;
  readonly cash_rounding?: string;
  readonly payments: readonly ReceiptPaymentLine[];
  readonly promotion?: PromotionQuoteSummary;
}

export function decodeReceiptResponse(raw: unknown): ReceiptResponse {
  const o = asObject(raw, "receipt_v1");
  const state = asString(o["state"], "receipt_v1.state", 32);
  if (state !== "paid" && state !== "refund" && state !== "review") {
    fail(`Unexpected receipt state "${state}".`);
  }
  return {
    order_id: asPositiveId(o["order_id"], "receipt_v1.order_id"),
    receipt: asNonEmptyString(o["receipt"], "receipt_v1.receipt", 256),
    state,
    currency_id: asPositiveId(o["currency_id"], "receipt_v1.currency_id"),
    business_date: asIsoDate(o["business_date"], "receipt_v1.business_date"),
    rounding: asPositiveDecimalString(o["rounding"], "receipt_v1.rounding"),
    partner_id: asOptionalId(o["partner_id"], "receipt_v1.partner_id"),
    lines: asArray(o["lines"], "receipt_v1.lines", 512).map((l, i) => decodeQuotedLine(l, `receipt_v1.lines[${i}]`)),
    total: asDecimalString(o["total"], "receipt_v1.total"),
    signed_total: asDecimalString(o["signed_total"], "receipt_v1.signed_total"),
    tax: asDecimalString(o["tax"], "receipt_v1.tax"),
    discount: asDecimalString(o["discount"], "receipt_v1.discount"),
    change: asDecimalString(o["change"], "receipt_v1.change"),
    ...(o["cash_rounding"] !== undefined ? { cash_rounding: asDecimalString(o["cash_rounding"], "receipt_v1.cash_rounding") } : {}),
    payments: asArray(o["payments"], "receipt_v1.payments", MAX_TENDERS).map((p, i) => {
      const row = asObject(p, `receipt_v1.payments[${i}]`, ["method_id", "amount"]);
      return {
        method_id: asPositiveId(row["method_id"], `receipt_v1.payments[${i}].method_id`),
        amount: asDecimalString(row["amount"], `receipt_v1.payments[${i}].amount`),
      };
    }),
    ...(o["promotion"] !== undefined && o["promotion"] !== null
      ? { promotion: decodePromotionSummary(o["promotion"], "receipt_v1.promotion") }
      : {}),
  };
}

// ---------------------------------------------------------------------------
// Refund payload encoder (pos.order.refund_v1)
// ---------------------------------------------------------------------------

export interface RefundLineInput {
  readonly line_id: number;
  readonly qty: string;
}

export interface RefundPayloadInput {
  readonly key: string;
  readonly session_id: number;
  readonly reason: string;
  readonly lines: readonly RefundLineInput[];
  readonly payments: readonly TenderInput[];
  readonly refund_method_id?: number | null;
  readonly issue_voucher?: boolean;
}

export function encodeRefundPayload(input: RefundPayloadInput): string {
  const key = asKey(input.key, "refund.key");
  const session_id = asPositiveId(input.session_id, "refund.session_id");
  const reason = asNonEmptyString(input.reason, "refund.reason", 256).trim();
  if (!Array.isArray(input.lines) || input.lines.length === 0 || input.lines.length > 512) {
    fail("Select at least one receipt line to return.");
  }
  const seen = new Set<number>();
  const lines = input.lines.map((line, i) => {
    const o = asObject(line, `refund.lines[${i}]`, ["line_id", "qty"]);
    const line_id = asPositiveId(o["line_id"], `refund.lines[${i}].line_id`);
    if (seen.has(line_id)) fail("Refund a line once per request.");
    seen.add(line_id);
    return {
      line_id,
      qty: asPositiveDecimalString(o["qty"], `refund.lines[${i}].qty`),
    };
  });
  const payments = validateTenders(input.payments, "refund.payments");
  const refund_method_id = asOptionalId(input.refund_method_id, "refund.refund_method_id");
  const issue_voucher = input.issue_voucher === undefined ? undefined : asBoolean(input.issue_voucher, "refund.issue_voucher");

  if (issue_voucher && (payments.length > 0 || refund_method_id !== null)) {
    fail("Select voucher issuance or a refund tender, not both.");
  }
  if (refund_method_id !== null && payments.length > 0) {
    fail("Select one automatic refund method or enter explicit tenders.");
  }

  const payload: Record<string, unknown> = { key, session_id, reason, lines, payments };
  if (refund_method_id !== null) payload["refund_method_id"] = refund_method_id;
  if (issue_voucher !== undefined) payload["issue_voucher"] = issue_voucher;
  const encoded = JSON.stringify(payload);
  if (UTF8.encode(encoded).byteLength > MAX_PAYLOAD_BYTES) {
    fail("The POS refund request exceeds 256 KiB.");
  }
  return encoded;
}

// ---------------------------------------------------------------------------
// Register events feed decoder (pos.config.events_v1)
// ---------------------------------------------------------------------------

export type RegisterEventType =
  | "shift.opened"
  | "shift.closed"
  | "cash.moved"
  | "receipt.paid"
  | "receipt.refunded"
  | "receipt.review_required";

const REGISTER_EVENT_TYPES: ReadonlySet<string> = new Set([
  "shift.opened",
  "shift.closed",
  "cash.moved",
  "receipt.paid",
  "receipt.refunded",
  "receipt.review_required",
]);

export interface RegisterEventItem {
  readonly event_id: string;
  readonly sequence: number;
  readonly type: RegisterEventType;
  readonly company_id: number;
  readonly config_id: number;
  readonly session_id: number;
  readonly occurred_at_ms: number;
  readonly resource: { readonly model: string; readonly id: number };
}

export interface RegisterEventsResponse {
  readonly version: 1;
  readonly events: readonly RegisterEventItem[];
  readonly next_cursor: number;
  readonly has_more: boolean;
}

export function decodeRegisterEventsResponse(raw: unknown): RegisterEventsResponse {
  const o = asObject(raw, "events_v1", ["version", "events", "next_cursor", "has_more"]);
  if (o["version"] !== 1) fail(`Unsupported register event feed version: ${String(o["version"])}.`);
  const events = asArray(o["events"], "events_v1.events", 100).map((entry, i) => {
    const e = asObject(entry, `events_v1.events[${i}]`, [
      "event_id",
      "sequence",
      "type",
      "company_id",
      "config_id",
      "session_id",
      "occurred_at_ms",
      "resource",
    ]);
    const type = asString(e["type"], `events_v1.events[${i}].type`, 64);
    if (!REGISTER_EVENT_TYPES.has(type)) fail(`Unknown register event type "${type}".`);
    const res = asObject(e["resource"], `events_v1.events[${i}].resource`, ["model", "id"]);
    return {
      event_id: asNonEmptyString(e["event_id"], `events_v1.events[${i}].event_id`, 128),
      sequence: asPositiveId(e["sequence"], `events_v1.events[${i}].sequence`),
      type: type as RegisterEventType,
      company_id: asPositiveId(e["company_id"], `events_v1.events[${i}].company_id`),
      config_id: asPositiveId(e["config_id"], `events_v1.events[${i}].config_id`),
      session_id: asPositiveId(e["session_id"], `events_v1.events[${i}].session_id`),
      occurred_at_ms: asNonNegativeInt(e["occurred_at_ms"], `events_v1.events[${i}].occurred_at_ms`),
      resource: {
        model: asNonEmptyString(res["model"], `events_v1.events[${i}].resource.model`, 128),
        id: asPositiveId(res["id"], `events_v1.events[${i}].resource.id`),
      },
    };
  });
  return {
    version: 1,
    events,
    next_cursor: asNonNegativeInt(o["next_cursor"], "events_v1.next_cursor"),
    has_more: asBoolean(o["has_more"], "events_v1.has_more"),
  };
}

// ---------------------------------------------------------------------------
// Restaurant wire schemas & encoders/decoders (pos_restaurant)
// ---------------------------------------------------------------------------

export interface RestaurantItemInput {
  readonly product_id: number;
  readonly station_id: number;
  readonly course: number;
  readonly qty: string;
  readonly note?: string | null;
}

export function encodeRestaurantItem(input: RestaurantItemInput): string {
  const product_id = asPositiveId(input.product_id, "restaurant.item.product_id");
  const station_id = asPositiveId(input.station_id, "restaurant.item.station_id");
  const course = asPositiveId(input.course, "restaurant.item.course");
  if (course < 1 || course > 99) fail("Course must be between 1 and 99.");
  const qty = asPositiveDecimalString(input.qty, "restaurant.item.qty");
  const dec = Decimal.parse(qty);
  if (dec.gt(Decimal.fromInt(1_000_000)) || dec.normalize().scale > 6) {
    fail("Quantity must be 0–1,000,000 with at most 6 decimal places.");
  }
  const note = input.note === undefined || input.note === null ? null : asString(input.note, "restaurant.item.note", 256);
  return JSON.stringify({
    product_id,
    station_id,
    course,
    qty: dec.normalize().toString(),
    ...(note !== null ? { note } : {}),
  });
}

export interface RestaurantCheckoutOptions {
  readonly payments?: readonly TenderInput[];
  readonly member_id?: number | null;
  readonly partner_id?: number | null;
  readonly invoice?: boolean;
  readonly code?: string | null;
  readonly expected_total?: string | null;
  readonly expected_cash_rounding?: string;
}

export function encodeRestaurantCheckoutOptions(options: RestaurantCheckoutOptions): string {
  const out: Record<string, unknown> = {
    payments: validateTenders(options.payments ?? [], "restaurant.options.payments"),
  };
  const memberId = asOptionalId(options.member_id, "restaurant.options.member_id");
  if (memberId !== null) out["member_id"] = memberId;
  const partnerId = asOptionalId(options.partner_id, "restaurant.options.partner_id");
  if (partnerId !== null) out["partner_id"] = partnerId;
  if (options.invoice !== undefined) out["invoice"] = asBoolean(options.invoice, "restaurant.options.invoice");
  if (options.code !== undefined && options.code !== null && options.code !== "") {
    out["code"] = asString(options.code, "restaurant.options.code", 96);
  }
  if (options.expected_total !== undefined && options.expected_total !== null) {
    out["expected_total"] = asDecimalString(options.expected_total, "restaurant.options.expected_total");
  }
  if (options.expected_cash_rounding !== undefined) {
    out["expected_cash_rounding"] = asDecimalString(options.expected_cash_rounding, "restaurant.options.expected_cash_rounding");
  }
  return JSON.stringify(out);
}

export type RestaurantSplitPlan =
  | { readonly amounts: readonly string[] }
  | { readonly items: readonly Readonly<Record<string, string>>[] };

export function encodeRestaurantSplit(plan: RestaurantSplitPlan): string {
  if ("amounts" in plan) {
    const amounts = asArray(plan.amounts, "split.amounts", 100).map((a, i) =>
      asPositiveDecimalString(a, `split.amounts[${i}]`),
    );
    if (amounts.length === 0) fail("Specify at least one bill amount.");
    return JSON.stringify({ amounts });
  }
  const items = asArray(plan.items, "split.items", 100).map((entry, i) => {
    const o = asObject(entry, `split.items[${i}]`);
    const cleaned: Record<string, string> = {};
    for (const [k, v] of Object.entries(o)) {
      cleaned[asNonEmptyString(k, `split.items[${i}] key`, 128)] = asPositiveDecimalString(v, `split.items[${i}].${k}`);
    }
    if (Object.keys(cleaned).length === 0) fail(`Bill ${i + 1} must allocate at least one line.`);
    return cleaned;
  });
  if (items.length === 0) fail("Specify at least one bill share.");
  return JSON.stringify({ items });
}

export interface RestaurantOpenCheckResponse {
  readonly check_id: number;
  readonly revision: number;
}

export function decodeRestaurantOpenCheckResponse(raw: unknown): RestaurantOpenCheckResponse {
  const o = asObject(raw, "open_check_v1", ["check_id", "revision"]);
  return {
    check_id: asPositiveId(o["check_id"], "open_check_v1.check_id"),
    revision: asPositiveId(o["revision"], "open_check_v1.revision"),
  };
}

export interface RestaurantAddItemResponse {
  readonly line_id: number;
  readonly revision: number;
}

export function decodeRestaurantAddItemResponse(raw: unknown): RestaurantAddItemResponse {
  const o = asObject(raw, "add_item_v1", ["line_id", "revision"]);
  return {
    line_id: asPositiveId(o["line_id"], "add_item_v1.line_id"),
    revision: asPositiveId(o["revision"], "add_item_v1.revision"),
  };
}

export interface RestaurantSendCourseResponse {
  readonly revision: number;
  readonly ticket_ids: readonly number[];
}

export function decodeRestaurantSendCourseResponse(raw: unknown): RestaurantSendCourseResponse {
  const o = asObject(raw, "send_course_v1", ["revision", "ticket_ids"]);
  return {
    revision: asPositiveId(o["revision"], "send_course_v1.revision"),
    ticket_ids: asArray(o["ticket_ids"], "send_course_v1.ticket_ids", 256).map((id, i) =>
      asPositiveId(id, `send_course_v1.ticket_ids[${i}]`),
    ),
  };
}

/** One guest's part of a receipt line. */
export interface RestaurantBillLine {
  readonly qty: string;
  readonly total: string;
  readonly tax: string;
  readonly discount: string;
}

export interface RestaurantBillShare {
  readonly items: Readonly<Record<string, string>>;
  /** Empty when the bill is split by amount. */
  readonly lines: Readonly<Record<string, RestaurantBillLine>>;
  readonly total: string;
  readonly tax: string;
  readonly net: string;
  readonly discount: string;
}

export interface RestaurantQuoteBillsResponse {
  readonly revision: number;
  readonly quote: QuoteResponse;
  readonly bills: readonly RestaurantBillShare[];
}

export function decodeRestaurantQuoteBillsResponse(raw: unknown): RestaurantQuoteBillsResponse {
  const o = asObject(raw, "quote_bills_v1", ["revision", "quote", "bills"]);
  const bills = asArray(o["bills"], "quote_bills_v1.bills", 100).map((b, i) => {
    const row = asObject(b, `quote_bills_v1.bills[${i}]`, ["items", "lines", "total", "tax", "net", "discount"]);
    const rawItems = asObject(row["items"], `quote_bills_v1.bills[${i}].items`);
    const items: Record<string, string> = {};
    for (const [k, v] of Object.entries(rawItems)) {
      items[k] = asDecimalString(v, `quote_bills_v1.bills[${i}].items.${k}`);
    }
    const lines: Record<string, RestaurantBillLine> = {};
    for (const [k, v] of Object.entries(asObject(row["lines"], `quote_bills_v1.bills[${i}].lines`))) {
      const label = `quote_bills_v1.bills[${i}].lines.${k}`;
      const line = asObject(v, label, ["qty", "total", "tax", "discount"]);
      lines[k] = {
        qty: asDecimalString(line["qty"], `${label}.qty`),
        total: asDecimalString(line["total"], `${label}.total`),
        tax: asDecimalString(line["tax"], `${label}.tax`),
        discount: asDecimalString(line["discount"], `${label}.discount`),
      };
    }
    return {
      items,
      lines,
      total: asDecimalString(row["total"], `quote_bills_v1.bills[${i}].total`),
      tax: asDecimalString(row["tax"], `quote_bills_v1.bills[${i}].tax`),
      net: asDecimalString(row["net"], `quote_bills_v1.bills[${i}].net`),
      discount: asDecimalString(row["discount"], `quote_bills_v1.bills[${i}].discount`),
    };
  });
  return {
    revision: asPositiveId(o["revision"], "quote_bills_v1.revision"),
    quote: decodeQuoteResponse(o["quote"]),
    bills,
  };
}

export interface RestaurantCheckoutResponse {
  readonly order_id: number;
  readonly bill_ids: readonly number[];
}

export function decodeRestaurantCheckoutResponse(raw: unknown): RestaurantCheckoutResponse {
  const o = asObject(raw, "checkout_v1", ["order_id", "bill_ids"]);
  return {
    order_id: asPositiveId(o["order_id"], "checkout_v1.order_id"),
    bill_ids: asArray(o["bill_ids"], "checkout_v1.bill_ids", 100).map((id, i) =>
      asPositiveId(id, `checkout_v1.bill_ids[${i}]`),
    ),
  };
}
