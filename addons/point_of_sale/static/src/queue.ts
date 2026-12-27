/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/**
 * Single-active-sender POS transaction queue with Web Locks + IndexedDB lease fallback,
 * lost-ACK reconciliation (`receipt_v1` / `pos.order` domain lookup / idempotent `submit_v1`),
 * exponential backoff with jitter, rate-limit handling, and stale-lease ACK rejection.
 */
import { ClientError, newRequestId, type RpcClient } from "@erpforall/client";
import {
  decodeReceiptResponse,
  decodeSubmitResponse,
  type SubmitResponse,
} from "./wire.js";
import type { PosPartition, PosStorage, QueuedTransaction } from "./storage.js";
import { partitionKey } from "./storage.js";

const DEFAULT_LEASE_MS = 30_000;
const BASE_BACKOFF_MS = 1_500;
const MAX_BACKOFF_MS = 60_000;

export interface QueueDiagnostics {
  readonly lastAckLatencyMs: number | null;
  readonly lastRequestId: string | null;
  readonly pendingCount: number;
  readonly oldestPendingAgeMs: number | null;
}

export interface QueueCoordinatorOptions {
  readonly storage: PosStorage;
  readonly rpc: RpcClient;
  readonly partition: PosPartition;
  readonly context: Readonly<Record<string, unknown>>;
  readonly leaseMs?: number;
  readonly now?: () => number;
  readonly random?: () => number;
  readonly onUpdate?: (items: readonly QueuedTransaction[], diag: QueueDiagnostics) => void;
  readonly onSessionExpired?: () => void;
}

function withWebLock<T>(lockName: string, fn: () => Promise<T>): Promise<T | null> {
  const nav = globalThis.navigator as {
    locks?: {
      request<R>(name: string, options: { ifAvailable?: boolean }, cb: (lock: unknown) => Promise<R>): Promise<R>;
    };
  } | undefined;
  if (typeof nav?.locks?.request === "function") {
    return nav.locks.request(lockName, { ifAvailable: true }, async lock => {
      if (!lock) return null;
      return fn();
    });
  }
  return fn();
}

export class PosQueueCoordinator {
  readonly ownerId = newRequestId();
  private readonly partKey: string;
  private readonly leaseMs: number;
  private readonly now: () => number;
  private readonly random: () => number;
  private disposed = false;
  private paused = false;
  private draining = false;
  private timer: ReturnType<typeof setTimeout> | null = null;
  private lastAckLatencyMs: number | null = null;
  private lastRequestId: string | null = null;

  constructor(private readonly opts: QueueCoordinatorOptions) {
    this.partKey = partitionKey(opts.partition);
    this.leaseMs = opts.leaseMs ?? DEFAULT_LEASE_MS;
    this.now = opts.now ?? (() => Date.now());
    this.random = opts.random ?? (() => Math.random());
  }

  get partition(): string {
    return this.partKey;
  }

  /** Load the partition without overwriting a concurrently claimed or acknowledged row. */
  async recoverOnBoot(): Promise<QueuedTransaction[]> {
    const items = await this.opts.storage.getQueue(this.partKey);
    await this.notify(items);
    return items;
  }

  /**
   * Freeze the active draft and insert the new transaction in a single storage transaction
   * BEFORE any network attempt.
   */
  async enqueueFromDraft(input: {
    draftId: string;
    cartKey: string;
    payloadJson: string;
    expectedTotal: string;
    cashReceived: string;
    businessDate: string;
    catalogId: number | null;
    offline: boolean;
    partnerName?: string | null;
    memberMaskedCard?: string | null;
  }): Promise<QueuedTransaction> {
    if (input.offline && !this.opts.storage.durable) {
      throw new Error("Local storage is unavailable. Cannot accept offline cash payment without durable persistence.");
    }
    const nowMs = this.now();
    const item: QueuedTransaction = {
      id: `${this.partKey}|${input.cartKey}`,
      partition: this.partKey,
      schemaVersion: 1,
      cartKey: input.cartKey,
      idempotencyKey: newRequestId(),
      sessionId: this.opts.partition.sessionId,
      configId: this.opts.partition.configId,
      companyId: this.opts.partition.companyId,
      userId: this.opts.partition.userId,
      catalogId: input.catalogId,
      offline: input.offline,
      businessDate: input.businessDate,
      expectedTotal: input.expectedTotal,
      cashReceived: input.cashReceived,
      payloadJson: input.payloadJson,
      ...(input.partnerName ? { partnerName: input.partnerName } : {}),
      ...(input.memberMaskedCard ? { memberMaskedCard: input.memberMaskedCard } : {}),
      status: "queued",
      createdAtMs: nowMs,
      updatedAtMs: nowMs,
      attempts: 0,
      nextRetryAtMs: nowMs,
      lastRequestId: null,
      lastError: null,
      leaseOwner: null,
      leaseExpiresAtMs: 0,
      response: null,
      orderId: null,
      receiptNumber: null,
      printedOnce: false,
    };
    await this.opts.storage.freezeDraftAndEnqueue(this.partKey, input.draftId, item);
    await this.notify();
    return item;
  }

