/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/**
 * Typed JSON-2 API adapter for `pos_restaurant` floor, table, check, kitchen ticket, and split-bill operations.
 */
import { newRequestId, type RpcClient } from "@erpforall/client";
import {
  asArray,
  asInt,
  asNonEmptyString,
  asObject,
  asPositiveId,
  decodeCatalogResponse,
  decodeRestaurantAddItemResponse,
  decodeRestaurantCheckoutResponse,
  decodeRestaurantOpenCheckResponse,
  decodeRestaurantQuoteBillsResponse,
  decodeRestaurantSendCourseResponse,
  encodeRestaurantCheckoutOptions,
  encodeRestaurantItem,
  encodeRestaurantSplit,
  type CatalogResponse,
  type RestaurantAddItemResponse,
  type RestaurantCheckoutOptions,
  type RestaurantCheckoutResponse,
  type RestaurantItemInput,
  type RestaurantOpenCheckResponse,
  type RestaurantQuoteBillsResponse,
  type RestaurantSendCourseResponse,
  type RestaurantSplitPlan,
} from "../../../point_of_sale/static/src/wire.js";

/** The open shift as every waiter may see it, without its cash figures. */
export interface RestaurantShift {
  readonly id: number;
  readonly name: string;
  readonly cashier_id: [number, string];
}

/** A scheduled shift that can take over open checks. */
export interface HandoverShift {
  readonly id: number;
  readonly name: string;
  readonly cashier: string;
  readonly starts_at: string;
}

export interface RestaurantFloor {
  readonly id: number;
  readonly name: string;
  readonly config_id: [number, string];
  readonly sequence: number;
  readonly layout: string;
}

export interface RestaurantTable {
  readonly id: number;
  readonly name: string;
  readonly floor_id: [number, string];
  readonly seats: number;
}

export interface RestaurantStation {
  readonly id: number;
  readonly name: string;
  readonly config_id: [number, string];
}

export interface RestaurantCheck {
  readonly id: number;
  readonly name: string;
  readonly session_id: [number, string];
  readonly config_id: [number, string];
  readonly table_id: [number, string] | null;
  readonly service_mode: "dine_in" | "takeaway";
  readonly guests: number;
  readonly revision: number;
  readonly state: "open" | "paid" | "closed" | "merged" | "cancelled";
  readonly order_id: [number, string] | null;
  readonly create_date: string;
}

export interface RestaurantLine {
  readonly id: number;
  readonly check_id: [number, string];
  readonly product_id: [number, string];
  readonly station_id: [number, string];
  readonly course: number;
  readonly qty: string;
  readonly note: string;
}

export interface RestaurantTicket {
  readonly id: number;
  readonly check_id: [number, string];
  readonly line_id: [number, string];
  readonly station_id: [number, string];
  readonly course: number;
  readonly qty: string;
  readonly cancelled_qty: string;
  readonly note: string;
  readonly state: "sent" | "ready" | "served" | "cancelled";
  readonly create_date: string;
}

function m2o(raw: unknown): [number, string] | null {
  if (!Array.isArray(raw) || raw.length !== 2) return null;
  const id = raw[0];
  const label = raw[1];
  if (typeof id !== "number" || !Number.isSafeInteger(id) || id <= 0 || typeof label !== "string") return null;
  return [id, label];
}

function requiredM2o(raw: unknown, label: string): [number, string] {
  const val = m2o(raw);
  if (!val) throw new Error(`Missing relation ${label}.`);
  return val;
}

function numStr(raw: unknown): string {
  if (typeof raw === "string" && raw.trim() !== "") return raw;
  if (typeof raw === "number" && Number.isFinite(raw)) return String(raw);
  return "0";
}

function str(raw: unknown): string {
  return typeof raw === "string" ? raw : "";
}

export class RestaurantApi {
  constructor(
    private readonly rpc: RpcClient,
    private readonly baseContext: Readonly<Record<string, unknown>>,
  ) {}

  private ctx(companyId: number): Record<string, unknown> {
    return { ...this.baseContext, allowed_company_ids: [companyId] };
  }

