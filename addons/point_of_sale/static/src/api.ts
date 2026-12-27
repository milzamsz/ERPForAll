/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/**
 * Typed JSON-2 client wrapper for `point_of_sale` and `membership` operations.
 * All write methods explicitly set `{ write: true }` and support RFC 9562 `idempotencyKey`.
 */
import { newRequestId, type RpcClient } from "@erpforall/client";
import {
  asArray,
  asNonEmptyString,
  asObject,
  asOptionalId,
  asPositiveId,
  decodeCatalogResponse,
  decodeQuoteResponse,
  decodeReceiptResponse,
  decodeRegisterEventsResponse,
  decodeSubmitResponse,
  encodeCartPayload,
  encodeRefundPayload,
  type CartPayloadInput,
  type CatalogResponse,
  type QuoteResponse,
  type ReceiptResponse,
  type RefundPayloadInput,
  type RegisterEventsResponse,
  type SubmitResponse,
} from "./wire.js";

export interface IssuedVoucher {
  readonly name: string;
  readonly code: string;
  readonly value: string;
  readonly expires: string;
}

export interface PosRegisterRecord {
  readonly id: number;
  readonly name: string;
  readonly code: string;
  readonly company_id: [number, string];
  readonly currency_id: [number, string];
  readonly membership_program_id: [number, string] | null;
  readonly cash_tolerance: string;
  readonly shift_status: string;
  readonly shift_cashier_id: [number, string] | null;
  readonly shift_sales: string;
  readonly shift_refunds: string;
  readonly last_variance: string;
}

export interface PosSessionRecord {
  readonly id: number;
  readonly name: string;
  readonly config_id: [number, string];
  readonly company_id: [number, string];
  readonly cashier_id: [number, string];
  readonly currency_id: [number, string];
  readonly state: "scheduled" | "open" | "closed" | "cancelled";
  readonly starts_at: string;
  readonly ends_at: string;
  readonly opening_cash: string;
  readonly expected_opening: string;
  readonly counted_cash: string;
  readonly expected_cash: string;
  readonly cash_difference: string;
  readonly sales: string;
  readonly refunds: string;
  readonly closing_note: string;
  readonly closing_journal_id: [number, string] | null;
  readonly earlier_entry_ids: readonly number[];
}

export interface PosCashEventRecord {
  readonly id: number;
  readonly name: string;
  readonly amount: string;
  readonly user_id: [number, string];
}

export interface PosOrderSummary {
  readonly id: number;
  readonly name: string;
  readonly key: string;
  readonly session_id: [number, string];
  readonly partner_id: [number, string] | null;
  readonly member_id: [number, string] | null;
  readonly state: "paid" | "refund" | "review";
  readonly business_date: string;
  readonly total: string;
  readonly tax: string;
  readonly discount: string;
  readonly change: string;
  readonly original_id: [number, string] | null;
  readonly settlement_session_id: [number, string] | null;
}

export interface PosOrderLineRecord {
  readonly id: number;
  readonly key: string;
  readonly name: string;
  readonly product_id: [number, string];
  readonly qty: string;
  readonly returned_qty: string;
  readonly unit_price: string;
  readonly total: string;
  readonly is_gift: boolean;
}

export interface MemberCardRecord {
  readonly id: number;
  readonly name: string;
  readonly phone: string;
  readonly partner_id: [number, string];
  readonly program_id: [number, string];
  readonly balance: string;
  readonly active: boolean;
}

export interface MembershipRewardRecord {
  readonly id: number;
  readonly name: string;
  readonly kind: string;
  readonly points_cost: number;
  readonly quota: number;
  readonly consumed: number;
}

export interface PartnerSummary {
  readonly id: number;
  readonly name: string;
  readonly phone: string;
  readonly email: string;
}

function m2o(raw: unknown): [number, string] | null {
  if (!Array.isArray(raw) || raw.length !== 2) return null;
  const id = raw[0];
  const label = raw[1];
  if (typeof id !== "number" || !Number.isSafeInteger(id) || id <= 0 || typeof label !== "string") return null;
  return [id, label];
}