  pause(): void {
    this.paused = true;
    this.clearTimer();
  }

  resume(): void {
    this.paused = false;
  }

  /** Run one drain pass under the partition lock, processing due `queued` and `unknown` items in FIFO order. */
  async drainOnce(forceNow = false): Promise<QueuedTransaction[]> {
    if (this.disposed || this.paused || this.draining) {
      return this.opts.storage.getQueue(this.partKey);
    }
    this.draining = true;
    this.clearTimer();
    try {
      await withWebLock(`erpforall-pos-sender:${this.partKey}`, async () => {
        const items = await this.opts.storage.getQueue(this.partKey);
        const nowMs = this.now();
        for (const item of items) {
          if (this.disposed || this.paused) break;
          if (item.status === "sending") {
            if (item.leaseExpiresAtMs <= nowMs) await this.processOne(item.id, true);
          } else if (item.status === "queued" || item.status === "unknown") {
            if (forceNow || item.nextRetryAtMs <= nowMs) await this.processOne(item.id, item.status === "unknown");
          }
        }
      });
    } finally {
      this.draining = false;
      if (!this.disposed && !this.paused) {
        const latest = await this.opts.storage.getQueue(this.partKey);
        await this.notify(latest);
        this.scheduleNext(latest);
      }
    }
    return this.opts.storage.getQueue(this.partKey);
  }

  /** Explicit "Periksa status" trigger for a specific queued/unknown item. */
  async checkStatus(itemId: string): Promise<QueuedTransaction | null> {
    if (this.disposed) return null;
    await withWebLock(`erpforall-pos-sender:${this.partKey}`, async () => {
      await this.processOne(itemId, true);
    });
    const updated = await this.opts.storage.getQueueItem(itemId);
    await this.notify();
    return updated;
  }

  /** Mark a receipt as printed once inside storage so reloads/replays never auto-print twice. */
  async markPrinted(itemId: string): Promise<void> {
    await this.opts.storage.markQueuePrinted(itemId);
    await this.notify();
  }

  private async processOne(itemId: string, reconcileFirst = false): Promise<void> {
    const nowMs = this.now();
    const claimed = await this.opts.storage.claimQueueItem(itemId, this.ownerId, nowMs, this.leaseMs);
    if (!claimed) return;

    const startedMs = this.now();
    try {
      // If we already know the server order_id or we are checking an ambiguous/unknown submission,
      // reconcile first before attempting an idempotent submit replay.
      if (claimed.orderId !== null) {
        const raw = await this.opts.rpc.call(
          "pos.order",
          "receipt_v1",
          { ids: [claimed.orderId], context: this.opts.context },
        );
        const receipt = decodeReceiptResponse(raw);
        await this.commitAccepted(claimed.id, {
          order_id: receipt.order_id,
          receipt: receipt.receipt,
          state: receipt.state,
          total: receipt.total,
          change: receipt.change,
          ...(receipt.cash_rounding !== undefined ? { cash_rounding: receipt.cash_rounding } : {}),
        }, startedMs);
        return;
      }

      if (reconcileFirst || claimed.attempts > 0) {
        const found = await this.lookupExistingByKey(claimed.sessionId, claimed.cartKey);
        if (found) {
          await this.commitAccepted(claimed.id, found, startedMs);
          return;
        }
      }

      const raw = await this.opts.rpc.call(
        "pos.session",
        "submit_v1",
        {
          ids: [claimed.sessionId],
          context: this.opts.context,
          payload: claimed.payloadJson,
        },
        {
          write: true,
          idempotencyKey: claimed.idempotencyKey,
        },
      );
      const submitRes = decodeSubmitResponse(raw);
      await this.commitAccepted(claimed.id, submitRes, startedMs);
    } catch (error) {
      await this.handleFailure(claimed, error);
    }
  }

  private async lookupExistingByKey(sessionId: number, cartKey: string): Promise<SubmitResponse | null> {
    try {
      const raw = await this.opts.rpc.call("pos.order", "search_read", {
        domain: [
          ["session_id", "=", sessionId],
          ["key", "=", cartKey],
        ],
        fields: ["id", "name", "state", "total", "change"],
        limit: 1,
        context: this.opts.context,
      });
      if (!Array.isArray(raw) || raw.length === 0) return null;
      const row = raw[0] as Record<string, unknown>;
      const orderId = Number(row["id"]);
      if (!Number.isSafeInteger(orderId) || orderId <= 0) return null;
      const receiptRaw = await this.opts.rpc.call("pos.order", "receipt_v1", {
        ids: [orderId],
        context: this.opts.context,
      });
      const receipt = decodeReceiptResponse(receiptRaw);
      return {
        order_id: receipt.order_id,
        receipt: receipt.receipt,
        state: receipt.state,
        total: receipt.total,
        change: receipt.change,
        ...(receipt.cash_rounding !== undefined ? { cash_rounding: receipt.cash_rounding } : {}),
      };
    } catch {
      // Empty or failed read never proves the submit failed; caller falls back to idempotent replay.
      return null;
    }
  }

