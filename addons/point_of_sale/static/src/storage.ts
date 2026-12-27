/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/**
 * Partitioned browser persistence for POS Web (IndexedDB with automatic in-memory fallback for
 * unit tests / restricted contexts and explicit storage-unavailable detection so offline cash
 * acceptance is blocked when persistence cannot commit).
 *
 * Partition key: `${origin}|u:${userId}|co:${companyId}|cfg:${configId}|s:${sessionId}`
 * Stores:
 * - `drafts`: active + held carts per partition
 * - `queue`: frozen receipts / offline sales with local status & idempotency key
 * - `catalogs`: frozen catalog snapshots keyed by `${partition}|cat:${catalog_id}`
 * - `meta`: sender leases, event cursors, diagnostics
 */
import type { StoredCatalog } from "./offline-pricing.js";
import type { BundleSelection, SubmitResponse } from "./wire.js";

export const POS_DB_NAME = "erpforall_pos_neon";
export const POS_DB_VERSION = 1;

export interface PosPartition {
  readonly origin: string;
  readonly userId: number;
  readonly companyId: number;
  readonly configId: number;
  readonly sessionId: number;
}

export function partitionKey(p: PosPartition): string {
  return `${p.origin}|u:${p.userId}|co:${p.companyId}|cfg:${p.configId}|s:${p.sessionId}`;
}

export interface DraftLine {
  readonly lotName?: string;
  readonly bundle?: BundleSelection;
  readonly key: string;
  readonly productId: number;
  readonly name: string;
  readonly qty: string;
  readonly unitPrice: string;
  readonly barcode: string | null;
}

export interface StoredDraft {
  readonly id: string; // "active" or "held:<uuid>"
  readonly partition: string;
  readonly cartKey: string;
  readonly revision: number;
  readonly label: string;
  readonly updatedAtMs: number;
  readonly lines: readonly DraftLine[];
  readonly partnerId: number | null;
  readonly partnerName: string | null;
  readonly memberId: number | null;
  readonly memberMaskedCard: string | null;
  readonly memberOwnerId: number | null;
  readonly memberOwnerName: string | null;
  readonly promoCode: string;
  readonly invoice: boolean;
}

export type LocalQueueStatus = "queued" | "sending" | "acknowledged" | "review" | "unknown" | "rejected";

export interface QueuedTransaction {
  readonly id: string; // `${partition}|${cartKey}`
  readonly partition: string;
  readonly schemaVersion: number;
  readonly cartKey: string;
  readonly idempotencyKey: string; // RFC 9562 UUID per logical mutation
  readonly sessionId: number;
  readonly configId: number;
  readonly companyId: number;
  readonly userId: number;
  readonly catalogId: number | null;
  readonly offline: boolean;
  readonly businessDate: string;
  readonly expectedTotal: string;
  readonly cashReceived: string;
  readonly payloadJson: string; // exact frozen bytes sent to submit_v1
  // The names behind the ids of the payload, to show the cart again after a refusal.
  readonly partnerName?: string;
  readonly memberMaskedCard?: string;
  /** Why a manager gave up a refused receipt. */
  readonly closedReason?: string;
  /** ERP refused the payment while its cart stayed on screen, so no customer left with this receipt. */
  readonly cartKept?: boolean;
  readonly status: LocalQueueStatus;
  readonly createdAtMs: number;
  readonly updatedAtMs: number;
  readonly attempts: number;
  readonly nextRetryAtMs: number;
  readonly lastRequestId: string | null;
  readonly lastError: string | null;
  readonly leaseOwner: string | null;
  readonly leaseExpiresAtMs: number;
  readonly response: SubmitResponse | null;
  readonly orderId: number | null;
  readonly receiptNumber: string | null;
  readonly printedOnce: boolean;
}

export interface StoredCatalogRecord {
  readonly id: string; // `${partition}|cat:${catalog_id}`
  readonly partition: string;
  readonly catalogId: number;
  readonly catalog: StoredCatalog;
}

export interface MetaRecord {
  readonly id: string;
  readonly partition: string;
  readonly value: unknown;
}

export interface PosStorage {
  readonly durable: boolean;
  getDrafts(partition: string): Promise<StoredDraft[]>;
  putDraft(draft: StoredDraft): Promise<void>;
  deleteDraft(partition: string, id: string): Promise<void>;

  /** Atomically remove the active draft and insert the frozen queued transaction. */
  freezeDraftAndEnqueue(partition: string, draftId: string, item: QueuedTransaction): Promise<void>;

