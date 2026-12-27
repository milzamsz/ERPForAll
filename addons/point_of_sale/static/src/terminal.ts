/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/**
 * Retail POS Web Terminal (`point_of_sale.terminal`) client action.
 * Implements all retail cashier workflows from the Neon cashier plan:
 * - Register & shift selection (contextual Open / Resume)
 * - Sell workspace (catalog, barcode scan, held drafts, quote freshness, member/customer, promo codes)
 * - Payment workspace (cash/bank/voucher tenders, voucher reservation lifecycle, double-submit lock, offline cash guard)
 * - Receipt preview/print/reprint (58/80mm) & partial/full returns (`refund_v1`)
 * - Cash movements (`cash_movement_v1`) & shift closing (`close_v1`)
 * - Sync queue inspector, lost-ACK recovery, and manager late-receipt acceptance (`accept_late_v1`)
 * - Devices panel (test print / test scan / job status) & Diagnostics / Register Event Feed (`events_v1`)
 */
import { printLayouts, type ReceiptDecorator } from "@erpforall/client";
import {
  button,
  ClientError,
  el,
  errorMessage,
  icon,
  newRequestId,
  t,
  type ClientActionEnvironment,
  type ClientActionHandle,
} from "@erpforall/client";
import {
  PosApi,
  readOptionalParamId,
  type MemberCardRecord,
  type MembershipRewardRecord,
  type PartnerSummary,
  type PosCashEventRecord,
  type PosOrderSummary,
  type PosRegisterRecord,
  type PosSessionRecord,
} from "./api.js";
import { Decimal, formatMoney, parseUserDecimal } from "./decimal.js";
import {
  BrowserDeviceBridge,
  paperPreference,
  buildReceiptPrintJob,
  type BridgeCapabilities,
  type PosDeviceBridge,
  type PrintJobRecord,
} from "./devices.js";
import { describeRejectionReason, ensurePosTranslations } from "./i18n.js";
import {
  applyCatalogDelta,
  defaultSelection,
  displayLines,
  frozenUnitPrice,
  paymentTotal,
  quoteOffline,
  resolveBundle,
  type StoredCatalog,
} from "./offline-pricing.js";
import { PosQueueCoordinator, type QueueDiagnostics } from "./queue.js";
import { CatalogPage } from "./catalog-page.js";
import { compactNavigation } from "./navigation.js";
import { createPosStandaloneController } from "./pwa.js";
import {
  buildReceiptDocument,
  buildTestReceiptDocument,
  printedAt,
  maskMemberCard,
  renderReceiptElement,
  returnItems,
  type ReturnItem,
  type PaperWidthMm,
  type ReceiptDocument,
} from "./receipt.js";
import {
  buildBarcodeIndex,
  KeyboardWedgeScanner,
  resolveScannedCode,
  ScanEventDeduplicator,
  type ScanMode,
} from "./scanner.js";
import {
  openPosStorage,
  partitionKey,
  type DraftLine,
  type LocalQueueStatus,
  type PosStorage,
  type QueuedTransaction,
  type StoredDraft,
} from "./storage.js";
import {
  encodeCartPayload,
  encodeRefundPayload,
  type CartPayloadInput,
  type BundleSelection,
  type CatalogProduct,
  type QuoteResponse,
  type RefundLineInput,
  type RefundPayloadInput,
  type RegisterEventItem,
  type TenderInput,
} from "./wire.js";

type ScreenTab = "registers" | "sell" | "pay" | "receipt" | "returns" | "cash" | "queue" | "devices";

interface CashMovementIntent {
  readonly key: string;
  readonly delta: string;
  readonly reason: string;
  readonly startedAt: number;
}

// RPC deduplication can be configured as low as one hour.
const CASH_MOVEMENT_RETRY_MS = 60 * 60 * 1000;

function cashRetryExpired(movement: CashMovementIntent): boolean {
  const age = Date.now() - movement.startedAt;
  return age < 0 || age >= CASH_MOVEMENT_RETRY_MS;
}

interface RefundIntent {
  readonly orderId: number;
  readonly receipt: string;
  readonly key: string;
  readonly payload: RefundPayloadInput;
}

/** The server answered and changed nothing, so the request may be forgotten. */
function isRefusal(err: unknown): boolean {
  // 409 is not final. 429 stops the request before the server looks for an earlier result.
  return err instanceof ClientError && err.status >= 400 && err.status !== 409 && err.status !== 429 &&
    (err.kind === "validation" || err.kind === "permission");
}

function rewardRequest(card: MemberCardRecord, reward: MembershipRewardRecord): string {
  return `redeem:${card.id}:reward:${reward.id}`;
}

/** A paid receipt of this device that the ERP has not accepted or refused yet. */
function isWaiting(item: QueuedTransaction): boolean {
  return item.status === "queued" || item.status === "sending" || item.status === "unknown";
}

/** A receipt that ERP refused after the customer had paid it, so its sale is not recorded anywhere yet. */
function isUnrecorded(item: QueuedTransaction): boolean {
  return item.status === "rejected" && !item.cartKept && !item.closedReason;
}

const PROBE_MIN_MS = 3_000;
const PROBE_MAX_MS = 60_000;

interface ActiveTender extends TenderInput {
  readonly methodName: string;
  readonly kind: "cash" | "bank" | "voucher";
}

interface RestoredState {
  readonly tab?: ScreenTab;
  readonly configId?: number;
  readonly sessionId?: number;
  readonly paperWidth?: PaperWidthMm;
  readonly scanMode?: ScanMode;
}

export interface PosTerminalTestOverrides {
  readonly storage?: PosStorage;
  readonly bridge?: PosDeviceBridge;
  readonly initialOnline?: boolean;
}

function generateCartKey(registerCode: string): string {
  const safe = registerCode.replace(/[^A-Za-z0-9._-]/g, "-").slice(0, 24) || "pos";
  const suffix = newRequestId().replaceAll("-", "").slice(0, 12);
  return `${safe}-${suffix}`;
}

function statusLabel(status: LocalQueueStatus): string {
  switch (status) {
    case "queued": return t("Saved on device");
    case "sending":
    case "unknown": return t("Awaiting server confirmation");
    case "acknowledged": return t("Accepted");
    case "review": return t("Needs manager review");
    case "rejected": return t("Rejected");
  }
}

function parseRestored(raw: unknown): RestoredState {
  if (!raw || typeof raw !== "object" || Array.isArray(raw)) return {};
  const o = raw as Record<string, unknown>;
  const tab = typeof o["tab"] === "string" ? (o["tab"] as ScreenTab) : undefined;
  const configId = typeof o["configId"] === "number" && o["configId"] > 0 ? o["configId"] : undefined;
  const sessionId = typeof o["sessionId"] === "number" && o["sessionId"] > 0 ? o["sessionId"] : undefined;
  const paperWidth = o["paperWidth"] === 58 || o["paperWidth"] === 80 ? o["paperWidth"] : undefined;
  const scanMode = o["scanMode"] === "item" || o["scanMode"] === "member" || o["scanMode"] === "voucher"
    ? o["scanMode"] : undefined;
  return {
    ...(tab ? { tab } : {}),
    ...(configId ? { configId } : {}),
    ...(sessionId ? { sessionId } : {}),
    ...(paperWidth ? { paperWidth } : {}),
    ...(scanMode ? { scanMode } : {}),
  };
}

