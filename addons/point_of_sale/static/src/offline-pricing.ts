/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/**
 * Exact offline pricing, promotion, and tax calculator ported from Rust:
 * - `addons/point_of_sale/src/pricing.rs` (price tiers, catalog merge, quote assembly)
 * - `addons/promotion/src/engine.rs` (rule ordering, stacking, exclusive tiers, allocations, gifts)
 * - `addons/account/src/tax/compute.rs` & `sync.rs::distribute` (batching, included/excluded/fixed/division taxes)
 */
import { Decimal, ExactRatio } from "./decimal.js";
import type {
  CartPayloadInput,
  CashRule,
  TenderInput,
  BundleSelection,
  ReceiptBundle,
  CatalogPaymentMethod,
  CatalogProduct,
  CatalogResponse,
  CatalogTaxDef,
  PromotionApplication,
  PromotionCatalogSnapshot,
  PromotionRejection,
  PromotionSnapshotRule,
  QuoteResponse,
  QuotedLine,
} from "./wire.js";

export interface StoredCatalog {
  readonly catalog_id: number;
  readonly business_date: string;
  readonly currency_id: number;
  readonly rounding: string;
  readonly cash_rule?: CashRule;
  readonly fetched_at_ms: number;
  readonly products: readonly CatalogProduct[];
  readonly gift_products: readonly CatalogProduct[];
  readonly payment_methods: readonly CatalogPaymentMethod[];
  readonly promotion: PromotionCatalogSnapshot;
}

/**
 * Apply a full (`previous_id === null`) or delta (`previous_id !== null`) catalog payload atomically.
 * Gift-only items, payment methods, and promotion definitions are replaced atomically per contract.
 */
export function applyCatalogDelta(
  current: StoredCatalog | null,
  delta: CatalogResponse,
  nowMs = Date.now(),
): StoredCatalog {
  const byId = new Map<number, CatalogProduct>();
  if (delta.previous_id !== null) {
    if (!current || current.catalog_id !== delta.previous_id) {
      throw new Error(
        `Catalog delta base mismatch: expected ${String(delta.previous_id)}, have ${String(current?.catalog_id ?? null)}.`,
      );
    }
    for (const item of current.products) byId.set(item.product_id, item);
    for (const removed of delta.removed_product_ids) byId.delete(removed);
  }
  for (const item of delta.products) {
    byId.set(item.product_id, item);
  }
  const products = [...byId.values()].sort((a, b) => a.product_id - b.product_id);
  return {
    catalog_id: delta.catalog_id,
    business_date: delta.business_date,
    currency_id: delta.currency_id,
    rounding: delta.rounding,
    ...(delta.cash_rule ? { cash_rule: delta.cash_rule } : {}),
    fetched_at_ms: nowMs,
    products,
    gift_products: [...delta.gift_products],
    payment_methods: [...delta.payment_methods],
    promotion: delta.promotion,
  };
}

function cashTotal(total: Decimal, rule: CashRule): Decimal {
  const step = Decimal.parse(rule.step);
  if (rule.method === "HALF-UP") return total.quantize(step);
  const lower = total.quantize(step, "floor");
  return rule.method === "UP" && lower.lt(total) ? lower.add(step) : lower;
}

/** Preview the selected tender before it is entered. Only a wholly cash receipt rounds. */
export function paymentTotal(
  quote: QuoteResponse | null | undefined,
  methods: readonly CatalogPaymentMethod[],
  payments: readonly TenderInput[],
  selected: number | null,
): Decimal {
  const total = Decimal.parse(quote?.total ?? "0");
  if (!quote?.cash_rule) return total;
  const cash = (id: number | null) => methods.some(m => m.id === id && m.kind === "cash");
  if (!payments.every(p => cash(p.method_id))) return total;
  const rounded = cashTotal(total, quote.cash_rule);
  if (!rounded.isPositive()) return total;
  if (!cash(selected) && payments.reduce((sum, p) => sum.add(Decimal.parse(p.amount)), Decimal.ZERO).lt(rounded)) {
    return total;
  }
  return rounded;
}