  /** The open shift of a register. The catalog comes along unless the device already shows that shift. */
  async diningShift(
    configId: number,
    companyId: number,
    knownSessionId: number | null,
    signal?: AbortSignal,
  ): Promise<{ shift: RestaurantShift | null; catalog: CatalogResponse | null }> {
    const raw = await this.rpc.call(
      "pos.config",
      "dining_shift_v1",
      { ids: [configId], known_session_id: knownSessionId, context: this.ctx(companyId) },
      { write: true, background: true, ...(signal ? { signal } : {}) },
    );
    const o = asObject(raw, "dining_shift_v1");
    if (!o["session"]) return { shift: null, catalog: null };
    const s = asObject(o["session"], "dining_shift_v1.session");
    return {
      shift: {
        id: asPositiveId(s["id"], "dining_shift_v1.session.id"),
        name: asNonEmptyString(s["name"], "dining_shift_v1.session.name"),
        cashier_id: requiredM2o(s["cashier_id"], "dining_shift_v1.session.cashier_id"),
      },
      catalog: o["catalog"] ? decodeCatalogResponse(o["catalog"]) : null,
    };
  }

  async listHandoverShifts(sessionId: number, companyId: number): Promise<HandoverShift[]> {
    const raw = await this.rpc.call("pos.session", "handover_shifts_v1", { ids: [sessionId], context: this.ctx(companyId) });
    return asArray(raw, "handover_shifts_v1", 20).map((row, i) => {
      const r = asObject(row, `shift[${i}]`);
      return {
        id: asPositiveId(r["id"], `shift[${i}].id`),
        name: asNonEmptyString(r["name"], `shift[${i}].name`),
        cashier: asNonEmptyString(r["cashier"], `shift[${i}].cashier`),
        starts_at: asNonEmptyString(r["starts_at"], `shift[${i}].starts_at`),
      };
    });
  }

  async handOverChecks(
    sessionId: number,
    companyId: number,
    targetSessionId: number,
    idempotencyKey = newRequestId(),
  ): Promise<number> {
    const raw = await this.rpc.call(
      "pos.session",
      "hand_over_checks_v1",
      { ids: [sessionId], target_session_id: targetSessionId, context: this.ctx(companyId) },
      { write: true, idempotencyKey },
    );
    return asPositiveId(raw, "hand_over_checks_v1");
  }

  async listFloors(configId: number, companyId: number, signal?: AbortSignal): Promise<RestaurantFloor[]> {
    const raw = await this.rpc.call(
      "pos.restaurant.floor",
      "search_read",
      {
        domain: [["config_id", "=", configId]],
        fields: ["id", "name", "config_id", "sequence", "table_layout"],
        order: "sequence asc, name asc",
        limit: 100,
        context: this.ctx(companyId),
      },
      { background: true, ...(signal ? { signal } : {}) },
    );
    return asArray(raw, "pos.restaurant.floor", 100).map((row, i) => {
      const r = asObject(row, `floor[${i}]`);
      return {
        id: asPositiveId(r["id"], `floor[${i}].id`),
        name: asNonEmptyString(r["name"], `floor[${i}].name`),
        config_id: requiredM2o(r["config_id"], `floor[${i}].config_id`),
        layout: typeof r["table_layout"] === "string" ? r["table_layout"] : "",
        sequence: asInt(r["sequence"] ?? 0, `floor[${i}].sequence`),
      };
    });
  }

  async saveLayout(id: number, companyId: number, layout: string, changes: readonly { id: number; seats: number }[]): Promise<void> {
    await this.rpc.call("pos.restaurant.floor", "write", {
      ids: [id], vals: {
        table_layout: layout,
        ...(changes.length ? { table_ids: changes.map(change => [1, change.id, { seats: change.seats }]) } : {}),
      }, context: this.ctx(companyId),
    }, { write: true });
  }

  async listTables(floorIds: readonly number[], companyId: number, signal?: AbortSignal): Promise<RestaurantTable[]> {
    if (floorIds.length === 0) return [];
    const raw = await this.rpc.call(
      "pos.restaurant.table",
      "search_read",
      {
        domain: [["floor_id", "in", [...floorIds]]],
        fields: ["id", "name", "floor_id", "seats"],
        order: "floor_id asc, name asc",
        limit: 500,
        context: this.ctx(companyId),
      },
      { background: true, ...(signal ? { signal } : {}) },
    );
    return asArray(raw, "pos.restaurant.table", 500).map((row, i) => {
      const r = asObject(row, `table[${i}]`);
      return {
        id: asPositiveId(r["id"], `table[${i}].id`),
        name: asNonEmptyString(r["name"], `table[${i}].name`),
        floor_id: requiredM2o(r["floor_id"], `table[${i}].floor_id`),
        seats: asPositiveId(r["seats"], `table[${i}].seats`),
      };
    });
  }