function requiredM2o(raw: unknown, label: string): [number, string] {
  const value = m2o(raw);
  if (!value) throw new Error(`Missing relation ${label}.`);
  return value;
}

function numStr(raw: unknown): string {
  if (typeof raw === "string" && raw.trim() !== "") return raw;
  if (typeof raw === "number" && Number.isFinite(raw)) return String(raw);
  return "0";
}

function strOrEmpty(raw: unknown): string {
  return typeof raw === "string" ? raw : "";
}

function shiftState(raw: unknown): PosSessionRecord["state"] {
  if (raw === "scheduled" || raw === "open" || raw === "closed" || raw === "cancelled") return raw;
  throw new Error(`Invalid pos.session state "${strOrEmpty(raw)}".`);
}

const SESSION_FIELDS = [
  "id", "name", "config_id", "company_id", "cashier_id", "currency_id", "state",
  "starts_at", "ends_at", "opening_cash", "expected_opening", "counted_cash", "expected_cash",
  "cash_difference", "sales", "refunds", "closing_note", "closing_journal_id", "earlier_entry_ids",
];

function sessionRecord(raw: unknown, path: string): PosSessionRecord {
  const r = asObject(raw, path);
  return {
    id: asPositiveId(r["id"], `${path}.id`),
    name: asNonEmptyString(r["name"], `${path}.name`),
    config_id: requiredM2o(r["config_id"], `${path}.config_id`),
    company_id: requiredM2o(r["company_id"], `${path}.company_id`),
    cashier_id: requiredM2o(r["cashier_id"], `${path}.cashier_id`),
    currency_id: requiredM2o(r["currency_id"], `${path}.currency_id`),
    state: shiftState(r["state"]),
    starts_at: strOrEmpty(r["starts_at"]),
    ends_at: strOrEmpty(r["ends_at"]),
    opening_cash: numStr(r["opening_cash"]),
    expected_opening: numStr(r["expected_opening"]),
    counted_cash: numStr(r["counted_cash"]),
    expected_cash: numStr(r["expected_cash"]),
    cash_difference: numStr(r["cash_difference"]),
    sales: numStr(r["sales"]),
    refunds: numStr(r["refunds"]),
    closing_note: strOrEmpty(r["closing_note"]),
    closing_journal_id: m2o(r["closing_journal_id"]),
    earlier_entry_ids: asArray(r["earlier_entry_ids"] ?? [], `${path}.earlier_entry_ids`, 366)
      .map(id => asPositiveId(id, `${path}.earlier_entry_ids`)),
  };
}

const SESSION_PAGE_SIZE = 50;

export class PosApi {
  constructor(
    private readonly rpc: RpcClient,
    private readonly baseContext: Readonly<Record<string, unknown>>,
  ) {}

  private ctx(companyId?: number): Record<string, unknown> {
    if (companyId !== undefined) {
      return { ...this.baseContext, allowed_company_ids: [companyId] };
    }
    return { ...this.baseContext };
  }