/** Exact port of `pricing.rs::frozen_unit`. */
export function frozenUnitPrice(product: CatalogProduct, qty: Decimal): Decimal {
  for (let i = product.prices.length - 1; i >= 0; i--) {
    const tier = product.prices[i]!;
    if (Decimal.parse(tier.min).lte(qty)) {
      return Decimal.parse(tier.unit);
    }
  }
  throw new Error(`No catalog price tier for product ${product.product_id} at quantity ${qty.toString()}.`);
}

export function defaultSelection(p: CatalogProduct): BundleSelection | undefined {
  return p.bundle
    ? { version: 1, slots: p.bundle.slots.map(s => ({ slot_id: s.id, product_id: s.default_product_id })) }
    : undefined;
}

interface ResolvedBundle {
  unit: Decimal;
  parts: { item: CatalogProduct; units: Decimal; weight: Decimal }[];
  group: ReceiptBundle;
  stocked: boolean;
}

export function resolveBundle(
  product: CatalogProduct,
  qty: Decimal,
  key: string,
  choices?: BundleSelection,
): ResolvedBundle | undefined {
  if (product.bundle_unavailable) throw new Error(product.bundle_unavailable);
  const b = product.bundle;
  if (!b) {
    if (choices) throw new Error("This item is no longer a bundle in the selected catalog.");
    return undefined;
  }
  if (b.mode === "stock" && b.tracking_required)
    throw new Error(`${product.name} requires lot or serial selection before sale.`);
  if (!choices || choices.version !== 1 || choices.slots.length !== b.slots.length)
    throw new Error("Choose the contents of every bundle slot.");
  if (!qty.isPositive() || qty.normalize().scale !== 0)
    throw new Error("Sell whole quantities of a packaged product.");
  let unit = b.pricing === "parent" ? frozenUnitPrice(product, qty) : Decimal.ZERO;
  const parts = b.slots.map(slot => {
    const selection = choices.slots.find(s => s.slot_id === slot.id);
    const opt = slot.options.find(o => o.product_id === selection?.product_id);
    if (!opt) throw new Error(`Choose an available option for ${slot.name}.`);
    if (b.mode === "pick" && opt.item.tracking_required)
      throw new Error(
        `${opt.item.name} requires lot or serial selection and cannot be fulfilled by this register.`,
      );
    const units = Decimal.parse(slot.qty),
      price = frozenUnitPrice(opt.item, qty.mul(units));
    if (b.pricing === "components") unit = unit.add(price.mul(units));
    unit = unit.add(Decimal.parse(opt.extra).mul(units));
    const customWeight = Decimal.parse(opt.weight);
    return { item: opt.item, units, weight: (customWeight.isZero() ? price : customWeight).mul(units) };
  });
  const group = {
    returns: b.returns,
    key,
    name: product.name,
    qty: qty.toString(),
    unit_price: unit.toString(),
    contents: parts.map(part => ({ name: part.item.name, qty: part.units.toString() })),
  };
  return { unit, parts, group, stocked: b.mode === "stock" };
}

function allocate(total: Decimal, weights: readonly Decimal[], rounding: Decimal): Decimal[] {
  if (total.isZero()) return weights.map(() => Decimal.ZERO);
  const sum = weights.reduce((a, w) => a.add(w), Decimal.ZERO);
  if (!sum.isPositive())
    throw new Error("Assign allocation weights to a priced bundle with zero-price components.");
  let cumulative = Decimal.ZERO,
    paid = Decimal.ZERO;
  return weights.map(w => {
    cumulative = cumulative.add(w);
    const end = cumulative.eq(sum)
      ? total
      : ExactRatio.fromDecimal(total).mul(ExactRatio.quotient(cumulative, sum)).quantize(rounding);
    const portion = end.sub(paid);
    paid = end;
    return portion;
  });
}

/** Groups posted component lines for cashiers and printers; the original rows retain their allocations for refunds. */
export function displayLines(lines: readonly QuotedLine[]): QuotedLine[] {
  const result: QuotedLine[] = [];
  const groups = new Map<string, number>();
  for (const line of lines) {
    const g = line.bundle_group;
    if (!g) {
      result.push(line);
      continue;
    }
    const idx = groups.get(g.key);
    if (idx === undefined) {
      groups.set(g.key, result.length);
      const sets = Decimal.parse(g.qty);
      const contents = g.contents.map(c => ({ ...c, qty: sets.mul(Decimal.parse(c.qty)).toString() }));
      result.push({
        ...line,
        key: g.key,
        name: g.name,
        qty: g.qty,
        unit_price: g.unit_price,
        bundle_group: { ...g, contents },
      });
    } else {
      const prev = result[idx]!;
      const sum = (field: "discount" | "net" | "tax" | "total") =>
        Decimal.parse(prev[field]).add(Decimal.parse(line[field])).toString();
      result[idx] = { ...prev, discount: sum("discount"), net: sum("net"), tax: sum("tax"), total: sum("total") };
    }
  }
  return result;
}