  getQueue(partition: string): Promise<QueuedTransaction[]>;
  getQueueItem(id: string): Promise<QueuedTransaction | null>;
  putQueueItem(item: QueuedTransaction): Promise<void>;
  markQueuePrinted(id: string): Promise<void>;
  /** Claim a queued/unknown item only if its lease is absent or expired; returns updated item or null. */
  claimQueueItem(id: string, owner: string, nowMs: number, leaseMs: number): Promise<QueuedTransaction | null>;
  /** Commit an ACK/state transition only if `owner` still holds the active lease (guards stale ACKs). */
  updateOwnedQueueItem(
    id: string,
    owner: string,
    mutate: (current: QueuedTransaction) => QueuedTransaction,
  ): Promise<QueuedTransaction | null>;

  putCatalog(partition: string, catalog: StoredCatalog): Promise<void>;
  getCatalog(partition: string, catalogId: number): Promise<StoredCatalog | null>;
  getLatestCatalog(partition: string): Promise<StoredCatalog | null>;
  /** Prune unreferenced old catalog snapshots while keeping the latest and any referenced by queued items. */
  pruneCatalogs(partition: string, keepIds: ReadonlySet<number>): Promise<void>;

  updateMeta<T>(partition: string, key: string, mutate: (current: T | null) => T | null): Promise<T | null>;
  getMeta<T>(partition: string, key: string): Promise<T | null>;
  putMeta(partition: string, key: string, value: unknown): Promise<void>;

  close(): void;
}

export class StorageUnavailableError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "StorageUnavailableError";
  }
}

function requestPromise<T>(req: IDBRequest<T>): Promise<T> {
  return new Promise((resolve, reject) => {
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new StorageUnavailableError("IndexedDB request failed."));
  });
}

function txDone(tx: IDBTransaction): Promise<void> {
  return new Promise((resolve, reject) => {
    tx.oncomplete = () => resolve();
    tx.onerror = () => reject(tx.error ?? new StorageUnavailableError("IndexedDB transaction failed."));
    tx.onabort = () => reject(tx.error ?? new StorageUnavailableError("IndexedDB transaction aborted."));
  });
}

function openDatabase(factory: IDBFactory, name: string): Promise<IDBDatabase> {
  return new Promise((resolve, reject) => {
    const req = factory.open(name, POS_DB_VERSION);
    req.onupgradeneeded = () => {
      const db = req.result;
      if (!db.objectStoreNames.contains("drafts")) {
        const s = db.createObjectStore("drafts", { keyPath: "storageKey" });
        s.createIndex("by_partition", "partition", { unique: false });
      }
      if (!db.objectStoreNames.contains("queue")) {
        const s = db.createObjectStore("queue", { keyPath: "id" });
        s.createIndex("by_partition", "partition", { unique: false });
      }
      if (!db.objectStoreNames.contains("catalogs")) {
        const s = db.createObjectStore("catalogs", { keyPath: "id" });
        s.createIndex("by_partition", "partition", { unique: false });
      }
      if (!db.objectStoreNames.contains("meta")) {
        const s = db.createObjectStore("meta", { keyPath: "id" });
        s.createIndex("by_partition", "partition", { unique: false });
      }
    };
    req.onsuccess = () => resolve(req.result);
    req.onerror = () => reject(req.error ?? new StorageUnavailableError("Unable to open POS IndexedDB."));
    req.onblocked = () => reject(new StorageUnavailableError("POS IndexedDB upgrade is blocked by another tab."));
  });
}

type StoredDraftRow = StoredDraft & { readonly storageKey: string };

export class IndexedDbPosStorage implements PosStorage {
  readonly durable = true;
  private constructor(private readonly db: IDBDatabase) {}

  static async open(dbName = POS_DB_NAME): Promise<IndexedDbPosStorage> {
    if (typeof globalThis.indexedDB === "undefined") {
      throw new StorageUnavailableError("IndexedDB is unavailable in this browser.");
    }
    const db = await openDatabase(globalThis.indexedDB, dbName);
    return new IndexedDbPosStorage(db);
  }

  private wrapQuota(error: unknown): never {
    if (error instanceof DOMException && (error.name === "QuotaExceededError" || error.name === "InvalidStateError")) {
      throw new StorageUnavailableError("Local device storage is full or unavailable. Free disk space before continuing.");
    }
    if (error instanceof StorageUnavailableError) throw error;
    throw new StorageUnavailableError(error instanceof Error ? error.message : "Local storage error.");
  }