  async listRegisters(companyId?: number, signal?: AbortSignal): Promise<PosRegisterRecord[]> {
    const domain: unknown[][] = [["active", "=", true]];
    if (companyId !== undefined) domain.push(["company_id", "=", companyId]);
    const raw = await this.rpc.call(
      "pos.config",
      "search_read",
      {
        domain,
        fields: [
          "id", "name", "code", "company_id", "currency_id", "membership_program_id",
          "cash_tolerance", "shift_status", "shift_cashier_id", "shift_sales", "shift_refunds", "last_variance",
        ],
        order: "name asc, id asc",
        limit: 100,
        context: this.ctx(companyId),
      },
      { ...(signal ? { signal } : {}) },
    );
    return asArray(raw, "pos.config", 200).map((item, i) => {
      const r = asObject(item, `pos.config[${i}]`);
      return {
        id: asPositiveId(r["id"], `pos.config[${i}].id`),
        name: asNonEmptyString(r["name"], `pos.config[${i}].name`),
        code: asNonEmptyString(r["code"], `pos.config[${i}].code`),
        company_id: requiredM2o(r["company_id"], `pos.config[${i}].company_id`),
        currency_id: requiredM2o(r["currency_id"], `pos.config[${i}].currency_id`),
        membership_program_id: m2o(r["membership_program_id"]),
        cash_tolerance: numStr(r["cash_tolerance"]),
        shift_status: strOrEmpty(r["shift_status"]) || "No shift",
        shift_cashier_id: m2o(r["shift_cashier_id"]),
        shift_sales: numStr(r["shift_sales"]),
        shift_refunds: numStr(r["shift_refunds"]),
        last_variance: numStr(r["last_variance"]),
      };
    });
  }

  async listSessions(configId: number, companyId: number, signal?: AbortSignal): Promise<PosSessionRecord[]> {
    return this.searchSessions(configId, companyId, signal);
  }

  async listTerminalSessions(configId: number, companyId: number, cashierId?: number): Promise<PosSessionRecord[]> {
    const recent = await this.searchSessions(configId, companyId, undefined, cashierId);
    if (recent.length < SESSION_PAGE_SIZE) return recent;
    // A long history or future schedule may push the live shift off the page of recent shifts.
    // Keep recent closed shifts as well, since they can still have local replay entries.
    const current = await this.searchSessions(configId, companyId, undefined, cashierId, true);
    return [...new Map([...current, ...recent].map(shift => [shift.id, shift])).values()];
  }

  private async searchSessions(configId: number, companyId: number, signal?: AbortSignal, cashierId?: number, activeOnly = false): Promise<PosSessionRecord[]> {
    const domain: unknown[][] = [["config_id", "=", configId]];
    if (cashierId !== undefined) domain.push(["cashier_id", "=", cashierId]);
    if (activeOnly) domain.push(["state", "in", ["open", "scheduled"]]);
    const raw = await this.rpc.call(
      "pos.session",
      "search_read",
      {
        domain,
        fields: SESSION_FIELDS,
        order: activeOnly ? "state asc, starts_at asc, id asc" : "starts_at desc, id desc",
        limit: SESSION_PAGE_SIZE,
        context: this.ctx(companyId),
      },
      { ...(signal ? { signal } : {}) },
    );
    return asArray(raw, "pos.session", 100).map((item, i) => sessionRecord(item, `pos.session[${i}]`));
  }

  async readSession(sessionId: number, companyId: number, signal?: AbortSignal): Promise<PosSessionRecord> {
    const raw = await this.rpc.call(
      "pos.session",
      "read",
      {
        ids: [sessionId],
        fields: SESSION_FIELDS,
        context: this.ctx(companyId),
      },
      { ...(signal ? { signal } : {}) },
    );
    const rows = asArray(raw, "pos.session.read", 1);
    if (rows.length === 0) throw new Error(`Shift ${sessionId} not found.`);
    return sessionRecord(rows[0], "pos.session");
  }

  async openSession(
    sessionId: number,
    companyId: number,
    counted: string,
    reason: string,
    idempotencyKey = newRequestId(),
  ): Promise<PosSessionRecord> {
    await this.rpc.call(
      "pos.session",
      "open_v1",
      { ids: [sessionId], counted, reason, context: this.ctx(companyId) },
      { write: true, idempotencyKey },
    );
    return this.readSession(sessionId, companyId);
  }

  async loadCatalog(sessionId: number, companyId: number, previousId?: number | null): Promise<CatalogResponse> {
    const raw = previousId
      ? await this.rpc.call(
          "pos.session",
          "catalog_changes_v1",
          { ids: [sessionId], previous_id: previousId, context: this.ctx(companyId) },
          { write: true },
        )
      : await this.rpc.call(
          "pos.session",
          "catalog_v1",
          { ids: [sessionId], context: this.ctx(companyId) },
          { write: true },
        );
    return decodeCatalogResponse(raw);
  }