  async listStations(configId: number, companyId: number, signal?: AbortSignal): Promise<RestaurantStation[]> {
    const raw = await this.rpc.call(
      "pos.restaurant.station",
      "search_read",
      {
        domain: [["config_id", "=", configId]],
        fields: ["id", "name", "config_id"],
        order: "name asc",
        limit: 100,
        context: this.ctx(companyId),
      },
      { background: true, ...(signal ? { signal } : {}) },
    );
    return asArray(raw, "pos.restaurant.station", 100).map((row, i) => {
      const r = asObject(row, `station[${i}]`);
      return {
        id: asPositiveId(r["id"], `station[${i}].id`),
        name: asNonEmptyString(r["name"], `station[${i}].name`),
        config_id: requiredM2o(r["config_id"], `station[${i}].config_id`),
      };
    });
  }

  /** Checks of the register, not of one shift: the kitchen goes on cooking what was handed over. */
  async listActiveChecks(configId: number, companyId: number, signal?: AbortSignal): Promise<RestaurantCheck[]> {
    const raw = await this.rpc.call(
      "pos.restaurant.check",
      "search_read",
      {
        domain: [
          ["config_id", "=", configId],
          "|",
          ["state", "=", "open"],
          ["state", "=", "paid"],
        ],
        fields: [
          "id", "name", "session_id", "config_id", "table_id",
          "service_mode", "guests", "revision", "state", "order_id", "create_date",
        ],
        order: "id desc",
        limit: 200,
        context: this.ctx(companyId),
      },
      { background: true, ...(signal ? { signal } : {}) },
    );
    return asArray(raw, "pos.restaurant.check", 200).map((row, i) => this.decodeCheck(row, `check[${i}]`));
  }

  async readCheck(checkId: number, companyId: number, signal?: AbortSignal): Promise<RestaurantCheck> {
    const raw = await this.rpc.call(
      "pos.restaurant.check",
      "read",
      {
        ids: [checkId],
        fields: [
          "id", "name", "session_id", "config_id", "table_id",
          "service_mode", "guests", "revision", "state", "order_id", "create_date",
        ],
        context: this.ctx(companyId),
      },
      { background: true, ...(signal ? { signal } : {}) },
    );
    const rows = asArray(raw, "pos.restaurant.check.read", 1);
    if (rows.length === 0) throw new Error(`Restaurant check ${checkId} not found.`);
    return this.decodeCheck(rows[0], "check");
  }

  private decodeCheck(row: unknown, label: string): RestaurantCheck {
    const r = asObject(row, label);
    const mode = str(r["service_mode"]);
    const state = str(r["state"]);
    if (mode !== "dine_in" && mode !== "takeaway") throw new Error(`Invalid service_mode "${mode}".`);
    if (!["open", "paid", "closed", "merged", "cancelled"].includes(state)) {
      throw new Error(`Invalid check state "${state}".`);
    }
    return {
      id: asPositiveId(r["id"], `${label}.id`),
      name: asNonEmptyString(r["name"], `${label}.name`),
      session_id: requiredM2o(r["session_id"], `${label}.session_id`),
      config_id: requiredM2o(r["config_id"], `${label}.config_id`),
      table_id: m2o(r["table_id"]),
      service_mode: mode,
      guests: asPositiveId(r["guests"], `${label}.guests`),
      revision: asPositiveId(r["revision"], `${label}.revision`),
      state: state as RestaurantCheck["state"],
      order_id: m2o(r["order_id"]),
      create_date: str(r["create_date"]),
    };
  }

  async listCheckLines(checkId: number, companyId: number, signal?: AbortSignal): Promise<RestaurantLine[]> {
    const raw = await this.rpc.call(
      "pos.restaurant.line",
      "search_read",
      {
        domain: [["check_id", "=", checkId]],
        fields: ["id", "check_id", "product_id", "station_id", "course", "qty", "note"],
        order: "course asc, id asc",
        limit: 256,
        context: this.ctx(companyId),
      },
      { background: true, ...(signal ? { signal } : {}) },
    );
    return asArray(raw, "pos.restaurant.line", 256).map((row, i) => {
      const r = asObject(row, `line[${i}]`);
      return {
        id: asPositiveId(r["id"], `line[${i}].id`),
        check_id: requiredM2o(r["check_id"], `line[${i}].check_id`),
        product_id: requiredM2o(r["product_id"], `line[${i}].product_id`),
        station_id: requiredM2o(r["station_id"], `line[${i}].station_id`),
        course: asPositiveId(r["course"], `line[${i}].course`),
        qty: numStr(r["qty"]),
        note: str(r["note"]),
      };
    });
  }