export async function terminal(
  env: ClientActionEnvironment,
  overrides: PosTerminalTestOverrides = {},
): Promise<ClientActionHandle> {
  ensurePosTranslations();
  const uid = env.userId;
  const rawCompanyId = env.currentCompanyId ?? readOptionalParamId(env.action.params, "company_id");
  if (!uid || !rawCompanyId) {
    throw new Error("POS Terminal requires an active user and company.");
  }
  const currentCompanyId: number = rawCompanyId;
  const currentCompanyName = env.companies.find(company => company.id === currentCompanyId)?.name ?? String(currentCompanyId);

  const locale = env.editorLocale.lang.replaceAll("_", "-");
  const shiftDates = new Intl.DateTimeFormat(locale, { dateStyle: "medium", timeStyle: "short", timeZone: env.editorLocale.tz });
  const shiftTime = (shift: PosSessionRecord) => {
    const start = Date.parse(shift.starts_at.replace(" ", "T") + "Z");
    const end = Date.parse(shift.ends_at.replace(" ", "T") + "Z");
    return start < end ? shiftDates.formatRange(start, end) : t("Check shift times");
  };
  const canReturns = env.action.params["can_returns"] === true;
  const canManager = env.action.params["can_manager"] === true;
  const canMemberService = env.action.params["can_member_service"] === true;
  const restaurantInstalled = env.action.params["restaurant_installed"] === true;

  const paramConfigId = readOptionalParamId(env.action.params, "config_id");
  const paramSessionId = readOptionalParamId(env.action.params, "session_id");
  const restored = parseRestored(env.restored);

  const api = new PosApi(env.rpc, {
    allowed_company_ids: [currentCompanyId],
    lang: env.editorLocale.lang,
    tz: env.editorLocale.tz,
  });
  const storage = overrides.storage ?? (await openPosStorage());
  const bridge = overrides.bridge ?? new BrowserDeviceBridge();
  const scanDeduper = new ScanEventDeduplicator();
  const standalone = createPosStandaloneController({
    appName: "ERPForAll POS",
    shortName: "POS",
    onChange: () => { if (!disposed) render(); },
  });

  let disposed = false;
  let online = overrides.initialOnline ?? (typeof navigator !== "undefined" ? navigator.onLine : true);
  let probeTimer: ReturnType<typeof setTimeout> | null = null;
  let probeWait = PROBE_MIN_MS;
  let drainModePaused = false;
  let tab: ScreenTab = "registers";
  let extrasOpen = -1;
  let latestLine = "";
  let revealLine = false;
  let mobilePane: "catalog" | "cart" = "catalog";
  let decorate: ReceiptDecorator | undefined;
  let paperWidth: PaperWidthMm = 80;
  function setPaperWidth(width: PaperWidthMm): void {
    if (!activeRegister) return;
    paperWidth = paperPreference(activeRegister.company_id[0], activeRegister.id, width);
    render();
  }
  let scanMode: ScanMode = restored.scanMode ?? "item";
  const catalogPage = new CatalogPage();
  let searchQuery = "";
  let confirmClearCart = false;
  let alertMessage: { kind: "error" | "warn"; text: string } | null = null;
  let liveAnnouncement = "";

  let registers: PosRegisterRecord[] = [];
  let registersLoaded = false;
  const sessionsByRegister = new Map<number, PosSessionRecord[]>();
  const selectedShift = new Map<number, number>();
  let openingShift = false;
  /** The count and reason typed on a register card, kept while the screen is drawn again. */
  const openingInputs = new Map<number, { counted: string; reason: string }>();
  const pendingCountsByRegister = new Map<number, number>();
  let activeRegister: PosRegisterRecord | null = null;
  let activeSession: PosSessionRecord | null = null;
  let activeCatalog: StoredCatalog | null = null;
  let barcodeIndex: ReadonlyMap<string, readonly CatalogProduct[]> = new Map();
  let currencySymbol = "Rp";
  let currencyPosition: "before" | "after" = "before";
  let programEarnMeta: { earn_step: string; point_value: string } | null = null;

  // Cart & draft state
  let activeDraft: StoredDraft | null = null;
  let heldDrafts: StoredDraft[] = [];
  let activeQuote: QuoteResponse | null = null;
  let quoteUpdating = false;
  let quoteSequence = 0;
  let quoteAbort: AbortController | null = null;
  let quoteTimer: ReturnType<typeof setTimeout> | null = null;
  let offlineBlockers: readonly string[] = [];
  let offlineCodeNeedsOnline = false;
  let trackingPicker: { product: CatalogProduct; quantity: Decimal; value: string } | null = null;
  let bundlePicker: { product: CatalogProduct; quantity: Decimal; choices: BundleSelection } | null = null;
  let ambiguousMatches: { raw: string; matches: readonly CatalogProduct[] } | null = null;

  // Member & customer search state
  let memberSearchResults: MemberCardRecord[] = [];
  let partnerSearchResults: PartnerSummary[] = [];
  let activeMemberCard: MemberCardRecord | null = null;
  let pendingOwnerSwap: { card: MemberCardRecord } | null = null;
  let programRewards: MembershipRewardRecord[] = [];

  // Payment state
  let tenders: ActiveTender[] = [];
  let selectedMethodId: number | null = null;
  let tenderAmountInput = "";
  let voucherCodeInput = "";
  let voucherAmountInput = "";
  let submittingPayment = false;
  let leavingRegister = false;

  // Receipt & Returns state
  let activeReceiptDoc: ReceiptDocument | null = null;
  let activeReceiptOrderId: number | null = null;
  let activeReceiptQueueId: string | null = null;
  let recentOrders: PosOrderSummary[] = [];
  let returnOrder: PosOrderSummary | null = null;
  let cashReturnOnly = false;
  let returnLines: ReturnItem[] = [];
  let returnRequest = 0;
  let returnQtys = new Map<number, string>();
  let returnReason = "";
  let returnMode: "method" | "voucher" = "method";
  let returnMethodId: number | null = null;
  let returnLookupQuery = "";
  let pendingRefund: RefundIntent | null = null;
  let refunding = false;
  let redeeming = false;
  /** The requests of `sendOnce` that ERP has not answered yet, by name. */
  const unanswered = new Set<string>();

  // Cash & Close state
  let cashEvents: PosCashEventRecord[] = [];
  let openRestaurantChecks = 0;
  let cashMoveKind: "in" | "out" = "in";
  let cashMoveAmount = "";
  let cashMoveReason = "";
  let pendingMovement: CashMovementIntent | null = null;
  let recordingMovement = false;
  let closeCountedInput = "";
  /** Only for a manager: a cashier counts the drawer without this figure. */
  let expectedCash: string | null = null;
  let closeNoteInput = "";
  let closingShift = false;
  let lateReviewOrders: PosOrderSummary[] = [];
  let lateReviewTargetSessionId: number | null = null;

  // Queue, Devices, Events & Diagnostics
  let queueCoordinator: PosQueueCoordinator | null = null;
  let queueItems: QueuedTransaction[] = [];
  let queueDiag: QueueDiagnostics = { lastAckLatencyMs: null, lastRequestId: null, pendingCount: 0, oldestPendingAgeMs: null };
  let bridgeCaps: BridgeCapabilities | null = null;
  const printJobs: PrintJobRecord[] = [];
  let testScanMode = false;
  let lastTestScan = "";
  let eventCursor = 0;
  let registerEvents: RegisterEventItem[] = [];

  const root = el("section", undefined, "pos-root");
  root.setAttribute("aria-label", t("POS Terminal"));
  const liveRegion = el("div", undefined, "pos-sr-only");
  liveRegion.setAttribute("role", "status");
  liveRegion.setAttribute("aria-live", "polite");
  liveRegion.setAttribute("aria-atomic", "true");
  env.host.append(root);

  const money = (value: string | Decimal): string =>
    formatMoney(value, {
      locale,
      symbol: currencySymbol,
      position: currencyPosition,
      rounding: activeCatalog?.rounding ?? "1",
    });

  function announce(msg: string): void {
    liveAnnouncement = msg;
    liveRegion.textContent = msg;
  }

  function setError(err: unknown): void {
    const text = err instanceof Error ? err.message : errorMessage(err);
    alertMessage = { kind: "error", text };
    announce(text);
    render();
  }

  function clearAlert(): void {
    alertMessage = null;
  }

  function currentPartitionKey(): string | null {
    if (!activeRegister || !activeSession) return null;
    return partitionKey({
      origin: typeof location !== "undefined" ? location.origin : "http://localhost",
      userId: uid!,
      companyId: activeRegister.company_id[0],
      configId: activeRegister.id,
      sessionId: activeSession.id,
    });
  }

  function newEmptyDraft(partition: string): StoredDraft {
    return {
      id: "active",
      partition,
      cartKey: generateCartKey(activeRegister?.code ?? "pos"),
      revision: 1,
      label: "",
      updatedAtMs: Date.now(),
      lines: [],
      partnerId: null,
      partnerName: null,
      memberId: null,
      memberMaskedCard: null,
      memberOwnerId: null,
      memberOwnerName: null,
      promoCode: "",
      invoice: false,
    };
  }

  async function saveActiveDraft(): Promise<void> {
    if (!activeDraft) return;
    try {
      await storage.putDraft(activeDraft);
    } catch (err) {
      alertMessage = { kind: "warn", text: err instanceof Error ? err.message : String(err) };
    }
  }

  function buildCurrentCartInput(forOffline: boolean): CartPayloadInput | null {
    if (!activeDraft || activeDraft.lines.length === 0) return null;
    const expectedTotal = forOffline && activeQuote ? activeQuote.total : undefined;
    return {
      key: activeDraft.cartKey,
      lines: activeDraft.lines.map(l => ({
        key: l.key,
        product_id: l.productId,
        qty: l.qty,
        ...(l.lotName ? { lot_name: l.lotName } : {}),
        ...(l.bundle ? { bundle: l.bundle } : {}),
      })),
      payments: tenders.map(item => ({
        method_id: item.method_id,
        amount: item.amount,
        ...(item.voucher_id !== undefined ? { voucher_id: item.voucher_id } : {}),
        ...(item.reservation !== undefined ? { reservation: item.reservation } : {}),
      })),
      ...(activeDraft.memberId !== null ? { member_id: activeDraft.memberId } : {}),
      ...(activeDraft.partnerId !== null ? { partner_id: activeDraft.partnerId } : {}),
      ...(activeDraft.promoCode.trim() ? { code: activeDraft.promoCode.trim() } : {}),
      ...(activeDraft.invoice ? { invoice: true } : {}),
      ...(forOffline && activeCatalog ? { catalog_id: activeCatalog.catalog_id } : {}),
      ...(expectedTotal !== undefined ? { expected_total: expectedTotal } : {}),
    };
  }

  function showPendingPrice(pay: HTMLButtonElement): void {
    pay.disabled = true;
    pay.textContent = t("Updating prices…");
    pay.closest(".pos-order-pane")?.setAttribute("aria-busy", "true");
  }

  function scheduleQuote(immediate = false): void {
    // Invalidate the previous total as soon as the cart changes, including the debounce window.
    quoteSequence++;
    quoteAbort?.abort();
    if (quoteTimer !== null) {
      clearTimeout(quoteTimer);
      quoteTimer = null;
    }
    if (!activeDraft || activeDraft.lines.length === 0) {
      activeQuote = null;
      quoteUpdating = false;
      offlineBlockers = [];
      offlineCodeNeedsOnline = false;
      render();
      return;
    }
    if (immediate) {
      void refreshQuoteNow();
      return;
    }
    quoteUpdating = true;
    const pay = root.querySelector<HTMLButtonElement>(".pos-pay-now");
    if (pay) showPendingPrice(pay);
    quoteTimer = setTimeout(() => {
      quoteTimer = null;
      void refreshQuoteNow();
    }, 120);
  }

  async function refreshQuoteNow(): Promise<QuoteResponse | null> {
    if (disposed || !activeRegister || !activeSession || !activeDraft || activeDraft.lines.length === 0) {
      activeQuote = null;
      quoteUpdating = false;
      return null;
    }
    const seq = ++quoteSequence;
    quoteAbort?.abort();
    const ac = new AbortController();
    quoteAbort = ac;
    quoteUpdating = true;
    render();

    const cartInput = buildCurrentCartInput(false);
    if (!cartInput) {
      quoteUpdating = false;
      return null;
    }

    if (online) {
      try {
        const quoted = await api.quote(activeSession.id, activeRegister.company_id[0], cartInput, ac.signal);
        if (disposed || seq !== quoteSequence) return null;
        activeQuote = quoted;
        probeWait = PROBE_MIN_MS;
        offlineBlockers = [];
        offlineCodeNeedsOnline = false;
        quoteUpdating = false;
        render();
        return quoted;
      } catch (err) {
        if (disposed || seq !== quoteSequence || ac.signal.aborted) return null;
        // Fall through to offline quote only on network loss; business refusals stay visible!
        if (err instanceof Error && err.name === "ClientError" && (err as { kind?: string }).kind !== "network") {
          activeQuote = null;
          quoteUpdating = false;
          setError(err);
          return null;
        }
        online = false;
        watchServer();
      }
    }

    // Offline exact calculator using frozen catalog
    if (activeCatalog) {
      try {
        const offlineRes = quoteOffline(activeCatalog, cartInput);
        if (disposed || seq !== quoteSequence) return null;
        activeQuote = offlineRes.quote;
        offlineBlockers = offlineRes.blockers;
        offlineCodeNeedsOnline = offlineRes.codeRequiresOnline;
        quoteUpdating = false;
        render();
        return offlineRes.quote;
      } catch (err) {
        if (disposed || seq !== quoteSequence) return null;
        activeQuote = null;
        quoteUpdating = false;
        setError(err);
        return null;
      }
    }
    quoteUpdating = false;
    render();
    return null;
  }

  function stopWatching(): void {
    if (probeTimer !== null) clearTimeout(probeTimer);
    probeTimer = null;
  }

  /** The browser reports only its own network. After a failed request the terminal asks the server itself. */
  function watchServer(): void {
    stopWatching();
    probeTimer = setTimeout(() => { void probeServer(); }, probeWait);
    probeWait = Math.min(probeWait * 2, PROBE_MAX_MS);
  }

  async function probeServer(): Promise<void> {
    stopWatching();
    const reached = await api.listRegisters(currentCompanyId).then(
      () => true,
      err => !(err instanceof ClientError && (err.kind === "network" || err.kind === "server")),
    );
    if (disposed || online) return;
    // A payment in progress has decided how to send its receipt; do not change the connection under it.
    if (reached && !submittingPayment) onOnline();
    else watchServer();
  }

  /** Tenders belong to the cart on screen, so that cart stays until they are used or removed. */
  function tendersBlock(): boolean {
    if (tenders.length === 0) return false;
    setError(new Error(t("Finish the payment or remove its tenders first.")));
    return true;
  }

  async function holdActive(): Promise<void> {
    if (!activeDraft) return;
    const held: StoredDraft = {
      ...activeDraft,
      id: `held:${newRequestId().slice(0, 8)}`,
      label: activeDraft.partnerName ?? activeDraft.lines[0]?.name ?? activeDraft.cartKey,
      updatedAtMs: Date.now(),
    };
    // Change the screen before waiting for the storage: a second tap must not hold the cart twice.
    heldDrafts = [held, ...heldDrafts];
    activeDraft = newEmptyDraft(held.partition);
    activeQuote = null;
    activeMemberCard = null;
    pendingOwnerSwap = null;
    await storage.putDraft(held);
  }

  /** Bring a cart to the screen and hold the one that is there. */
  async function switchCart(draft: StoredDraft): Promise<void> {
    const held = activeDraft?.lines.length ? holdActive() : null;
    activeMemberCard = null;
    pendingOwnerSwap = null;
    activeDraft = { ...draft, id: "active", updatedAtMs: Date.now() };
    scheduleQuote(true);
    await held;
    await storage.putDraft(activeDraft);
  }

  /** Show a refused receipt as a cart. It keeps its key: paying it again replaces the refused receipt. */
  async function reopenAsCart(item: QueuedTransaction): Promise<void> {
    const onScreen = activeDraft?.cartKey === item.cartKey && activeDraft.lines.length > 0;
    if (!onScreen && tendersBlock()) return;
    const cart = JSON.parse(item.payloadJson) as CartPayloadInput;
    if (tenders.length === 0) {
      // A reload keeps the cart on screen but not its payments, so read them from the receipt in both cases.
      tenders = cart.payments.map((p): ActiveTender => {
        const method = activeCatalog?.payment_methods.find(m => m.id === p.method_id);
        return { ...p, methodName: method?.name ?? `#${p.method_id}`, kind: method?.kind ?? "bank" };
      });
    }
    if (!onScreen) {
      const partnerId = cart.partner_id ?? null;
      const partnerName = item.partnerName ?? (partnerId === null ? null : `#${partnerId}`);
      const memberId = cart.member_id ?? null;
      await switchCart({
        ...newEmptyDraft(item.partition),
        cartKey: item.cartKey,
        lines: cart.lines.map(l => {
          const prod = activeCatalog?.products.find(p => p.product_id === l.product_id);
          return {
            key: l.key,
            productId: l.product_id,
            name: prod?.name ?? `#${l.product_id}`,
            qty: l.qty,
            unitPrice: prod ? unitPriceOf(prod, Decimal.parse(l.qty), l.key, l.bundle) : "0",
            barcode: prod?.barcode ?? null,
            ...(l.lot_name ? { lotName: l.lot_name } : {}),
            ...(l.bundle ? { bundle: l.bundle } : {}),
          };
        }),
        partnerId,
        partnerName,
        memberId,
        memberMaskedCard: memberId === null ? null : item.memberMaskedCard ?? `#${memberId}`,
        memberOwnerId: memberId === null ? null : partnerId,
        memberOwnerName: memberId === null ? null : partnerName,
        promoCode: cart.code ?? "",
        invoice: cart.invoice === true,
      });
    }
    tab = "sell";
    alertMessage = {
      kind: "warn",
      text: t("The customer paid {amount} for this receipt. Correct the cart, then receive it again.", { amount: money(item.expectedTotal) }),
    };
    render();
  }

  async function closeRefused(id: string, reason: string): Promise<void> {
    if (!reason.trim()) {
      setError(new Error(t("Enter why this receipt will not be recorded.")));
      return;
    }
    const item = await storage.getQueueItem(id);
    if (item?.status === "rejected") {
      await storage.putQueueItem({ ...item, closedReason: reason.trim(), updatedAtMs: Date.now() });
    }
    await queueCoordinator?.recoverOnBoot();
  }

  /**
   * Send a request that changes money or points. When its answer is lost it may have been saved, so it stays
   * on the device and the next attempt repeats it unchanged: the server then answers with the first result.
   */
  async function sendOnce<T, R>(name: string, proposed: T, send: (request: T) => Promise<R>): Promise<R> {
    const partition = currentPartitionKey()!;
    const request = await storage.updateMeta<T>(partition, name, current => current ?? proposed) ?? proposed;
    unanswered.add(name);
    const forget = async () => {
      await storage.updateMeta<T>(partition, name, () => null);
      unanswered.delete(name);
    };
    try {
      const answer = await send(request);
      await forget();
      return answer;
    } catch (err) {
      if (isRefusal(err)) await forget();
      throw err;
    }
  }

  function unitPriceOf(product: CatalogProduct, qty: Decimal, key: string, bundle?: BundleSelection): string {
    return (resolveBundle(product, qty, key, bundle)?.unit ?? frozenUnitPrice(product, qty)).toString();
  }

  function mutateDraft(updater: (draft: StoredDraft) => StoredDraft, requote = true): void {
    if (!activeDraft || submittingPayment || leavingRegister) return;
    activeDraft = updater({
      ...activeDraft,
      revision: activeDraft.revision + 1,
      updatedAtMs: Date.now(),
    });
    void saveActiveDraft();
    if (requote) scheduleQuote();
    else render();
  }

  function addProductToCart(
    product: CatalogProduct,
    incrementQty = Decimal.ONE,
    selected?: BundleSelection,
    lotName?: string,
  ): void {
    if (!activeDraft || submittingPayment) return;
    if (!product.bundle && product.tracking && product.tracking !== "none" && !lotName) {
      trackingPicker = { product, quantity: incrementQty, value: "" };
      mobilePane = "catalog";
      render();
      root.querySelector<HTMLInputElement>("[data-pos-tracking]")?.focus();
      return;
    }
    if (product.bundle?.slots.some(slot => slot.options.length > 1) && !selected) {
      bundlePicker = { product, quantity: incrementQty, choices: defaultSelection(product)! };
      mobilePane = "catalog";
      render();
      root.querySelector<HTMLSelectElement>("[data-pos-bundle-choice]")?.focus();
      return;
    }
    try {
      const choices = selected ?? defaultSelection(product);
      const signature = JSON.stringify(choices);
      const priceFor = (qty: Decimal) =>
        resolveBundle(product, qty, "preview", choices)?.unit ?? frozenUnitPrice(product, qty);

      clearAlert();
      const existingIdx = activeDraft.lines.findIndex(
        l => l.productId === product.product_id && l.lotName === lotName && JSON.stringify(l.bundle) === signature,
      );
      if (product.tracking === "serial" && (existingIdx >= 0 || !incrementQty.eq(Decimal.ONE)))
        throw new Error(t("Scan a different serial number for each unit."));
      if (existingIdx >= 0) {
        const existing = activeDraft.lines[existingIdx]!;
        const nextQty = Decimal.parse(existing.qty).add(incrementQty);
        const nextUnit = priceFor(nextQty);
        const nextLines = activeDraft.lines.map((l, idx) =>
          idx === existingIdx ? { ...l, qty: nextQty.toString(), unitPrice: nextUnit.toString() } : l,
        );
        latestLine = existing.key;
        revealLine = true;
        mutateDraft(d => ({ ...d, lines: nextLines }));
        announce(`${product.name} × ${nextQty.toString()}`);
      } else {
        const unit = priceFor(incrementQty);
        const line: DraftLine = {
          key: `line-${activeDraft.revision}-${product.product_id}`,
          productId: product.product_id,
          ...(lotName ? { lotName } : {}),
          ...(choices ? { bundle: choices } : {}),
          name: product.name,
          qty: incrementQty.toString(),
          unitPrice: unit.toString(),
          barcode: product.barcode,
        };
        latestLine = line.key;
        revealLine = true;
        mutateDraft(d => ({ ...d, lines: [...d.lines, line] }));
        announce(`${product.name} × ${incrementQty.toString()}`);
      }
    } catch (error) {
      setError(error);
    }
  }

  function updateLineQty(lineKey: string, nextQty: Decimal): void {
    if (!activeDraft || submittingPayment) return;
    latestLine = lineKey;
    if (!nextQty.isPositive()) {
      if (activeDraft.lines.length === 1 && tendersBlock()) return;
      mutateDraft(d => ({ ...d, lines: d.lines.filter(l => l.key !== lineKey) }));
      return;
    }
    try {
      const nextLines = activeDraft.lines.map(l => {
        if (l.key !== lineKey) return l;
        const prod = activeCatalog?.products.find(p => p.product_id === l.productId);
        if (prod?.tracking === "serial" && !nextQty.eq(Decimal.ONE))
          throw new Error(t("Scan a different serial number for each unit."));
        const unitPrice = prod ? unitPriceOf(prod, nextQty, lineKey, l.bundle) : l.unitPrice;
        return { ...l, qty: nextQty.normalize().toString(), unitPrice };
      });
      mutateDraft(d => ({ ...d, lines: nextLines }));
    } catch (err) {
      setError(err);
    }
  }

  function applyTracking(value: string): void {
    const pending = trackingPicker;
    const name = value.trim();
    if (!pending || !name) return;
    trackingPicker = null;
    addProductToCart(pending.product, pending.quantity, undefined, name);
  }

  async function handleScannedValue(rawValue: string, symbology?: string): Promise<void> {
    if (leavingRegister || bundlePicker) return;
    if (disposed || submittingPayment) return;
    if (trackingPicker) {
      applyTracking(rawValue);
      return;
    }
    if (testScanMode) {
      lastTestScan = `${rawValue}${symbology ? ` (${symbology})` : ""}`;
      announce(`Test scan: ${rawValue}`);
      render();
      return;
    }
    if (tab !== "sell" && tab !== "pay") return;
    const res = resolveScannedCode(rawValue, scanMode, barcodeIndex, {
      ...(symbology ? { symbology } : {}),
      offline: !online,
    });
    switch (res.kind) {
      case "product":
        addProductToCart(res.product);
        break;
      case "ambiguous":
        ambiguousMatches = { raw: res.raw, matches: res.matches };
        announce(`Multiple items match barcode ${res.raw}. Choose one.`);
        render();
        break;
      case "not_found":
        searchQuery = res.raw;
        alertMessage = { kind: "warn", text: `Barcode "${res.raw}" not found in register catalog. Try manual search.` };
        announce(alertMessage.text);
        render();
        break;
      case "member":
        if (!online) {
          alertMessage = { kind: "warn", text: "Member card lookup requires an online connection." };
          render();
          return;
        }
        await lookupMemberCard(res.code);
        scanMode = "item";
        render();
        break;
      case "voucher":
        voucherCodeInput = res.code;
        scanMode = "item";
        tab = "pay";
        announce(`Voucher code scanned. Enter amount to reserve.`);
        render();
        break;
      case "unsupported":
        alertMessage = { kind: "warn", text: res.reason };
        announce(res.reason);
        render();
        break;
    }
  }

  async function lookupMemberCard(query: string): Promise<void> {
    if (!activeRegister) return;
    try {
      const cards = await api.searchMemberCards(
        query,
        activeRegister.membership_program_id?.[0] ?? null,
        activeRegister.company_id[0],
      );
      memberSearchResults = cards;
      if (cards.length === 1) {
        attachMemberCard(cards[0]!);
      } else if (cards.length === 0) {
        alertMessage = { kind: "warn", text: `No member card matching "${query}" in this register's program.` };
        render();
      } else {
        render();
      }
    } catch (err) {
      setError(err);
    }
  }

  function attachMemberCard(card: MemberCardRecord, forceReplacePartner = false): void {
    if (!activeDraft) return;
    if (
      !forceReplacePartner &&
      activeDraft.partnerId !== null &&
      activeDraft.partnerId !== card.partner_id[0]
    ) {
      pendingOwnerSwap = { card };
      render();
      return;
    }
    pendingOwnerSwap = null;
    activeMemberCard = card;
    mutateDraft(d => ({
      ...d,
      memberId: card.id,
      memberMaskedCard: maskMemberCard(card.name) ?? card.name,
      memberOwnerId: card.partner_id[0],
      memberOwnerName: card.partner_id[1],
      partnerId: card.partner_id[0],
      partnerName: card.partner_id[1],
    }));
    announce(`Member attached: ${card.partner_id[1]}`);
    void findUnansweredRewards(card);
  }

  /** A reload keeps the requests whose answer was lost, but not the list that marks their buttons. */
  async function findUnansweredRewards(card: MemberCardRecord): Promise<void> {
    const partition = currentPartitionKey()!;
    for (const reward of programRewards) {
      const name = rewardRequest(card, reward);
      if (await storage.getMeta(partition, name) === null || disposed) continue;
      unanswered.add(name);
      render();
    }
  }

  async function loadRegistersScreen(): Promise<void> {
    clearAlert();
    registersLoaded = false;
    try {
      registers = await api.listRegisters(currentCompanyId);
      sessionsByRegister.clear();
      pendingCountsByRegister.clear();
      for (const reg of registers) {
        const list = await api.listTerminalSessions(reg.id, reg.company_id[0], canManager ? undefined : uid);
        const operable = canManager ? list : list.filter(shift => shift.cashier_id[0] === uid);
        sessionsByRegister.set(reg.id, operable);
        let pending = 0;
        for (const s of operable) {
          const pk = partitionKey({
            origin: typeof location !== "undefined" ? location.origin : "http://localhost",
            userId: uid!,
            companyId: reg.company_id[0],
            configId: reg.id,
            sessionId: s.id,
          });
          const q = await storage.getQueue(pk);
          pending += q.filter(isWaiting).length;
        }
        pendingCountsByRegister.set(reg.id, pending);
      }
      registersLoaded = true;
    } catch (err) {
      setError(err);
    }
    render();
  }

  async function enterSession(reg: PosRegisterRecord, session: PosSessionRecord): Promise<void> {
    clearAlert();
    queueCoordinator?.dispose();
    queueCoordinator = null;

    decorate = await printLayouts()?.receipt(env.rpc, reg.company_id[0], env.editorLocale.lang).catch(() => {
      env.notice(t("Custom receipt unavailable. Using the standard layout."));
      return undefined;
    });
    activeRegister = reg;
    catalogPage.reset();
    paperWidth = restored.configId === reg.id && restored.paperWidth
      ? restored.paperWidth : paperPreference(reg.company_id[0], reg.id);
    activeSession = session;
    tenders = [];
    activeQuote = null;
    activeMemberCard = null;
    pendingOwnerSwap = null;
    ambiguousMatches = null;

    const part = {
      origin: typeof location !== "undefined" ? location.origin : "http://localhost",
      userId: uid!,
      companyId: reg.company_id[0],
      configId: reg.id,
      sessionId: session.id,
    };
    const pk = partitionKey(part);
    cashMoveAmount = "";
    cashMoveReason = "";
    pendingMovement = null;
    unanswered.clear();
    pendingRefund = await storage.getMeta<RefundIntent>(pk, "refund");

    const sym = online ? await api.readCurrencySymbol(reg.currency_id[0], reg.company_id[0])
      : { symbol: reg.currency_id[1], position: "before" as const };
    currencySymbol = sym.symbol;
    currencyPosition = sym.position;

    if (reg.membership_program_id) {
      programEarnMeta = await api.readProgramEarnMeta(reg.membership_program_id[0], reg.company_id[0]);
      if (canMemberService) {
        try {
          programRewards = await api.listProgramRewards(reg.membership_program_id[0], reg.company_id[0]);
        } catch {
          programRewards = [];
        }
      }
    }

    // Restore cached catalog first, then fetch fresh/delta catalog from server
    const cached = await storage.getLatestCatalog(pk);
    if (cached) {
      activeCatalog = cached;
      barcodeIndex = buildBarcodeIndex(cached.products);
    }
    if (session.state === "open" && online) {
      try {
        const delta = await api.loadBundleCatalog(session.id, reg.company_id[0], cached?.catalog_id ?? null);
        const merged = applyCatalogDelta(cached, delta);
        activeCatalog = merged;
        barcodeIndex = buildBarcodeIndex(merged.products);
        await storage.putCatalog(pk, merged);
      } catch (err) {
        if (!cached) setError(err);
      }
    }

    // Restore drafts & start queue coordinator
    const allDrafts = await storage.getDrafts(pk);
    activeDraft = allDrafts.find(d => d.id === "active") ?? newEmptyDraft(pk);
    heldDrafts = allDrafts.filter(d => d.id !== "active");

    selectedMethodId = activeCatalog?.payment_methods[0]?.id ?? null;

    queueCoordinator = new PosQueueCoordinator({
      storage,
      rpc: env.rpc,
      partition: part,
      context: { allowed_company_ids: [reg.company_id[0]], lang: env.editorLocale.lang, tz: env.editorLocale.tz },
      onUpdate: (items, diag) => {
        queueItems = [...items];
        queueDiag = diag;
        if (activeReceiptQueueId && tab === "receipt") {
          const receipt = items.find(item => item.id === activeReceiptQueueId);
          if (receipt?.status === "rejected") {
            activeReceiptDoc = null;
            activeReceiptOrderId = null;
            tab = "queue";
            alertMessage = { kind: "error", text: receipt.lastError ?? t("Payment refused by ERP.") };
          }
        }
        // Prune old catalogs not referenced by any queued item
        if (activeCatalog) {
          const keep = new Set<number>([activeCatalog.catalog_id]);
          for (const item of items) {
            if (item.catalogId !== null) keep.add(item.catalogId);
          }
          void storage.pruneCatalogs(pk, keep);
        }
        if (!disposed) render();
      },
      onSessionExpired: () => {
        alertMessage = { kind: "error", text: "Session expired. Sign in again to continue syncing." };
        render();
      },
    });
    queueItems = await queueCoordinator.recoverOnBoot();
    if (online) void queueCoordinator.drainOnce();

    eventCursor = (await storage.getMeta<number>(pk, "event_cursor")) ?? 0;
    bridgeCaps = await bridge.capabilities();

    tab = "sell";
    if (activeDraft.lines.length > 0) scheduleQuote(true);
    else render();
  }

  async function submitPayment(): Promise<void> {
    if (submittingPayment || !activeRegister || !activeSession || !activeDraft || !queueCoordinator) return;
    if (drainModePaused) {
      setError(new Error("New sales are paused in pilot drain mode. Reconcile existing queue entries first."));
      return;
    }
    if (activeDraft.lines.length === 0) {
      setError(new Error("Add at least one product before payment."));
      return;
    }
    if (activeDraft.invoice && activeDraft.partnerId === null) {
      setError(new Error(t("Select a customer before requesting an invoice.")));
      return;
    }

    submittingPayment = true;
    clearAlert();
    render();

    try {
      const displayedAdjustment = Decimal.parse(activeQuote?.cash_rounding ?? "0");
      const latestQuote = await refreshQuoteNow();
      if (!latestQuote) throw new Error("Unable to price this receipt before payment.");

      if (!online) {
        if (!activeCatalog) throw new Error("No valid offline catalog snapshot available.");
        const offlineCheck = quoteOffline(activeCatalog, buildCurrentCartInput(true)!);
        if (!offlineCheck.offlineEligible) {
          throw new Error(offlineCheck.blockers.join(" "));
        }
      }

      const adjustment = Decimal.parse(latestQuote.cash_rounding ?? "0");
      if (!displayedAdjustment.eq(adjustment)) throw new Error(t("Cash rounding changed. Review the new total."));
      const totalDec = Decimal.parse(latestQuote.total).add(adjustment);
      let paid = Decimal.ZERO;
      let cashPaid = Decimal.ZERO;
      for (const item of tenders) {
        const amt = Decimal.parse(item.amount);
        paid = paid.add(amt);
        if (item.kind === "cash") cashPaid = cashPaid.add(amt);
      }
      const change = paid.sub(totalDec);
      if (change.isNegative()) {
        throw new Error("Payment does not cover the receipt total.");
      }
      if (change.gt(cashPaid)) {
        throw new Error("Only cash tenders can produce change.");
      }

      const finalInput = buildCurrentCartInput(!online)!;
      const withExpected: CartPayloadInput = {
        ...finalInput,
        expected_total: latestQuote.total,
        ...(latestQuote.cash_rule ? { expected_cash_rounding: adjustment.toString() } : {}),
        ...(!online && activeCatalog ? { catalog_id: activeCatalog.catalog_id } : {}),
      };
      const payloadJson = encodeCartPayload(withExpected);
      const cartKey = activeDraft.cartKey;
      const memberCardDisplay = activeDraft.memberMaskedCard;
      const submittedDraft = activeDraft;
      const draftId = activeDraft.id;
      const partKey = currentPartitionKey()!;
      const earlier = await storage.getQueueItem(`${partKey}|${cartKey}`);

      // Freeze draft and insert into persistent queue atomically BEFORE network call
      const queued = await queueCoordinator.enqueueFromDraft({
        draftId,
        cartKey,
        payloadJson,
        expectedTotal: latestQuote.cash_rule ? totalDec.toString() : latestQuote.total,
        cashReceived: cashPaid.toString(),
        businessDate: latestQuote.business_date,
        catalogId: !online && activeCatalog ? activeCatalog.catalog_id : null,
        offline: !online,
        partnerName: submittedDraft.partnerName,
        memberMaskedCard: submittedDraft.memberMaskedCard,
      });

      const savedTenders = [...tenders];
      if (online) await queueCoordinator.drainOnce(true);
      const settled = (await storage.getQueueItem(queued.id)) ?? queued;
      if (settled.status === "rejected") {
        activeReceiptDoc = null;
        activeReceiptOrderId = null;
        activeReceiptQueueId = null;
        tab = "pay";
        await storage.putDraft(submittedDraft);
        // Correcting a receipt that was paid before does not make it unpaid.
        if (!earlier || !isUnrecorded(earlier)) await storage.putQueueItem({ ...settled, cartKept: true });
        throw new Error(settled.lastError ?? t("Payment refused by ERP."));
      }

      activeDraft = newEmptyDraft(partKey);
      tenders = [];
      activeQuote = null;
      activeMemberCard = null;
      pendingOwnerSwap = null;
      activeReceiptQueueId = settled.id;
      if (settled.status !== "acknowledged" && settled.status !== "review" && !settled.offline) {
        activeReceiptDoc = null;
        activeReceiptOrderId = null;
        tab = "queue";
        alertMessage = { kind: "warn", text: t("Awaiting server confirmation") };
        announce(alertMessage.text);
        return;
      }

      if (settled.status === "acknowledged" && settled.orderId !== null) {
        activeReceiptOrderId = settled.orderId;
        try {
          const official = await api.readReceipt(settled.orderId, activeRegister.company_id[0]);
          activeReceiptDoc = buildReceiptDocument({
            decorate,
            storeName: activeRegister.name,
            registerCode: activeRegister.code,
            cashierName: activeSession.cashier_id[1],
            referenceKey: settled.cartKey,
            receipt: official,
            paymentMethods: activeCatalog?.payment_methods ?? [],
            currencySymbol,
            currencyPosition,
            locale,
            memberCard: memberCardDisplay,
            ...(settled.response?.issued_voucher ? { issuedVoucherCode: settled.response.issued_voucher.code } : {}),
          });
        } catch {
          activeReceiptDoc = buildLocalReceiptFallback(settled, latestQuote, savedTenders, change.toString(), memberCardDisplay);
        }
        announce(`${t("Accepted")}: ${settled.receiptNumber ?? settled.cartKey}`);
      } else {
        activeReceiptOrderId = settled.orderId;
        activeReceiptDoc = buildLocalReceiptFallback(settled, latestQuote, savedTenders, change.toString(), memberCardDisplay);
        announce(statusLabel(settled.status));
      }
      tab = "receipt";
    } catch (err) {
      setError(err);
    } finally {
      submittingPayment = false;
      render();
    }
  }

  function buildLocalReceiptFallback(
    item: QueuedTransaction,
    quote: QuoteResponse,
    usedTenders: readonly ActiveTender[],
    change: string,
    maskedCard: string | null,
  ): ReceiptDocument {
    return {
      storeName: activeRegister?.name ?? "POS",
      registerCode: activeRegister?.code ?? "",
      receiptNumber: item.receiptNumber ?? `LOCAL/${item.cartKey}`,
      referenceKey: item.cartKey,
      cashierName: activeSession?.cashier_id[1] ?? "",
      timestamp: quote.business_date,
      state: item.status === "review" ? "review" : item.status === "acknowledged" ? "paid" : "offline_pending",
      duplicate: false,
      ...(maskedCard ? { maskedMemberCard: maskedCard } : {}),
      rounding: quote.rounding,
      currencySymbol,
      currencyPosition,
      locale,
      lines: quote.lines,
      subtotal: displayLines(quote.lines)
        .reduce((acc, l) => (l.is_gift ? acc : acc.add(Decimal.parse(l.qty).mul(Decimal.parse(l.unit_price)))), Decimal.ZERO)
        .normalize()
        .toString(),
      discount: quote.discount,
      tax: quote.tax,
      total: quote.total,
      ...(quote.cash_rounding !== undefined ? { cashRounding: quote.cash_rounding } : {}),
      change,
      payments: usedTenders.map(tnd => ({ label: tnd.methodName, amount: tnd.amount })),
    };
  }

  async function printCurrentReceipt(duplicate: boolean): Promise<void> {
    if (!activeReceiptDoc || !activeRegister) return;
    const docToPrint: ReceiptDocument = duplicate
      ? {
          ...activeReceiptDoc,
          duplicate: true,
          duplicateReason: "Cashier reprint",
          duplicateAt: printedAt(env.editorLocale.tz),
        }
      : activeReceiptDoc;
    const printer = bridgeCaps?.printers.find(p => p.role === "receipt")?.id ?? "browser-default";
    const job = buildReceiptPrintJob({
      registerId: activeRegister.id,
      printerId: printer,
      documentId: activeReceiptOrderId ?? activeReceiptDoc.referenceKey,
      receipt: docToPrint,
      widthMm: paperWidth,
      copyStatus: duplicate ? "duplicate" : "original",
      attemptKey: duplicate ? newRequestId().slice(0, 8) : "orig",
      openDrawer: !duplicate && activeReceiptDoc.payments.some(p => p.label.toLowerCase().includes("tunai") || p.label.toLowerCase().includes("cash")),
    });
    const rec = await bridge.submitPrint(job);
    printJobs.unshift(rec);
    if (!duplicate && activeReceiptQueueId && queueCoordinator && rec.status !== "failed_before_send") {
      await queueCoordinator.markPrinted(activeReceiptQueueId);
    }
    if (rec.error) {
      alertMessage = { kind: "warn", text: `Print status (${rec.status}): ${rec.error}` };
    } else {
      clearAlert();
      announce(`Print job ${rec.status}`);
    }
    render();
  }

  async function openReturnsTab(): Promise<void> {
    if (!activeRegister) return;
    tab = "returns";
    clearAlert();
    try {
      const partition = currentPartitionKey();
      if (partition && !refunding) pendingRefund = await storage.getMeta<RefundIntent>(partition, "refund");
      recentOrders = await api.listOrders(activeRegister.company_id[0], { state: "paid", query: returnLookupQuery, limit: 25 });
      if (returnMethodId === null) {
        returnMethodId = activeCatalog?.payment_methods.find(m => m.kind === "cash")?.id ?? null;
      }
    } catch (err) {
      setError(err);
    }
    render();
  }

  /** `keep` loads the receipt again after an error, with the quantities that the cashier entered. */
  async function loadReturn(ord: PosOrderSummary, keep = false): Promise<void> {
    if (!activeRegister) return;
    const request = ++returnRequest;
    const company = activeRegister.company_id[0];
    const [records, receipt] = await Promise.all([
      api.listOrderLines(ord.id, company),
      api.readReceipt(ord.id, company),
    ]);
    if (disposed || request !== returnRequest || activeRegister?.company_id[0] !== company) return;
    returnLines = returnItems(records, receipt.lines);
    returnOrder = ord;
    cashReturnOnly = receipt.cash_rounding !== undefined;
    if (cashReturnOnly) {
      returnMode = "method";
      returnMethodId = activeCatalog?.payment_methods.find(m => m.kind === "cash")?.id ?? null;
    }
    const entered = keep ? returnQtys : null;
    returnQtys = new Map(returnLines.map(l => {
      const qty = entered?.get(l.id) ?? l.remaining.toString();
      return [l.id, parseUserDecimal(qty, locale)?.gt(l.remaining) ? l.remaining.toString() : qty];
    }));
    render();
  }

  function newRefund(order: PosOrderSummary, register: PosRegisterRecord, session: PosSessionRecord): RefundIntent {
    const lines: RefundLineInput[] = [];
    for (const l of returnLines) {
      const val = parseUserDecimal(returnQtys.get(l.id) ?? "0", locale);
      if (!val || val.isNegative() || val.gt(l.remaining)) throw new Error(t("Enter a return quantity within the remaining balance."));
      if (l.wholeSets && val.normalize().scale !== 0) throw new Error(t("Return this bundle in complete sets."));
      if (val.isPositive()) {
        for (const line of l.lines) lines.push({ line_id: line.id, qty: val.mul(line.units).normalize().toString() });
      }
    }
    if (lines.length === 0) throw new Error("Select at least one line with positive return quantity.");
    const payload: RefundPayloadInput = {
      key: `ret-${generateCartKey(register.code)}`,
      session_id: session.id,
      reason: returnReason.trim(),
      lines,
      payments: [],
      ...(returnMode === "voucher" ? { issue_voucher: true } : { refund_method_id: returnMethodId }),
    };
    // Check the form before the request is kept on the device: only the server can release it from there.
    encodeRefundPayload(payload);
    return { orderId: order.id, receipt: order.name, key: newRequestId(), payload };
  }

  async function processRefund(): Promise<void> {
    const partition = currentPartitionKey();
    if (refunding || !partition || !activeRegister || !activeSession) return;
    const register = activeRegister;
    const session = activeSession;
    const company = register.company_id[0];
    let refund: RefundIntent;
    try {
      if (!pendingRefund && !returnOrder) return;
      refund = pendingRefund ?? newRefund(returnOrder!, register, session);
    } catch (err) {
      setError(err);
      return;
    }
    refunding = true;
    clearAlert();
    render();
    try {
      const { res, official } = await sendOnce("refund", refund, async request => {
        refund = request;
        const res = await api.submitRefund(request.orderId, company, request.payload, request.key).catch(async err => {
          // The saved answer or the approval of this request key has expired. The key of the receipt still finds the
          // first refund. Keep the new request key: a new approval belongs to it.
          if (!(err instanceof ClientError && err.status === 409)) throw err;
          const key = newRequestId();
          await storage.updateMeta<RefundIntent>(partition, "refund", current => current && { ...current, key });
          return api.submitRefund(request.orderId, company, request.payload, key);
        });
        return { res, official: await api.readReceipt(res.order_id, company) };
      });
      pendingRefund = null;
      activeReceiptOrderId = res.order_id;
      activeReceiptQueueId = null;
      activeReceiptDoc = buildReceiptDocument({
        decorate,
        storeName: register.name,
        registerCode: register.code,
        cashierName: session.cashier_id[1],
        referenceKey: res.receipt,
        receipt: official,
        paymentMethods: activeCatalog?.payment_methods ?? [],
        currencySymbol,
        currencyPosition,
        locale,
        originalReceipt: refund.receipt,
        ...(res.issued_voucher ? { issuedVoucherCode: res.issued_voucher.code } : {}),
      });
      returnReason = "";
      returnOrder = null;
      tab = "receipt";
    } catch (err) {
      setError(err);
      pendingRefund = await storage.getMeta<RefundIntent>(partition, "refund");
      // Show what is left to return now; without it the cashier has to pick the receipt again.
      if (returnOrder) await loadReturn(returnOrder, true).catch(() => { returnOrder = null; });
    } finally {
      refunding = false;
      render();
    }
  }

  /** Exchange points for a voucher and show its code on the receipt screen, ready to print. */
  async function redeemVoucher(card: MemberCardRecord, points: number): Promise<void> {
    if (redeeming || !activeRegister || !activeSession) return;
    const register = activeRegister;
    const cashier = activeSession.cashier_id[1];
    const company = register.company_id[0];
    redeeming = true;
    try {
      const { reference, voucher } = await sendOnce(
        `redeem:${card.id}:points:${points}`, `POS-RED-${newRequestId().slice(0, 8)}`,
        async reference => {
          const entry = await api.redeemVoucherPoints(card.id, company, reference, points);
          return { reference, voucher: await api.readIssuedVoucher(entry, company) };
        });
      activeReceiptOrderId = null;
      activeReceiptQueueId = null;
      activeReceiptDoc = {
        storeName: register.name,
        registerCode: register.code,
        receiptNumber: voucher.name,
        referenceKey: reference,
        cashierName: cashier,
        timestamp: activeCatalog?.business_date ?? "",
        state: "paid",
        duplicate: false,
        maskedMemberCard: maskMemberCard(card.name),
        rounding: activeCatalog?.rounding ?? "1",
        currencySymbol,
        currencyPosition,
        locale,
        lines: [],
        subtotal: "0",
        discount: "0",
        tax: "0",
        total: "0",
        change: "0",
        payments: [],
        issuedVoucherCode: voucher.code,
        issuedVoucher: { value: voucher.value, expires: voucher.expires },
      };
      tab = "receipt";
      announce(t("Voucher issued from member points."));
      await refreshCardBalance(card, company);
    } finally {
      redeeming = false;
      render();
    }
  }

  async function redeemReward(card: MemberCardRecord, reward: MembershipRewardRecord): Promise<void> {
    if (redeeming || !activeRegister) return;
    const company = activeRegister.company_id[0];
    redeeming = true;
    try {
      await sendOnce(rewardRequest(card, reward), `POS-RWD-${newRequestId().slice(0, 8)}`,
        reference => api.redeemReward(card.id, company, reference, reward.id, 1));
      env.notice(`Redeemed ${reward.name}.`);
      await refreshCardBalance(card, company);
    } finally {
      redeeming = false;
      render();
    }
  }

  async function refreshCardBalance(card: MemberCardRecord, company: number): Promise<void> {
    const balance = await api.refreshMemberBalance(card.id, company);
    if (activeMemberCard?.id === card.id) activeMemberCard = { ...activeMemberCard, balance };
  }

  async function closeShift(counted: string, note: string): Promise<void> {
    const partition = currentPartitionKey();
    if (closingShift || !partition || !activeSession || !activeRegister) return;
    closingShift = true;
    clearAlert();
    try {
      const parsed = parseUserDecimal(counted, locale);
      if (!parsed || parsed.isNegative()) throw new Error("Enter a nonnegative counted cash amount.");
      if (pendingRefund) {
        throw new Error(t("Open Returns and send the refund of {receipt} again before you close the shift.", { receipt: pendingRefund.receipt }));
      }
      // After closing, the server refuses a receipt that is still on its way.
      await queueCoordinator?.drainOnce(true);
      const queue = await storage.getQueue(partition);
      const waiting = queue.filter(isWaiting).length;
      if (waiting > 0) {
        throw new Error(t("{count} paid receipt(s) of this shift are not in ERP yet. Open Sync Queue and press Check Status, then close the shift.", { count: waiting }));
      }
      const refused = queue.filter(isUnrecorded).length;
      if (refused > 0) {
        throw new Error(t("ERP refused {count} receipt(s) that customers already paid. Open Sync Queue and use Reopen as Cart, or let a Retail Manager use Close with Reason, then close the shift.", { count: refused }));
      }
      activeSession = await api.closeSession(activeSession.id, activeRegister.company_id[0], parsed.normalize().toString(), note.trim());
      announce(t("Shift closed."));
    } catch (err) {
      setError(err);
    } finally {
      closingShift = false;
      render();
    }
  }

  async function restorePendingMovement(partition: string): Promise<void> {
    pendingMovement = await storage.getMeta<CashMovementIntent>(partition, "cash_movement");
    if (pendingMovement) {
      const delta = Decimal.parse(pendingMovement.delta);
      cashMoveKind = delta.isNegative() ? "out" : "in";
      cashMoveAmount = delta.abs().toString();
      cashMoveReason = pendingMovement.reason;
    }
  }

  async function clearPendingMovement(partition: string, key: string): Promise<void> {
    pendingMovement = await storage.updateMeta<CashMovementIntent>(partition, "cash_movement",
      current => current?.key === key ? null : current);
  }

  async function recordCashMovement(): Promise<void> {
    const partition = currentPartitionKey();
    if (!partition || !activeSession || !activeRegister || !storage.durable || recordingMovement) return;
    const sessionId = activeSession.id;
    const companyId = activeRegister.company_id[0];
    const retry = pendingMovement;
    const parsed = retry ? Decimal.parse(retry.delta).abs() : parseUserDecimal(cashMoveAmount, locale);
    if (!parsed?.isPositive()) { setError(new Error(t("Enter a positive cash amount."))); return; }
    const delta = retry?.delta ?? (cashMoveKind === "out" ? parsed.neg() : parsed).normalize().toString();
    const reason = retry?.reason ?? cashMoveReason.trim();
    recordingMovement = true;
    clearAlert();
    render();
    try {
      // Claim the intent before sending so another tab or a restarted terminal can replay the same request.
      const proposed = retry ?? { key: newRequestId(), delta, reason, startedAt: Date.now() };
      const movement = await storage.updateMeta<CashMovementIntent>(partition, "cash_movement", current =>
        retry ? current : current ?? proposed);
      if (!movement || movement.key !== proposed.key) {
        cashMoveAmount = "";
        cashMoveReason = "";
        await openCashTab();
        throw new Error(t("Cash movement updated in another tab. Check the cash events."));
      }
      pendingMovement = movement;
      if (cashRetryExpired(movement)) {
        throw new Error(t("Check the cash events before clearing this expired attempt."));
      }
      try {
        await api.recordCashMovement(sessionId, companyId, delta, reason, movement.key);
      } catch (err) {
        // A refused fresh request has no effect. Keep an ambiguous attempt available for exact replay.
        if (!(err instanceof ClientError && err.diagnostics?.name === "erp.idempotency_result_expired")) {
          if (!retry && err instanceof ClientError && (err.kind === "validation" || err.kind === "permission") &&
              err.status !== 409 && err.status !== 429 && err.diagnostics?.name !== "erp.idempotency_mismatch") {
            await clearPendingMovement(partition, movement.key);
          }
          throw err;
        }
        // The RPC tombstone proves that this exact mutation committed. Reload the cash events below.
      }
      await clearPendingMovement(partition, movement.key);
      cashMoveAmount = "";
      cashMoveReason = "";
      await openCashTab();
    } catch (err) {
      setError(err);
    } finally {
      recordingMovement = false;
      if (!disposed) render();
    }
  }

  async function openCashTab(): Promise<void> {
    if (!activeRegister || !activeSession) return;
    tab = "cash";
    clearAlert();
    try {
      await restorePendingMovement(currentPartitionKey()!);
      activeSession = await api.readSession(activeSession.id, activeRegister.company_id[0]);
      cashEvents = await api.listCashEvents(activeSession.id, activeRegister.company_id[0]);
      expectedCash = canManager && activeSession.state === "open"
        ? await api.expectedCash(activeSession.id, activeRegister.company_id[0]) : null;
      if (restaurantInstalled) {
        openRestaurantChecks = await api.countOpenRestaurantChecks(activeSession.id, activeRegister.company_id[0]);
      }
    } catch (err) {
      setError(err);
    }
    render();
  }

  async function openQueueTab(): Promise<void> {
    tab = "queue";
    clearAlert();
    if (canManager && activeRegister) {
      try {
        lateReviewOrders = await api.listOrders(activeRegister.company_id[0], { state: "review", limit: 25 });
        const sessions = await api.listTerminalSessions(activeRegister.id, activeRegister.company_id[0]);
        sessionsByRegister.set(activeRegister.id, sessions);
        const openOne = sessions.find(s => s.state === "open");
        lateReviewTargetSessionId = openOne?.id ?? null;
      } catch {
        lateReviewOrders = [];
      }
    }
    render();
  }

  async function openDevicesTab(): Promise<void> {
    tab = "devices";
    clearAlert();
    bridgeCaps = await bridge.capabilities();
    render();
  }

  async function pollEventsNow(): Promise<void> {
    if (!activeRegister || !online) return;
    try {
      const page = await api.pollRegisterEvents(activeRegister.id, activeRegister.company_id[0], eventCursor, 50);
      if (page.events.length > 0) {
        const existingIds = new Set(registerEvents.map(e => e.event_id));
        const fresh = page.events.filter(e => !existingIds.has(e.event_id));
        registerEvents = [...fresh.reverse(), ...registerEvents].slice(0, 100);
        eventCursor = page.next_cursor;
        const pk = currentPartitionKey();
        if (pk) await storage.putMeta(pk, "event_cursor", eventCursor);
      }
      render();
    } catch (err) {
      setError(err);
    }
  }

  // -------------------------------------------------------------------------
  // Render helpers
  // -------------------------------------------------------------------------

  async function leaveRegister(destination: "registers" | "overview"): Promise<void> {
    if (leavingRegister) return;
    if (submittingPayment || recordingMovement || refunding || redeeming || closingShift || tenders.length > 0) {
      setError(new Error(t("Finish the payment or cash movement, or remove its tenders before leaving.")));
      return;
    }
    leavingRegister = true;
    root.inert = true;
    try {
      if (activeDraft && (activeDraft.lines.length || activeDraft.partnerId !== null ||
          activeDraft.memberId !== null || activeDraft.promoCode || activeDraft.invoice)) {
        if (!storage.durable) throw new Error(t("Device storage is unavailable. Complete or discard the cart before leaving POS."));
        await storage.putDraft(activeDraft);
      }
      if (!storage.durable && heldDrafts.length) throw new Error(t("Device storage is unavailable. Complete or discard held carts before leaving POS."));
      if (destination === "overview") {
        await env.openMenuAction!("point_of_sale.config_board_window");
        return;
      }
      quoteSequence++;
      quoteAbort?.abort();
      if (quoteTimer !== null) clearTimeout(quoteTimer);
      queueCoordinator?.dispose();
      queueCoordinator = null;
      activeSession = null;
      activeRegister = null;
      activeCatalog = null;
    bundlePicker = null;
    trackingPicker = null;
      activeDraft = null;
      activeQuote = null;
      tab = "registers";
      render();
      await loadRegistersScreen();
    } catch (error) {
      setError(error);
    } finally {
      root.inert = false;
      leavingRegister = false;
    }
  }

  function renderTopbar(): HTMLElement {
    const bar = el("header", undefined, "pos-topbar");
    const left = el("div", undefined, "pos-topbar-group");
    if (tab !== "registers") {
      const switchRegister = button(t("Switch register"), () => env.run(() => leaveRegister("registers")), "pos-btn pos-btn-ghost");
      switchRegister.prepend(icon("store"));
      left.append(switchRegister);
      if (env.openMenuAction) {
        const dashboard = button(t("Back to dashboard"), () => env.run(() => leaveRegister("overview")), "pos-btn pos-btn-ghost");
        dashboard.prepend(icon("log-out"));
        left.append(dashboard);
      }
      left.append(el("span", undefined, "pos-topbar-divider"));
    }
    const titleBox = el("div", undefined, "pos-topbar-brand");
    titleBox.append(el("h1", activeRegister ? `${activeRegister.name} (${activeRegister.code})` : t("POS Terminal"), "pos-title"));
    if (activeSession) {
      titleBox.append(el("div", `${activeSession.name} · ${activeSession.cashier_id[1]}`, "pos-subtitle"));
    }
    left.append(titleBox);

    const right = el("div", undefined, "pos-topbar-group");

    if (activeSession) {
      const navRail = el("nav", undefined, "pos-segmented");
      navRail.setAttribute("aria-label", t("POS Terminal"));
      const navBtn = (target: ScreenTab, label: string, ic: Parameters<typeof icon>[0], onClick: () => void) => {
        const b = button(label, onClick, tab === target ? "pos-btn pos-btn-active" : "pos-btn");
        b.prepend(icon(ic));
        return b;
      };
      navRail.append(navBtn("sell", t("Sell"), "shopping-cart", () => { tab = "sell"; render(); }));
      if (canReturns) {
        navRail.append(navBtn("returns", t("Returns"), "undo-2", () => { void openReturnsTab(); }));
      }
      navRail.append(navBtn("cash", t("Cash & Close"), "wallet", () => { void openCashTab(); }));
      const pendingLabel = queueDiag.pendingCount > 0 ? `${t("Sync Queue")} (${queueDiag.pendingCount})` : t("Sync Queue");
      navRail.append(navBtn("queue", pendingLabel, "refresh-cw", () => { void openQueueTab(); }));
      navRail.append(navBtn("devices", t("Devices"), "printer", () => { void openDevicesTab(); }));
      right.append(navRail);
    }

    const connBadge = el("span", undefined, `pos-badge ${online ? "pos-badge-ok" : "pos-badge-warn"}`);
    connBadge.append(el("span", undefined, "pos-status-dot"), document.createTextNode(online ? t("Online") : t("Offline")));
    right.append(connBadge);

    if (standalone.canInstall()) {
      const installBtn = button(t("Install POS App"), () => { void standalone.promptInstall(); }, "pos-btn pos-btn-primary");
      installBtn.prepend(icon("download"));
      right.append(installBtn);
    }

    if (activeSession) {
      if (restaurantInstalled && activeRegister) {
        const restBtn = button(t("Restaurant"), () => env.run(() => env.open({
          type: "ir.actions.client",
          name: "Restaurant & Kitchen",
          tag: "pos_restaurant.terminal",
          target: "current",
          params: { config_id: activeRegister!.id, session_id: activeSession!.id },
        })), "pos-btn");
        restBtn.prepend(icon("utensils"));
        right.append(restBtn);
      }
      const fsBtn = button(standalone.isFullscreen() ? t("Exit Fullscreen") : t("Fullscreen"), () => {
        void standalone.toggleFullscreen();
      }, "pos-btn pos-btn-ghost");
      fsBtn.prepend(icon("maximize"));
      right.append(fsBtn);
    }
    bar.append(left, right);
    compactNavigation(bar);
    return bar;
  }

  function renderRegistersView(): HTMLElement {
    const body = el("div", undefined, "pos-body");
    const container = el("div", undefined, "pos-registers-container");

    const metaBar = el("div", undefined, "pos-row-between");
    const connBadge = el("span", undefined, `pos-badge ${online ? "pos-badge-ok" : "pos-badge-warn"}`);
    connBadge.append(el("span", undefined, "pos-status-dot"), document.createTextNode(online ? t("Online") : t("Offline")));
    metaBar.append(
      el("p", t("Select a register to open or resume a standalone shift."), "pos-subtitle"),
      connBadge,
    );
    container.append(metaBar);

    if (!registersLoaded) {
      body.append(container);
      return body;
    }
    if (registers.length === 0) {
      const empty = el("div", undefined, "pos-empty-state");
      empty.append(
        icon("store"),
        el("p", t("No active registers in {company}.", { company: currentCompanyName }), "pos-empty-state-title"),
      );
      container.append(empty);
      body.append(container);
      return body;
    }

    const grid = el("div", undefined, "pos-register-grid");
    for (const reg of registers) {
      const sessions = sessionsByRegister.get(reg.id) ?? [];
      const openShift = sessions.find(s => s.state === "open");
      const occupied = !canManager && reg.shift_status === "Open" && reg.shift_cashier_id && reg.shift_cashier_id[0] !== uid;
      const scheduled = occupied || openShift ? [] : sessions.filter(s => s.state === "scheduled")
        .sort((a, b) => a.starts_at.localeCompare(b.starts_at) || a.id - b.id);
      const hasSchedule = scheduled.length > 0;
      const pendingLocal = pendingCountsByRegister.get(reg.id) ?? 0;

      const cardCls = openShift
        ? "pos-card pos-card-register pos-card-register-open"
        : hasSchedule
          ? "pos-card pos-card-register pos-card-register-scheduled"
          : "pos-card pos-card-register";
      const card = el("article", undefined, cardCls);

      const head = el("div", undefined, "pos-card-head");
      const nameWrap = el("div");
      nameWrap.append(el("h3", reg.name, "pos-title"), el("div", `${reg.code} · ${reg.company_id[1]}`, "pos-subtitle"));
      const badgeClass = openShift ? "pos-badge pos-badge-ok" : hasSchedule ? "pos-badge pos-badge-warn" : "pos-badge";
      const statusBadge = el("span", undefined, badgeClass);
      statusBadge.append(el("span", undefined, "pos-status-dot"), document.createTextNode(openShift ? t("Open") : hasSchedule ? t("Scheduled") : reg.shift_status));
      head.append(nameWrap, statusBadge);
      card.append(head);

      const dl = el("dl", undefined, "pos-card-meta");
      const actions = el("div", undefined, "pos-card-actions");
      const drawer = el("div", undefined, "pos-form-grid");
      drawer.hidden = true;
      const details = (shift?: PosSessionRecord) => {
        const add = (k: string, v: string) => dl.append(el("dt", k), el("dd", v));
        dl.replaceChildren();
        if (shift) {
          add(t("Shift"), shift.name);
          add(t("Schedule"), shiftTime(shift));
          add(t("Cashier"), shift.cashier_id[1]);
          add(t("Opening cash"), `${shift.currency_id[1]} ${shift.opening_cash}`);
          if (shift.state === "scheduled") add(t("Expected in drawer"), `${shift.currency_id[1]} ${shift.expected_opening}`);
        }
        if (pendingLocal > 0) add(t("Sync Queue"), t("Local queue pending: {count}", { count: pendingLocal }));
        dl.hidden = !dl.childElementCount;
      };
      if (openShift) {
        details(openShift);
        const resume = button(t("Resume Shift"), () => env.run(() => enterSession(reg, openShift)), "pos-btn pos-btn-primary");
        resume.prepend(icon("monitor"));
        actions.append(resume);
      } else if (hasSchedule) {
        // Several shifts may be planned on the same register. Never open one by RPC row order.
        let selected = scheduled.length === 1 ? scheduled[0] : scheduled.find(s => s.id === selectedShift.get(reg.id));
        const input = (label: string, key: "counted" | "reason") => {
          const field = el("label", undefined, "pos-field");
          const box = el("input", undefined, key === "counted" ? "pos-input pos-num" : "pos-input");
          box.addEventListener("input", () => {
            if (selected) openingInputs.get(selected.id)![key] = box.value;
            showReason();
          });
          field.append(el("span", label), box);
          return { field, box };
        };
        const counted = input(t("Counted cash"), "counted");
        counted.box.inputMode = "decimal";
        const reason = input(t("Reason for the difference"), "reason");
        reason.box.maxLength = 500;
        const showReason = () => {
          reason.field.hidden = parseUserDecimal(counted.box.value, locale)?.eq(Decimal.parse(selected?.expected_opening ?? "0")) ?? true;
        };
        drawer.append(counted.field, reason.field);
        const openBtn = button(t("Open Shift"), () => env.run(async () => {
          if (!selected || !online || openingShift) return;
          const id = selected.id;
          const cash = parseUserDecimal(counted.box.value, locale);
          if (!cash || cash.isNegative()) throw new Error(t("Enter the cash that you counted in the drawer."));
          openingShift = true;
          openBtn.disabled = true;
          try {
            const opened = await api.openSession(id, reg.company_id[0], cash.normalize().toString(),
              reason.field.hidden ? "" : reason.box.value.trim());
            openingInputs.delete(id);
            await enterSession(reg, opened);
          } catch (err) {
            // Another shift may have closed with a new count since this card was drawn.
            await loadRegistersScreen();
            throw err;
          } finally {
            openingShift = false;
            if (!disposed && tab === "registers") render();
          }
        }), "pos-btn pos-btn-primary");
        openBtn.prepend(icon("store"));
        const update = () => {
          details(selected);
          drawer.hidden = !selected;
          if (selected) {
            const typed = openingInputs.get(selected.id)
              ?? { counted: Decimal.parse(selected.opening_cash).normalize().toString(), reason: "" };
            openingInputs.set(selected.id, typed);
            counted.box.value = typed.counted;
            reason.box.value = typed.reason;
            showReason();
          }
          openBtn.disabled = !selected || !online || openingShift;
        };
        if (scheduled.length > 1) {
          const picker = el("select", undefined, "pos-select");
          picker.setAttribute("aria-label", t("Choose a shift for {register}", { register: reg.name }));
          picker.append(new Option(t("Choose a shift"), ""));
          for (const shift of scheduled) {
            picker.append(new Option(`${shiftTime(shift)} · ${shift.cashier_id[1]} · ${shift.name}`, String(shift.id)));
          }
          picker.value = selected ? String(selected.id) : "";
          picker.addEventListener("change", () => {
            selected = scheduled.find(s => s.id === Number(picker.value));
            if (selected) selectedShift.set(reg.id, selected.id);
            else selectedShift.delete(reg.id);
            update();
          });
          card.append(picker);
        }
        update();
        actions.append(openBtn);
      } else {
        details();
        card.append(el("p", occupied ? t("Another cashier is operating this register.") : t("No shifts assigned to your account for this register."), "pos-subtitle"));
      }
      card.append(dl, drawer);
      if (env.openAction) {
        const register = { domain: [["config_id", "=", reg.id]], context: { default_config_id: reg.id } };
        if (canManager) {
          const sched = button(t("Schedule Shift"), () => env.run(() => env.openAction!({
            xmlId: "point_of_sale.session_window", viewMode: "form", ...register,
          })), openShift || hasSchedule ? "pos-btn" : "pos-btn pos-btn-primary");
          sched.prepend(icon("plus"));
          sched.disabled = !online;
          actions.append(sched);
        }
        const shiftsBtn = button(t("Manage Shifts"), () => env.run(() => env.openAction!({
          xmlId: "point_of_sale.session_board_window", viewMode: "list", ...register,
        })), "pos-btn");
        shiftsBtn.disabled = !online;
        actions.append(shiftsBtn);
      }
      card.append(actions);
      grid.append(card);
    }

    container.append(grid);
    body.append(container);
    return body;
  }

  function renderSellView(): HTMLElement {
    const wrapper = el("div", undefined, "pos-root");
    const itemCount = activeDraft?.lines.length ?? 0;
    const units = activeDraft?.lines.reduce((sum, line) => sum.add(Decimal.parse(line.qty)), Decimal.ZERO).normalize().toString() ?? "0";

    // Mobile switcher (<768px)
    const mobileTabs = el("div", undefined, "pos-mobile-tabs");
    mobileTabs.append(
      button(t("Products"), () => { mobilePane = "catalog"; render(); }, mobilePane === "catalog" ? "pos-btn pos-btn-active" : "pos-btn"),
      button(t("Cart ({count})", { count: units }), () => { mobilePane = "cart"; render(); }, mobilePane === "cart" ? "pos-btn pos-btn-active" : "pos-btn"),
    );
    wrapper.append(mobileTabs);

    const layout = el("div", undefined, "pos-sell-layout");
    layout.dataset["mobilePane"] = mobilePane;

    // LEFT PANE: Catalog + Search + Scan
    const catalogPane = el("section", undefined, "pos-pane pos-pane-catalog");
    const catHead = el("div", undefined, "pos-pane-head");
    const scanInput = document.createElement("input");
    scanInput.type = "search";
    scanInput.className = "pos-input pos-input-grow";
    scanInput.placeholder = t("Scan barcode or search product…");
    scanInput.value = searchQuery;
    scanInput.dataset["posScanInput"] = "true";
    scanInput.setAttribute("aria-label", t("Scan barcode or search product…"));
    scanInput.addEventListener("input", () => {
      searchQuery = scanInput.value;
      catScroll.scrollTop = 0;
      renderCatalogGrid();
    });
    scanInput.addEventListener("keydown", e => {
      if (e.key === "Enter" && scanInput.value.trim()) {
        e.preventDefault();
        e.stopPropagation();
        const code = scanInput.value.trim();
        scanInput.value = "";
        searchQuery = "";
        void handleScannedValue(code);
      }
    });

    const modeSeg = el("div", undefined, "pos-segmented");
    modeSeg.setAttribute("role", "group");
    modeSeg.setAttribute("aria-label", t("Scan mode"));
    for (const [val, lbl, tip] of [
      ["item", t("Product"), t("Scan product barcode")],
      ["member", t("Card"), t("Scan loyalty card")],
      ["voucher", t("Voucher"), t("Scan voucher code")],
    ] as const) {
      const b = button(lbl, () => {
        scanMode = val;
        render();
      }, scanMode === val ? "pos-btn pos-btn-active" : "pos-btn");
      b.title = tip;
      modeSeg.append(b);
    }

    const syncCatBtn = button("", () => env.run(async () => {
      if (!activeSession || !activeRegister) return;
      const pk = currentPartitionKey()!;
      const delta = await api.loadBundleCatalog(activeSession.id, activeRegister.company_id[0], activeCatalog?.catalog_id ?? null);
      activeCatalog = applyCatalogDelta(activeCatalog, delta);
      barcodeIndex = buildBarcodeIndex(activeCatalog.products);
      await storage.putCatalog(pk, activeCatalog);
      announce(`Catalog #${activeCatalog.catalog_id} synced.`);
      render();
    }), "pos-btn");
    syncCatBtn.setAttribute("aria-label", t("Refresh catalog"));
    syncCatBtn.append(icon("refresh-cw"));
    catHead.append(scanInput, modeSeg, syncCatBtn);

    const catScroll = el("div", undefined, "pos-pane-scroll");
    const grid = el("div", undefined, "pos-catalog-grid");

    const renderCatalogGrid = () => {
      grid.replaceChildren();
      const q = searchQuery.trim().toLowerCase();
      const all = activeCatalog?.products ?? [];
      const filtered = q
        ? all.filter(p => p.name.toLowerCase().includes(q) || (p.barcode ?? "").toLowerCase().includes(q))
        : all;
      if (filtered.length === 0) {
        grid.append(el("p", t("No matching products."), "pos-subtitle"));
        return;
      }
      const qtyByProduct = new Map<number, Decimal>();
      for (const l of activeDraft?.lines ?? []) {
        const prev = qtyByProduct.get(l.productId) ?? Decimal.ZERO;
        qtyByProduct.set(l.productId, prev.add(Decimal.parse(l.qty)));
      }
      for (const product of catalogPage.show(grid, filtered, q, renderCatalogGrid)) {
        const defaultChoices = defaultSelection(product);
        let priceLabel: string;
        let unavailable: string | undefined;
        try {
          const unit =
            resolveBundle(product, Decimal.ONE, "preview", defaultChoices)?.unit ??
            frozenUnitPrice(product, Decimal.ONE);
          priceLabel = money(unit);
        } catch (error) {
          if (product.bundle?.slots.some(slot => slot.options.length > 1)) {
            priceLabel = t("Choose options");
          } else {
            unavailable = errorMessage(error);
            priceLabel = unavailable;
          }
        }
        const inCart = qtyByProduct.get(product.product_id);
        const tile = button("", () => addProductToCart(product), inCart?.isPositive() ? "pos-product-tile pos-product-tile-in-cart" : "pos-product-tile");
        tile.disabled = unavailable !== undefined;
        if (inCart?.isPositive()) {
          tile.append(el("span", inCart.normalize().toString(), "pos-tile-qty-badge"));
        }
        const info = el("div", undefined, "pos-product-info");
        info.append(
          el("span", product.name, "pos-product-name"),
          el("span", product.barcode ?? `#${product.product_id}`, "pos-product-code"),
        );
        tile.append(info, el("span", priceLabel, "pos-product-price"));
        grid.append(tile);
      }
    };
    renderCatalogGrid();

    if (ambiguousMatches) {
      const box = el("div", undefined, "pos-alert pos-alert-warn");
      const msg = el("div");
      msg.append(el("strong", `${t("Multiple products match \"{raw}\":", { raw: ambiguousMatches.raw })} `));
      for (const m of ambiguousMatches.matches) {
        msg.append(button(m.name, () => {
          ambiguousMatches = null;
          addProductToCart(m);
        }, "pos-btn"));
      }
      box.append(msg, button(t("Cancel"), () => { ambiguousMatches = null; render(); }, "pos-btn"));
      catScroll.append(box);
    }

    if (trackingPicker) {
      const pending = trackingPicker;
      const panel = el("form", undefined, "pos-bundle-picker");
      const label = el("label", pending.product.tracking === "serial" ? t("Serial number") : t("Lot number"));
      const input = document.createElement("input");
      input.className = "pos-input";
      input.setAttribute("data-pos-tracking", "");
      input.required = true;
      input.maxLength = 256;
      input.value = pending.value;
      input.addEventListener("input", () => { pending.value = input.value; });
      label.append(input);
      const apply = el("button", t("Add to cart"), "pos-btn pos-btn-primary");
      apply.type = "submit";
      panel.addEventListener("submit", event => {
        event.preventDefault();
        applyTracking(input.value);
      });
      panel.append(el("h3", pending.product.name, "pos-title"), label, apply,
        button(t("Cancel"), () => { trackingPicker = null; render(); }, "pos-btn"));
      catScroll.append(panel);
    } else if (bundlePicker) {
      const pending = bundlePicker;
      const bundle = pending.product.bundle!;
      const panel = el("section", undefined, "pos-bundle-picker");
      panel.setAttribute("aria-label", pending.product.name);
      panel.append(el("h3", pending.product.name, "pos-title"));
      const status = el("output");
      const apply = button(
        t("Add to cart"),
        () => {
          bundlePicker = null;
          addProductToCart(pending.product, pending.quantity, pending.choices);
        },
        "pos-btn pos-btn-primary",
      );
      function preview() {
        try {
          const resolved = resolveBundle(pending.product, pending.quantity, "preview", pending.choices)!;
          status.textContent = money(resolved.unit.mul(pending.quantity));
          apply.disabled = false;
        } catch (error) {
          status.textContent = errorMessage(error);
          apply.disabled = true;
        }
      }
      for (const slot of bundle.slots) {
        const label = el("label", undefined, "pos-field");
        label.append(el("span", `${slot.name} × ${slot.qty}`));
        const select = document.createElement("select");
        select.className = "pos-select";
        select.dataset["posBundleChoice"] = "true";
        for (const opt of slot.options) {
          const row = document.createElement("option");
          row.value = String(opt.product_id);
          const extra = Decimal.parse(opt.extra).mul(Decimal.parse(slot.qty));
          row.textContent = opt.item.name + (extra.isZero() ? "" : ` (+${money(extra)})`);
          row.selected = pending.choices.slots.some(c => c.slot_id === slot.id && c.product_id === opt.product_id);
          select.append(row);
        }
        select.addEventListener("change", () => {
          pending.choices = {
            version: 1,
            slots: pending.choices.slots.map(c =>
              c.slot_id === slot.id ? { slot_id: slot.id, product_id: Number(select.value) } : c,
            ),
          };
          preview();
        });
        label.append(select);
        panel.append(label);
      }
      preview();
      panel.append(
        status,
        apply,
        button(
          t("Cancel"),
          () => {
            bundlePicker = null;
            render();
          },
          "pos-btn",
        ),
      );
      catScroll.append(panel);
    } else {
      catScroll.append(grid);
    }
    catalogPane.append(catHead, catScroll);

    // RIGHT PANE: Cart + Member/Customer + Promo + Totals + Pay
    const cartPane = el("section", undefined, "pos-pane pos-pane-cart pos-order-pane");
    const cartHead = el("div", undefined, "pos-pane-head");
    cartHead.append(el("h2", t("Cart ({count})", { count: units }), "pos-title"));
    cartPane.setAttribute("aria-busy", String(quoteUpdating));
    const cartHeadActions = el("div", undefined, "pos-pane-head-actions");
    const holdBtn = button(t("Hold Draft"), () => env.run(async () => {
      if (!activeDraft || activeDraft.lines.length === 0 || tendersBlock()) return;
      await holdActive();
      await storage.putDraft(activeDraft);
      scheduleQuote();
    }), "pos-btn pos-btn-sm");
    holdBtn.disabled = itemCount === 0;

    if (confirmClearCart && itemCount > 0) {
      const yesClear = button(t("Confirm Clear?"), () => {
        confirmClearCart = false;
        if (!activeDraft || tendersBlock()) return;
        // A new key: the old one can still name a refused receipt in the queue.
        mutateDraft(d => ({ ...d, cartKey: generateCartKey(activeRegister?.code ?? "pos"), lines: [], promoCode: "", invoice: false }));
      }, "pos-btn pos-btn-sm pos-btn-danger");
      const noClear = button(t("Cancel"), () => {
        confirmClearCart = false;
        render();
      }, "pos-btn pos-btn-sm pos-btn-ghost");
      cartHeadActions.append(yesClear, noClear);
    } else {
      const clearBtn = button(t("Clear Cart"), () => {
        if (!activeDraft || itemCount === 0 || tendersBlock()) return;
        confirmClearCart = true;
        render();
      }, "pos-btn pos-btn-sm pos-btn-ghost");
      clearBtn.disabled = itemCount === 0;
      cartHeadActions.append(holdBtn, clearBtn);
    }
    cartHead.append(cartHeadActions);

    const cartScroll = el("div", undefined, "pos-pane-scroll pos-order-scroll");

    // Held drafts list (device-local)
    if (heldDrafts.length > 0) {
      const heldBox = el("details", undefined, "pos-details");
      heldBox.append(el("summary", t("Held Drafts ({count})", { count: heldDrafts.length })));
      heldBox.append(el("p", t("Held drafts are stored on this device only."), "pos-subtitle"));
      for (const hd of heldDrafts) {
        const row = el("div", undefined, "pos-row-between");
        const actGrp = el("div", undefined, "pos-row");
        actGrp.append(
          button(t("Resume"), () => env.run(async () => {
            if (!heldDrafts.includes(hd) || tendersBlock()) return;
            heldDrafts = heldDrafts.filter(x => x.id !== hd.id);
            await switchCart(hd);
            await storage.deleteDraft(hd.partition, hd.id);
          }), "pos-btn pos-btn-sm"),
          button(t("Discard"), () => env.run(async () => {
            const pk = currentPartitionKey()!;
            await storage.deleteDraft(pk, hd.id);
            heldDrafts = heldDrafts.filter(x => x.id !== hd.id);
            render();
          }), "pos-btn pos-btn-sm pos-btn-danger"),
        );
        row.append(el("span", `${hd.label || hd.cartKey} (${hd.lines.length})`), actGrp);
        heldBox.append(row);
      }
      cartScroll.append(heldBox);
    }

    // Cart items
    const quotedByKey = new Map(displayLines(activeQuote?.lines ?? []).map(l => [l.key, l]));
    const cartList = el("div", undefined, "pos-cart-list");
    if (!activeDraft || activeDraft.lines.length === 0) {
      const emptyCart = el("div", undefined, "pos-empty-state");
      emptyCart.append(
        icon("shopping-cart"),
        el("p", t("Cart is empty. Scan a barcode or pick a product."), "pos-subtitle"),
      );
      cartList.append(emptyCart);
    } else {
      for (const line of activeDraft.lines) {
        const qLine = quotedByKey.get(line.key);
        const row = el("div", undefined, "pos-cart-row");
        row.dataset["line"] = line.key;
        row.classList.toggle("pos-latest-line", latestLine === line.key);
        const top = el("div", undefined, "pos-cart-row-top");
        const displayTotal = qLine ? qLine.total : Decimal.parse(line.qty).mul(Decimal.parse(line.unitPrice)).toString();
        top.append(el("span", line.name, "pos-cart-row-name"), el("span", money(displayTotal), "pos-cart-row-total pos-num"));
        row.append(top);
        if (line.lotName) row.append(el("small", line.lotName, "pos-subtitle"));
        if (qLine?.bundle_group)
          row.append(
            el("small", qLine.bundle_group.contents.map(c => `${c.qty} × ${c.name}`).join(" · "), "pos-subtitle"),
          );

        const sub = el("div", undefined, "pos-subtitle");
        const unitStr = money(qLine ? qLine.unit_price : line.unitPrice);
        sub.textContent = qLine && !Decimal.parse(qLine.discount).isZero()
          ? `${unitStr} · ${t("Discount")} -${money(qLine.discount)}`
          : unitStr;
        sub.classList.add("pos-unit-price");

        const ctrls = el("div", undefined, "pos-cart-row-controls");
        const qtyGroup = el("div", undefined, "pos-qty-group");
        const step = (add: boolean) => {
          // A second tap can arrive before the asynchronous price refresh renders the first.
          const current = activeDraft?.lines.find(item => item.key === line.key);
          if (!current) return;
          const qty = Decimal.parse(current.qty);
          updateLineQty(line.key, add ? qty.add(Decimal.ONE) : qty.sub(Decimal.ONE));
        };
        const decBtn = button("−", () => step(false), "pos-btn");
        decBtn.setAttribute("aria-label", t("Decrease quantity of {name}", { name: line.name }));
        const qtyIn = document.createElement("input");
        qtyIn.type = "text";
        qtyIn.inputMode = "decimal";
        qtyIn.className = "pos-input pos-qty-input";
        qtyIn.value = line.qty;
        qtyIn.addEventListener("focus", () => qtyIn.select());
        qtyIn.setAttribute("aria-label", t("Quantity of {name}", { name: line.name }));
        qtyIn.addEventListener("change", () => {
          const parsed = parseUserDecimal(qtyIn.value, locale);
          if (parsed) updateLineQty(line.key, parsed);
          else qtyIn.value = line.qty;
        });
        const incBtn = button("+", () => step(true), "pos-btn");
        incBtn.setAttribute("aria-label", t("Increase quantity of {name}", { name: line.name }));
        if (activeCatalog?.products.find(p => p.product_id === line.productId)?.tracking === "serial") {
          qtyIn.readOnly = true;
          decBtn.disabled = true;
          incBtn.disabled = true;
        }
        qtyGroup.append(decBtn, qtyIn, incBtn);

        const remBtn = button("", () => updateLineQty(line.key, Decimal.ZERO), "pos-btn pos-btn-ghost pos-line-remove");
        remBtn.setAttribute("aria-label", `${t("Remove")} ${line.name}`);
        remBtn.append(icon("trash"));
        ctrls.append(sub, qtyGroup, remBtn);
        row.append(ctrls);
        cartList.append(row);
      }

      // Render promotional gift lines separately (non-editable)
      for (const qLine of activeQuote?.lines ?? []) {
        if (!qLine.is_gift) continue;
        const gRow = el("div", undefined, "pos-cart-row");
        const top = el("div", undefined, "pos-cart-row-top");
        top.append(
          el("span", `${qLine.name} × ${qLine.qty}`, "pos-cart-row-name"),
          el("span", t("Gift"), "pos-badge pos-badge-ok"),
        );
        gRow.append(top);
        cartList.append(gRow);
      }
    }

    // Customer & Member lookup block (clean inset sub-panel)
    const memberBox = el("div", undefined, "pos-subpanel");
    const memberHead = el("div", undefined, "pos-row-between");
    memberHead.append(el("span", t("Customer & Member"), "pos-section-label"));
    if (activeDraft?.partnerName || activeDraft?.memberMaskedCard) {
      memberHead.append(button(t("Remove"), () => {
        activeMemberCard = null;
        pendingOwnerSwap = null;
        mutateDraft(d => ({
          ...d,
          partnerId: null,
          partnerName: null,
          memberId: null,
          memberMaskedCard: null,
          memberOwnerId: null,
          memberOwnerName: null,
        }));
      }, "pos-btn pos-btn-sm pos-btn-ghost"));
    }
    memberBox.append(memberHead);
    if (activeDraft?.partnerName || activeDraft?.memberMaskedCard) {
      const infoRow = el("div", undefined, "pos-row");
      if (activeDraft.partnerName) infoRow.append(el("span", activeDraft.partnerName, "pos-badge pos-badge-accent"));
      if (activeDraft.memberMaskedCard) {
        infoRow.append(el("span", `${t("Member Card")}: ${activeDraft.memberMaskedCard}`, "pos-badge pos-badge-ok"));
      }
      if (activeMemberCard) {
        infoRow.append(el("span", `${t("Posted points")}: ${activeMemberCard.balance}`, "pos-subtitle"));
        if (programEarnMeta && activeQuote) {
          const earnStep = Decimal.parse(programEarnMeta.earn_step);
          if (earnStep.isPositive()) {
            const merch = Decimal.parse(activeQuote.total).sub(Decimal.parse(activeQuote.tax)).max(Decimal.ZERO);
            const est = merch.div(earnStep).floor();
            infoRow.append(el("span", `${t("Estimated earn")}: +${est.toString()}`, "pos-badge pos-badge-ok"));
          }
        }
        if (online) {
          infoRow.append(button(t("Refresh Balance"), () => env.run(async () => {
            if (!activeMemberCard || !activeRegister) return;
            const bal = await api.refreshMemberBalance(activeMemberCard.id, activeRegister.company_id[0]);
            activeMemberCard = { ...activeMemberCard, balance: bal };
            render();
          }), "pos-btn pos-btn-sm"));
        }
      }
      memberBox.append(infoRow);
    }

    if (pendingOwnerSwap) {
      const swap = el("div", undefined, "pos-alert pos-alert-warn");
      swap.append(
        el("span", t("Member card belongs to {owner}. Replace current customer?", { owner: pendingOwnerSwap.card.partner_id[1] })),
        el("div", undefined, "pos-row"),
      );
      const btns = swap.lastElementChild!;
      btns.append(
        button(t("Replace customer"), () => attachMemberCard(pendingOwnerSwap!.card, true), "pos-btn pos-btn-sm pos-btn-primary"),
        button(t("Keep current"), () => { pendingOwnerSwap = null; render(); }, "pos-btn pos-btn-sm"),
      );
      memberBox.append(swap);
    }

    const searchMemberRow = el("div", undefined, "pos-search-inline");
    const memberInput = document.createElement("input");
    memberInput.type = "text";
    memberInput.className = "pos-input";
    memberInput.placeholder = t("Find member card or customer…");
    const findMemberBtn = button(t("Member"), () => env.run(() => lookupMemberCard(memberInput.value)), "pos-btn pos-btn-sm");
    findMemberBtn.disabled = !online;
    const findPartnerBtn = button(t("Customer"), () => env.run(async () => {
      if (!activeRegister) return;
      partnerSearchResults = await api.searchPartners(memberInput.value, activeRegister.company_id[0]);
      render();
    }), "pos-btn pos-btn-sm");
    findPartnerBtn.disabled = !online;
    searchMemberRow.append(memberInput, findMemberBtn, findPartnerBtn);
    memberBox.append(searchMemberRow);

    if (memberSearchResults.length > 0) {
      const resRow = el("div", undefined, "pos-row");
      for (const card of memberSearchResults) {
        resRow.append(button(`${card.name} · ${card.partner_id[1]} (${card.balance} pts)`, () => {
          memberSearchResults = [];
          attachMemberCard(card);
        }, "pos-btn pos-btn-sm"));
      }
      memberBox.append(resRow);
    }
    if (partnerSearchResults.length > 0) {
      const resRow = el("div", undefined, "pos-row");
      for (const p of partnerSearchResults) {
        resRow.append(button(p.phone ? `${p.name} (${p.phone})` : p.name, () => {
          partnerSearchResults = [];
          mutateDraft(d => ({ ...d, partnerId: p.id, partnerName: p.name }));
        }, "pos-btn pos-btn-sm"));
      }
      memberBox.append(resRow);
    }

    // Membership Desk point redemption (shown only when server authorized `can_member_service`)
    if (canMemberService && activeMemberCard && online && activeRegister) {
      const redeemDetails = el("details", undefined, "pos-details");
      redeemDetails.append(el("summary", t("Redeem Points")));
      const ptsRow = el("div", undefined, "pos-row");
      const ptsInput = document.createElement("input");
      ptsInput.type = "number";
      ptsInput.min = "1";
      ptsInput.className = "pos-input pos-input-grow";
      ptsInput.placeholder = t("Points to Voucher");
      ptsRow.append(ptsInput, button(t("Redeem Voucher"), () => env.run(async () => {
        const pts = Number(ptsInput.value);
        if (!Number.isSafeInteger(pts) || pts <= 0) throw new Error("Enter positive points.");
        await redeemVoucher(activeMemberCard!, pts);
      }), "pos-btn pos-btn-sm"));
      redeemDetails.append(ptsRow);
      for (const rew of programRewards) {
        const rr = el("div", undefined, "pos-row-between");
        rr.append(
          el("span", `${rew.name} (${rew.points_cost} pts)`),
          button(unanswered.has(rewardRequest(activeMemberCard, rew)) ? t("Send Redemption Again") : t("Redeem"),
            () => env.run(() => redeemReward(activeMemberCard!, rew)), "pos-btn pos-btn-sm"),
        );
        redeemDetails.append(rr);
      }
      memberBox.append(redeemDetails);
    }

    // Promo code input + applied / rejected list (clean inset sub-panel)
    const promoBox = el("div", undefined, "pos-subpanel");
    promoBox.append(el("span", t("Promo code"), "pos-section-label"));
    const promoRow = el("div", undefined, "pos-row");
    const promoInput = document.createElement("input");
    promoInput.type = "text";
    promoInput.className = "pos-input pos-input-grow";
    promoInput.placeholder = t("Promo code");
    promoInput.value = activeDraft?.promoCode ?? "";
    const applyPromoBtn = button(t("Apply"), () => {
      mutateDraft(d => ({ ...d, promoCode: promoInput.value.trim() }));
    }, "pos-btn");
    promoRow.append(promoInput, applyPromoBtn);
    if (activeDraft?.promoCode) {
      promoRow.append(button(t("Remove"), () => {
        mutateDraft(d => ({ ...d, promoCode: "" }));
      }, "pos-btn pos-btn-ghost"));
    }
    promoBox.append(promoRow);

    if (activeQuote && (activeQuote.promotion.applications.length > 0 || activeQuote.promotion.rejected.length > 0)) {
      const plist = el("div", undefined, "pos-promo-list");
      for (const app of activeQuote.promotion.applications) {
        plist.append(el("div", `✓ ${app.name} (-${money(app.discount)})`, "pos-badge pos-badge-ok"));
      }
      for (const rej of activeQuote.promotion.rejected) {
        plist.append(el("div", `• ${describeRejectionReason(rej)}`, "pos-subtitle"));
      }
      promoBox.append(plist);
    }
    // Keep auxiliary forms out of the item list until the cashier needs them.
    const extras = el("div", undefined, "pos-cart-extras");
    const memberTools = el("details");
    const promoTools = el("details");
    const memberLabel = activeDraft?.partnerName || activeDraft?.memberMaskedCard || t("Customer");
    const promoLabel = activeDraft?.promoCode || t("Promo code");
    for (const [panel, label, content] of [[memberTools, memberLabel, memberBox], [promoTools, promoLabel, promoBox]] as const) {
      const summary = el("summary", label);
      summary.title = label;
      panel.append(summary, content);
      panel.name = "pos-cart-tools";
      extras.append(panel);
    }
    memberTools.classList.toggle("pos-applied", !!(activeDraft?.partnerName || activeDraft?.memberMaskedCard));
    promoTools.classList.toggle("pos-applied", !!activeDraft?.promoCode);
    memberTools.open = !!pendingOwnerSwap || !!memberSearchResults.length || !!partnerSearchResults.length || extrasOpen === 0;
    promoTools.open = !memberTools.open && (extrasOpen === 1 || !!activeQuote?.promotion.rejected.length);
    cartScroll.append(extras, cartList);

    // Cart footer: Totals + Pay button
    const cartFoot = el("div", undefined, "pos-pane-foot");
    const subtotalVal = activeDraft?.lines
      .reduce((acc, l) => acc.add(Decimal.parse(l.qty).mul(Decimal.parse(l.unitPrice))), Decimal.ZERO)
      .toString() ?? "0";
    const discVal = activeQuote?.discount ?? "0";
    const taxVal = activeQuote?.tax ?? "0";
    const totalVal = activeQuote?.total ?? subtotalVal;

    const sumGrid = el("div", undefined, "pos-summary-grid");
    sumGrid.append(el("span", t("Subtotal")), el("span", money(subtotalVal), "pos-num"));
    if (!Decimal.parse(discVal).isZero()) {
      sumGrid.append(el("span", t("Discount")), el("span", `-${money(discVal)}`, "pos-num pos-summary-discount"));
    }
    if (!Decimal.parse(taxVal).isZero()) {
      sumGrid.append(el("span", t("Tax")), el("span", money(taxVal), "pos-num"));
    }
    if (sumGrid.childElementCount > 2) cartFoot.append(sumGrid);

    const payBtn = button("", () => {
      if (!activeDraft || activeDraft.lines.length === 0) return;
      tab = "pay";
      const received = tenders.reduce((sum, item) => sum.add(Decimal.parse(item.amount)), Decimal.ZERO);
      const due = activeQuote ? paymentTotal(activeQuote, activeCatalog?.payment_methods ?? [], tenders, selectedMethodId) : Decimal.parse(totalVal);
      tenderAmountInput = due.sub(received).max(Decimal.ZERO).toString();
      void refreshQuoteNow();
    }, "pos-btn pos-btn-primary pos-btn-lg pos-btn-block");
    payBtn.disabled = itemCount === 0 || drainModePaused;
    payBtn.classList.add("pos-pay-now");
    if (quoteUpdating) showPendingPrice(payBtn);
    else payBtn.append(icon("credit-card"), el("span", t("Pay")), document.createTextNode(" "), el("strong", money(totalVal), "pos-num"));
    cartFoot.append(payBtn);

    cartPane.append(cartHead, cartScroll, cartFoot);
    layout.append(catalogPane, cartPane);
    wrapper.append(layout);
    return wrapper;
  }

  function renderPayView(): HTMLElement {
    const body = el("div", undefined, "pos-body");
    const split = el("div", undefined, "pos-split-screen");

    const methods = activeCatalog?.payment_methods ?? [];
    const totalDec = paymentTotal(activeQuote, methods, tenders, selectedMethodId);
    const adjustment = totalDec.sub(Decimal.parse(activeQuote?.total ?? "0"));
    let paidDec = Decimal.ZERO;
    for (const item of tenders) paidDec = paidDec.add(Decimal.parse(item.amount));
    const remaining = totalDec.sub(paidDec).max(Decimal.ZERO);
    const change = paidDec.sub(totalDec).max(Decimal.ZERO);

    // Left: Payment methods & input
    const leftCard = el("div", undefined, "pos-card");
    const head = el("div", undefined, "pos-card-header");
    const headLeft = el("div", undefined, "pos-row");
    const backBtn = button(t("Back to Cart"), () => { tab = "sell"; render(); }, "pos-btn pos-btn-ghost");
    backBtn.prepend(icon("chevron-left"));
    headLeft.append(backBtn, el("h2", t("1. Payment"), "pos-title"));
    head.append(headLeft);
    leftCard.append(head);

    if (!online) {
      const offNote = el("div", undefined, "pos-alert pos-alert-warn");
      offNote.append(el("span", offlineBlockers.length > 0 ? offlineBlockers.join(" ") : t("Offline mode: cash only")));
      if (offlineCodeNeedsOnline && activeDraft?.promoCode) {
        offNote.append(button(t("Remove code & continue cash"), () => {
          mutateDraft(d => ({ ...d, promoCode: "" }));
        }, "pos-btn pos-btn-sm"));
      }
      leftCard.append(offNote);
    }

    const methodRow = el("div", undefined, "pos-row");
    for (const m of methods) {
      const disabledOffline = !online && m.kind !== "cash";
      const btn = button(m.name, () => {
        selectedMethodId = m.id;
        const due = paymentTotal(activeQuote, methods, tenders, selectedMethodId);
        tenderAmountInput = (due.gt(paidDec) ? due.sub(paidDec) : due).toString();
        render();
      }, selectedMethodId === m.id ? "pos-btn pos-btn-active" : "pos-btn");
      btn.disabled = disabledOffline || submittingPayment;
      methodRow.append(btn);
    }
    leftCard.append(methodRow);

    const activeMethod = methods.find(m => m.id === selectedMethodId) ?? methods[0] ?? null;

    if (activeMethod?.kind === "voucher") {
      if (!online) {
        leftCard.append(el("p", t("Vouchers require an online connection."), "pos-subtitle"));
      } else {
        const vForm = el("div", undefined, "pos-form-grid");
        const codeField = el("div", undefined, "pos-field");
        codeField.append(el("label", t("Voucher code")));
        const codeIn = document.createElement("input");
        codeIn.className = "pos-input";
        codeIn.placeholder = t("Voucher code");
        codeIn.value = voucherCodeInput;
        codeIn.addEventListener("input", () => { voucherCodeInput = codeIn.value; });
        codeField.append(codeIn);

        const amtField = el("div", undefined, "pos-field");
        amtField.append(el("label", t("Voucher amount")));
        const amtIn = document.createElement("input");
        amtIn.className = "pos-input pos-num";
        amtIn.inputMode = "decimal";
        amtIn.placeholder = t("Voucher amount");
        amtIn.value = voucherAmountInput || remaining.toString();
        amtIn.addEventListener("input", () => { voucherAmountInput = amtIn.value; });
        amtField.append(amtIn);

        const reserveBtn = button(t("Reserve Voucher"), () => env.run(async () => {
          if (!activeRegister || !activeDraft) return;
          const parsed = parseUserDecimal(amtIn.value, locale);
          if (!parsed || !parsed.isPositive()) throw new Error("Enter a positive voucher amount.");
          const ref = `RES-${activeDraft.cartKey}-${newRequestId().slice(0, 6)}`;
          const voucherId = await api.reserveVoucher(
            codeIn.value.trim(),
            ref,
            parsed.normalize().toString(),
            activeRegister.company_id[0],
          );
          tenders = [
            ...tenders,
            {
              method_id: activeMethod.id,
              methodName: activeMethod.name,
              kind: "voucher",
              amount: parsed.normalize().toString(),
              voucher_id: voucherId,
              reservation: ref,
            },
          ];
          voucherCodeInput = "";
          voucherAmountInput = "";
          await refreshQuoteNow();
        }), "pos-btn pos-btn-primary");
        reserveBtn.disabled = submittingPayment;
        vForm.append(codeField, amtField, reserveBtn);
        leftCard.append(vForm);
      }
    } else if (activeMethod) {
      const quickLabel = el("span", t("Quick Amounts"), "pos-section-label");
      const quickRow = el("div", undefined, "pos-quick-grid");
      const exactBtn = button(`${t("Exact")} (${money(remaining.isPositive() ? remaining : totalDec)})`, () => {
        tenderAmountInput = (remaining.isPositive() ? remaining : totalDec).toString();
        render();
      }, "pos-btn");
      quickRow.append(exactBtn);
      const denoms = currencySymbol === "Rp" ? ["10000", "20000", "50000", "100000"] : ["10", "20", "50", "100"];
      for (const d of denoms) {
        quickRow.append(button(money(d), () => {
          tenderAmountInput = d;
          render();
        }, "pos-btn"));
      }
      leftCard.append(quickLabel, quickRow);

      const inputRow = el("div", undefined, "pos-row");
      const amtIn = document.createElement("input");
      amtIn.type = "text";
      amtIn.inputMode = "decimal";
      amtIn.className = "pos-input pos-input-grow pos-input-amount pos-num";
      amtIn.value = tenderAmountInput;
      amtIn.setAttribute("aria-label", t("Amount"));
      amtIn.addEventListener("input", () => { tenderAmountInput = amtIn.value; });

      const applyEnteredTender = () => {
        const parsed = parseUserDecimal(amtIn.value, locale);
        if (!parsed || !parsed.isPositive()) {
          setError(new Error("Enter a positive payment amount."));
          return;
        }
        tenders = [
          ...tenders,
          {
            method_id: activeMethod.id,
            methodName: activeMethod.name,
            kind: activeMethod.kind,
            amount: parsed.normalize().toString(),
          },
        ];
        tenderAmountInput = "";
        void refreshQuoteNow();
      };
      amtIn.addEventListener("keydown", e => {
        if (e.key === "Enter" && !submittingPayment) {
          e.preventDefault();
          applyEnteredTender();
        }
      });

      const addBtn = button(t("Add Tender"), applyEnteredTender, "pos-btn pos-btn-primary pos-btn-lg");
      addBtn.disabled = submittingPayment;
      inputRow.append(amtIn, addBtn);
      leftCard.append(inputRow);
    }

    // Customer invoice toggle
    const invLabel = el("label", undefined, "pos-checkbox-row");
    const invCheck = document.createElement("input");
    invCheck.type = "checkbox";
    invCheck.checked = activeDraft?.invoice ?? false;
    invCheck.disabled = !online || submittingPayment;
    invCheck.addEventListener("change", () => {
      mutateDraft(d => ({ ...d, invoice: invCheck.checked }));
    });
    invLabel.append(invCheck, el("span", t("Issue customer invoice")));
    leftCard.append(invLabel);
    if (activeDraft?.invoice && activeDraft.partnerId === null) {
      leftCard.append(el("p", t("Select a customer before requesting an invoice."), "pos-badge pos-badge-err"));
    }

    // Right: Tender summary & Receive CTA
    const rightCard = el("div", undefined, "pos-card");
    const rightHead = el("div", undefined, "pos-card-header");
    rightHead.append(el("h2", t("2. Confirm & Receive"), "pos-title"));
    rightCard.append(rightHead);

    const kpiBox = el("div", undefined, "pos-kpi-box");
    const sum = el("div", undefined, "pos-summary-grid");
    if (!adjustment.isZero()) sum.append(el("span", t("Cash rounding")), el("span", money(adjustment), "pos-num"));
    sum.append(
      el("span", t("Total")), el("strong", money(totalDec), "pos-num"),
      el("span", t("Total paid")), el("span", money(paidDec), "pos-num"),
      el("span", t("Amount due"), "pos-summary-grand"), el("strong", money(remaining), "pos-summary-grand pos-num"),
    );
    kpiBox.append(sum);
    rightCard.append(kpiBox);

    if (change.isPositive()) {
      const chgBox = el("div", undefined, "pos-change-banner");
      chgBox.append(
        el("span", t("Change"), "pos-change-banner-label"),
        el("span", money(change), "pos-change-banner-value"),
      );
      rightCard.append(chgBox);
    }

    if (tenders.length > 0) {
      const tList = el("div", undefined, "pos-tender-list");
      for (let i = 0; i < tenders.length; i++) {
        const tnd = tenders[i]!;
        const row = el("div", undefined, "pos-tender-row");
        row.append(el("span", `${tnd.methodName}: ${money(tnd.amount)}`));
        const removeBtn = button(tnd.kind === "voucher" ? t("Release Voucher") : t("Remove"), () => env.run(async () => {
          if (tnd.kind === "voucher" && tnd.voucher_id && tnd.reservation && activeRegister) {
            await api.releaseVoucher(tnd.voucher_id, tnd.reservation, activeRegister.company_id[0]);
          }
          tenders = tenders.filter((_, idx) => idx !== i);
          await refreshQuoteNow();
        }), "pos-btn pos-btn-sm pos-btn-danger");
        removeBtn.disabled = submittingPayment;
        row.append(removeBtn);
        tList.append(row);
      }
      rightCard.append(tList);
    }

    if (remaining.isPositive()) {
      const hint = el("div", undefined, "pos-step-hint");
      hint.append(
        icon("credit-card"),
        el("span", t("Enter the customer payment on the left and tap \"Add Tender\" ({remaining} remaining).", { remaining: money(remaining) })),
      );
      rightCard.append(hint);
    }

    const canConfirm =
      !submittingPayment &&
      !quoteUpdating &&
      activeQuote !== null &&
      !drainModePaused &&
      paidDec.gte(totalDec) &&
      (!activeDraft?.invoice || activeDraft.partnerId !== null) &&
      (online || (offlineBlockers.length === 0 && storage.durable));

    const receiveBtn = button(
      submittingPayment ? t("Submitting…") : t("Receive {amount}", { amount: money(totalDec) }),
      () => { void submitPayment(); },
      "pos-btn pos-btn-primary pos-btn-lg pos-btn-block",
    );
    receiveBtn.disabled = !canConfirm;
    receiveBtn.prepend(icon("badge-check"));
    rightCard.append(receiveBtn);

    split.append(leftCard, rightCard);
    body.append(split);
    return body;
  }

  function renderReceiptView(): HTMLElement {
    const body = el("div", undefined, "pos-body");
    const split = el("div", undefined, "pos-split-screen");

    const previewCard = el("div", undefined, "pos-card");
    const stage = el("div", undefined, "pos-receipt-stage");
    if (activeReceiptDoc) {
      stage.append(renderReceiptElement(activeReceiptDoc, paperWidth));
    } else {
      stage.append(el("p", t("No receipt selected."), "pos-subtitle"));
    }
    previewCard.append(stage);

    const ctrlCard = el("div", undefined, "pos-card");
    const ctrlHead = el("div", undefined, "pos-card-header");
    ctrlHead.append(el("h2", t("Receipt"), "pos-title"));
    ctrlCard.append(ctrlHead);

    if (activeReceiptDoc) {
      const pending = activeReceiptDoc.state === "offline_pending" || activeReceiptDoc.state === "review";
      const label = activeReceiptDoc.state === "offline_pending" ? t("Pending sync")
        : activeReceiptDoc.state === "review" ? t("Awaiting manager review")
        : activeReceiptDoc.issuedVoucher ? t("Voucher issued from member points.")
        : t("Payment recorded — ready for receipt print or next customer.");
      const banner = el("div", undefined, pending ? "pos-alert pos-alert-warn" : "pos-success-banner");
      banner.append(icon(pending ? "clock" : "badge-check"), el("span", label));
      ctrlCard.append(banner);
    }

    const widthRow = el("div", undefined, "pos-row-between");
    const widthSeg = el("div", undefined, "pos-segmented");
    widthSeg.append(
      button("58 mm", () => setPaperWidth(58), paperWidth === 58 ? "pos-btn pos-btn-active" : "pos-btn"),
      button("80 mm", () => setPaperWidth(80), paperWidth === 80 ? "pos-btn pos-btn-active" : "pos-btn"),
    );
    widthRow.append(el("span", t("Paper width"), "pos-section-label"), widthSeg);
    ctrlCard.append(widthRow);

    const actions = el("div", undefined, "pos-row");
    const printBtn = button(t("Print"), () => env.run(() => printCurrentReceipt(false)), "pos-btn pos-btn-lg");
    const printed = !!queueItems.find(item => item.id === activeReceiptQueueId)?.printedOnce;
    printBtn.disabled = !activeReceiptDoc || printed;
    printBtn.prepend(icon("printer"));
    const reprintBtn = button(t("Reprint"), () => env.run(() => printCurrentReceipt(true)), "pos-btn pos-btn-lg");
    reprintBtn.disabled = !activeReceiptDoc || (activeReceiptQueueId !== null && !printed);
    const nextBtn = button(t("Next Transaction"), () => {
      tab = "sell";
      render();
    }, "pos-btn pos-btn-primary pos-btn-lg");
    nextBtn.prepend(icon("plus"));
    actions.append(nextBtn, printBtn, reprintBtn);

    if (activeReceiptOrderId !== null) {
      const openRec = button(t("Open ERP Record"), () => env.run(() => env.open({
        type: "ir.actions.act_window",
        name: "Receipt",
        res_model: "pos.order",
        res_id: activeReceiptOrderId!,
        views: [[false, "form"]],
        target: "current",
      })), "pos-btn");
      openRec.prepend(icon("external-link"));
      actions.append(openRec);
    }
    ctrlCard.append(actions);

    split.append(previewCard, ctrlCard);
    body.append(split);
    return body;
  }

  function renderReturnsView(): HTMLElement {
    const body = el("div", undefined, "pos-body");
    const split = el("div", undefined, "pos-split-screen");

    // Left: Receipt lookup
    const lookupCard = el("div", undefined, "pos-card");
    const lookupHead = el("div", undefined, "pos-card-header");
    lookupHead.append(el("h2", t("Lookup Receipt"), "pos-title"));
    lookupCard.append(lookupHead);
    const searchRow = el("div", undefined, "pos-row");
    const qIn = document.createElement("input");
    qIn.className = "pos-input pos-input-grow";
    qIn.placeholder = "POS/…";
    qIn.value = returnLookupQuery;
    qIn.addEventListener("input", () => { returnLookupQuery = qIn.value; });
    searchRow.append(qIn, button(t("Search"), () => { void openReturnsTab(); }, "pos-btn"));
    lookupCard.append(searchRow);

    const ordList = el("div", undefined, "pos-tender-list");
    for (const ord of recentOrders) {
      const pick = button(`${ord.name} · ${money(ord.total)}`, () => env.run(() => loadReturn(ord)), returnOrder?.id === ord.id ? "pos-btn pos-btn-active pos-btn-block" : "pos-btn pos-btn-block");
      ordList.append(pick);
    }
    lookupCard.append(ordList);

    // Right: Return lines & refund submission
    const retCard = el("div", undefined, "pos-card");
    const retHead = el("div", undefined, "pos-card-header");
    retHead.append(el("h2", t("Return Items"), "pos-title"));
    retCard.append(retHead);
    if (pendingRefund) {
      const again = button(t("Send Refund Again"), () => env.run(processRefund), "pos-btn pos-btn-primary pos-btn-lg pos-btn-block");
      again.disabled = !online || refunding;
      retCard.append(
        el("div", t("The refund of {receipt} is not confirmed yet. Send it again to finish it. ERP records it only once.", { receipt: pendingRefund.receipt }), "pos-alert pos-alert-warn"),
        again,
      );
    } else if (!returnOrder) {
      const empty = el("div", undefined, "pos-empty-state");
      empty.append(icon("undo-2"), el("p", t("Select a paid receipt to return items."), "pos-subtitle"));
      retCard.append(empty);
    } else {
      retCard.append(el("div", `${t("Original receipt")}: ${returnOrder.name}`, "pos-badge pos-badge-accent"));
      const wrap = el("div", undefined, "pos-table-wrap");
      const table = el("table", undefined, "pos-table");
      const thead = el("thead");
      const hr = el("tr");
      hr.append(el("th", t("Item")), el("th", t("Remaining"), "pos-num"), el("th", t("Return quantity"), "pos-num"));
      thead.append(hr);
      table.append(thead);
      const tbody = el("tbody");
      for (const l of returnLines) {
        const rem = l.remaining;
        const tr = el("tr");
        const qtyIn = document.createElement("input");
        qtyIn.type = "text";
        qtyIn.inputMode = "decimal";
        qtyIn.className = "pos-input pos-qty-input";
        qtyIn.value = returnQtys.get(l.id) ?? "0";
        qtyIn.disabled = rem.isZero();
        qtyIn.addEventListener("input", () => { returnQtys.set(l.id, qtyIn.value); });
        const tdIn = el("td", undefined, "pos-num");
        tdIn.append(qtyIn);
        tr.append(el("td", l.name), el("td", rem.toString(), "pos-num"), tdIn);
        tbody.append(tr);
      }
      table.append(tbody);
      wrap.append(table);
      retCard.append(wrap);

      const reasonField = el("div", undefined, "pos-field");
      reasonField.append(el("label", t("Refund reason")));
      const reasonIn = document.createElement("input");
      reasonIn.className = "pos-input";
      reasonIn.placeholder = t("Refund reason");
      reasonIn.value = returnReason;
      reasonIn.addEventListener("input", () => { returnReason = reasonIn.value; });
      reasonField.append(reasonIn);
      retCard.append(reasonField);

      const modeSeg = el("div", undefined, "pos-segmented");
      modeSeg.append(
        button(t("Refund method"), () => { returnMode = "method"; render(); }, returnMode === "method" ? "pos-btn pos-btn-active" : "pos-btn"),
        button(t("Issue refund voucher"), () => { returnMode = "voucher"; render(); }, returnMode === "voucher" ? "pos-btn pos-btn-active" : "pos-btn"),
      );
      if (cashReturnOnly) retCard.append(el("p", t("Refund this receipt in cash.")));
      else retCard.append(modeSeg);

      if (returnMode === "method") {
        const sel = document.createElement("select");
        sel.className = "pos-select";
        for (const m of (activeCatalog?.payment_methods ?? []).filter(m => cashReturnOnly ? m.kind === "cash" : m.kind !== "voucher")) {
          const opt = document.createElement("option");
          opt.value = String(m.id);
          opt.textContent = m.name;
          opt.selected = returnMethodId === m.id;
          sel.append(opt);
        }
        sel.addEventListener("change", () => { returnMethodId = Number(sel.value); });
        retCard.append(sel);
      }

      const procBtn = button(t("Process Refund"), () => env.run(processRefund), "pos-btn pos-btn-primary pos-btn-lg pos-btn-block");
      procBtn.disabled = !online || refunding || (cashReturnOnly && returnMethodId === null);
      retCard.append(procBtn);
    }

    split.append(lookupCard, retCard);
    body.append(split);
    return body;
  }

  function renderCashAndCloseView(): HTMLElement {
    const body = el("div", undefined, "pos-body");
    const split = el("div", undefined, "pos-split-screen");

    // Left: Cash In/Out
    const moveCard = el("div", undefined, "pos-card");
    const moveHead = el("div", undefined, "pos-card-header");
    moveHead.append(el("h2", t("Cash In / Out"), "pos-title"));
    moveCard.append(moveHead);

    const dirSeg = el("div", undefined, "pos-segmented");
    dirSeg.append(
      button(t("Cash In"), () => { cashMoveKind = "in"; render(); }, cashMoveKind === "in" ? "pos-btn pos-btn-active" : "pos-btn"),
      button(t("Cash Out"), () => { cashMoveKind = "out"; render(); }, cashMoveKind === "out" ? "pos-btn pos-btn-active" : "pos-btn"),
    );

    const amtField = el("div", undefined, "pos-field");
    amtField.append(el("label", t("Amount")));
    const amtIn = document.createElement("input");
    amtIn.className = "pos-input pos-num";
    amtIn.placeholder = t("Amount");
    amtIn.value = cashMoveAmount;
    amtIn.addEventListener("input", () => { cashMoveAmount = amtIn.value; });
    amtField.append(amtIn);

    const reasonField = el("div", undefined, "pos-field");
    reasonField.append(el("label", t("Reason")));
    const reasonIn = document.createElement("input");
    reasonIn.className = "pos-input";
    reasonIn.placeholder = t("Reason");
    reasonIn.value = cashMoveReason;
    reasonIn.addEventListener("input", () => { cashMoveReason = reasonIn.value; });
    reasonField.append(reasonIn);

    const movementLocked = recordingMovement || pendingMovement !== null;
    for (const btn of dirSeg.querySelectorAll("button")) btn.disabled = movementLocked;
    amtIn.disabled = movementLocked;
    reasonIn.disabled = movementLocked;
    const expired = pendingMovement !== null && cashRetryExpired(pendingMovement);
    const recBtn = button(pendingMovement ? t("Retry Movement") : t("Record Movement"), () => env.run(recordCashMovement),
      "pos-btn pos-btn-primary");
    recBtn.disabled = !online || !storage.durable || activeSession?.state !== "open" || recordingMovement || expired;
    moveCard.append(dirSeg, amtField, reasonField, recBtn);
    if (!storage.durable) {
      moveCard.append(el("p", t("Cash movements require browser storage to recover interrupted requests."), "pos-alert pos-alert-warn"));
    }
    if (expired && pendingMovement) {
      const key = pendingMovement.key;
      const partition = currentPartitionKey()!;
      moveCard.append(el("p", t("Check the cash events before clearing this expired attempt."), "pos-alert pos-alert-warn"),
        button(t("I checked the cash events — clear attempt"), () => env.run(async () => {
          await clearPendingMovement(partition, key);
          cashMoveAmount = "";
          cashMoveReason = "";
          render();
        }), "pos-btn"));
    }

    if (cashEvents.length > 0) {
      const wrap = el("div", undefined, "pos-table-wrap");
      const tbl = el("table", undefined, "pos-table");
      const tb = el("tbody");
      for (const ev of cashEvents) {
        const tr = el("tr");
        tr.append(el("td", ev.name), el("td", ev.user_id[1]), el("td", money(ev.amount), "pos-num"));
        tb.append(tr);
      }
      tbl.append(tb);
      wrap.append(tbl);
      moveCard.append(wrap);
    }

    // Right: Shift Close summary
    const closeCard = el("div", undefined, "pos-card");
    const closeHead = el("div", undefined, "pos-card-header");
    closeHead.append(el("h2", t("Shift Summary & Close"), "pos-title"));
    closeCard.append(closeHead);
    if (activeSession && activeRegister) {
      const cashMovesTotal = cashEvents.reduce((acc, ev) => acc.add(Decimal.parse(ev.amount)), Decimal.ZERO);
      const stats = el("div", undefined, "pos-stat-tiles");
      const addTile = (k: string, v: string) => {
        const tile = el("div", undefined, "pos-stat-tile");
        const value = el("span", v, "pos-stat-tile-value");
        tile.append(el("span", k, "pos-stat-tile-label"), value);
        stats.append(tile);
        return value;
      };
      addTile(t("Opening cash"), money(activeSession.opening_cash));
      addTile(t("Sales"), money(activeSession.sales));
      addTile(t("Refunds"), money(activeSession.refunds));
      addTile(t("Cash In / Out"), money(cashMovesTotal));
      if (activeSession.state === "closed") {
        addTile(t("Expected cash"), money(activeSession.expected_cash));
        addTile(t("Counted cash"), money(activeSession.counted_cash));
        addTile(t("Variance"), money(activeSession.cash_difference));
      }
      closeCard.append(stats);

      if (queueDiag.pendingCount > 0) {
        closeCard.append(el("div", t("Local queue pending: {count}", { count: queueDiag.pendingCount }), "pos-alert pos-alert-warn"));
      }
      if (openRestaurantChecks > 0) {
        closeCard.append(el("div", t("{count} restaurant checks are open or not served yet. Finish them, or hand them over to the next shift in Floor & Kitchen.", { count: openRestaurantChecks }), "pos-alert pos-alert-warn"));
      }

      if (activeSession.state === "open") {
        const cntField = el("div", undefined, "pos-field");
        cntField.append(el("label", t("Counted cash")));
        const cntIn = document.createElement("input");
        cntIn.className = "pos-input pos-input-amount pos-num";
        cntIn.placeholder = t("Counted cash");
        cntIn.value = closeCountedInput;
        cntIn.addEventListener("input", () => { closeCountedInput = cntIn.value; showVariance(); });
        const expected = expectedCash === null ? null : Decimal.parse(expectedCash);
        if (expected) addTile(t("Expected cash"), money(expected));
        const variance = expected && addTile(t("Variance"), "");
        const showVariance = () => {
          const entered = parseUserDecimal(cntIn.value, locale);
          if (expected && variance) variance.textContent = entered ? money(entered.sub(expected)) : "–";
        };
        showVariance();
        cntField.append(cntIn);

        const noteField = el("div", undefined, "pos-field");
        noteField.append(el("label", t("Closing note")));
        const noteIn = document.createElement("textarea");
        noteIn.className = "pos-textarea";
        noteIn.placeholder = t("Closing note");
        noteIn.value = closeNoteInput;
        noteIn.addEventListener("input", () => { closeNoteInput = noteIn.value; });
        noteField.append(noteIn);

        const closeBtn = button(t("Close Shift"), () => env.run(() => closeShift(cntIn.value, noteIn.value)), "pos-btn pos-btn-primary pos-btn-lg pos-btn-block");
        closeBtn.disabled = !online || closingShift || recordingMovement || pendingMovement !== null;
        closeCard.append(cntField, noteField, closeBtn);
      } else if (activeSession.closing_journal_id) {
        const entries = [...activeSession.earlier_entry_ids, activeSession.closing_journal_id[0]];
        const journalBtn = button(t("View Closing Journal"), () => env.run(() => env.open({
          type: "ir.actions.act_window",
          name: "Closing Journal Entry",
          res_model: "account.move",
          ...(entries.length === 1
            ? { res_id: entries[0], views: [[false, "form"]] }
            : { domain: [["id", "in", entries]], views: [[false, "list"], [false, "form"]] }),
          target: "current",
        })), "pos-btn pos-btn-primary pos-btn-lg");
        journalBtn.prepend(icon("external-link"));
        closeCard.append(journalBtn);
      }
    }

    split.append(moveCard, closeCard);
    body.append(split);
    return body;
  }

  function renderQueueView(): HTMLElement {
    const body = el("div", undefined, "pos-body");
    const container = el("div", undefined, "pos-container");
    const card = el("div", undefined, "pos-card");
    const head = el("div", undefined, "pos-card-header");
    head.append(
      el("h2", t("Sync Queue"), "pos-title"),
      button(t("Check Status"), () => env.run(async () => {
        await queueCoordinator?.drainOnce(true);
        if (!online) await probeServer();
        render();
      }), "pos-btn"),
    );
    card.append(head);

    if (queueItems.length === 0) {
      const empty = el("div", undefined, "pos-empty-state");
      empty.append(
        icon("refresh-cw"),
        el("p", t("No queued transactions on this device."), "pos-empty-state-title"),
      );
      card.append(empty);
    } else {
      const wrap = el("div", undefined, "pos-table-wrap");
      const table = el("table", undefined, "pos-table");
      const thead = el("thead");
      const hr = el("tr");
      hr.append(el("th", t("Reference")), el("th", t("Status")), el("th", t("Total"), "pos-num"), el("th", t("Action")));
      thead.append(hr);
      table.append(thead);
      const tbody = el("tbody");
      for (const item of queueItems) {
        const tr = el("tr");
        const refCell = el("td");
        refCell.append(
          el("strong", item.receiptNumber ?? item.cartKey),
          el("div", new Date(item.createdAtMs).toLocaleTimeString(locale), "pos-subtitle"),
        );
        if (item.lastError) refCell.append(el("div", item.lastError, "pos-subtitle"));
        if (item.status === "rejected") {
          const cart = JSON.parse(item.payloadJson) as CartPayloadInput;
          for (const l of cart.lines) {
            const name = activeCatalog?.products.find(p => p.product_id === l.product_id)?.name ?? `#${l.product_id}`;
            refCell.append(el("div", `${l.qty} × ${name}${l.lot_name ? ` (${l.lot_name})` : ""}`));
          }
          for (const p of cart.payments) {
            const name = activeCatalog?.payment_methods.find(m => m.id === p.method_id)?.name ?? `#${p.method_id}`;
            refCell.append(el("div", `${name}: ${money(p.amount)}`));
          }
          if (item.closedReason) refCell.append(el("div", `${t("Closed")}: ${item.closedReason}`, "pos-subtitle"));
        }
        const badgeCls = item.status === "acknowledged"
          ? "pos-badge pos-badge-ok"
          : item.status === "rejected"
            ? "pos-badge pos-badge-err"
            : "pos-badge pos-badge-warn";
        const stCell = el("td");
        stCell.append(el("span", item.closedReason ? t("Closed") : statusLabel(item.status), badgeCls));
        const actCell = el("td");
        if (item.status === "queued" || item.status === "unknown" || item.status === "sending") {
          actCell.append(button(t("Check Status"), () => env.run(async () => {
            await queueCoordinator?.checkStatus(item.id);
            if (!online) await probeServer();
            render();
          }), "pos-btn pos-btn-sm"));
        } else if (item.status === "rejected" && !item.closedReason) {
          const reopen = button(t("Reopen as Cart"), () => env.run(() => reopenAsCart(item)), "pos-btn pos-btn-sm");
          reopen.disabled = activeSession?.state !== "open";
          actCell.append(reopen);
          if (canManager) {
            const why = document.createElement("input");
            why.className = "pos-input";
            why.placeholder = t("Why it will not be recorded");
            why.setAttribute("aria-label", why.placeholder);
            actCell.append(why, button(t("Close with Reason"), () => env.run(() => closeRefused(item.id, why.value)), "pos-btn pos-btn-sm"));
          }
        } else if (item.orderId !== null) {
          actCell.append(button(t("Receipt"), () => env.run(async () => {
            if (!activeRegister || !activeSession) return;
            const official = await api.readReceipt(item.orderId!, activeRegister.company_id[0]);
            activeReceiptOrderId = item.orderId;
            activeReceiptQueueId = item.id;
            activeReceiptDoc = buildReceiptDocument({
              decorate,
              storeName: activeRegister.name,
              registerCode: activeRegister.code,
              cashierName: activeSession.cashier_id[1],
              referenceKey: item.cartKey,
              receipt: official,
              paymentMethods: activeCatalog?.payment_methods ?? [],
              currencySymbol,
              currencyPosition,
              locale,
            });
            tab = "receipt";
            render();
          }), "pos-btn pos-btn-sm"));
        }
        tr.append(refCell, stCell, el("td", money(item.expectedTotal), "pos-num"), actCell);
        tbody.append(tr);
      }
      table.append(tbody);
      wrap.append(table);
      card.append(wrap);
    }

    container.append(card);

    // Manager late-receipt acceptance section
    if (canManager && activeRegister && lateReviewOrders.length > 0) {
      const revCard = el("div", undefined, "pos-card");
      const revHead = el("div", undefined, "pos-card-header");
      revHead.append(el("h2", t("Needs manager review"), "pos-title"));
      revCard.append(revHead);
      const openSessions = (sessionsByRegister.get(activeRegister.id) ?? []).filter(s => s.state === "open");
      const sel = document.createElement("select");
      sel.className = "pos-select";
      for (const s of openSessions) {
        const opt = document.createElement("option");
        opt.value = String(s.id);
        opt.textContent = `${s.name} (${s.cashier_id[1]})`;
        opt.selected = lateReviewTargetSessionId === s.id;
        sel.append(opt);
      }
      sel.addEventListener("change", () => { lateReviewTargetSessionId = Number(sel.value); });
      revCard.append(sel);
      for (const ord of lateReviewOrders) {
        const row = el("div", undefined, "pos-tender-row");
        row.append(
          el("span", `${ord.name} · ${money(ord.total)}`),
          button(t("Accept Late Receipt"), () => env.run(async () => {
            if (!lateReviewTargetSessionId) throw new Error("Open a shift on the original register first.");
            await api.acceptLateReceipt(ord.id, lateReviewTargetSessionId, activeRegister!.company_id[0]);
            await openQueueTab();
          }), "pos-btn pos-btn-sm pos-btn-primary"),
        );
        revCard.append(row);
      }
      container.append(revCard);
    }

    body.append(container);
    return body;
  }

  function renderDevicesAndDiagnosticsView(): HTMLElement {
    const body = el("div", undefined, "pos-body");
    const split = el("div", undefined, "pos-split-screen");

    // Left: Printers & Scanner panel
    const devCard = el("div", undefined, "pos-card");
    const devHead = el("div", undefined, "pos-card-header");
    devHead.append(el("h2", t("Devices"), "pos-title"));
    devCard.append(devHead);
    if (bridgeCaps?.adapter === "browser") {
      const widths = el("div", undefined, "pos-segmented");
      for (const mm of [58, 80] as const) {
        widths.append(button(mm + " mm", () => setPaperWidth(mm), paperWidth === mm ? "pos-btn pos-btn-active" : "pos-btn"));
      }
      devCard.append(widths, el("p", t("Select the thermal printer in the system dialog. On iMin, enable the compatible Android print service first."), "pos-subtitle"));
    }
    for (const p of bridgeCaps?.printers ?? []) {
      const row = el("div", undefined, "pos-tender-row");
      const cls = p.connected && p.paperStatus === "ok" ? "pos-badge pos-badge-ok" : "pos-badge pos-badge-err";
      if (bridgeCaps?.adapter === "browser" && p.connected) {
        row.append(el("strong", t("System print")), el("span", paperWidth + " mm", "pos-badge"));
      } else {
        row.append(el("strong", p.name), el("span", `${p.widthMm}mm · ${p.paperStatus}`, cls));
      }
      devCard.append(row);
    }

    const testRow = el("div", undefined, "pos-row");
    const testPrintBtn = button(t("Test Print"), () => env.run(async () => {
      if (!activeRegister || !activeSession) return;
      const doc = buildTestReceiptDocument(activeRegister.name, activeRegister.code, activeSession.cashier_id[1], env.editorLocale.tz, decorate);
      const printer = bridgeCaps?.printers.find(p => p.role === "receipt")?.id ?? "browser-default";
      const job = buildReceiptPrintJob({
        registerId: activeRegister.id,
        printerId: printer,
        documentId: "test",
        receipt: doc,
        widthMm: paperWidth,
        copyStatus: "test",
        attemptKey: newRequestId().slice(0, 8),
        openDrawer: false,
      });
      const rec = await bridge.submitPrint(job);
      printJobs.unshift(rec);
      render();
    }), "pos-btn");
    testPrintBtn.prepend(icon("printer"));

    const testScanBtn = button(testScanMode ? t("Exit Test Scan") : t("Test Scan"), () => {
      testScanMode = !testScanMode;
      render();
    }, testScanMode ? "pos-btn pos-btn-active" : "pos-btn");
    testScanBtn.prepend(icon("scan-barcode"));
    testRow.append(testPrintBtn, testScanBtn);
    devCard.append(testRow);

    if (testScanMode || lastTestScan) {
      devCard.append(el("div", t("Last test scan: {value}", { value: lastTestScan || t("(scan a barcode now)") }), "pos-badge pos-badge-accent"));
    }

    if (printJobs.length > 0) {
      devCard.append(el("span", t("Recent Print Jobs"), "pos-section-label"));
      const jobList = el("div", undefined, "pos-tender-list");
      for (const job of printJobs.slice(0, 10)) {
        const row = el("div", undefined, "pos-tender-row");
        row.append(
          el("span", `${job.document_kind} #${job.document_id} (${job.copy_status})`),
          el("span", job.status, job.status === "confirmed" || job.status === "handed_off" ? "pos-badge pos-badge-ok" : "pos-badge pos-badge-err"),
        );
        if (job.error) row.append(el("span", job.error, "pos-subtitle"));
        jobList.append(row);
      }
      devCard.append(jobList);
    }

    // Right: Diagnostics & Register Events Feed (Tahap 5)
    const diagCard = el("div", undefined, "pos-card");
    const diagHead = el("div", undefined, "pos-card-header");
    diagHead.append(el("h2", t("Diagnostics"), "pos-title"));
    diagCard.append(diagHead);
    const dl = el("dl", undefined, "pos-card-meta");
    const add = (k: string, v: string) => { dl.append(el("dt", k), el("dd", v)); };
    const catAgeSec = activeCatalog ? Math.round((Date.now() - activeCatalog.fetched_at_ms) / 1000) : null;
    add(t("Catalog age"), activeCatalog ? `#${activeCatalog.catalog_id} · ${catAgeSec}s` : "—");
    add(t("Queue depth"), `${queueDiag.pendingCount}${queueDiag.oldestPendingAgeMs !== null ? ` (${Math.round(queueDiag.oldestPendingAgeMs / 1000)}s)` : ""}`);
    add(t("Last ACK latency"), queueDiag.lastAckLatencyMs !== null ? `${queueDiag.lastAckLatencyMs} ms` : "—");
    add(t("Last Request ID"), queueDiag.lastRequestId ?? "—");
    add(t("Persistent storage"), storage.durable ? "IndexedDB" : t("Memory (offline cash blocked)"));
    diagCard.append(dl);

    const drainBtn = button(
      drainModePaused ? t("Resume sales") : t("Pause new sales (drain mode)"),
      () => { drainModePaused = !drainModePaused; render(); },
      drainModePaused ? "pos-btn pos-btn-primary" : "pos-btn",
    );
    diagCard.append(drainBtn);

    const evHead = el("div", undefined, "pos-row-between");
    evHead.append(
      el("span", `${t("Register Events")} (cursor ${eventCursor})`, "pos-section-label"),
      button(t("Poll Events"), () => env.run(pollEventsNow), "pos-btn pos-btn-sm"),
    );
    diagCard.append(evHead);
    if (registerEvents.length > 0) {
      const wrap = el("div", undefined, "pos-table-wrap");
      const tbl = el("table", undefined, "pos-table");
      const tb = el("tbody");
      for (const ev of registerEvents.slice(0, 15)) {
        const tr = el("tr");
        tr.append(
          el("td", String(ev.sequence)),
          el("td", ev.type),
          el("td", `${ev.resource.model}#${ev.resource.id}`),
        );
        tb.append(tr);
      }
      tbl.append(tb);
      wrap.append(tbl);
      diagCard.append(wrap);
    }

    split.append(devCard, diagCard);
    body.append(split);
    return body;
  }

  function syncErpControls(isStandalone: boolean): void {
    env.controls.replaceChildren();
    if (isStandalone) return;
    if (standalone.canInstall()) {
      const installBtn = button(t("Install POS App"), () => { void standalone.promptInstall(); }, "erp-button erp-button-primary");
      installBtn.prepend(icon("download"));
      env.controls.append(installBtn);
    }
    const refreshBtn = button(t("Refresh"), () => env.run(() => loadRegistersScreen()), "erp-button");
    refreshBtn.prepend(icon("refresh-cw"));
    env.controls.append(refreshBtn);
  }

  function render(): void {
    if (disposed) return;
    const oldScroller = root.querySelector<HTMLElement>(".pos-pane-cart .pos-order-scroll");
    const oldTop = oldScroller?.scrollTop ?? 0;
    const oldCatalog = root.querySelector<HTMLElement>(".pos-pane-catalog .pos-pane-scroll")?.scrollTop ?? 0;
    extrasOpen = [...root.querySelectorAll<HTMLDetailsElement>(".pos-cart-extras > details")].findIndex(panel => panel.open);
    const active = document.activeElement;
    const editing = active instanceof HTMLInputElement && oldScroller?.contains(active) ? active : null;
    const inputIndex = editing ? [...oldScroller!.querySelectorAll("input")].indexOf(editing) : -1;
    const isStandalone = tab !== "registers" && activeSession !== null;
    standalone.setStandalone(isStandalone);
    root.classList.toggle("pos-standalone", isStandalone);
    syncErpControls(isStandalone);
    if (isStandalone) {
      root.replaceChildren(liveRegion, renderTopbar());
    } else {
      root.replaceChildren(liveRegion);
    }
    if (alertMessage) {
      const bar = el("div", undefined, `pos-alert ${alertMessage.kind === "error" ? "pos-alert-error" : "pos-alert-warn"}`);
      bar.setAttribute("role", "alert");
      bar.append(el("span", alertMessage.text), button("×", () => { clearAlert(); render(); }, "pos-btn"));
      root.append(bar);
    }
    switch (tab) {
      case "registers": root.append(renderRegistersView()); break;
      case "sell": root.append(renderSellView()); break;
      case "pay": root.append(renderPayView()); break;
      case "receipt": root.append(renderReceiptView()); break;
      case "returns": root.append(renderReturnsView()); break;
      case "cash": root.append(renderCashAndCloseView()); break;
      case "queue": root.append(renderQueueView()); break;
      case "devices": root.append(renderDevicesAndDiagnosticsView()); break;
    }
    if (tab === "sell") {
      const scroll = root.querySelector<HTMLElement>(".pos-pane-cart .pos-order-scroll");
      if (!scroll) return;
      scroll.scrollTop = oldTop;
      const catalog = root.querySelector<HTMLElement>(".pos-pane-catalog .pos-pane-scroll");
      if (catalog) catalog.scrollTop = oldCatalog;
      const input = scroll.querySelectorAll("input")[inputIndex];
      if (editing && input &&
          editing.closest(".pos-cart-row")?.getAttribute("data-line") === input.closest(".pos-cart-row")?.getAttribute("data-line") &&
          input.getAttribute("aria-label") === editing.getAttribute("aria-label") && input.placeholder === editing.placeholder) {
        input.value = editing.value;
        input.focus({ preventScroll: true });
        if (editing.selectionStart !== null) input.setSelectionRange(editing.selectionStart, editing.selectionEnd);
      }
      if (revealLine && scroll.clientHeight > 0 && !editing) {
        scroll.querySelector(".pos-latest-line")?.scrollIntoView?.({ block: "nearest" });
        revealLine = false;
      }
    }
    if (liveAnnouncement) liveRegion.textContent = liveAnnouncement;
  }

  // Connectivity & hardware listeners (all cleaned up in dispose)
  const onOnline = () => {
    stopWatching();
    online = true;
    announce(t("Online"));
    void queueCoordinator?.drainOnce(true);
    if (tab === "sell" || tab === "pay") scheduleQuote(true);
    render();
  };
  const onOffline = () => {
    stopWatching();
    online = false;
    announce(t("Offline"));
    if (tab === "sell" || tab === "pay") scheduleQuote(true);
    render();
  };
  window.addEventListener("online", onOnline);
  window.addEventListener("offline", onOffline);

  const wedge = new KeyboardWedgeScanner({
    onScan: value => { void handleScannedValue(value); },
  });
  const unsubBridgeScan = bridge.onScan(frame => {
    if (!scanDeduper.admit(frame)) return;
    void handleScannedValue(frame.value, frame.symbology);
  });

  // Initial load: jump straight to requested register/session if passed via action params or restored state
  await loadRegistersScreen();
  const targetConfigId = paramConfigId ?? restored.configId ?? null;
  const targetSessionId = paramSessionId ?? restored.sessionId ?? null;
  if (targetConfigId !== null) {
    const reg = registers.find(r => r.id === targetConfigId);
    if (reg) {
      const sessions = sessionsByRegister.get(reg.id) ?? [];
      const shift = targetSessionId !== null
        ? sessions.find(s => s.id === targetSessionId)
        : sessions.find(s => s.state === "open");
      if (shift && shift.state === "open") {
        await enterSession(reg, shift);
      }
    }
  }

  return {
    captureState(): RestoredState {
      return {
        tab,
        ...(activeRegister ? { configId: activeRegister.id } : {}),
        ...(activeSession ? { sessionId: activeSession.id } : {}),
        paperWidth,
        scanMode,
      };
    },
    dispose(): void {
      if (disposed) return;
      disposed = true;
      if (quoteTimer !== null) clearTimeout(quoteTimer);
      stopWatching();
      quoteAbort?.abort();
      window.removeEventListener("online", onOnline);
      window.removeEventListener("offline", onOffline);
      wedge.dispose();
      unsubBridgeScan();
      queueCoordinator?.dispose();
      bridge.dispose();
      standalone.dispose();
      if (!overrides.storage) storage.close();
      root.remove();
      env.controls.replaceChildren();
    },
  };
}