  async loadBundleCatalog(sessionId: number, companyId: number, previousId?: number | null): Promise<CatalogResponse> {
    const raw = await this.rpc.call(
      "pos.session",
      "catalog_v2",
      { ids: [sessionId], previous_id: previousId ?? null, context: this.ctx(companyId) },
      { write: true },
    );
    return decodeCatalogResponse(raw);
  }

  async quote(
    sessionId: number,
    companyId: number,
    cart: CartPayloadInput,
    signal?: AbortSignal,
  ): Promise<QuoteResponse> {
    const payload = encodeCartPayload(cart);
    const raw = await this.rpc.call(
      "pos.session",
      "quote_v1",
      { ids: [sessionId], payload, context: this.ctx(companyId) },
      { ...(signal ? { signal } : {}) },
    );
    return decodeQuoteResponse(raw);
  }

  async readReceipt(orderId: number, companyId: number, signal?: AbortSignal): Promise<ReceiptResponse> {
    const raw = await this.rpc.call(
      "pos.order",
      "receipt_v1",
      { ids: [orderId], context: this.ctx(companyId) },
      { ...(signal ? { signal } : {}) },
    );
    return decodeReceiptResponse(raw);
  }

  async recordCashMovement(
    sessionId: number,
    companyId: number,
    delta: string,
    reason: string,
    idempotencyKey = newRequestId(),
  ): Promise<number> {
    const raw = await this.rpc.call(
      "pos.session",
      "cash_movement_v1",
      { ids: [sessionId], reason, delta, context: this.ctx(companyId) },
      { write: true, idempotencyKey },
    );
    return asPositiveId(raw, "cash_movement_v1");
  }

  async listCashEvents(sessionId: number, companyId: number): Promise<PosCashEventRecord[]> {
    const raw = await this.rpc.call("pos.cash.event", "search_read", {
      domain: [["session_id", "=", sessionId]],
      fields: ["id", "name", "amount", "user_id"],
      order: "id desc",
      limit: 100,
      context: this.ctx(companyId),
    });
    return asArray(raw, "pos.cash.event", 100).map((item, i) => {
      const r = asObject(item, `pos.cash.event[${i}]`);
      return {
        id: asPositiveId(r["id"], `pos.cash.event[${i}].id`),
        name: strOrEmpty(r["name"]),
        amount: numStr(r["amount"]),
        user_id: requiredM2o(r["user_id"], `pos.cash.event[${i}].user_id`),
      };
    });
  }

  /** What the drawer of an open shift must hold. ERP answers a Retail Manager only. */
  async expectedCash(sessionId: number, companyId: number): Promise<string> {
    return numStr(await this.rpc.call(
      "pos.session", "expected_cash_v1", { ids: [sessionId], context: this.ctx(companyId) },
    ));
  }

  async closeSession(
    sessionId: number,
    companyId: number,
    counted: string,
    note: string,
    idempotencyKey = newRequestId(),
  ): Promise<PosSessionRecord> {
    await this.rpc.call(
      "pos.session",
      "close_v1",
      { ids: [sessionId], counted, note, context: this.ctx(companyId) },
      { write: true, idempotencyKey },
    );
    return this.readSession(sessionId, companyId);
  }