  async listTickets(
    companyId: number,
    options: { checkIds?: readonly number[]; stationId?: number; states?: readonly string[] } = {},
    signal?: AbortSignal,
  ): Promise<RestaurantTicket[]> {
    const domain: unknown[] = [];
    if (options.checkIds && options.checkIds.length > 0) {
      domain.push(["line_id.check_id", "in", [...options.checkIds]]);
    }
    if (options.stationId !== undefined) {
      domain.push(["station_id", "=", options.stationId]);
    }
    if (options.states && options.states.length > 0) {
      domain.push(["state", "in", [...options.states]]);
    }
    // Keep only the latest page of served tickets on the board. Read every
    // outstanding ticket, even when the queue changes between pages.
    const recent = options.states?.length === 1 && options.states[0] === "served";
    const rows: unknown[] = [];
    let after = 0;
    for (;;) {
      const raw = await this.rpc.call(
        "pos.restaurant.ticket",
        "search_read",
        {
          domain: after ? [...domain, ["id", ">", after]] : domain,
          fields: ["id", "check_id", "line_id", "station_id", "course", "qty", "cancelled_qty", "note", "state", "create_date"],
          order: recent ? "id desc" : "id asc",
          limit: 500,
          context: this.ctx(companyId),
        },
        { background: true, ...(signal ? { signal } : {}) },
      );
      const page = asArray(raw, "pos.restaurant.ticket", 500);
      rows.push(...page);
      if (recent || page.length < 500) break;
      const last = asPositiveId(asObject(page[499], "ticket")["id"], "ticket.id");
      if (last <= after) throw new Error("Kitchen ticket page did not advance.");
      after = last;
    }
    return rows.map((row, i) => {
      const r = asObject(row, `ticket[${i}]`);
      const st = str(r["state"]);
      if (!["sent", "ready", "served", "cancelled"].includes(st)) {
        throw new Error(`Invalid ticket state "${st}".`);
      }
      return {
        id: asPositiveId(r["id"], `ticket[${i}].id`),
        check_id: requiredM2o(r["check_id"], `ticket[${i}].check_id`),
        line_id: requiredM2o(r["line_id"], `ticket[${i}].line_id`),
        station_id: requiredM2o(r["station_id"], `ticket[${i}].station_id`),
        course: asPositiveId(r["course"], `ticket[${i}].course`),
        qty: numStr(r["qty"]),
        cancelled_qty: numStr(r["cancelled_qty"]),
        note: str(r["note"]),
        state: st as RestaurantTicket["state"],
        create_date: str(r["create_date"]),
      };
    });
  }

  async openCheck(
    sessionId: number,
    companyId: number,
    name: string,
    guests: number,
    tableId: number | null,
    idempotencyKey = newRequestId(),
  ): Promise<RestaurantOpenCheckResponse> {
    const raw = await this.rpc.call(
      "pos.session",
      "open_check_v1",
      { ids: [sessionId], name, guests, table_id: tableId, context: this.ctx(companyId) },
      { write: true, idempotencyKey },
    );
    return decodeRestaurantOpenCheckResponse(raw);
  }

  async addItem(
    checkId: number,
    companyId: number,
    expectedRevision: number,
    item: RestaurantItemInput,
    idempotencyKey = newRequestId(),
  ): Promise<RestaurantAddItemResponse> {
    const raw = await this.rpc.call(
      "pos.restaurant.check",
      "add_item_v1",
      {
        ids: [checkId],
        expected_revision: expectedRevision,
        item: encodeRestaurantItem(item),
        context: this.ctx(companyId),
      },
      { write: true, idempotencyKey },
    );
    return decodeRestaurantAddItemResponse(raw);
  }

  async changeQuantity(
    checkId: number,
    companyId: number,
    expectedRevision: number,
    lineId: number,
    qty: string,
    idempotencyKey = newRequestId(),
  ): Promise<number> {
    const raw = await this.rpc.call(
      "pos.restaurant.check",
      "change_quantity_v1",
      {
        ids: [checkId],
        expected_revision: expectedRevision,
        line_id: lineId,
        qty,
        context: this.ctx(companyId),
      },
      { write: true, idempotencyKey },
    );
    return asPositiveId(raw, "change_quantity_v1");
  }

  async sendCourse(
    checkId: number,
    companyId: number,
    expectedRevision: number,
    course: number,
    idempotencyKey = newRequestId(),
  ): Promise<RestaurantSendCourseResponse> {
    const raw = await this.rpc.call(
      "pos.restaurant.check",
      "send_course_v1",
      {
        ids: [checkId],
        expected_revision: expectedRevision,
        course,
        context: this.ctx(companyId),
      },
      { write: true, idempotencyKey },
    );
    return decodeRestaurantSendCourseResponse(raw);
  }