// ---------------------------------------------------------------------------
// Tax engine (exact port of account/src/tax/compute.rs + sync.rs::distribute)
// ---------------------------------------------------------------------------

interface TaxSlot {
  amount: Decimal | null;
  extraForTax: Decimal;
  extraForBase: Decimal;
}

function taxBatches(flat: readonly CatalogTaxDef[]): number[] {
  const batchOf = new Array<number>(flat.length).fill(0);
  const current: number[] = [];
  let batch = 0;
  let nextAffected = false;
  for (let i = flat.length - 1; i >= 0; i--) {
    const f = flat[i]!;
    if (current.length > 0) {
      const head = flat[current[0]!]!;
      const same =
        f.kind === head.kind &&
        f.included === head.included &&
        f.affects === head.affects &&
        (!f.affects || !nextAffected);
      if (!same) {
        for (const j of current.splice(0, current.length)) batchOf[j] = batch;
        batch++;
      }
    }
    nextAffected = f.affected;
    current.push(i);
  }
  for (const j of current) batchOf[j] = batch;
  return batchOf;
}

function propagateTax(
  flat: readonly CatalogTaxDef[],
  batchOf: readonly number[],
  slots: TaxSlot[],
  i: number,
): void {
  const amount = slots[i]!.amount;
  if (amount === null) throw new Error("Tax propagated before evaluation.");
  const tax = flat[i]!;
  const myBatch = batchOf[i]!;
  const before: number[] = [];
  for (let j = 0; j < flat.length; j++) {
    if (batchOf[j] === myBatch) break;
    before.push(j);
  }
  const after: number[] = [];
  for (let j = flat.length - 1; j >= 0; j--) {
    if (batchOf[j] === myBatch) break;
    after.push(j);
  }
  const shift = (j: number, positive: boolean) => {
    const delta = positive ? amount : amount.neg();
    const slot = slots[j]!;
    if (slot.amount === null) slot.extraForTax = slot.extraForTax.add(delta);
    slot.extraForBase = slot.extraForBase.add(delta);
  };
  if (tax.included) {
    for (const j of after) {
      if (!tax.affects || !flat[j]!.affected) shift(j, false);
    }
    for (const j of before) shift(j, false);
  } else if (tax.affects) {
    for (const j of after) {
      if (flat[j]!.affected) shift(j, true);
    }
  }
}

function rawTaxAmount(
  flat: readonly CatalogTaxDef[],
  batchOf: readonly number[],
  i: number,
  base: Decimal,
  qty: Decimal,
  price: Decimal,
): Decimal {
  const tax = flat[i]!;
  const rate = Decimal.parse(tax.rate);
  let batchRates = Decimal.ZERO;
  for (let j = 0; j < flat.length; j++) {
    if (batchOf[j] === batchOf[i]) batchRates = batchRates.add(Decimal.parse(flat[j]!.rate));
  }
  if (tax.kind === "fixed") {
    const sign = price.isNegative() ? Decimal.ONE.neg() : Decimal.ONE;
    return sign.mul(qty).mul(rate);
  }
  if (tax.kind === "percent" && tax.included) {
    const divisor = Decimal.HUNDRED.add(batchRates);
    return divisor.isZero() ? Decimal.ZERO : base.mul(rate).div(divisor);
  }
  if ((tax.kind === "division" && tax.included) || (tax.kind === "percent" && !tax.included)) {
    return base.mul(rate).div(Decimal.HUNDRED);
  }
  // division, excluded
  const divisor = batchRates.eq(Decimal.HUNDRED) ? Decimal.HUNDRED : Decimal.HUNDRED.sub(batchRates);
  return base.mul(rate).div(divisor);
}