  async listOrders(
    companyId: number,
    options: { state?: "paid" | "refund" | "review"; query?: string; limit?: number } = {},
  ): Promise<PosOrderSummary[]> {
    const domain: unknown[][] = [["company_id", "=", companyId]];
    if (options.state !== undefined) domain.push(["state", "=", options.state]);
    if (options.query && options.query.trim()) domain.push(["name", "ilike", options.query.trim()]);
    const raw = await this.rpc.call("pos.order", "search_read", {
      domain,
      fields: [
        "id", "name", "key", "session_id", "partner_id", "member_id",
        "state", "business_date", "total", "tax", "discount", "change",
        "original_id", "settlement_session_id",
      ],
      order: "id desc",
      limit: options.limit ?? 30,
      context: this.ctx(companyId),
    });
    return asArray(raw, "pos.order", 100).map((item, i) => {
      const r = asObject(item, `pos.order[${i}]`);
      const st = strOrEmpty(r["state"]);
      if (st !== "paid" && st !== "refund" && st !== "review") throw new Error(`Invalid pos.order state "${st}".`);
      return {
        id: asPositiveId(r["id"], `pos.order[${i}].id`),
        name: asNonEmptyString(r["name"], `pos.order[${i}].name`),
        key: strOrEmpty(r["key"]),
        session_id: requiredM2o(r["session_id"], `pos.order[${i}].session_id`),
        partner_id: m2o(r["partner_id"]),
        member_id: m2o(r["member_id"]),
        state: st,
        business_date: strOrEmpty(r["business_date"]),
        total: numStr(r["total"]),
        tax: numStr(r["tax"]),
        discount: numStr(r["discount"]),
        change: numStr(r["change"]),
        original_id: m2o(r["original_id"]),
        settlement_session_id: m2o(r["settlement_session_id"]),
      };
    });
  }

  async listOrderLines(orderId: number, companyId: number): Promise<PosOrderLineRecord[]> {
    const raw = await this.rpc.call("pos.order.line", "search_read", {
      domain: [["order_id", "=", orderId]],
      fields: ["id", "key", "name", "product_id", "qty", "returned_qty", "unit_price", "total", "is_gift"],
      order: "id asc",
      limit: 512,
      context: this.ctx(companyId),
    });
    return asArray(raw, "pos.order.line", 512).map((item, i) => {
      const r = asObject(item, `pos.order.line[${i}]`);
      return {
        id: asPositiveId(r["id"], `pos.order.line[${i}].id`),
        key: strOrEmpty(r["key"]),
        name: strOrEmpty(r["name"]),
        product_id: requiredM2o(r["product_id"], `pos.order.line[${i}].product_id`),
        qty: numStr(r["qty"]),
        returned_qty: numStr(r["returned_qty"]),
        unit_price: numStr(r["unit_price"]),
        total: numStr(r["total"]),
        is_gift: Boolean(r["is_gift"]),
      };
    });
  }

  async submitRefund(
    originalOrderId: number,
    companyId: number,
    input: RefundPayloadInput,
    idempotencyKey = newRequestId(),
  ): Promise<SubmitResponse> {
    const payload = encodeRefundPayload(input);
    const raw = await this.rpc.call(
      "pos.order",
      "refund_v1",
      { ids: [originalOrderId], payload, context: this.ctx(companyId) },
      { write: true, idempotencyKey },
    );
    return decodeSubmitResponse(raw);
  }

  async acceptLateReceipt(
    orderId: number,
    targetSessionId: number,
    companyId: number,
    idempotencyKey = newRequestId(),
  ): Promise<SubmitResponse> {
    const raw = await this.rpc.call(
      "pos.order",
      "accept_late_v1",
      { ids: [orderId], session_id: targetSessionId, context: this.ctx(companyId) },
      { write: true, idempotencyKey },
    );
    return decodeSubmitResponse(raw);
  }