  async getDrafts(partition: string): Promise<StoredDraft[]> {
    const tx = this.db.transaction("drafts", "readonly");
    const rows = (await requestPromise(tx.objectStore("drafts").index("by_partition").getAll(partition))) as StoredDraftRow[];
    return rows.map(({ storageKey: _k, ...rest }) => rest).sort((a, b) => b.updatedAtMs - a.updatedAtMs);
  }

  async putDraft(draft: StoredDraft): Promise<void> {
    try {
      const tx = this.db.transaction("drafts", "readwrite");
      const row: StoredDraftRow = { ...draft, storageKey: `${draft.partition}|${draft.id}` };
      tx.objectStore("drafts").put(row);
      await txDone(tx);
    } catch (e) {
      this.wrapQuota(e);
    }
  }

  async deleteDraft(partition: string, id: string): Promise<void> {
    try {
      const tx = this.db.transaction("drafts", "readwrite");
      tx.objectStore("drafts").delete(`${partition}|${id}`);
      await txDone(tx);
    } catch (e) {
      this.wrapQuota(e);
    }
  }

  async freezeDraftAndEnqueue(partition: string, draftId: string, item: QueuedTransaction): Promise<void> {
    try {
      const tx = this.db.transaction(["drafts", "queue"], "readwrite");
      tx.objectStore("drafts").delete(`${partition}|${draftId}`);
      tx.objectStore("queue").put(item);
      await txDone(tx);
    } catch (e) {
      this.wrapQuota(e);
    }
  }

  async getQueue(partition: string): Promise<QueuedTransaction[]> {
    const tx = this.db.transaction("queue", "readonly");
    const rows = (await requestPromise(tx.objectStore("queue").index("by_partition").getAll(partition))) as QueuedTransaction[];
    return rows.sort((a, b) => a.createdAtMs - b.createdAtMs);
  }

  async getQueueItem(id: string): Promise<QueuedTransaction | null> {
    const tx = this.db.transaction("queue", "readonly");
    const row = (await requestPromise(tx.objectStore("queue").get(id))) as QueuedTransaction | undefined;
    return row ?? null;
  }

  async putQueueItem(item: QueuedTransaction): Promise<void> {
    try {
      const tx = this.db.transaction("queue", "readwrite");
      tx.objectStore("queue").put(item);
      await txDone(tx);
    } catch (e) {
      this.wrapQuota(e);
    }
  }

  async markQueuePrinted(id: string): Promise<void> {
    const tx = this.db.transaction("queue", "readwrite");
    const store = tx.objectStore("queue");
    const row = await requestPromise<QueuedTransaction | undefined>(store.get(id));
    if (row && !row.printedOnce) store.put({ ...row, printedOnce: true });
    await txDone(tx);
  }

  async claimQueueItem(id: string, owner: string, nowMs: number, leaseMs: number): Promise<QueuedTransaction | null> {
    try {
      const tx = this.db.transaction("queue", "readwrite");
      const store = tx.objectStore("queue");
      const existing = (await requestPromise(store.get(id))) as QueuedTransaction | undefined;
      if (!existing) {
        await txDone(tx);
        return null;
      }
      if (existing.status === "acknowledged" || existing.status === "review" || existing.status === "rejected") {
        await txDone(tx);
        return null;
      }
      if (existing.leaseOwner !== null && existing.leaseExpiresAtMs > nowMs) {
        await txDone(tx);
        return null;
      }
      const claimed: QueuedTransaction = {
        ...existing,
        status: "sending",
        leaseOwner: owner,
        leaseExpiresAtMs: nowMs + leaseMs,
        updatedAtMs: nowMs,
      };
      store.put(claimed);
      await txDone(tx);
      return claimed;
    } catch (e) {
      this.wrapQuota(e);
    }
  }

  async updateOwnedQueueItem(
    id: string,
    owner: string,
    mutate: (current: QueuedTransaction) => QueuedTransaction,
  ): Promise<QueuedTransaction | null> {
    try {
      const tx = this.db.transaction("queue", "readwrite");
      const store = tx.objectStore("queue");
      const existing = (await requestPromise(store.get(id))) as QueuedTransaction | undefined;
      if (!existing || existing.leaseOwner !== owner) {
        await txDone(tx);
        return null;
      }
      const next = mutate(existing);
      store.put(next);
      await txDone(tx);
      return next;
    } catch (e) {
      this.wrapQuota(e);
    }
  }