function distributeTaxFactors(amount: Decimal, factors: readonly string[], increment: Decimal): Decimal {
  const parts: Decimal[] = [];
  let factorSum = Decimal.ZERO;
  let shared = Decimal.ZERO;
  for (const rawFactor of factors) {
    const factor = Decimal.parse(rawFactor);
    const part = amount.mul(factor).div(Decimal.HUNDRED).quantize(increment, "half_away_from_zero");
    factorSum = factorSum.add(factor);
    shared = shared.add(part);
    parts.push(part);
  }
  const whole = amount.mul(factorSum).div(Decimal.HUNDRED).quantize(increment, "half_away_from_zero");
  if (parts.length > 0) {
    parts[0] = parts[0]!.add(whole.sub(shared));
  }
  let sum = Decimal.ZERO;
  for (const part of parts) sum = sum.add(part);
  return sum;
}

export function computeLineTaxes(
  taxes: readonly CatalogTaxDef[],
  unitPrice: Decimal,
  qty: Decimal,
  increment: Decimal,
): { readonly net: Decimal; readonly tax: Decimal; readonly total: Decimal } {
  const sorted = [...taxes].sort((a, b) => a.seq - b.seq || a.id - b.id);
  const flat: CatalogTaxDef[] = [];
  const seen = new Set<number>();
  for (const t of sorted) {
    if (!seen.has(t.id)) {
      seen.add(t.id);
      flat.push(t);
    }
  }
  const rawBase = qty.mul(unitPrice).quantize(increment, "half_away_from_zero");
  const batchOf = taxBatches(flat);
  const slots: TaxSlot[] = flat.map(() => ({
    amount: null,
    extraForTax: Decimal.ZERO,
    extraForBase: Decimal.ZERO,
  }));

  const evalAt = (i: number) => {
    if (slots[i]!.amount !== null) return;
    const base = rawBase.add(slots[i]!.extraForTax);
    const raw = rawTaxAmount(flat, batchOf, i, base, qty, unitPrice);
    slots[i]!.amount = raw.quantize(increment, "half_away_from_zero");
    propagateTax(flat, batchOf, slots, i);
  };

  for (let i = flat.length - 1; i >= 0; i--) {
    if (flat[i]!.kind === "fixed") evalAt(i);
  }
  for (let i = flat.length - 1; i >= 0; i--) {
    if (flat[i]!.included) evalAt(i);
  }
  for (let i = 0; i < flat.length; i++) {
    if (!flat[i]!.included) evalAt(i);
  }

  let totalExcluded = rawBase;
  let distributedTaxTotal = Decimal.ZERO;
  for (let i = 0; i < flat.length; i++) {
    const f = flat[i]!;
    const amount = slots[i]!.amount!;
    let base = rawBase.add(slots[i]!.extraForBase);
    if (f.included) {
      for (let j = 0; j < slots.length; j++) {
        if (batchOf[j] === batchOf[i]) {
          base = base.sub(slots[j]!.amount ?? Decimal.ZERO);
        }
      }
    }
    if (i === 0) totalExcluded = base;
    distributedTaxTotal = distributedTaxTotal.add(distributeTaxFactors(amount, f.factors, increment));
  }
  return {
    net: totalExcluded.normalize(),
    tax: distributedTaxTotal.normalize(),
    total: totalExcluded.add(distributedTaxTotal).normalize(),
  };
}

// ---------------------------------------------------------------------------
// Promotion engine (exact port of addons/promotion/src/engine.rs::evaluate)
// ---------------------------------------------------------------------------

interface PromoPricedLine {
  readonly key: string;
  readonly product_id: number;
  readonly qty: Decimal;
  readonly gross: Decimal;
  discount: Decimal;
  net: Decimal;
}

interface PromoGift {
  readonly rule_id: number;
  readonly product_id: number;
  readonly qty: Decimal;
}

export interface OfflineQuoteResult {
  readonly quote: QuoteResponse;
  readonly offlineEligible: boolean;
  readonly blockers: readonly string[];
  readonly codeRequiresOnline: boolean;
}