  async searchMemberCards(
    query: string,
    programId: number | null,
    companyId: number,
  ): Promise<MemberCardRecord[]> {
    const trimmed = query.trim();
    const domain: unknown[] = [["active", "=", true]];
    if (programId !== null) domain.push(["program_id", "=", programId]);
    if (trimmed) {
      domain.push("|", ["name", "ilike", trimmed], ["phone", "ilike", trimmed]);
    }
    const raw = await this.rpc.call("membership.card", "search_read", {
      domain,
      fields: ["id", "name", "phone", "partner_id", "program_id", "balance", "active"],
      limit: 12,
      context: this.ctx(companyId),
    });
    return asArray(raw, "membership.card", 50).map((item, i) => {
      const r = asObject(item, `membership.card[${i}]`);
      return {
        id: asPositiveId(r["id"], `membership.card[${i}].id`),
        name: strOrEmpty(r["name"]),
        phone: strOrEmpty(r["phone"]),
        partner_id: requiredM2o(r["partner_id"], `membership.card[${i}].partner_id`),
        program_id: requiredM2o(r["program_id"], `membership.card[${i}].program_id`),
        balance: numStr(r["balance"]),
        active: Boolean(r["active"] ?? true),
      };
    });
  }

  async refreshMemberBalance(cardId: number, companyId: number): Promise<string> {
    const raw = await this.rpc.call(
      "membership.card",
      "refresh_balance_v1",
      { ids: [cardId], context: this.ctx(companyId) },
      { write: true },
    );
    return numStr(raw);
  }

  async listProgramRewards(programId: number, companyId: number): Promise<MembershipRewardRecord[]> {
    const raw = await this.rpc.call("membership.reward", "search_read", {
      domain: [
        ["program_id", "=", programId],
        ["active", "=", true],
      ],
      fields: ["id", "name", "kind", "points_cost", "quota", "consumed"],
      limit: 50,
      context: this.ctx(companyId),
    });
    return asArray(raw, "membership.reward", 50).map((item, i) => {
      const r = asObject(item, `membership.reward[${i}]`);
      return {
        id: asPositiveId(r["id"], `membership.reward[${i}].id`),
        name: strOrEmpty(r["name"]),
        kind: strOrEmpty(r["kind"]),
        points_cost: Number(r["points_cost"] ?? 0),
        quota: Number(r["quota"] ?? 0),
        consumed: Number(r["consumed"] ?? 0),
      };
    });
  }

  async redeemVoucherPoints(
    cardId: number,
    companyId: number,
    reference: string,
    points: number,
    idempotencyKey = newRequestId(),
  ): Promise<number> {
    const raw = await this.rpc.call(
      "membership.card",
      "redeem_voucher_v1",
      { ids: [cardId], reference, points, context: this.ctx(companyId) },
      { write: true, idempotencyKey },
    );
    return asPositiveId(raw, "redeem_voucher_v1");
  }

  /** The voucher that a redemption issued. Its code is readable for member services only. */
  async readIssuedVoucher(entryId: number, companyId: number): Promise<IssuedVoucher> {
    const context = this.ctx(companyId);
    const entries = await this.rpc.call("membership.entry", "read", { ids: [entryId], fields: ["voucher_id"], context });
    const entry = asObject(asArray(entries, "membership.entry.read", 1)[0], `membership.entry(${entryId})`);
    const [voucherId] = requiredM2o(entry["voucher_id"], "membership.entry.voucher_id");
    const vouchers = await this.rpc.call("membership.voucher", "read", {
      ids: [voucherId], fields: ["name", "bearer_code", "issued", "expires"], context,
    });
    const voucher = asObject(asArray(vouchers, "membership.voucher.read", 1)[0], `membership.voucher(${voucherId})`);
    return {
      name: strOrEmpty(voucher["name"]),
      code: asNonEmptyString(voucher["bearer_code"], "membership.voucher.bearer_code"),
      value: numStr(voucher["issued"]),
      expires: strOrEmpty(voucher["expires"]),
    };
  }

  async redeemReward(
    cardId: number,
    companyId: number,
    reference: string,
    rewardId: number,
    quantity: number,
    idempotencyKey = newRequestId(),
  ): Promise<number> {
    const raw = await this.rpc.call(
      "membership.card",
      "redeem_reward_v1",
      { ids: [cardId], reference, reward_id: rewardId, quantity, context: this.ctx(companyId) },
      { write: true, idempotencyKey },
    );
    return asPositiveId(raw, "redeem_reward_v1");
  }