  async putCatalog(partition: string, catalog: StoredCatalog): Promise<void> {
    try {
      const tx = this.db.transaction("catalogs", "readwrite");
      const row: StoredCatalogRecord = {
        id: `${partition}|cat:${catalog.catalog_id}`,
        partition,
        catalogId: catalog.catalog_id,
        catalog,
      };
      tx.objectStore("catalogs").put(row);
      await txDone(tx);
    } catch (e) {
      this.wrapQuota(e);
    }
  }

  async getCatalog(partition: string, catalogId: number): Promise<StoredCatalog | null> {
    const tx = this.db.transaction("catalogs", "readonly");
    const row = (await requestPromise(tx.objectStore("catalogs").get(`${partition}|cat:${catalogId}`))) as
      | StoredCatalogRecord
      | undefined;
    return row?.catalog ?? null;
  }

  async getLatestCatalog(partition: string): Promise<StoredCatalog | null> {
    const tx = this.db.transaction("catalogs", "readonly");
    const rows = (await requestPromise(
      tx.objectStore("catalogs").index("by_partition").getAll(partition),
    )) as StoredCatalogRecord[];
    if (rows.length === 0) return null;
    rows.sort((a, b) => b.catalog.fetched_at_ms - a.catalog.fetched_at_ms || b.catalogId - a.catalogId);
    return rows[0]!.catalog;
  }

  async pruneCatalogs(partition: string, keepIds: ReadonlySet<number>): Promise<void> {
    const tx = this.db.transaction("catalogs", "readwrite");
    const store = tx.objectStore("catalogs");
    const rows = (await requestPromise(store.index("by_partition").getAll(partition))) as StoredCatalogRecord[];
    for (const row of rows) {
      if (!keepIds.has(row.catalogId)) store.delete(row.id);
    }
    await txDone(tx);
  }

  async updateMeta<T>(partition: string, key: string, mutate: (current: T | null) => T | null): Promise<T | null> {
    const tx = this.db.transaction("meta", "readwrite");
    const store = tx.objectStore("meta");
    const id = `${partition}|${key}`;
    const row = await requestPromise<MetaRecord | undefined>(store.get(id));
    const next = mutate(row ? row.value as T : null);
    if (next === null) store.delete(id);
    else store.put({ id, partition, value: next });
    await txDone(tx);
    return next;
  }

  async getMeta<T>(partition: string, key: string): Promise<T | null> {
    const tx = this.db.transaction("meta", "readonly");
    const row = (await requestPromise(tx.objectStore("meta").get(`${partition}|${key}`))) as MetaRecord | undefined;
    return row ? (row.value as T) : null;
  }

  async putMeta(partition: string, key: string, value: unknown): Promise<void> {
    try {
      const tx = this.db.transaction("meta", "readwrite");
      const row: MetaRecord = { id: `${partition}|${key}`, partition, value };
      tx.objectStore("meta").put(row);
      await txDone(tx);
    } catch (e) {
      this.wrapQuota(e);
    }
  }

  close(): void {
    this.db.close();
  }
}

/**
 * In-memory implementation with the exact same lease/atomicity semantics for deterministic unit tests
 * and graceful degradation (with `durable = false` so offline cash acceptance is explicitly blocked).
 */
export class MemoryPosStorage implements PosStorage {
  private readonly drafts = new Map<string, StoredDraft>();
  private readonly queue = new Map<string, QueuedTransaction>();
  private readonly catalogs = new Map<string, StoredCatalogRecord>();
  private readonly meta = new Map<string, MetaRecord>();
  private failWritesWith: Error | null = null;

  constructor(readonly durable = false) {}

  simulateFailure(error: Error | null): void {
    this.failWritesWith = error;
  }

  private checkWrite(): void {
    if (this.failWritesWith) throw this.failWritesWith;
  }

  async getDrafts(partition: string): Promise<StoredDraft[]> {
    return [...this.drafts.values()]
      .filter(d => d.partition === partition)
      .sort((a, b) => b.updatedAtMs - a.updatedAtMs);
  }

  async putDraft(draft: StoredDraft): Promise<void> {
    this.checkWrite();
    this.drafts.set(`${draft.partition}|${draft.id}`, structuredClone(draft));
  }

  async deleteDraft(partition: string, id: string): Promise<void> {
    this.checkWrite();
    this.drafts.delete(`${partition}|${id}`);
  }