function evaluatePromotions(
  lines: readonly { key: string; product_id: number; qty: Decimal; unit_price: Decimal }[],
  payments: readonly { method: string; amount: Decimal }[],
  rules: readonly PromotionSnapshotRule[],
  options: { rounding: Decimal; member: boolean; offline: boolean; code: string },
): {
  lines: PromoPricedLine[];
  gifts: PromoGift[];
  applications: PromotionApplication[];
  rejected: PromotionRejection[];
  total: Decimal;
  discount: Decimal;
  codeRequiresOnline: boolean;
} {
  const grid = options.rounding;
  const priced: PromoPricedLine[] = [];
  let total = Decimal.ZERO;
  for (const l of lines) {
    const gross = l.qty.mul(l.unit_price).quantize(grid, "half_away_from_zero");
    priced.push({
      key: l.key,
      product_id: l.product_id,
      qty: l.qty,
      gross,
      discount: Decimal.ZERO,
      net: gross,
    });
    total = total.add(gross);
  }

  const sorted = [...rules].sort((a, b) => {
    const da = a.definition;
    const db = b.definition;
    if (da.stack !== db.stack) return da.stack ? -1 : 1;
    if (!da.stack) {
      const cmpMin = Decimal.parse(db.min_qty).cmp(Decimal.parse(da.min_qty));
      if (cmpMin !== 0) return cmpMin;
    }
    if (da.sequence !== db.sequence) return da.sequence - db.sequence;
    return da.id - db.id;
  });

  const claimed = new Set<number>();
  const gifts: PromoGift[] = [];
  const applications: PromotionApplication[] = [];
  const rejected: PromotionRejection[] = [];
  let totalDiscount = Decimal.ZERO;
  let codeRequiresOnline = false;

  for (const rule of sorted) {
    const d = rule.definition;
    const qtyLimit = Decimal.parse(d.quantity_limit);
    const qtyUsed = Decimal.parse(rule.quantity_used);
    const minQty = Decimal.parse(d.min_qty);
    const minimum = Decimal.parse(d.minimum);
    const fixed = Decimal.parse(d.fixed);
    const percent = Decimal.parse(d.percent);
    const maxDiscount = Decimal.parse(d.max_discount);
    const giftQty = Decimal.parse(d.gift_qty);

    const makeReject = (reason: string): PromotionRejection => ({
      rule_id: d.id,
      reason,
      uses_remaining: d.uses_limit > 0 ? Math.max(0, d.uses_limit - rule.uses) : null,
      qty_remaining: qtyLimit.isPositive() ? qtyLimit.sub(qtyUsed).max(Decimal.ZERO).toString() : null,
    });

    const scarce = d.uses_limit > 0 || qtyLimit.isPositive();
    if (options.offline && scarce) {
      if (d.code !== "" && d.code === options.code) {
        codeRequiresOnline = true;
      }
      rejected.push(makeReject("online_quota_required"));
      continue;
    }
    if ((d.kind === "member" || d.member_only) && !options.member) {
      rejected.push(makeReject("member_required"));
      continue;
    }
    if (d.code !== "" && d.code !== options.code) {
      rejected.push(makeReject("code_required"));
      continue;
    }
    if ((d.uses_limit > 0 && rule.uses >= d.uses_limit) || (qtyLimit.isPositive() && qtyUsed.gte(qtyLimit))) {
      rejected.push(makeReject("quota_exhausted"));
      continue;
    }

    const productSet = new Set(d.products);
    const wholeOrder = d.kind === "payment" && d.any_product;
    const target: number[] = [];
    for (let idx = 0; idx < priced.length; idx++) {
      const l = priced[idx]!;
      if ((d.any_product || productSet.has(l.product_id)) && (wholeOrder || d.stack || !claimed.has(l.product_id))) {
        target.push(idx);
      }
    }
    let qty = Decimal.ZERO;
    let net = Decimal.ZERO;
    for (const idx of target) {
      qty = qty.add(priced[idx]!.qty);
      net = net.add(priced[idx]!.net);
    }
    if (target.length === 0 || qty.lt(minQty) || net.lt(minimum)) {
      rejected.push(makeReject("target_or_threshold_not_met"));
      continue;
    }

    let quota: Decimal | null = qtyLimit.isPositive() ? qtyLimit.sub(qtyUsed) : null;
    let used = Decimal.ZERO;
    let discount = Decimal.ZERO;

    if (d.kind === "buy" || d.kind === "spend") {
      if (d.methods.length > 0 && !payments.some(p => p.amount.isPositive() && d.methods.includes(p.method))) {
        rejected.push(makeReject("eligible_payment_required"));
        continue;
      }
      const repetitions = d.kind === "buy" ? qty.div(minQty).floor() : Decimal.ONE;
      let rawUsed = repetitions.mul(giftQty);
      if (quota !== null) rawUsed = rawUsed.min(quota);
      used = rawUsed;
      if (used.isPositive()) {
        if (d.gift_id === null) throw new Error(`Promotion rule ${d.id} missing gift_id.`);
        gifts.push({ rule_id: d.id, product_id: d.gift_id, qty: used });
        if (!wholeOrder) {
          for (const idx of target) claimed.add(priced[idx]!.product_id);
        }
      }
    } else {
      let eligible = net;
      let capacity = net;
      if (d.methods.length > 0) {
        eligible = Decimal.ZERO;
        let other = Decimal.ZERO;
        for (const p of payments) {
          if (d.methods.includes(p.method)) eligible = eligible.add(p.amount);
          else other = other.add(p.amount);
        }
        capacity = total.sub(other).max(Decimal.ZERO).min(net);
      }
      if (eligible.isZero() || capacity.isZero()) {
        rejected.push(makeReject("no_eligible_payment_or_subtotal"));
        continue;
      }
      const parts: { index: number; units: Decimal; entitlement: Decimal }[] = [];
      let ideal = Decimal.ZERO;
      for (const index of target) {
        const line = priced[index]!;
        const units = quota === null ? line.qty : line.qty.min(quota);
        if (!units.isPositive()) break;
        const base = line.net.mul(units.div(line.qty));
        const entitlement = percent.isPositive()
          ? base.mul(percent.div(Decimal.HUNDRED))
          : d.kind === "payment"
            ? base
            : fixed.mul(units).min(base);
        if (entitlement.isPositive()) {
          parts.push({ index, units, entitlement });
          ideal = ideal.add(entitlement);
          if (quota !== null) quota = quota.sub(units);
        }
      }
      const ceiling = maxDiscount.isPositive() ? maxDiscount.quantize(grid, "floor") : null;
      const awardOn = (base: Decimal): Decimal => {
        const limit = percent.isPositive()
          ? base.mul(percent.div(Decimal.HUNDRED))
          : d.kind === "payment"
            ? fixed.min(base)
            : base;
        let rounded = ideal.min(limit).quantize(grid, "half_away_from_zero");
        if (ceiling !== null) rounded = rounded.min(ceiling);
        return rounded;
      };
      const fullAward = awardOn(capacity);
      const award = eligible.gte(capacity.sub(fullAward)) ? fullAward : awardOn(eligible);

      let cumulative = Decimal.ZERO;
      for (const part of parts) {
        const line = priced[part.index]!;
        cumulative = cumulative.add(part.entitlement);
        const cumulativeShare = cumulative.eq(ideal)
          ? award
          : award.mul(cumulative.div(ideal)).quantize(grid, "half_away_from_zero");
        const amount = cumulativeShare.sub(discount).min(line.net);
        if (!amount.isPositive()) continue;
        line.net = line.net.sub(amount);
        line.discount = line.discount.add(amount);
        discount = discount.add(amount);
        used = used.add(part.units);
        if (!wholeOrder) claimed.add(line.product_id);
      }
    }

    if (used.isZero()) {
      rejected.push(makeReject("no_reward"));
      continue;
    }
    totalDiscount = totalDiscount.add(discount);
    total = total.sub(discount);
    applications.push({
      rule_id: d.id,
      campaign_id: d.campaign_id,
      name: d.name,
      version: rule.version,
      qty: used.toString(),
      discount: discount.toString(),
      uses_remaining: d.uses_limit > 0 ? d.uses_limit - rule.uses - 1 : null,
      qty_remaining: qtyLimit.isPositive() ? qtyLimit.sub(qtyUsed).sub(used).toString() : null,
    });
  }

  return {
    lines: priced,
    gifts,
    applications,
    rejected,
    total: total.normalize(),
    discount: totalDiscount.normalize(),
    codeRequiresOnline,
  };
}