  async reserveVoucher(
    code: string,
    reference: string,
    amount: string,
    companyId: number,
    idempotencyKey = newRequestId(),
  ): Promise<number> {
    const raw = await this.rpc.call(
      "membership.voucher",
      "reserve_v1",
      { code, reference, amount, context: this.ctx(companyId) },
      { write: true, idempotencyKey },
    );
    return asPositiveId(raw, "reserve_v1");
  }

  async releaseVoucher(voucherId: number, reference: string, companyId: number): Promise<void> {
    await this.rpc.call(
      "membership.voucher",
      "release_v1",
      { ids: [voucherId], reference, context: this.ctx(companyId) },
      { write: true },
    );
  }

  async searchPartners(query: string, companyId: number): Promise<PartnerSummary[]> {
    const trimmed = query.trim();
    const domain: unknown[] = trimmed
      ? ["|", ["name", "ilike", trimmed], ["phone", "ilike", trimmed]]
      : [];
    const raw = await this.rpc.call("res.partner", "search_read", {
      domain,
      fields: ["id", "name", "phone", "email"],
      limit: 12,
      context: this.ctx(companyId),
    });
    return asArray(raw, "res.partner", 50).map((item, i) => {
      const r = asObject(item, `res.partner[${i}]`);
      return {
        id: asPositiveId(r["id"], `res.partner[${i}].id`),
        name: strOrEmpty(r["name"]),
        phone: strOrEmpty(r["phone"]),
        email: strOrEmpty(r["email"]),
      };
    });
  }

  async readCurrencySymbol(currencyId: number, companyId: number): Promise<{ symbol: string; position: "before" | "after" }> {
    const raw = await this.rpc.call("res.currency", "read", {
      ids: [currencyId],
      fields: ["symbol", "position"],
      context: this.ctx(companyId),
    });
    const rows = asArray(raw, "res.currency.read", 1);
    const row = asObject(rows[0], `res.currency(${currencyId})`);
    const symbol = asNonEmptyString(row["symbol"], "res.currency.symbol");
    const position = row["position"];
    if (position !== "before" && position !== "after") throw new Error("Invalid res.currency.position.");
    return { symbol, position };
  }

  async pollRegisterEvents(
    configId: number,
    companyId: number,
    after: number,
    limit = 50,
    signal?: AbortSignal,
  ): Promise<RegisterEventsResponse> {
    const raw = await this.rpc.call(
      "pos.config",
      "events_v1",
      { ids: [configId], after, limit, context: this.ctx(companyId) },
      { background: true, ...(signal ? { signal } : {}) },
    );
    return decodeRegisterEventsResponse(raw);
  }

  async countOpenRestaurantChecks(sessionId: number, companyId: number): Promise<number> {
    try {
      const raw = await this.rpc.call("pos.restaurant.check", "search_count", {
        domain: [
          ["session_id", "=", sessionId],
          "|",
          ["state", "=", "open"],
          ["state", "=", "paid"],
        ],
        context: this.ctx(companyId),
      });
      return typeof raw === "number" && Number.isSafeInteger(raw) && raw >= 0 ? raw : 0;
    } catch {
      return 0;
    }
  }

  async readProgramEarnMeta(programId: number, companyId: number): Promise<{ earn_step: string; point_value: string } | null> {
    try {
      const raw = await this.rpc.call("membership.program", "read", {
        ids: [programId],
        fields: ["earn_step", "point_value"],
        context: this.ctx(companyId),
      });
      const rows = asArray(raw, "membership.program.read", 1);
      if (rows.length !== 1) return null;
      const r = asObject(rows[0], "membership.program");
      return {
        earn_step: numStr(r["earn_step"]),
        point_value: numStr(r["point_value"]),
      };
    } catch {
      return null;
    }
  }
}

export function readOptionalParamId(params: Readonly<Record<string, unknown>>, key: string): number | null {
  return asOptionalId(params[key], `params.${key}`);
}