  async updateTicket(
    checkId: number,
    companyId: number,
    expectedRevision: number,
    ticketId: number,
    state: "ready" | "served",
    idempotencyKey = newRequestId(),
  ): Promise<number> {
    const raw = await this.rpc.call(
      "pos.restaurant.check",
      "update_ticket_v1",
      {
        ids: [checkId],
        expected_revision: expectedRevision,
        ticket_id: ticketId,
        state,
        context: this.ctx(companyId),
      },
      { write: true, idempotencyKey },
    );
    return asPositiveId(raw, "update_ticket_v1");
  }

  async serveAll(checkId: number, companyId: number, expectedRevision: number): Promise<number> {
    const raw = await this.rpc.call(
      "pos.restaurant.check",
      "serve_all_v1",
      { ids: [checkId], expected_revision: expectedRevision, context: this.ctx(companyId) },
      { write: true, idempotencyKey: newRequestId() },
    );
    return asPositiveId(raw, "serve_all_v1");
  }

  async setGuests(checkId: number, companyId: number, expectedRevision: number, guests: number): Promise<number> {
    const raw = await this.rpc.call(
      "pos.restaurant.check",
      "set_guests_v1",
      { ids: [checkId], expected_revision: expectedRevision, guests, context: this.ctx(companyId) },
      { write: true, idempotencyKey: newRequestId() },
    );
    return asPositiveId(raw, "set_guests_v1");
  }

  async moveTable(
    checkId: number,
    companyId: number,
    expectedRevision: number,
    tableId: number,
    idempotencyKey = newRequestId(),
  ): Promise<number> {
    const raw = await this.rpc.call(
      "pos.restaurant.check",
      "move_table_v1",
      {
        ids: [checkId],
        expected_revision: expectedRevision,
        table_id: tableId,
        context: this.ctx(companyId),
      },
      { write: true, idempotencyKey },
    );
    return asPositiveId(raw, "move_table_v1");
  }

  async mergeCheck(
    destCheckId: number,
    companyId: number,
    destRevision: number,
    sourceId: number,
    sourceRevision: number,
    idempotencyKey = newRequestId(),
  ): Promise<number> {
    const raw = await this.rpc.call(
      "pos.restaurant.check",
      "merge_check_v1",
      {
        ids: [destCheckId],
        expected_revision: destRevision,
        source_id: sourceId,
        source_revision: sourceRevision,
        context: this.ctx(companyId),
      },
      { write: true, idempotencyKey },
    );
    return asPositiveId(raw, "merge_check_v1");
  }

  async cancelCheck(
    checkId: number,
    companyId: number,
    expectedRevision: number,
    idempotencyKey = newRequestId(),
  ): Promise<number> {
    const raw = await this.rpc.call(
      "pos.restaurant.check",
      "cancel_check_v1",
      {
        ids: [checkId],
        expected_revision: expectedRevision,
        context: this.ctx(companyId),
      },
      { write: true, idempotencyKey },
    );
    return asPositiveId(raw, "cancel_check_v1");
  }

  async quoteBills(
    checkId: number,
    companyId: number,
    expectedRevision: number,
    options: RestaurantCheckoutOptions,
    split: RestaurantSplitPlan | null = null,
  ): Promise<RestaurantQuoteBillsResponse> {
    const raw = await this.rpc.call("pos.restaurant.check", "quote_bills_v1", {
      ids: [checkId],
      expected_revision: expectedRevision,
      options: encodeRestaurantCheckoutOptions(options),
      split: split ? encodeRestaurantSplit(split) : null,
      context: this.ctx(companyId),
    });
    return decodeRestaurantQuoteBillsResponse(raw);
  }

  async checkout(
    checkId: number,
    companyId: number,
    expectedRevision: number,
    options: RestaurantCheckoutOptions,
    split: RestaurantSplitPlan | null = null,
    idempotencyKey = newRequestId(),
  ): Promise<RestaurantCheckoutResponse> {
    const raw = await this.rpc.call(
      "pos.restaurant.check",
      "checkout_v1",
      {
        ids: [checkId],
        expected_revision: expectedRevision,
        options: encodeRestaurantCheckoutOptions(options),
        split: split ? encodeRestaurantSplit(split) : null,
        context: this.ctx(companyId),
      },
      { write: true, idempotencyKey },
    );
    return decodeRestaurantCheckoutResponse(raw);
  }
}