/**
 * Quote a cart offline against a frozen `StoredCatalog`, verifying offline cash eligibility.
 */
export function quoteOffline(catalog: StoredCatalog, cart: CartPayloadInput): OfflineQuoteResult {
  const blockers: string[] = [];
  const productsById = new Map<number, CatalogProduct>();
  for (const p of catalog.products) productsById.set(p.product_id, p);
  const giftsById = new Map<number, CatalogProduct>();
  for (const g of catalog.gift_products) giftsById.set(g.product_id, g);
  const methodsById = new Map<number, CatalogPaymentMethod>();
  for (const m of catalog.payment_methods) methodsById.set(m.id, m);

  if (cart.invoice) {
    blockers.push("Issuing a new customer invoice requires an online connection.");
  }

  const promoPayments: { method: string; amount: Decimal }[] = [];
  for (const p of cart.payments) {
    const method = methodsById.get(p.method_id);
    if (!method) {
      blockers.push(`Payment method ${p.method_id} is missing from the offline catalog.`);
      continue;
    }
    if (method.kind === "voucher" || p.voucher_id !== undefined) {
      blockers.push("Voucher payments require an online connection.");
    } else if (method.kind !== "cash") {
      blockers.push(`Offline mode supports cash payments only (${method.name} requires connection).`);
    }
    promoPayments.push({ method: method.code, amount: Decimal.parse(p.amount) });
  }

  const rounding = Decimal.parse(catalog.rounding);
  const inputs: { key: string; product_id: number; qty: Decimal; unit_price: Decimal; product: CatalogProduct }[] = [];
  const bundles = new Map<string, ResolvedBundle>();
  let postingCount = 0;
  for (const l of cart.lines) {
    const product = productsById.get(l.product_id);
    if (!product) {
      throw new Error(`Product ${l.product_id} is missing from the offline catalog.`);
    }
    const qty = Decimal.parse(l.qty);
    // A catalog from before this field existed comes from a unit with the shipped two decimals.
    const digits = product.qty_decimals ?? 2;
    if (qty.normalize().scale > digits)
      blockers.push(`Enter the quantity of ${product.name} with at most ${digits} decimals.`);
    if (product.tracking === "lot" || product.tracking === "serial")
      blockers.push(`Verify the availability of ${product.name} online before accepting payment.`);
    const bundle = resolveBundle(product, qty, l.key, l.bundle);
    if (bundle) bundles.set(l.key, bundle);
    postingCount += bundle && !bundle.stocked ? bundle.parts.length : 1;
    if (postingCount > 512) throw new Error("The receipt exceeds 512 allocated items.");
    const unit = bundle?.unit ?? frozenUnitPrice(product, qty);
    inputs.push({ key: l.key, product_id: l.product_id, qty, unit_price: unit, product });
  }

  const code = (cart.code ?? "").trim();
  const promo = evaluatePromotions(
    inputs,
    promoPayments,
    catalog.promotion.rules,
    {
      rounding,
      member: cart.member_id !== undefined && cart.member_id !== null,
      offline: true,
      code,
    },
  );

  // If the user typed a promo code that isn't recognized in offline rules or needs online quota,
  // hold cash acceptance until online or the user removes the code.
  const matchedAnyOfflineCodeRule =
    code === "" ||
    catalog.promotion.rules.some(r => r.definition.code === code && r.definition.uses_limit === 0 && Decimal.parse(r.definition.quantity_limit).isZero());
  const codeRequiresOnline = promo.codeRequiresOnline || (code !== "" && !matchedAnyOfflineCodeRule);
  if (codeRequiresOnline) {
    blockers.push("The promotion code requires an online connection to verify eligibility.");
  }

  const quotedLines: QuotedLine[] = [];
  let grandTotal = Decimal.ZERO;
  let grandTax = Decimal.ZERO;
  let grandDiscount = Decimal.ZERO;

  for (let i = 0; i < promo.lines.length; i++) {
    const pl = promo.lines[i]!;
    const src = inputs[i]!;
    const bundle = bundles.get(pl.key);
    const weights = bundle?.parts.map(p => p.weight) ?? [];
    const paid = bundle && !bundle.stocked ? allocate(pl.net, weights, rounding) : [];
    const discounts = bundle && !bundle.stocked ? allocate(pl.discount, weights, rounding) : [];
    const rows =
      bundle && !bundle.stocked
        ? bundle.parts.map((part, n) => ({
            product: part.item,
            key: `kit:${pl.key}:${n}`,
            qty: part.units.mul(src.qty),
            net: paid[n]!,
            discount: discounts[n]!,
            unit: paid[n]!.add(discounts[n]!).div(part.units.mul(src.qty)),
          }))
        : [
            {
              product: src.product,
              key: pl.key,
              qty: src.qty,
              net: pl.net,
              discount: pl.discount,
              unit: src.unit_price,
            },
          ];
    for (const row of rows) {
      const taxed = computeLineTaxes(row.product.taxes, row.net.div(row.qty), row.qty, rounding);
      grandTotal = grandTotal.add(taxed.total);
      grandTax = grandTax.add(taxed.tax);
      grandDiscount = grandDiscount.add(row.discount);
      quotedLines.push({
        key: row.key,
        product_id: row.product.product_id,
        name: row.product.name,
        uom_id: row.product.uom_id,
        qty: row.qty.toString(),
        unit_price: row.unit.toString(),
        discount: row.discount.toString(),
        net: taxed.net.toString(),
        tax: taxed.tax.toString(),
        total: taxed.total.toString(),
        is_gift: false,
        barcode: row.product.barcode,
        storable: row.product.storable,
        ...(bundle ? { bundle_group: bundle.group } : {}),
      });
    }
  }

  for (let i = 0; i < promo.gifts.length; i++) {
    const gift = promo.gifts[i]!;
    const prod = productsById.get(gift.product_id) ?? giftsById.get(gift.product_id);
    if (!prod) {
      throw new Error(`Gift product ${gift.product_id} is missing from the offline catalog.`);
    }
    quotedLines.push({
      key: `gift:${i}`,
      product_id: prod.product_id,
      name: prod.name,
      uom_id: prod.uom_id,
      qty: gift.qty.toString(),
      unit_price: "0",
      discount: "0",
      net: "0",
      tax: "0",
      total: "0",
      is_gift: true,
      barcode: prod.barcode,
      storable: prod.storable,
    });
  }

  const available = new Map<number, string>();
  const demand = new Map<number, Decimal>();
  for (const src of inputs) {
    const b = bundles.get(src.key);
    if (b?.stocked && src.product.bundle?.bundle_free_qty !== undefined)
      available.set(src.product_id, src.product.bundle.bundle_free_qty);
    if (b && !b.stocked)
      for (const part of b.parts) {
        if (part.item.bundle_free_qty !== undefined)
          available.set(part.item.product_id, part.item.bundle_free_qty);
      }
  }
  for (const item of quotedLines) {
    demand.set(item.product_id, (demand.get(item.product_id) ?? Decimal.ZERO).add(Decimal.parse(item.qty)));
  }
  for (const [productId, free] of available) {
    if (demand.get(productId)!.gt(Decimal.parse(free)))
      blockers.push(
        `Insufficient stock for ${quotedLines.find(line => line.product_id === productId)?.name} in the downloaded register catalog (${free} available).`,
      );
  }
  if (quotedLines.length > 512) throw new Error("The receipt exceeds 512 allocated items.");
  let cashRounding: string | undefined;
  if (catalog.cash_rule && cart.payments.length && cart.payments.every(p => methodsById.get(p.method_id)?.kind === "cash")) {
    const due = cashTotal(grandTotal, catalog.cash_rule);
    if (grandTotal.isPositive() && due.isZero()) blockers.push("The rounded cash amount is zero. Combine items.");
    const step = Decimal.parse(catalog.cash_rule.step);
    if (cart.payments.some(p => !Decimal.parse(p.amount).isMultipleOf(step))) {
      blockers.push("Use cash amounts that are multiples of the cash rounding step.");
    }
    cashRounding = due.sub(grandTotal).toString();
  }
  const quote: QuoteResponse = {
    version: 1,
    business_date: catalog.business_date,
    rounding: catalog.rounding,
    ...(catalog.cash_rule ? { cash_rule: catalog.cash_rule } : {}),
    ...(cashRounding !== undefined ? { cash_rounding: cashRounding } : {}),
    partner_id: cart.partner_id ?? null,
    lines: quotedLines,
    total: grandTotal.toString(),
    tax: grandTax.toString(),
    discount: grandDiscount.toString(),
    promotion: {
      applications: promo.applications,
      rejected: promo.rejected,
      total: promo.total.toString(),
      discount: promo.discount.toString(),
    },
  };

  return {
    quote,
    offlineEligible: blockers.length === 0,
    blockers,
    codeRequiresOnline,
  };
}