  async freezeDraftAndEnqueue(partition: string, draftId: string, item: QueuedTransaction): Promise<void> {
    this.checkWrite();
    this.drafts.delete(`${partition}|${draftId}`);
    this.queue.set(item.id, structuredClone(item));
  }

  async getQueue(partition: string): Promise<QueuedTransaction[]> {
    return [...this.queue.values()]
      .filter(q => q.partition === partition)
      .sort((a, b) => a.createdAtMs - b.createdAtMs);
  }

  async getQueueItem(id: string): Promise<QueuedTransaction | null> {
    const item = this.queue.get(id);
    return item ? structuredClone(item) : null;
  }

  async putQueueItem(item: QueuedTransaction): Promise<void> {
    this.checkWrite();
    this.queue.set(item.id, structuredClone(item));
  }

  async markQueuePrinted(id: string): Promise<void> {
    this.checkWrite();
    const row = this.queue.get(id);
    if (row) this.queue.set(id, { ...row, printedOnce: true });
  }

  async claimQueueItem(id: string, owner: string, nowMs: number, leaseMs: number): Promise<QueuedTransaction | null> {
    this.checkWrite();
    const existing = this.queue.get(id);
    if (!existing) return null;
    if (existing.status === "acknowledged" || existing.status === "review" || existing.status === "rejected") {
      return null;
    }
    if (existing.leaseOwner !== null && existing.leaseExpiresAtMs > nowMs) {
      return null;
    }
    const claimed: QueuedTransaction = {
      ...existing,
      status: "sending",
      leaseOwner: owner,
      leaseExpiresAtMs: nowMs + leaseMs,
      updatedAtMs: nowMs,
    };
    this.queue.set(id, structuredClone(claimed));
    return claimed;
  }

  async updateOwnedQueueItem(
    id: string,
    owner: string,
    mutate: (current: QueuedTransaction) => QueuedTransaction,
  ): Promise<QueuedTransaction | null> {
    this.checkWrite();
    const existing = this.queue.get(id);
    if (!existing || existing.leaseOwner !== owner) return null;
    const next = mutate(structuredClone(existing));
    this.queue.set(id, structuredClone(next));
    return next;
  }

  async putCatalog(partition: string, catalog: StoredCatalog): Promise<void> {
    this.checkWrite();
    this.catalogs.set(`${partition}|cat:${catalog.catalog_id}`, {
      id: `${partition}|cat:${catalog.catalog_id}`,
      partition,
      catalogId: catalog.catalog_id,
      catalog: structuredClone(catalog),
    });
  }

  async getCatalog(partition: string, catalogId: number): Promise<StoredCatalog | null> {
    const rec = this.catalogs.get(`${partition}|cat:${catalogId}`);
    return rec ? structuredClone(rec.catalog) : null;
  }

  async getLatestCatalog(partition: string): Promise<StoredCatalog | null> {
    const matches = [...this.catalogs.values()].filter(r => r.partition === partition);
    if (matches.length === 0) return null;
    matches.sort((a, b) => b.catalog.fetched_at_ms - a.catalog.fetched_at_ms || b.catalogId - a.catalogId);
    return structuredClone(matches[0]!.catalog);
  }

  async pruneCatalogs(partition: string, keepIds: ReadonlySet<number>): Promise<void> {
    for (const [k, row] of this.catalogs.entries()) {
      if (row.partition === partition && !keepIds.has(row.catalogId)) this.catalogs.delete(k);
    }
  }

  async updateMeta<T>(partition: string, key: string, mutate: (current: T | null) => T | null): Promise<T | null> {
    this.checkWrite();
    const id = `${partition}|${key}`;
    const row = this.meta.get(id);
    const next = mutate(row ? structuredClone(row.value) as T : null);
    if (next === null) this.meta.delete(id);
    else this.meta.set(id, { id, partition, value: structuredClone(next) });
    return next;
  }

  async getMeta<T>(partition: string, key: string): Promise<T | null> {
    const row = this.meta.get(`${partition}|${key}`);
    return row ? (structuredClone(row.value) as T) : null;
  }

  async putMeta(partition: string, key: string, value: unknown): Promise<void> {
    this.checkWrite();
    this.meta.set(`${partition}|${key}`, { id: `${partition}|${key}`, partition, value: structuredClone(value) });
  }

  close(): void {
    // no-op
  }
}

export async function openPosStorage(): Promise<PosStorage> {
  try {
    return await IndexedDbPosStorage.open();
  } catch {
    return new MemoryPosStorage(false);
  }
}