  private async commitAccepted(itemId: string, response: SubmitResponse, startedMs: number): Promise<void> {
    const nowMs = this.now();
    this.lastAckLatencyMs = Math.max(0, nowMs - startedMs);
    await this.opts.storage.updateOwnedQueueItem(itemId, this.ownerId, current => ({
      ...current,
      status: response.state === "review" ? "review" : "acknowledged",
      response,
      orderId: response.order_id,
      receiptNumber: response.receipt,
      lastError: null,
      leaseOwner: null,
      leaseExpiresAtMs: 0,
      attempts: current.attempts + 1,
      updatedAtMs: nowMs,
    }));
  }

  private async handleFailure(claimed: QueuedTransaction, error: unknown): Promise<void> {
    const nowMs = this.now();
    const clientErr = error instanceof ClientError ? error : null;
    const reqId = clientErr?.diagnostics?.requestId ?? claimed.lastRequestId;
    if (reqId) this.lastRequestId = reqId;
    const message = error instanceof Error ? error.message : "Unexpected POS submission failure.";

    if (clientErr?.kind === "session") {
      this.pause();
      await this.opts.storage.updateOwnedQueueItem(claimed.id, this.ownerId, current => ({
        ...current,
        status: "unknown",
        lastError: message,
        lastRequestId: reqId ?? null,
        leaseOwner: null,
        leaseExpiresAtMs: 0,
        attempts: current.attempts + 1,
        updatedAtMs: nowMs,
      }));
      this.opts.onSessionExpired?.();
      return;
    }

    // 409 conflict or definitive 4xx validation / permission refusal -> freeze & surface to operator
    if (clientErr && clientErr.status !== 429 && (clientErr.kind === "validation" || clientErr.kind === "permission")) {
      const isConflict = clientErr.status === 409;
      await this.opts.storage.updateOwnedQueueItem(claimed.id, this.ownerId, current => ({
        ...current,
        status: isConflict ? "unknown" : "rejected",
        lastError: message,
        lastRequestId: reqId ?? null,
        leaseOwner: null,
        leaseExpiresAtMs: 0,
        nextRetryAtMs: isConflict ? Number.MAX_SAFE_INTEGER : 0,
        attempts: current.attempts + 1,
        updatedAtMs: nowMs,
      }));
      return;
    }

    // 429 rate-limit, 5xx, network interruption, or ambiguous ACK loss -> exponential backoff with jitter
    const nextAttempts = claimed.attempts + 1;
    const exp = Math.min(MAX_BACKOFF_MS, BASE_BACKOFF_MS * 2 ** Math.min(nextAttempts - 1, 6));
    const jitter = Math.floor(exp * 0.25 * this.random());
    const waitMs = clientErr?.status === 429 ? Math.max(exp, 5_000) + jitter : exp + jitter;

    await this.opts.storage.updateOwnedQueueItem(claimed.id, this.ownerId, current => ({
      ...current,
      status: "unknown",
      lastError: message,
      lastRequestId: reqId ?? null,
      leaseOwner: null,
      leaseExpiresAtMs: 0,
      attempts: nextAttempts,
      nextRetryAtMs: nowMs + waitMs,
      updatedAtMs: nowMs,
    }));
  }

  private scheduleNext(items: readonly QueuedTransaction[]): void {
    this.clearTimer();
    const nowMs = this.now();
    let earliest: number | null = null;
    for (const item of items) {
      if (item.status !== "queued" && item.status !== "unknown" && item.status !== "sending") continue;
      const due = item.status === "sending" ? item.leaseExpiresAtMs : item.nextRetryAtMs;
      if (due < Number.MAX_SAFE_INTEGER && (earliest === null || due < earliest)) earliest = due;
    }
    if (earliest === null) return;
    const delay = Math.max(250, Math.min(MAX_BACKOFF_MS, earliest - nowMs));
    this.timer = setTimeout(() => {
      if (!this.disposed && !this.paused) void this.drainOnce();
    }, delay);
  }

  private clearTimer(): void {
    if (this.timer !== null) {
      clearTimeout(this.timer);
      this.timer = null;
    }
  }

  private async notify(provided?: readonly QueuedTransaction[]): Promise<void> {
    if (this.disposed || !this.opts.onUpdate) return;
    const items = provided ?? (await this.opts.storage.getQueue(this.partKey));
    const nowMs = this.now();
    const pending = items.filter(i => i.status === "queued" || i.status === "sending" || i.status === "unknown");
    const oldest = pending.length > 0 ? Math.max(0, nowMs - pending[0]!.createdAtMs) : null;
    this.opts.onUpdate(items, {
      lastAckLatencyMs: this.lastAckLatencyMs,
      lastRequestId: this.lastRequestId,
      pendingCount: pending.length,
      oldestPendingAgeMs: oldest,
    });
  }

  dispose(): void {
    this.disposed = true;
    this.clearTimer();
  }
}
