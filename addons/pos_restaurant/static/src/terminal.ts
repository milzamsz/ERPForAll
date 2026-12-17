/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/**
 * POS Restaurant & Kitchen Display (`pos_restaurant.terminal`) client action.
 * Reuses retail catalog, decimal arithmetic, receipt renderer, and device bridge port
 * while keeping `point_of_sale` completely independent of `pos_restaurant`.
 */
import { printLayouts, type ReceiptDecorator } from "@erpforall/client";
import {
  button,
  ClientError,
  el,
  errorMessage,
  icon,
  newRequestId,
  registerTranslations,
  t,
  type ClientActionEnvironment,
  type ClientActionHandle,
} from "@erpforall/client";
import { PosApi, readOptionalParamId, type PosRegisterRecord, type PosSessionRecord } from "../../../point_of_sale/static/src/api.js";
import { Decimal, formatMoney, parseUserDecimal } from "../../../point_of_sale/static/src/decimal.js";
import {
  BrowserDeviceBridge,
  paperPreference,
  buildReceiptPrintJob,
  createPrintJobId,
  type BridgeCapabilities,
  type PosDeviceBridge,
  type PrintJobRecord,
} from "../../../point_of_sale/static/src/devices.js";
import { positions, placeTables, serializePlan, type Positions } from "./floor.js";
import { ensurePosTranslations } from "../../../point_of_sale/static/src/i18n.js";
import { applyCatalogDelta, frozenUnitPrice, type StoredCatalog } from "../../../point_of_sale/static/src/offline-pricing.js";
import { CatalogPage } from "../../../point_of_sale/static/src/catalog-page.js";
import { compactNavigation } from "../../../point_of_sale/static/src/navigation.js";
import { createPosStandaloneController } from "../../../point_of_sale/static/src/pwa.js";
import {
  buildReceiptDocument,
  renderReceiptElement,
  type KitchenTicketDocument,
  type PaperWidthMm,
  type ReceiptDocument,
} from "../../../point_of_sale/static/src/receipt.js";
import type { RestaurantQuoteBillsResponse, RestaurantSplitPlan, TenderInput } from "../../../point_of_sale/static/src/wire.js";
import {
  RestaurantApi,
  type RestaurantCheck,
  type RestaurantFloor,
  type RestaurantLine,
  type RestaurantStation,
  type RestaurantTable,
  type RestaurantTicket,
} from "./api.js";

type RestaurantView = "floors" | "check" | "checkout" | "receipt" | "kitchen";

interface PendingConflictAction {
  readonly description: string;
  readonly retry: (latestRevision: number) => Promise<void>;
}

export interface RestaurantTestOverrides {
  readonly bridge?: PosDeviceBridge;
  readonly pollIntervalMs?: number;
}

let restI18nRegistered = false;
function ensureRestaurantTranslations(): void {
  ensurePosTranslations();
  if (restI18nRegistered) return;
  restI18nRegistered = true;
  registerTranslations("id", {
    "No receipt printer is configured.": "Printer struk belum diatur.",
    "Check the printer before reprinting.": "Periksa printer sebelum mencetak ulang.",
    "Print job sent. Check the paper.": "Perintah cetak dikirim. Periksa hasil cetak.",
    "Printing failed. Check the printer and try again.": "Cetak gagal. Periksa printer lalu coba lagi.",
    "Arrange tables": "Atur meja",
    "Save layout": "Simpan denah",
    "Reset layout": "Susun ulang",
    "Discard layout": "Batalkan",
    "Invalid floor plan.": "Denah tidak valid.",
    "Invalid layout. Showing the default arrangement.": "Denah tidak valid. Susunan awal ditampilkan.",
    "Order": "Pesanan",
    "Menu": "Menu",
    "Estimated total": "Estimasi total",
    "Round": "Bulat",
    "Rectangle": "Persegi panjang",
    "Oval": "Oval",
    "Square": "Persegi",
    "Shape": "Bentuk",
    "Width": "Lebar",
    "Height": "Tinggi",
    "Seats": "Kursi",
    "Snap to grid": "Ikuti kisi",
    "Undo": "Urungkan",
    "Leave space between tables.": "Beri jarak antar meja.",
    "Zoom in": "Perbesar",
    "Zoom out": "Perkecil",
    "Drag a table to move it. Drag its corner to resize.": "Geser meja untuk memindahkan. Tarik sudutnya untuk mengubah ukuran.",
    "Save or discard the floor plan first.": "Simpan atau batalkan denah terlebih dahulu.",
    "Choose a restaurant register": "Pilih register restoran",
    "No restaurant registers in {company}.": "Tidak ada register restoran di {company}.",
    "Requested restaurant register is unavailable.": "Register restoran yang diminta tidak tersedia.",
    "Finish the current operation before leaving the register.": "Tunggu proses selesai sebelum meninggalkan register.",
    "Finish or cancel the payment before leaving the register.": "Selesaikan atau batalkan pembayaran sebelum meninggalkan register.",
    "Apply or clear the pending item change before leaving the register.": "Terapkan atau hapus perubahan item sebelum meninggalkan register.",
    "Resolve or dismiss the conflicting change before leaving the register.": "Selesaikan atau abaikan konflik perubahan sebelum meninggalkan register.",
    "Reroute or dismiss the kitchen print job before leaving the register.": "Alihkan atau abaikan pencetakan tiket dapur sebelum meninggalkan register.",
    "Clear item": "Hapus isian item",
    "Cancel payment": "Batalkan pembayaran",
    "Return to current register": "Kembali ke register aktif",
    "Restaurant & Kitchen": "Restoran & Dapur",
    "Floor Plan": "Denah Meja",
    "Kitchen Display": "Layar Dapur",
    "New Takeaway": "Bawa Pulang Baru",
    "Takeaway": "Bawa Pulang",
    "Dine In": "Makan di Tempat",
    "Active Takeaway Orders": "Pesanan Bawa Pulang Aktif",
    "{count} active": "{count} aktif",
    "Active": "Aktif",
    "Paid": "Lunas",
    "Seats: {count}": "Kursi: {count}",
    "Guests: {count}": "Tamu: {count}",
    "Available": "Tersedia",
    "Occupied": "Terisi",
    "Paid – in service": "Lunas – disajikan",
    "Open a POS shift first to manage restaurant tables and takeaway orders.": "Buka shift kasir terlebih dahulu untuk mengelola meja restoran dan pesanan bawa pulang.",
    "Table Tools": "Atur Meja",
    "Close Tools": "Tutup Menu Meja",
    "Add Item": "Tambah Menu",
    "Kitchen note": "Catatan dapur",
    "Kitchen note (optional)": "Catatan dapur (opsional)",
    "Quick note:": "Catatan cepat:",
    "Less ice": "Es sedikit",
    "No sugar": "Tanpa gula",
    "Spicy": "Pedas",
    "Separate sauce": "Saus terpisah",
    "Kitchen:": "Dapur:",
    "Course:": "Giliran:",
    "Qty:": "Jumlah:",
    "Course {n}": "Giliran {n}",
    "Send Course {n}": "Kirim Giliran {n}",
    "Send Kitchen": "Kirim ke Dapur",
    "Send Kitchen ({count})": "Kirim ke Dapur ({count})",
    "Move Table": "Pindah Meja",
    "Merge Check": "Gabung Pesanan",
    "Cancel Check": "Batalkan Pesanan",
    "Confirm Cancel?": "Yakin Batalkan?",
    "Keep Check": "Pertahankan",
    "No items on this check yet.": "Belum ada menu di pesanan ini.",
    "Tap any menu item on the right to add it to this table.": "Ketuk menu di sebelah kanan untuk menambahkannya ke meja ini.",
    "Tap any menu card below to add directly to this table.": "Ketuk kartu menu di bawah untuk langsung ditambahkan ke meja ini.",
    "Search menu…": "Cari menu…",
    "No matching menu items.": "Menu tidak ditemukan.",
    "Sent": "Terkirim",
    "{count} unsent": "{count} belum dikirim",
    "In Kitchen": "Di Dapur",
    "{count} not sent": "{count} belum dikirim",
    "Items ({count})": "Menu ({count})",
    "{count} not sent to kitchen": "{count} belum dikirim ke dapur",
    "All sent to kitchen": "Semua sudah dikirim ke dapur",
    "Split & Pay": "Bagi Tagihan & Bayar",
    "Back to Check": "Kembali ke Pesanan",
    "Single Bill": "Satu Tagihan",
    "Split by Amount": "Bagi Nominal",
    "Split by Item": "Bagi Menu",
    "Number of bills": "Jumlah tagihan",
    "Preview Bills": "Pratinjau Tagihan",
    "Bill {n}: {total}": "Tagihan {n}: {total}",
    "Net {net} · Tax {tax} · Disc {disc}": "Bersih {net} · Pajak {tax} · Diskon {disc}",
    "Tap \"Add Tender\" to apply payment ({remaining} remaining).": "Tekan \"Tambah Pembayaran\" untuk menerapkan bayar (sisa {remaining}).",
    "Confirm Checkout": "Konfirmasi Pembayaran",
    "Mark Ready": "Tandai Siap",
    "Mark Served": "Tandai Disajikan",
    "Updates paused. Tables and kitchen tickets may be out of date.": "Pembaruan tertunda. Data meja dan pesanan dapur mungkin sudah berubah.",
    "All Stations": "Semua Dapur",
    "All": "Semua",
    "Pending": "Dimasak",
    "Ready": "Siap",
    "Served": "Disajikan",
    "No kitchen tickets match this filter.": "Tidak ada pesanan dapur yang cocok dengan filter ini.",
    "New orders sent from the Floor Plan will appear here automatically.": "Pesanan baru yang dikirim dari Denah Meja akan muncul di sini otomatis.",
    "Sound alerts: On": "Suara notifikasi: Aktif",
    "Sound alerts: Off": "Suara notifikasi: Mati",
    "Check changed on another device": "Pesanan berubah di perangkat lain",
    "Latest check items have been reloaded. Confirm to retry: \"{action}\"": "Daftar pesanan terbaru sudah dimuat ulang. Konfirmasi untuk mengulangi: \"{action}\"",
    "Dismiss": "Tutup",
    "Confirm & Retry": "Konfirmasi & Ulangi",
    "Retail Terminal": "Terminal Kasir",
  });
}

function isAbortError(err: unknown): boolean {
  if (!err || typeof err !== "object") return false;
  const e = err as { name?: string; message?: string };
  return e.name === "AbortError" || (typeof e.message === "string" && e.message.toLowerCase().includes("abort"));
}

function isRevisionConflict(err: unknown): boolean {
  if (err instanceof ClientError) {
    if (err.status === 409) return true;
    const msg = err.message.toLowerCase();
    return msg.includes("changed") || msg.includes("reload") || msg.includes("revision");
  }
  return false;
}

function playKitchenChime(): void {
  try {
    const AudioCtx = globalThis.AudioContext ?? (globalThis as unknown as { webkitAudioContext?: typeof AudioContext }).webkitAudioContext;
    if (!AudioCtx) return;
    const ctx = new AudioCtx();
    const osc = ctx.createOscillator();
    const gain = ctx.createGain();
    osc.type = "sine";
    osc.frequency.value = 880;
    gain.gain.value = 0.08;
    osc.connect(gain);
    gain.connect(ctx.destination);
    osc.start();
    osc.stop(ctx.currentTime + 0.12);
  } catch {
    // Web Audio unavailable in headless / restricted environments
  }
}

export async function restaurantTerminal(
  env: ClientActionEnvironment,
  overrides: RestaurantTestOverrides = {},
): Promise<ClientActionHandle> {
  ensureRestaurantTranslations();
  const uid = env.userId;
  const rawCompanyId = env.currentCompanyId ?? readOptionalParamId(env.action.params, "company_id");
  if (!uid || !rawCompanyId) {
    throw new Error("Restaurant terminal requires an active user and company.");
  }
  const companyId: number = rawCompanyId;

  const locale = env.editorLocale.lang.replaceAll("_", "-");
  const baseCtx = { allowed_company_ids: [companyId], lang: env.editorLocale.lang, tz: env.editorLocale.tz };
  const posApi = new PosApi(env.rpc, baseCtx);
  const restApi = new RestaurantApi(env.rpc, baseCtx);
  const bridge = overrides.bridge ?? new BrowserDeviceBridge();
  const standalone = createPosStandaloneController({
    appName: "ERPForAll POS Restaurant",
    surface: "restaurant",
    shortName: "POS Resto",
    onChange: () => { if (!disposed) render(); },
  });
  standalone.setStandalone(true);

  const initialView = env.action.params["view"] === "kitchen" ? "kitchen" : "floors";
  let view: RestaurantView = initialView;
  let disposed = false;
  let alertMsg: { kind: "error" | "warn"; text: string } | null = null;
  let soundEnabled = false;
  let decorate: ReceiptDecorator | undefined;
  let paperWidth: PaperWidthMm = 80;
  function setPaperWidth(width: PaperWidthMm): void {
    if (!register) return;
    paperWidth = paperPreference(register.company_id[0], register.id, width);
    render();
  }

  let availableRegisters: PosRegisterRecord[] = [];
  let choosingRegister = false;
  let operationPending = false;
  let navigating = false;
  let register: PosRegisterRecord | null = null;
  let session: PosSessionRecord | null = null;
  let currency: { symbol: string; position: "before" | "after" };
  let catalog: StoredCatalog | null = null;
  let bridgeCaps: BridgeCapabilities | null = null;

  let draft: Positions | null = null;
  let floorZoom = 1;
  let phonePane: "order" | "menu" = "order";
  let floors: RestaurantFloor[] = [];
  let tables: RestaurantTable[] = [];
  let stations: RestaurantStation[] = [];
  let activeFloorId: number | null = null;
  let activeChecks: RestaurantCheck[] = [];
  let tickets: RestaurantTicket[] = [];
  let knownSentTicketIds = new Set<number>();

  // Check editor state
  let currentCheck: RestaurantCheck | null = null;
  let currentLines: RestaurantLine[] = [];
  let currentTickets: RestaurantTicket[] = [];
  let selectedProductId: number | null = null;
  let selectedStationId: number | null = null;
  let selectedCourse = 1;
  let itemQtyInput = "1";
  let itemNoteInput = "";
  const catalogPage = new CatalogPage();
  let menuSearchQuery = "";
  let tableOpsOpen = false;
  let confirmCancelCheck = false;
  let conflictAction: PendingConflictAction | null = null;
  let kitchenStationFilter: number | null = null;
  let kitchenStateFilter: "all" | "sent" | "ready" | "served" = "all";
  const kitchenPrintJobs: PrintJobRecord[] = [];
  let rerouteJob: { ticketDoc: KitchenTicketDocument; originalPrinterId: string } | null = null;

  // Split & Checkout state
  let splitMode: "none" | "amounts" | "items" = "none";
  let splitAmountsInput = "";
  let splitItemSharesCount = 2;
  let billQuote: RestaurantQuoteBillsResponse | null = null;
  let checkoutTenders: (TenderInput & { methodName: string })[] = [];
  let checkoutMethodId: number | null = null;
  let checkoutAmountInput = "";
  let checkoutPromoCode = "";
  let checkoutSubmitting = false;
  let settledReceiptDoc: ReceiptDocument | null = null;
  let settledOrderId: number | null = null;
  let lastReceiptPrint: PrintJobRecord | null = null;

  // Polling state (visibility-aware with offline backoff)
  let pollTimer: ReturnType<typeof setTimeout> | null = null;
  let pollAbort: AbortController | null = null;
  let pollBackoffMs = overrides.pollIntervalMs ?? 3_000;
  const basePollMs = overrides.pollIntervalMs ?? 3_000;
  let refreshing = false;
  let stale = false;

  const root = el("section", undefined, "pos-root pos-standalone");
  root.setAttribute("aria-label", t("Restaurant & Kitchen"));
  const live = el("div", undefined, "pos-sr-only");
  live.setAttribute("role", "status");
  live.setAttribute("aria-live", "polite");
  env.host.append(root);

  const money = (v: string | Decimal) => formatMoney(v, { locale, ...currency, rounding: catalog?.rounding ?? "1" });

  function announce(msg: string): void {
    live.textContent = msg;
  }

  function setError(err: unknown): void {
    if (isAbortError(err)) return;
    const text = err instanceof Error ? err.message : errorMessage(err);
    alertMsg = { kind: "error", text };
    announce(text);
    render();
  }

  function pendingChange(): string | null {
    if (draft) return t("Save or discard the floor plan first.");
    if (view === "checkout") return t("Finish or cancel the payment before leaving the register.");
    if (conflictAction) return t("Resolve or dismiss the conflicting change before leaving the register.");
    if (rerouteJob) return t("Reroute or dismiss the kitchen print job before leaving the register.");
    if (itemNoteInput.trim() || itemQtyInput !== "1") {
      return t("Apply or clear the pending item change before leaving the register.");
    }
    return null;
  }

  function canLeaveRegister(): boolean {
    if (navigating) return false;
    const issue = operationPending || checkoutSubmitting
      ? t("Finish the current operation before leaving the register.") : pendingChange();
    if (!issue) return true;
    alertMsg = { kind: "warn", text: issue };
    announce(issue);
    render();
    return false;
  }

  function runOperation(work: () => Promise<void>): void {
    if (operationPending || navigating) return;
    operationPending = true;
    env.run(async () => {
      try { await work(); } finally { operationPending = false; }
    });
  }

  function navigateTo(work: () => Promise<void>): void {
    if (!canLeaveRegister()) return;
    navigating = true;
    root.inert = true;
    env.run(async () => {
      try { await work(); } finally { navigating = false; root.inert = false; }
    });
  }

  async function bootstrap(): Promise<void> {
    const explicit = readOptionalParamId(env.action.params, "config_id");
    const previous = env.restored && typeof env.restored === "object" ? env.restored as Record<string, unknown> : {};
    const remembered = readOptionalParamId(previous, "configId");
    const request = explicit ?? remembered;
    // Takeaway registers can operate without any floor or kitchen station.
    availableRegisters = await posApi.listRegisters(companyId);
    register = (request ? availableRegisters.find(r => r.id === request)
      : availableRegisters.length === 1 ? availableRegisters[0] : null) ?? null;
    if (!register) {
      choosingRegister = true;
      if (!availableRegisters.length) {
        const company = env.companies.find(entry => entry.id === companyId)?.name ?? String(companyId);
        alertMsg = { kind: "warn", text: t("No restaurant registers in {company}.", { company }) };
      } else if (request) {
        alertMsg = { kind: "warn", text: t("Requested restaurant register is unavailable.") };
      }
      render();
      return;
    }
    const paramSession = readOptionalParamId(env.action.params, "session_id");
    decorate = await printLayouts()?.receipt(env.rpc, register.company_id[0], env.editorLocale.lang).catch(() => {
      env.notice(t("Custom receipt unavailable. Using the standard layout."));
      return undefined;
    });
    currency = await posApi.readCurrencySymbol(register.currency_id[0], register.company_id[0]);
    const sessions = await posApi.listTerminalSessions(register.id, register.company_id[0]);
    session = (paramSession ? sessions.find(s => s.id === paramSession) : sessions.find(s => s.state === "open")) ?? null;
    paperWidth = paperPreference(register.company_id[0], register.id);
    floors = await restApi.listFloors(register.id, register.company_id[0]);
    activeFloorId = floors[0]?.id ?? null;
    tables = await restApi.listTables(floors.map(f => f.id), register.company_id[0]);
    stations = await restApi.listStations(register.id, register.company_id[0]);
    selectedStationId = stations[0]?.id ?? null;
    bridgeCaps = await bridge.capabilities();

    if (session && session.state === "open") {
      try {
        const cat = await posApi.loadCatalog(session.id, register.company_id[0]);
        catalog = applyCatalogDelta(null, cat);
        selectedProductId = catalog.products[0]?.product_id ?? null;
        checkoutMethodId = catalog.payment_methods[0]?.id ?? null;
      } catch (err) {
        // Waiters can read shared checks even when the shift owner's cashier catalog is restricted.
        if (!(err instanceof ClientError) || err.status !== 403) throw err;
      }
      await refreshBoardData();
      const check = remembered === register.id && readOptionalParamId(previous, "sessionId") === session.id
        ? activeChecks.find(c => c.id === readOptionalParamId(previous, "checkId")) : null;
      if (check && previous["view"] === "check") { await reloadCurrentCheck(check.id); view = "check"; }
    }
    render();
    schedulePoll();
  }

  async function refreshBoardData(): Promise<void> {
    if (!register || !session || disposed) return;
    pollAbort?.abort();
    const ac = new AbortController();
    pollAbort = ac;
    try {
      const checks = await restApi.listActiveChecks(session.id, register.company_id[0], ac.signal);
      if (ac.signal.aborted || disposed) return;
      const checkIds = checks.map(c => c.id);
      if (checkIds.length > 0) {
        const latestTickets = await restApi.listTickets(register.company_id[0], { checkIds }, ac.signal);
        if (ac.signal.aborted || disposed) return;
        // Announce & optional chime on newly arrived sent tickets in KDS
        const newlySent = latestTickets.filter(tk => tk.state === "sent" && !knownSentTicketIds.has(tk.id));
        if (knownSentTicketIds.size > 0 && newlySent.length > 0) {
          announce(`${newlySent.length} new kitchen ticket(s) arrived.`);
          if (soundEnabled) playKitchenChime();
        }
        knownSentTicketIds = new Set(latestTickets.filter(tk => tk.state === "sent").map(tk => tk.id));
        tickets = latestTickets;
      } else {
        tickets = [];
      }
      activeChecks = checks;
      if (currentCheck && !ac.signal.aborted && !disposed) {
        await reloadCurrentCheck(currentCheck.id, ac.signal);
      }
      if (!ac.signal.aborted && !disposed) stale = false;
    } catch (err) {
      if (isAbortError(err) || ac.signal.aborted || disposed) return;
      throw err;
    }
  }

  async function reloadCurrentCheck(checkId: number, signal?: AbortSignal): Promise<void> {
    if (!register) return;
    const company = register.company_id[0];
    const [check, lines, checkTickets] = await Promise.all([
      restApi.readCheck(checkId, company, signal), restApi.listCheckLines(checkId, company, signal),
      restApi.listTickets(company, { checkIds: [checkId] }, signal),
    ]);
    if (disposed || signal?.aborted || (signal && currentCheck?.id !== checkId)) return;
    currentCheck = check; currentLines = lines; currentTickets = checkTickets;
  }

  async function withConflictHandling(
    description: string,
    op: (rev: number) => Promise<void>,
  ): Promise<void> {
    if (!currentCheck || operationPending || navigating) return;
    operationPending = true;
    alertMsg = null;
    try {
      await op(currentCheck.revision);
      conflictAction = null;
      await refreshBoardData();
      render();
    } catch (err) {
      if (isRevisionConflict(err)) {
        await reloadCurrentCheck(currentCheck.id);
        conflictAction = {
          description,
          retry: async (latestRev: number) => {
            await op(latestRev);
            conflictAction = null;
            await refreshBoardData();
            render();
          },
        };
        announce(t("Check changed on another device"));
        render();
        return;
      }
      setError(err);
    } finally { operationPending = false; }
  }

  async function dispatchKitchenPrintJobs(
    ticketIds: readonly number[],
    course: number,
  ): Promise<void> {
    if (!register || !currentCheck || ticketIds.length === 0) return;
    await reloadCurrentCheck(currentCheck.id);
    const created = currentTickets.filter(tk => ticketIds.includes(tk.id));
    const byStation = new Map<number, RestaurantTicket[]>();
    for (const tk of created) {
      const list = byStation.get(tk.station_id[0]) ?? [];
      list.push(tk);
      byStation.set(tk.station_id[0], list);
    }
    for (const [stationId, stTickets] of byStation.entries()) {
      const stationName = stTickets[0]!.station_id[1];
      const printer = bridgeCaps?.printers.find(p => p.role === "kitchen" && p.stationId === stationId)
        ?? bridgeCaps?.printers.find(p => p.role === "kitchen")
        ?? bridgeCaps?.printers[0];
      const printerId = printer?.id ?? `station-${stationId}`;
      const doc: KitchenTicketDocument = {
        stationName,
        tableLabel: currentCheck.table_id ? currentCheck.table_id[1] : "Takeaway",
        checkName: currentCheck.name,
        course,
        ticketId: stTickets[0]!.id,
        timestamp: new Date().toISOString().slice(11, 19),
        items: stTickets.map(tk => {
          const line = currentLines.find(l => l.id === tk.line_id[0]);
          return {
            name: line ? line.product_id[1] : tk.line_id[1],
            qty: tk.qty,
            note: tk.note || null,
          };
        }),
      };
      const job = await bridge.submitPrint({
        job_id: createPrintJobId({
          printerId,
          kind: "kitchen_ticket",
          documentId: `${currentCheck.id}-c${course}-s${stationId}-t${stTickets[0]!.id}`,
          attemptKey: "send",
        }),
        register_id: register.id,
        printer_id: printerId,
        document_kind: "kitchen_ticket",
        document_id: stTickets[0]!.id,
        template_version: 1,
        content_hash: JSON.stringify(doc),
        copy_status: "original",
        open_drawer: false,
        width_mm: bridgeCaps?.adapter === "browser" ? paperWidth : printer?.widthMm ?? 80,
        kitchenTicket: doc,
      });
      kitchenPrintJobs.unshift(job);
      if (job.status === "failed_before_send" || job.status === "uncertain") {
        rerouteJob = { ticketDoc: doc, originalPrinterId: printerId };
        alertMsg = { kind: "warn", text: `Kitchen printer "${stationName}" issue (${job.error ?? job.status}). You can reroute this ticket to another printer.` };
      }
    }
  }

  // A background redraw replaces the entire terminal. Never interrupt typing or checkout.
  function canRefresh(): boolean {
    return !draft && !disposed && !operationPending && !navigating && !choosingRegister
      && view !== "checkout" && !checkoutSubmitting && document.visibilityState !== "hidden"
      && !root.querySelector("input:focus,textarea:focus,select:focus");
  }

  async function refreshBoard(): Promise<void> {
    if (refreshing || disposed) return;
    if (!canRefresh()) { schedulePoll(); return; }
    refreshing = true;
    try {
      await refreshBoardData();
      pollBackoffMs = basePollMs;
    } catch {
      stale = true;
      pollBackoffMs = Math.min(30_000, pollBackoffMs * 2);
    } finally {
      refreshing = false;
      schedulePoll();
    }
    if (canRefresh()) render();
  }

  function schedulePoll(): void {
    if (pollTimer !== null) clearTimeout(pollTimer);
    if (draft || disposed || !register || session?.state !== "open" || document.visibilityState === "hidden") return;
    pollTimer = setTimeout(() => { void refreshBoard(); }, pollBackoffMs);
  }

  const onVisibilityChange = () => {
    if (document.visibilityState === "visible" && !disposed) {
      void refreshBoard();
    } else if (pollTimer !== null) {
      clearTimeout(pollTimer);
      pollTimer = null;
    }
  };
  document.addEventListener("visibilitychange", onVisibilityChange);

  // -------------------------------------------------------------------------
  // Renderers
  // -------------------------------------------------------------------------

  function renderTopbar(): HTMLElement {
    const bar = el("header", undefined, "pos-topbar");
    const left = el("div", undefined, "pos-topbar-group");
    if (register && !choosingRegister) {
      left.append(button(t("Switch register"), () => {
        if (canLeaveRegister()) { choosingRegister = true; alertMsg = null; render(); }
      }, "pos-btn pos-btn-ghost"));
    }
    if (env.openMenuAction) {
      const back = button(t("Back to dashboard"), () => navigateTo(() =>
        env.openMenuAction!("point_of_sale.config_board_window")
      ), "pos-btn pos-btn-ghost");
      back.prepend(icon("log-out"));
      left.append(back, el("span", undefined, "pos-topbar-divider"));
    }
    const brand = el("div", undefined, "pos-topbar-brand");
    brand.append(
      el("h1", register ? `${register.name} · ${t("Restaurant & Kitchen")}` : t("Restaurant & Kitchen"), "pos-title"),
    );
    if (session) {
      brand.append(el("div", `${session.name} · ${session.cashier_id[1]}`, "pos-subtitle"));
    }
    left.append(brand);

    if (choosingRegister) { bar.append(left); return bar; }
    const right = el("div", undefined, "pos-topbar-group");
    const navRail = el("nav", undefined, "pos-segmented");
    navRail.setAttribute("aria-label", t("Restaurant & Kitchen"));
    const nav = (v: RestaurantView, label: string, ic: Parameters<typeof icon>[0]) => {
      const b = button(label, () => { if (view !== v && canLeaveRegister()) { view = v; render(); } }, view === v ? "pos-btn pos-btn-active" : "pos-btn");
      b.prepend(icon(ic));
      return b;
    };
    navRail.append(
      nav("floors", t("Floor Plan"), "layout-grid"),
      nav("kitchen", `${t("Kitchen Display")} (${tickets.filter(tk => tk.state === "sent").length})`, "coffee"),
    );
    right.append(navRail);

    if (register && session) {
      const retailBtn = button(t("Retail Terminal"), () => navigateTo(() => env.open({
        type: "ir.actions.client",
        name: "POS Terminal",
        tag: "point_of_sale.terminal",
        target: "current",
        params: session!.cashier_id[0] === uid || env.action.params["can_manager"] === true
          ? { config_id: register!.id, session_id: session!.id } : { config_id: register!.id },
      })), "pos-btn");
      retailBtn.prepend(icon("store"));
      right.append(retailBtn);
    }
    if (standalone.canInstall()) {
      right.append(button(t("Install POS App"), () => { void standalone.promptInstall(); }, "pos-btn"));
    }
    const fsBtn = button(standalone.isFullscreen() ? t("Exit Fullscreen") : t("Fullscreen"), () => {
      void standalone.toggleFullscreen();
    }, "pos-btn pos-btn-ghost");
    fsBtn.prepend(icon("maximize"));
    right.append(fsBtn);
    bar.append(left, right);
    compactNavigation(bar);
    return bar;
  }

  function formatElapsed(iso?: string): string {
    if (!iso) return "";
    const parsed = Date.parse(iso.includes("T") ? iso : `${iso.replace(" ", "T")}Z`);
    if (!Number.isFinite(parsed)) return "";
    const mins = Math.max(0, Math.floor((Date.now() - parsed) / 60_000));
    if (mins < 60) return `${mins}m`;
    const hrs = Math.floor(mins / 60);
    return `${hrs}h ${mins % 60}m`;
  }

  function renderFloorsView(): HTMLElement {
    const shell = el("div", undefined, "pos-floor-shell");
    const serving = session?.state === "open";
    const manager = env.action.params["can_manager"] === true;
    if (!serving && !(manager && tables.length)) {
      const body = el("div", undefined, "pos-body");
      const container = el("div", undefined, "pos-container");
      const empty = el("div", undefined, "pos-empty-state");
      empty.append(
        icon("utensils"),
        el("p", t("Open a POS shift first to manage restaurant tables and takeaway orders."), "pos-empty-state-title"),
      );
      container.append(empty);
      body.append(container);
      shell.append(body);
      return shell;
    }

    const checkByTable = new Map<number, RestaurantCheck>();
    for (const c of activeChecks) {
      if (c.table_id) checkByTable.set(c.table_id[0], c);
    }
    const visibleTables = tables.filter(tb => activeFloorId === null || tb.floor_id[0] === activeFloorId);
    const occupiedCount = visibleTables.filter(tb => checkByTable.has(tb.id)).length;
    const freeCount = visibleTables.length - occupiedCount;

    const toolbar = el("div", undefined, "pos-floor-toolbar");
    const leftGroup = el("div", undefined, "pos-toolbar-group");
    const floorRail = el("div", undefined, "pos-segmented");
    for (const fl of floors) {
      floorRail.append(button(fl.name, () => { activeFloorId = fl.id; render(); }, activeFloorId === fl.id ? "pos-btn pos-btn-active" : "pos-btn"));
    }
    const stats = el("div", undefined, "pos-floor-stats");
    stats.append(
      el("span", `${freeCount} ${t("Available")}`, "pos-badge pos-badge-ok"),
      el("span", `${occupiedCount} ${t("Occupied")}`, occupiedCount > 0 ? "pos-badge pos-badge-accent" : "pos-badge"),
    );
    leftGroup.append(floorRail, stats);

    const takeawayBtn = button(t("New Takeaway"), () => runOperation(async () => {
      const num = activeChecks.filter(c => c.service_mode === "takeaway").length + 1;
      const opened = await restApi.openCheck(session!.id, register!.company_id[0], `Takeaway #${num}`, 1, null);
      await reloadCurrentCheck(opened.check_id);
      await refreshBoardData();
      tableOpsOpen = false;
      view = "check";
      render();
    }), "pos-btn pos-btn-primary");
    takeawayBtn.prepend(icon("shopping-bag"));
    const floor = floors.find(f => f.id === activeFloorId);
    const editor = draft ? el("div", undefined, "pos-plan-editor") : null;
    if (!serving && !draft) shell.append(el("div", t("Open a POS shift first to manage restaurant tables and takeaway orders."), "pos-arrange-hint"));
    let plan = draft;
    if (floor?.layout && !plan) {
      try { plan = positions(visibleTables, floor.layout); }
      catch { shell.append(el("div", t("Invalid layout. Showing the default arrangement."), "pos-alert pos-alert-warn")); }
    }
    const grid = el("div", undefined, "pos-rest-grid");
    const tools = el("div", undefined, "pos-toolbar-group");
    let reset: HTMLButtonElement | undefined;
    if (floor && visibleTables.length && manager) {
      const finish = () => {
        draft = null;
        alertMsg = null;
        render();
        schedulePoll();
      };
      if (draft) {
        floorRail.inert = true;
        tools.classList.add("pos-plan-actions");
        reset = el("button", undefined, "pos-btn pos-plan-reset");
        reset.type = "button";
        reset.title = t("Reset layout");
        reset.setAttribute("aria-label", reset.title);
        reset.append(icon("rotate-ccw"), el("span", reset.title));
        tools.append(
          reset,
          button(t("Discard layout"), () => { if (!operationPending) finish(); }, "pos-btn"),
          button(t("Save layout"), () => runOperation(async () => {
            if (!draft) return;
            const saved = draft;
            const layout = serializePlan(saved);
            const changes = visibleTables.flatMap(table => {
              const seats = saved.get(table.id)!.seats;
              return seats === table.seats ? [] : [{ id: table.id, seats }];
            });
            root.inert = true;
            try {
              await restApi.saveLayout(floor.id, companyId, layout, changes);
              floors = floors.map(f => f.id === floor.id ? { ...f, layout } : f);
              tables = tables.map(table => saved.has(table.id) ? { ...table, seats: saved.get(table.id)!.seats } : table);
              finish();
            } finally {
              root.inert = false;
            }
          }), "pos-btn pos-btn-primary"),
        );
      } else {
        tools.append(button(t("Arrange tables"), () => {
          if (operationPending) return;
          draft = plan ?? positions(visibleTables, "");
          if (pollTimer !== null) clearTimeout(pollTimer);
          render();
        }, "pos-btn"));
      }
    }
    if (!draft && bridgeCaps?.adapter === "browser" && bridgeCaps.printers[0]?.connected) {
      const width = button(paperWidth + " mm", () => setPaperWidth(paperWidth === 58 ? 80 : 58), "pos-btn");
      width.title = t("Paper width");
      width.setAttribute("aria-label", t("Paper width") + " · " + paperWidth + " mm");
      tools.append(width);
    }
    if (plan) {
      const zoom = el("div", undefined, "pos-segmented");
      zoom.classList.add("pos-plan-scale");
      const percent = el("span", undefined, "pos-floor-zoom");
      function scale(step: number) {
        floorZoom = Math.max(0.65, Math.min(1.5, floorZoom + step));
        grid.style.zoom = String(floorZoom);
        percent.textContent = Math.round(floorZoom * 100) + "%";
      }
      const minus = button("−", () => scale(-0.1), "pos-btn pos-btn-sm");
      const plus = button("+", () => scale(0.1), "pos-btn pos-btn-sm");
      minus.setAttribute("aria-label", t("Zoom out"));
      plus.setAttribute("aria-label", t("Zoom in"));
      zoom.append(minus, percent, plus);
      tools.prepend(zoom);
      scale(0);
    }
    if (!draft && serving) tools.append(takeawayBtn);
    if (draft) toolbar.classList.add("pos-plan-editing");
    toolbar.append(leftGroup, tools);
    shell.append(toolbar);
    if (editor) shell.append(editor, el("div", t("Drag a table to move it. Drag its corner to resize."), "pos-arrange-hint"));

    const canvas = el("div", undefined, "pos-floor-canvas");
    const inner = el("div", undefined, "pos-floor-canvas-inner");

    const nodes = new Map<number, HTMLButtonElement>();
    for (const tbl of visibleTables) {
      const active = checkByTable.get(tbl.id);
      const nodeCls = active
        ? active.state === "paid"
          ? "pos-table-node pos-table-node-paid"
          : "pos-table-node pos-table-node-occupied"
        : "pos-table-node";

      const node = button("", () => draft ? undefined : runOperation(async () => {
        if (active) {
          await reloadCurrentCheck(active.id);
        } else {
          const opened = await restApi.openCheck(session!.id, register!.company_id[0], tbl.name, Math.min(tbl.seats, 2), tbl.id);
          await reloadCurrentCheck(opened.check_id);
          await refreshBoardData();
        }
        tableOpsOpen = false;
        phonePane = "order";
        view = "check";
        render();
      }), nodeCls);

      node.disabled = !draft && !serving;
      node.title = tbl.name;
      const visualChairs = Math.min(12, tbl.seats);
      const topChairCount = Math.ceil(visualChairs / 2);
      const bottomChairCount = Math.floor(visualChairs / 2);
      const makeChairRow = (count: number) => {
        const row = el("div", undefined, "pos-table-chairs");
        row.setAttribute("aria-hidden", "true");
        for (let i = 0; i < count; i++) row.append(el("span", undefined, "pos-table-chair"));
        return row;
      };

      const surfaceCls = tbl.seats <= 4 ? "pos-table-surface pos-table-surface-round" : "pos-table-surface";
      const surface = el("div", undefined, surfaceCls);
      if (active && !plan) {
        const tableLabel = active.state === "paid" ? t("Paid") : t("Active");
        surface.append(el("span", tableLabel, "pos-table-corner-badge"));
      }
      surface.append(
        el("span", tbl.name, "pos-table-name"),
        el("span", active ? t("Guests: {count}", { count: active.guests }) : t("Seats: {count}", { count: tbl.seats }), "pos-table-capacity"),
      );
      const statusBadge = el(
        "span",
        undefined,
        active ? (active.state === "paid" ? "pos-badge pos-badge-warn" : "pos-badge pos-badge-accent") : "pos-badge pos-badge-ok",
      );
      statusBadge.append(
        el("span", undefined, "pos-status-dot"),
        document.createTextNode(active ? (active.state === "paid" ? t("Paid – in service") : t("Occupied")) : t("Available")),
      );
      if (!draft) surface.append(statusBadge);
      if (active && !draft) {
        const elapsed = formatElapsed(active.create_date);
        if (elapsed) {
          if (plan) node.append(el("span", elapsed, "pos-table-timer"));
          else surface.append(el("span", elapsed, "pos-table-timer"));
        }
      }

      if (plan) {
        const ring = el("span", undefined, "pos-seat-ring");
        ring.setAttribute("aria-hidden", "true");
        node.append(ring, surface);
      } else {
        node.append(makeChairRow(topChairCount), surface, makeChairRow(bottomChairCount));
      }
      nodes.set(tbl.id, node);
      if (!plan) grid.append(node);
    }
    if (plan) placeTables(grid, nodes, plan, visibleTables, editor, announce, reset);
    inner.append(grid);

    const takeaways = activeChecks.filter(c => c.service_mode === "takeaway");
    if (!draft && takeaways.length > 0) {
      const tkSec = el("div", undefined, "pos-takeaway-dock");
      const tkHead = el("div", undefined, "pos-row-between");
      tkHead.append(
        el("span", t("Active Takeaway Orders"), "pos-section-label"),
        el("span", t("{count} active", { count: takeaways.length }), "pos-badge pos-badge-accent"),
      );
      tkSec.append(tkHead);
      const row = el("div", undefined, "pos-row");
      for (const tk of takeaways) {
        const btn = button(`${tk.name} · rev ${tk.revision}`, () => runOperation(async () => {
          await reloadCurrentCheck(tk.id);
          tableOpsOpen = false;
          view = "check";
          render();
        }), "pos-btn");
        btn.prepend(icon("shopping-bag"));
        row.append(btn);
      }
      tkSec.append(row);
      inner.append(tkSec);
    }

    canvas.append(inner);
    shell.append(canvas);
    return shell;
  }

  function renderCheckView(): HTMLElement {
    const shell = el("div", undefined, "pos-floor-shell");
    if (!currentCheck || !register || !session) return shell;

    if (conflictAction) {
      const cBox = el("div", undefined, "pos-conflict-box");
      cBox.setAttribute("role", "alert");
      cBox.append(
        el("strong", `${t("Check changed on another device")} (latest rev #${currentCheck.revision})`),
        el("p", t("Latest check items have been reloaded. Confirm to retry: \"{action}\"", { action: conflictAction.description }), "pos-subtitle"),
      );
      const actRow = el("div", undefined, "pos-row");
      actRow.append(
        button(t("Confirm & Retry"), () => runOperation(() => conflictAction!.retry(currentCheck!.revision)), "pos-btn pos-btn-primary"),
        button(t("Dismiss"), () => { conflictAction = null; render(); }, "pos-btn"),
      );
      cBox.append(actRow);
      shell.append(cBox);
    }

    if (rerouteJob && bridgeCaps) {
      const rBox = el("div", undefined, "pos-alert pos-alert-warn");
      rBox.append(el("span", `Ticket #${rerouteJob.ticketDoc.ticketId} failed on ${rerouteJob.originalPrinterId}. Reroute to:`));
      for (const p of bridgeCaps.printers.filter(pr => pr.id !== rerouteJob!.originalPrinterId && pr.connected)) {
        rBox.append(button(p.name, () => runOperation(async () => {
          const doc = rerouteJob!.ticketDoc;
          const job = await bridge.submitPrint({
            job_id: createPrintJobId({ printerId: p.id, kind: "kitchen_ticket", documentId: doc.ticketId, attemptKey: `reroute-${p.id}` }),
            register_id: register!.id,
            printer_id: p.id,
            document_kind: "kitchen_ticket",
            document_id: doc.ticketId,
            template_version: 1,
            content_hash: JSON.stringify(doc),
            copy_status: "original",
            open_drawer: false,
            width_mm: p.widthMm,
            kitchenTicket: doc,
          });
          kitchenPrintJobs.unshift(job);
          rerouteJob = null;
          alertMsg = null;
          render();
        }), "pos-btn pos-btn-sm"));
      }
      rBox.append(button(t("Dismiss"), () => { rerouteJob = null; render(); }, "pos-btn pos-btn-ghost"));
      shell.append(rBox);
    }

    const addDish = (productId: number, qtyStr = itemQtyInput) => {
      if (!selectedStationId || currentCheck?.state !== "open") return;
      const parsed = parseUserDecimal(qtyStr, locale);
      if (!parsed || !parsed.isPositive()) {
        setError(new Error("Enter a positive quantity."));
        return;
      }
      const itemPayload = {
        product_id: productId,
        station_id: selectedStationId,
        course: selectedCourse,
        qty: parsed.normalize().toString(),
        note: itemNoteInput.trim() || null,
      };
      void withConflictHandling(`Add product #${productId} × ${itemPayload.qty}`, async rev => {
        await restApi.addItem(currentCheck!.id, register!.company_id[0], rev, itemPayload);
        itemNoteInput = "";
        itemQtyInput = "1";
      });
    };

    const productById = new Map((catalog?.products ?? []).map(p => [p.product_id, p]));
    const activeLines = currentLines.filter(l => Decimal.parse(l.qty).isPositive());
    const qtyByProduct = new Map<number, Decimal>();
    let estSubtotal = Decimal.ZERO;
    for (const l of activeLines) {
      const q = Decimal.parse(l.qty);
      qtyByProduct.set(l.product_id[0], (qtyByProduct.get(l.product_id[0]) ?? Decimal.ZERO).add(q));
      const prod = productById.get(l.product_id[0]);
      if (prod) {
        estSubtotal = estSubtotal.add(q.mul(frozenUnitPrice(prod, Decimal.ONE)));
      }
    }

    const units = activeLines.reduce((sum, line) => sum.add(Decimal.parse(line.qty)), Decimal.ZERO).normalize().toString();
    const layout = el("div", undefined, "pos-rest-order-layout");

    // -----------------------------------------------------------------------
    // LEFT PANE: Live Table Check + Collapsible Table Actions + Dual Actionpad
    // -----------------------------------------------------------------------
    const checkPane = el("section", undefined, "pos-pane pos-order-pane pos-check-pane");
    const checkHead = el("div", undefined, "pos-pane-head pos-rest-table-bar");
    const headLeft = el("div", undefined, "pos-row");
    const floorBack = button(t("Floor Plan"), () => { view = "floors"; render(); }, "pos-btn pos-btn-ghost pos-btn-sm");
    floorBack.prepend(icon("chevron-left"));
    const titleWrap = el("div", undefined, "pos-topbar-brand");
    titleWrap.append(
      el("h2", currentCheck.name, "pos-title"),
      el("span", `${currentCheck.service_mode === "takeaway" ? t("Takeaway") : t("Dine In")} · ${t("Guests: {count}", { count: currentCheck.guests })}`, "pos-subtitle"),
    );
    titleWrap.title = `rev ${currentCheck.revision}`;
    headLeft.append(floorBack, titleWrap);
    checkHead.append(headLeft);

    if (currentCheck.state === "open") {
      const opsToggle = button(tableOpsOpen ? t("Close Tools") : t("Table Tools"), () => {
        tableOpsOpen = !tableOpsOpen;
        render();
      }, tableOpsOpen ? "pos-btn pos-btn-sm pos-btn-active" : "pos-btn pos-btn-sm");
      checkHead.append(opsToggle);
    }
    checkPane.append(checkHead);

    // Collapsible Table Ops drawer (Move Table, Merge Check, Cancel Check)
    if (currentCheck.state === "open" && tableOpsOpen) {
      const opsDrawer = el("div", undefined, "pos-rest-ops-drawer");
      const freeTables = tables.filter(tb => !activeChecks.some(c => c.table_id?.[0] === tb.id));
      if (freeTables.length > 0) {
        const moveSel = document.createElement("select");
        moveSel.className = "pos-select";
        for (const ft of freeTables) {
          const opt = document.createElement("option");
          opt.value = String(ft.id);
          opt.textContent = ft.name;
          moveSel.append(opt);
        }
        opsDrawer.append(
          moveSel,
          button(t("Move Table"), () => {
            const targetId = Number(moveSel.value);
            void withConflictHandling(`Move to table #${targetId}`, async rev => {
              await restApi.moveTable(currentCheck!.id, register!.company_id[0], rev, targetId);
              tableOpsOpen = false;
            });
          }, "pos-btn pos-btn-sm"),
        );
      }

      const mergeCandidates = activeChecks.filter(c => c.id !== currentCheck!.id && c.state === "open");
      if (mergeCandidates.length > 0) {
        const mergeSel = document.createElement("select");
        mergeSel.className = "pos-select";
        for (const mc of mergeCandidates) {
          const opt = document.createElement("option");
          opt.value = `${mc.id}:${mc.revision}`;
          opt.textContent = `${mc.name} (rev ${mc.revision})`;
          mergeSel.append(opt);
        }
        opsDrawer.append(
          mergeSel,
          button(t("Merge Check"), () => {
            const [srcId, srcRev] = mergeSel.value.split(":").map(Number);
            if (!srcId || !srcRev) return;
            void withConflictHandling(`Merge check #${srcId}`, async rev => {
              await restApi.mergeCheck(currentCheck!.id, register!.company_id[0], rev, srcId, srcRev);
              tableOpsOpen = false;
            });
          }, "pos-btn pos-btn-sm"),
        );
      }

      if (confirmCancelCheck) {
        opsDrawer.append(
          button(t("Confirm Cancel?"), () => {
            confirmCancelCheck = false;
            void withConflictHandling("Cancel check", async rev => {
              await restApi.cancelCheck(currentCheck!.id, register!.company_id[0], rev);
              currentCheck = null;
              tableOpsOpen = false;
              view = "floors";
            });
          }, "pos-btn pos-btn-sm pos-btn-danger"),
          button(t("Keep Check"), () => {
            confirmCancelCheck = false;
            render();
          }, "pos-btn pos-btn-sm pos-btn-ghost"),
        );
      } else {
        opsDrawer.append(
          button(t("Cancel Check"), () => {
            confirmCancelCheck = true;
            render();
          }, "pos-btn pos-btn-sm pos-btn-danger"),
        );
      }
      checkPane.append(opsDrawer);
    }

    // Course-grouped check items scroll area
    const checkScroll = el("div", undefined, "pos-pane-scroll pos-order-scroll");
    const courses = [...new Set(activeLines.map(l => l.course))].sort((a, b) => a - b);
    let primaryUnsentCourse: number | null = null;
    let totalUnsentQty = Decimal.ZERO;

    if (courses.length === 0) {
      const empty = el("div", undefined, "pos-empty-state");
      empty.append(
        icon("utensils"),
        el("p", t("No items on this check yet."), "pos-empty-state-title"),
        el("p", t("Tap any menu item on the right to add it to this table."), "pos-subtitle"),
      );
      checkScroll.append(empty);
    }

    for (const course of courses) {
      const cLines = activeLines.filter(l => l.course === course);
      let courseUnsent = Decimal.ZERO;
      const lineSentMap = new Map<number, Decimal>();
      for (const line of cLines) {
        const lineTickets = currentTickets.filter(tk => tk.line_id[0] === line.id && tk.state !== "cancelled");
        const sentQty = lineTickets.reduce((acc, tk) => acc.add(Decimal.parse(tk.qty).sub(Decimal.parse(tk.cancelled_qty))), Decimal.ZERO);
        lineSentMap.set(line.id, sentQty);
        const unsent = Decimal.parse(line.qty).sub(sentQty).max(Decimal.ZERO);
        courseUnsent = courseUnsent.add(unsent);
      }
      totalUnsentQty = totalUnsentQty.add(courseUnsent);
      if (courseUnsent.isPositive() && primaryUnsentCourse === null) {
        primaryUnsentCourse = course;
      }

      const cGroup = el("div", undefined, "pos-course-group");
      const cHead = el("div", undefined, "pos-course-head");
      const cTitle = el("div", undefined, "pos-row");
      cTitle.append(
        el("strong", t("Course {n}", { n: course })),
        courseUnsent.isPositive()
          ? el("span", t("{count} unsent", { count: courseUnsent.normalize().toString() }), "pos-badge pos-badge-warn")
          : el("span", t("Sent"), "pos-badge pos-badge-ok"),
      );
      cHead.append(cTitle);
      if (currentCheck.state === "open" && courses.length > 1 && courseUnsent.isPositive()) {
        cHead.append(button(t("Send Course {n}", { n: course }), () => {
          void withConflictHandling(`Send course ${course} to kitchen`, async rev => {
            const res = await restApi.sendCourse(currentCheck!.id, register!.company_id[0], rev, course);
            await dispatchKitchenPrintJobs(res.ticket_ids, course);
          });
        }, courseUnsent.isPositive() ? "pos-btn pos-btn-sm pos-btn-primary" : "pos-btn pos-btn-sm"));
      }
      if (courses.length > 1) cGroup.append(cHead);

      for (const line of cLines) {
        const sentQty = lineSentMap.get(line.id) ?? Decimal.ZERO;
        const prod = productById.get(line.product_id[0]);
        const lineSub = prod ? Decimal.parse(line.qty).mul(frozenUnitPrice(prod, Decimal.ONE)) : null;

        const row = el("div", undefined, "pos-cart-row");
        const top = el("div", undefined, "pos-cart-row-top");
        top.append(
          el("span", line.product_id[1], "pos-cart-row-name"),
          lineSub ? el("span", money(lineSub), "pos-cart-row-total pos-num") : el("span", `× ${line.qty}`, "pos-cart-row-total pos-num"),
        );
        row.append(top);

        const metaRow = el("div", undefined, "pos-row pos-line-status");
        const lineQtyDec = Decimal.parse(line.qty);
        const lineUnsent = lineQtyDec.sub(sentQty).max(Decimal.ZERO);
        metaRow.append(
          el("span", line.station_id[1], "pos-badge"),
          lineUnsent.isZero()
            ? el("span", t("In Kitchen"), "pos-badge pos-badge-ok")
            : el("span", t("{count} not sent", { count: lineUnsent.normalize().toString() }), "pos-badge pos-badge-warn"),
        );
        if (currentCheck.state !== "open") {
          metaRow.prepend(el("strong", "× " + lineQtyDec.normalize().toString(), "pos-num"));
          row.append(metaRow);
        }

        if (line.note) {
          row.append(el("div", `${t("Kitchen note")}: ${line.note}`, "pos-kds-note"));
        }

        if (currentCheck.state === "open") {
          const ctrls = el("div", undefined, "pos-cart-row-controls");
          const qRow = el("div", undefined, "pos-qty-group");
          qRow.append(
            button("−", () => {
              const next = Decimal.parse(line.qty).sub(Decimal.ONE).max(Decimal.ZERO);
              void withConflictHandling(`Set ${line.product_id[1]} qty to ${next.toString()}`, async rev => {
                await restApi.changeQuantity(currentCheck!.id, register!.company_id[0], rev, line.id, next.toString());
              });
            }, "pos-btn"),
            el("span", Decimal.parse(line.qty).normalize().toString(), "pos-qty-input"),
            button("+", () => {
              const next = Decimal.parse(line.qty).add(Decimal.ONE);
              void withConflictHandling(`Set ${line.product_id[1]} qty to ${next.toString()}`, async rev => {
                await restApi.changeQuantity(currentCheck!.id, register!.company_id[0], rev, line.id, next.toString());
              });
            }, "pos-btn"),
          );
          qRow.firstElementChild!.setAttribute("aria-label", t("Decrease quantity of {name}", { name: line.product_id[1] }));
          qRow.lastElementChild!.setAttribute("aria-label", t("Increase quantity of {name}", { name: line.product_id[1] }));
          ctrls.append(metaRow, qRow);
          row.append(ctrls);
        }
        cGroup.append(row);
      }

      checkScroll.append(cGroup);
    }
    checkPane.append(checkScroll);

    // Keep the estimate and the next kitchen action visible while scrolling.
    const checkFoot = el("div", undefined, "pos-pane-foot");
    const sumGrid = el("div", undefined, "pos-summary-grid");
    sumGrid.append(
      el("span", t("Items ({count})", { count: units })),
      el("span", totalUnsentQty.isPositive() ? t("{count} not sent to kitchen", { count: totalUnsentQty.normalize().toString() }) : t("All sent to kitchen"), "pos-num"),
      el("span", t("Estimated total"), "pos-summary-grand"),
      el("span", activeLines.every(line => productById.has(line.product_id[0])) ? money(estSubtotal) : "—", "pos-summary-grand pos-num"),
    );
    checkFoot.append(sumGrid);

    if (currentCheck.state === "open") {
      const padGrid = el("div", undefined, "pos-actionpad-grid");
      const fireCourse = primaryUnsentCourse ?? courses[0] ?? selectedCourse;
      const fireBtn = button(
        totalUnsentQty.isPositive() ? t("Send Course {n}", { n: fireCourse }) : t("Send Kitchen"),
        () => {
          void withConflictHandling(`Send course ${fireCourse} to kitchen`, async rev => {
            const res = await restApi.sendCourse(currentCheck!.id, register!.company_id[0], rev, fireCourse);
            await dispatchKitchenPrintJobs(res.ticket_ids, fireCourse);
          });
        },
        totalUnsentQty.isPositive() ? "pos-btn pos-btn-primary pos-btn-lg" : "pos-btn pos-btn-lg",
      );
      fireBtn.disabled = !totalUnsentQty.isPositive();
      fireBtn.prepend(icon("coffee"));

      const payBtn = button(t("Split & Pay"), () => runOperation(async () => {
        splitMode = "none";
        checkoutTenders = [];
        billQuote = await restApi.quoteBills(currentCheck!.id, register!.company_id[0], currentCheck!.revision, { payments: [] }, null);
        checkoutAmountInput = billQuote.quote.total;
        view = "checkout";
        render();
      }), totalUnsentQty.isPositive() ? "pos-btn pos-btn-lg" : "pos-btn pos-btn-primary pos-btn-lg");
      payBtn.disabled = activeLines.length === 0;
      payBtn.prepend(icon("credit-card"));

      padGrid.append(fireBtn, payBtn);
      checkFoot.append(padGrid);
    }
    checkPane.append(checkFoot);

    // -----------------------------------------------------------------------
    // RIGHT PANE: Touch Menu Catalog + Station / Course / Kitchen Note Bar
    // -----------------------------------------------------------------------
    const menuPane = el("section", undefined, "pos-pane");
    const menuCtrl = el("div", undefined, "pos-rest-menu-controls");

    // Row 1: Menu Search + clearly labeled Station & Course selectors
    const topRow = el("div", undefined, "pos-row");
    const searchIn = document.createElement("input");
    searchIn.type = "search";
    searchIn.className = "pos-input pos-input-grow";
    searchIn.placeholder = t("Search menu…");
    searchIn.value = menuSearchQuery;
    searchIn.addEventListener("input", () => {
      menuSearchQuery = searchIn.value;
      menuScroll.scrollTop = 0;
      renderMenuGrid();
    });

    const stationGroup = el("div", undefined, "pos-inline-group");
    stationGroup.append(el("span", t("Kitchen:"), "pos-inline-label"));
    const stationRail = el("div", undefined, "pos-segmented");
    for (const st of stations) {
      stationRail.append(button(st.name, () => { selectedStationId = st.id; render(); }, selectedStationId === st.id ? "pos-btn pos-btn-active" : "pos-btn"));
    }
    stationGroup.append(stationRail);

    const courseGroup = el("div", undefined, "pos-inline-group");
    courseGroup.append(el("span", t("Course:"), "pos-inline-label"));
    const courseRail = el("div", undefined, "pos-segmented");
    for (const c of [1, 2, 3]) {
      courseRail.append(button(t("Course {n}", { n: c }), () => { selectedCourse = c; render(); }, selectedCourse === c ? "pos-btn pos-btn-active" : "pos-btn"));
    }
    courseGroup.append(courseRail);
    topRow.append(searchIn, stationGroup, courseGroup);

    // Row 2: Kitchen Note + quick hospitality chips + Qty + secondary Add Item control
    const noteRow = el("div", undefined, "pos-row");
    const noteIn = document.createElement("input");
    noteIn.className = "pos-input pos-input-grow";
    noteIn.placeholder = t("Kitchen note (optional)");
    noteIn.value = itemNoteInput;
    noteIn.addEventListener("input", () => { itemNoteInput = noteIn.value; });

    const qtyGroup = el("div", undefined, "pos-inline-group");
    qtyGroup.append(el("span", t("Qty:"), "pos-inline-label"));
    const qtyIn = document.createElement("input");
    qtyIn.className = "pos-input";
    qtyIn.style.inlineSize = "3.75rem";
    qtyIn.style.textAlign = "center";
    qtyIn.value = itemQtyInput;
    qtyIn.setAttribute("aria-label", t("Qty:"));
    qtyIn.addEventListener("input", () => { itemQtyInput = qtyIn.value; });
    qtyGroup.append(qtyIn);

    const quickAddBtn = button(t("Add Item"), () => {
      const targetId = selectedProductId ?? catalog?.products[0]?.product_id ?? null;
      if (targetId) addDish(targetId, itemQtyInput);
    }, "pos-btn pos-btn-sm");
    quickAddBtn.disabled = currentCheck.state !== "open" || !catalog?.products.length;
    quickAddBtn.prepend(icon("plus"));
    noteRow.append(noteIn, qtyGroup, quickAddBtn);

    const chipsRow = el("div", undefined, "pos-rest-quick-notes");
    chipsRow.append(el("span", t("Quick note:"), "pos-inline-label"));
    for (const chipKey of ["Less ice", "No sugar", "Spicy", "Separate sauce"] as const) {
      const chipLabel = t(chipKey);
      chipsRow.append(button(chipLabel, () => {
        itemNoteInput = itemNoteInput ? `${itemNoteInput}, ${chipLabel}` : chipLabel;
        noteIn.value = itemNoteInput;
      }, "pos-note-chip"));
    }
    noteRow.append(button(t("Clear item"), () => {
      itemNoteInput = ""; itemQtyInput = "1"; alertMsg = null; render();
    }, "pos-btn pos-btn-ghost"));
    menuCtrl.append(topRow, noteRow, chipsRow);
    menuPane.append(menuCtrl);

    const menuScroll = el("div", undefined, "pos-pane-scroll");
    const menuHint = el("p", t("Tap any menu card below to add directly to this table."), "pos-subtitle");
    menuHint.style.marginBottom = "0.65rem";
    menuScroll.append(menuHint);
    const menuGrid = el("div", undefined, "pos-catalog-grid");

    const renderMenuGrid = () => {
      menuGrid.replaceChildren();
      const q = menuSearchQuery.trim().toLowerCase();
      const all = catalog?.products ?? [];
      const filtered = q
        ? all.filter(p => p.name.toLowerCase().includes(q) || (p.barcode ?? "").toLowerCase().includes(q))
        : all;
      if (filtered.length === 0) {
        menuGrid.append(el("p", t("No matching menu items."), "pos-subtitle"));
        return;
      }
      for (const prod of catalogPage.show(menuGrid, filtered, q, renderMenuGrid)) {
        const basePrice = frozenUnitPrice(prod, Decimal.ONE);
        const onCheck = qtyByProduct.get(prod.product_id);
        const tile = button("", () => {
          selectedProductId = prod.product_id;
          addDish(prod.product_id, itemQtyInput);
        }, onCheck?.isPositive() ? "pos-product-tile pos-product-tile-in-cart" : "pos-product-tile");
        tile.disabled = currentCheck?.state !== "open";
        if (onCheck?.isPositive()) {
          tile.append(el("span", onCheck.normalize().toString(), "pos-tile-qty-badge"));
        }
        const info = el("div", undefined, "pos-product-info");
        info.append(
          el("span", prod.name, "pos-product-name"),
          el("span", prod.barcode ?? `#${prod.product_id}`, "pos-product-code"),
        );
        tile.append(info, el("span", money(basePrice), "pos-product-price"));
        menuGrid.append(tile);
      }
    };
    renderMenuGrid();
    menuScroll.append(menuGrid);
    menuPane.append(menuScroll);

    const tabs = el("div", undefined, "pos-mobile-tabs");
    layout.dataset["pane"] = phonePane;
    for (const pane of ["order", "menu"] as const) {
      const label = pane === "order" ? t("Order") + " (" + units + ")" : t("Menu");
      const tab = button(label, () => { phonePane = pane; render(); }, pane === phonePane ? "pos-btn pos-btn-active" : "pos-btn");
      tab.setAttribute("aria-pressed", String(pane === phonePane));
      tabs.append(tab);
    }
    layout.append(checkPane, menuPane);
    shell.append(tabs, layout);
    return shell;
  }

  function buildCurrentSplitPlan(): RestaurantSplitPlan | null {
    if (splitMode === "none") return null;
    if (splitMode === "amounts") {
      const amounts = splitAmountsInput
        .split(",")
        .map(s => parseUserDecimal(s, locale))
        .filter((d): d is Decimal => d !== null && d.isPositive())
        .map(d => d.normalize().toString());
      return amounts.length > 0 ? { amounts } : null;
    }
    // Equal split across `splitItemSharesCount` guests allocating every line & gift
    const n = Math.max(1, Math.min(20, splitItemSharesCount));
    const shares: Record<string, string>[] = Array.from({ length: n }, () => ({}));
    for (const line of billQuote?.quote.lines ?? []) {
      const totalQty = Decimal.parse(line.qty);
      const baseShare = totalQty.div(Decimal.fromInt(n)).floor();
      let allocated = Decimal.ZERO;
      for (let i = 0; i < n; i++) {
        const part = i === n - 1 ? totalQty.sub(allocated) : baseShare;
        if (part.isPositive()) {
          shares[i]![line.key] = part.normalize().toString();
          allocated = allocated.add(part);
        }
      }
    }
    const nonEmpty = shares.filter(s => Object.keys(s).length > 0);
    return nonEmpty.length > 0 ? { items: nonEmpty } : null;
  }

  function renderCheckoutView(): HTMLElement {
    const body = el("div", undefined, "pos-body");
    if (!currentCheck || !register || !session) return body;
    const split = el("div", undefined, "pos-split-screen");

    // Left: Split controls & Bill allocation preview
    const left = el("div", undefined, "pos-card");
    const head = el("div", undefined, "pos-card-header");
    const headLeft = el("div", undefined, "pos-row");
    const backCheck = button(t("Cancel payment"), () => {
      checkoutTenders = []; checkoutAmountInput = ""; checkoutPromoCode = ""; splitAmountsInput = "";
      splitMode = "none"; splitItemSharesCount = 2; billQuote = null; view = "check"; alertMsg = null; render();
    }, "pos-btn pos-btn-ghost");
    backCheck.prepend(icon("chevron-left"));
    headLeft.append(backCheck, el("h2", t("Split & Pay"), "pos-title"));
    head.append(headLeft);
    left.append(head);

    const modeSeg = el("div", undefined, "pos-segmented");
    modeSeg.append(
      button(t("Single Bill"), () => { splitMode = "none"; render(); }, splitMode === "none" ? "pos-btn pos-btn-active" : "pos-btn"),
      button(t("Split by Amount"), () => { splitMode = "amounts"; render(); }, splitMode === "amounts" ? "pos-btn pos-btn-active" : "pos-btn"),
      button(t("Split by Item"), () => { splitMode = "items"; render(); }, splitMode === "items" ? "pos-btn pos-btn-active" : "pos-btn"),
    );
    left.append(modeSeg);

    if (splitMode === "amounts") {
      const fAmt = el("div", undefined, "pos-field");
      fAmt.append(el("label", t("Split by Amount")));
      const inAmt = document.createElement("input");
      inAmt.className = "pos-input";
      inAmt.placeholder = "50000, 50000";
      inAmt.value = splitAmountsInput;
      inAmt.addEventListener("input", () => { splitAmountsInput = inAmt.value; });
      fAmt.append(inAmt);
      left.append(fAmt);
    } else if (splitMode === "items") {
      const fGuests = el("div", undefined, "pos-field");
      fGuests.append(el("label", t("Number of bills")));
      const inGuests = document.createElement("input");
      inGuests.type = "number";
      inGuests.min = "2";
      inGuests.max = "20";
      inGuests.className = "pos-input";
      inGuests.value = String(splitItemSharesCount);
      inGuests.addEventListener("input", () => { splitItemSharesCount = Math.max(2, Number(inGuests.value) || 2); });
      fGuests.append(inGuests);
      left.append(fGuests);
    }

    const promoField = el("div", undefined, "pos-field");
    promoField.append(el("label", t("Promo code")));
    const promoIn = document.createElement("input");
    promoIn.className = "pos-input";
    promoIn.placeholder = t("Promo code");
    promoIn.value = checkoutPromoCode;
    promoIn.addEventListener("input", () => { checkoutPromoCode = promoIn.value; });
    promoField.append(promoIn);
    left.append(promoField);

    left.append(button(t("Preview Bills"), () => runOperation(async () => {
      billQuote = await restApi.quoteBills(
        currentCheck!.id,
        register!.company_id[0],
        currentCheck!.revision,
        {
          payments: checkoutTenders.map(item => ({ method_id: item.method_id, amount: item.amount })),
          code: checkoutPromoCode.trim() || null,
        },
        buildCurrentSplitPlan(),
      );
      render();
    }), "pos-btn"));

    if (billQuote) {
      for (let i = 0; i < billQuote.bills.length; i++) {
        const b = billQuote.bills[i]!;
        const row = el("div", undefined, "pos-cart-row");
        row.append(
          el("strong", t("Bill {n}: {total}", { n: i + 1, total: money(b.total) })),
          el("span", t("Net {net} · Tax {tax} · Disc {disc}", { net: money(b.net), tax: money(b.tax), disc: money(b.discount) }), "pos-subtitle"),
        );
        left.append(row);
      }
    }

    // Right: Shared retail tender payment & single checkout
    const right = el("div", undefined, "pos-card");
    const totalVal = billQuote?.quote.total ?? "0";
    const totalDec = Decimal.parse(totalVal);
    let paidDec = Decimal.ZERO;
    for (const tnd of checkoutTenders) paidDec = paidDec.add(Decimal.parse(tnd.amount));
    const remDec = totalDec.sub(paidDec).max(Decimal.ZERO);
    const chgDec = paidDec.sub(totalDec).max(Decimal.ZERO);

    const rightHead = el("div", undefined, "pos-card-header");
    rightHead.append(el("h2", t("Payment"), "pos-title"));
    right.append(rightHead);

    const kpiBox = el("div", undefined, "pos-kpi-box");
    const sum = el("div", undefined, "pos-summary-grid");
    sum.append(
      el("span", t("Total")), el("strong", money(totalDec), "pos-num"),
      el("span", t("Total paid")), el("span", money(paidDec), "pos-num"),
      el("span", t("Amount due"), "pos-summary-grand"), el("strong", money(remDec), "pos-summary-grand pos-num"),
    );
    kpiBox.append(sum);
    right.append(kpiBox);

    if (chgDec.isPositive()) {
      const chgBox = el("div", undefined, "pos-change-banner");
      chgBox.append(
        el("span", t("Change"), "pos-change-banner-label"),
        el("span", money(chgDec), "pos-change-banner-value"),
      );
      right.append(chgBox);
    }

    const mRow = el("div", undefined, "pos-row");
    for (const m of (catalog?.payment_methods ?? []).filter(m => m.kind !== "voucher")) {
      mRow.append(button(m.name, () => { checkoutMethodId = m.id; render(); }, checkoutMethodId === m.id ? "pos-btn pos-btn-active" : "pos-btn"));
    }

    const quickRow = el("div", undefined, "pos-quick-grid");
    quickRow.append(button(`${t("Exact")} (${money(remDec.isPositive() ? remDec : totalDec)})`, () => {
      checkoutAmountInput = (remDec.isPositive() ? remDec : totalDec).toString();
      render();
    }, "pos-btn"));
    for (const d of (currency.symbol === "Rp" ? ["10000", "20000", "50000", "100000"] : ["10", "20", "50", "100"])) {
      quickRow.append(button(money(d), () => {
        checkoutAmountInput = d;
        render();
      }, "pos-btn"));
    }

    const amtRow = el("div", undefined, "pos-row");
    const amtIn = document.createElement("input");
    amtIn.className = "pos-input pos-input-grow pos-input-amount pos-num";
    amtIn.value = checkoutAmountInput;
    amtIn.addEventListener("input", () => { checkoutAmountInput = amtIn.value; });
    const applyRestTender = () => {
      const m = catalog?.payment_methods.find(x => x.id === checkoutMethodId);
      const parsed = parseUserDecimal(amtIn.value, locale);
      if (!m || !parsed || !parsed.isPositive()) return;
      checkoutTenders = [...checkoutTenders, { method_id: m.id, methodName: m.name, amount: parsed.normalize().toString() }];
      checkoutAmountInput = "";
      render();
    };
    amtIn.addEventListener("keydown", e => {
      if (e.key === "Enter") {
        e.preventDefault();
        applyRestTender();
      }
    });
    const addTnd = button(t("Add Tender"), applyRestTender, "pos-btn pos-btn-primary pos-btn-lg");
    amtRow.append(amtIn, addTnd);
    right.append(mRow, quickRow, amtRow);

    if (remDec.isPositive()) {
      const hint = el("div", undefined, "pos-step-hint");
      hint.append(
        icon("credit-card"),
        el("span", t("Tap \"Add Tender\" to apply payment ({remaining} remaining).", { remaining: money(remDec) })),
      );
      right.append(hint);
    }

    if (checkoutTenders.length > 0) {
      const tList = el("div", undefined, "pos-tender-list");
      for (let i = 0; i < checkoutTenders.length; i++) {
        const tnd = checkoutTenders[i]!;
        const r = el("div", undefined, "pos-tender-row");
        r.append(el("span", `${tnd.methodName}: ${money(tnd.amount)}`), button(t("Remove"), () => {
          checkoutTenders = checkoutTenders.filter((_, idx) => idx !== i);
          render();
        }, "pos-btn pos-btn-sm pos-btn-danger"));
        tList.append(r);
      }
      right.append(tList);
    }

    const confirmBtn = button(t("Confirm Checkout"), () => {
      if (operationPending || navigating || checkoutSubmitting || !billQuote) return;
      checkoutSubmitting = true;
      render();
      void withConflictHandling("Checkout restaurant check", async rev => {
        try {
          const res = await restApi.checkout(
            currentCheck!.id,
            register!.company_id[0],
            rev,
            {
              payments: checkoutTenders.map(item => ({ method_id: item.method_id, amount: item.amount })),
              code: checkoutPromoCode.trim() || null,
              expected_total: billQuote!.quote.total,
            },
            buildCurrentSplitPlan(),
          );
          settledOrderId = res.order_id;
          lastReceiptPrint = null;
          const official = await posApi.readReceipt(res.order_id, register!.company_id[0]);
          settledReceiptDoc = buildReceiptDocument({
            decorate,
            storeName: register!.name,
            registerCode: register!.code,
            cashierName: session!.cashier_id[1],
            referenceKey: `restaurant-${currentCheck!.id}`,
            receipt: official,
            currencySymbol: currency.symbol,
            currencyPosition: currency.position,
            paymentMethods: catalog?.payment_methods ?? [],
            locale,
          });
          view = "receipt";
        } finally {
          checkoutSubmitting = false;
        }
      });
    }, "pos-btn pos-btn-primary pos-btn-lg pos-btn-block");
    confirmBtn.disabled = checkoutSubmitting || checkoutTenders.length === 0 || !billQuote;
    right.append(confirmBtn);

    split.append(left, right);
    body.append(split);
    return body;
  }

  function renderReceiptView(): HTMLElement {
    const body = el("div", undefined, "pos-body");
    const split = el("div", undefined, "pos-split-screen");
    const left = el("div", undefined, "pos-card");
    const stage = el("div", undefined, "pos-receipt-stage");
    if (settledReceiptDoc) stage.append(renderReceiptElement(settledReceiptDoc, paperWidth));
    left.append(stage);

    const right = el("div", undefined, "pos-card");
    const rHead = el("div", undefined, "pos-card-header");
    rHead.append(el("h2", t("Receipt"), "pos-title"));
    right.append(rHead);

    const widthRow = el("div", undefined, "pos-row-between");
    const widthSeg = el("div", undefined, "pos-segmented");
    widthSeg.append(
      button("58 mm", () => setPaperWidth(58), paperWidth === 58 ? "pos-btn pos-btn-active" : "pos-btn"),
      button("80 mm", () => setPaperWidth(80), paperWidth === 80 ? "pos-btn pos-btn-active" : "pos-btn"),
    );
    widthRow.append(el("span", t("Paper width"), "pos-section-label"), widthSeg);
    right.append(widthRow);

    const row = el("div", undefined, "pos-row");
    const duplicate = lastReceiptPrint !== null && lastReceiptPrint.status !== "failed_before_send";
    if (lastReceiptPrint) {
      const message = lastReceiptPrint.status === "failed_before_send"
        ? t("Printing failed. Check the printer and try again.")
        : lastReceiptPrint.status === "uncertain" ? t("Check the printer before reprinting.") : t("Print job sent. Check the paper.");
      const status = el("p", message, "pos-subtitle");
      status.setAttribute("role", "status");
      right.append(status);
    }
    row.append(
      button(duplicate ? t("Reprint") : t("Print"), () => runOperation(async () => {
        if (!settledReceiptDoc || !register) return;
        const printer = bridgeCaps?.printers.find(p => p.role === "receipt");
        if (!printer) throw new Error(t("No receipt printer is configured."));
        const job = buildReceiptPrintJob({
          registerId: register.id,
          printerId: printer.id,
          documentId: settledOrderId ?? settledReceiptDoc.referenceKey,
          receipt: duplicate ? { ...settledReceiptDoc, duplicate: true, duplicateAt: new Date().toISOString() } : settledReceiptDoc,
          widthMm: paperWidth,
          copyStatus: duplicate ? "duplicate" : "original",
          attemptKey: duplicate ? newRequestId() : "orig",
        });
        const result = await bridge.submitPrint(job);
        if (!duplicate || result.status !== "failed_before_send") lastReceiptPrint = result;
        if (result.status === "failed_before_send") {
          alertMsg = { kind: "error", text: t("Printing failed. Check the printer and try again.") };
        } else {
          alertMsg = null;
        }
        render();
      }), "pos-btn pos-btn-primary pos-btn-lg"),
      button(t("Floor Plan"), () => {
        currentCheck = null;
        view = "floors";
        render();
        void refreshBoard();
      }, "pos-btn pos-btn-lg"),
    );
    right.append(row);
    split.append(left, right);
    body.append(split);
    return body;
  }

  function renderKitchenView(): HTMLElement {
    const body = el("div", undefined, "pos-body");
    const container = el("div", undefined, "pos-container");

    const toolbar = el("div", undefined, "pos-toolbar-bar");
    const filterLeft = el("div", undefined, "pos-toolbar-group");

    const stationRail = el("div", undefined, "pos-segmented");
    const totalActiveCount = tickets.filter(tk => tk.state === "sent" || tk.state === "ready").length;
    stationRail.append(button(`${t("All Stations")}${totalActiveCount > 0 ? ` (${totalActiveCount})` : ""}`, () => { kitchenStationFilter = null; render(); }, kitchenStationFilter === null ? "pos-btn pos-btn-active" : "pos-btn"));
    for (const st of stations) {
      const stCount = tickets.filter(tk => tk.station_id[0] === st.id && (tk.state === "sent" || tk.state === "ready")).length;
      stationRail.append(button(`${st.name}${stCount > 0 ? ` (${stCount})` : ""}`, () => { kitchenStationFilter = st.id; render(); }, kitchenStationFilter === st.id ? "pos-btn pos-btn-active" : "pos-btn"));
    }

    const stateRail = el("div", undefined, "pos-segmented");
    for (const [st, lbl] of [["all", t("All")], ["sent", t("Pending")], ["ready", t("Ready")], ["served", t("Served")]] as const) {
      stateRail.append(button(lbl, () => { kitchenStateFilter = st; render(); }, kitchenStateFilter === st ? "pos-btn pos-btn-active" : "pos-btn"));
    }

    filterLeft.append(stationRail, stateRail);

    const soundBtn = button(soundEnabled ? t("Sound alerts: On") : t("Sound alerts: Off"), () => {
      soundEnabled = !soundEnabled;
      if (soundEnabled) playKitchenChime();
      render();
    }, soundEnabled ? "pos-btn pos-btn-active" : "pos-btn");
    toolbar.append(filterLeft, soundBtn);
    container.append(toolbar);

    const visible = tickets.filter(tk => {
      if (tk.state === "cancelled") return false;
      if (kitchenStationFilter !== null && tk.station_id[0] !== kitchenStationFilter) return false;
      if (kitchenStateFilter !== "all" && tk.state !== kitchenStateFilter) return false;
      return true;
    });

    if (visible.length === 0) {
      const empty = el("div", undefined, "pos-empty-state");
      empty.append(
        icon("coffee"),
        el("p", t("No kitchen tickets match this filter."), "pos-empty-state-title"),
        el("p", t("New orders sent from the Floor Plan will appear here automatically."), "pos-subtitle"),
      );
      container.append(empty);
      body.append(container);
      return body;
    }

    const checkById = new Map(activeChecks.map(c => [c.id, c]));
    const grid = el("div", undefined, "pos-kds-grid");
    for (const tk of visible) {
      const cls = tk.state === "ready" ? "pos-kds-card pos-kds-ready" : tk.state === "served" ? "pos-kds-card pos-kds-served" : "pos-kds-card";
      const card = el("article", undefined, cls);
      const ownerCheck = activeChecks.find(c => c.id === currentCheck?.id) ?? activeChecks[0];
      const tableText = ownerCheck?.table_id ? ownerCheck.table_id[1] : (ownerCheck?.name ?? t("Order"));
      const elapsed = formatElapsed(tk.create_date);

      const banner = el("div", undefined, "pos-kds-card-banner");
      banner.append(
        el("span", tableText, "pos-kds-banner-title"),
        el("span", `#${tk.id} · ${t("Course {n}", { n: tk.course })}${elapsed ? ` · ${elapsed}` : ""}`, "pos-kds-banner-meta"),
      );
      card.append(banner);

      const cardBody = el("div", undefined, "pos-kds-card-body");
      const metaRow = el("div", undefined, "pos-row-between");
      const stateLabel = tk.state === "sent" ? t("Pending") : tk.state === "ready" ? t("Ready") : t("Served");
      metaRow.append(
        el("span", tk.station_id[1], "pos-badge"),
        el("span", stateLabel, tk.state === "ready" ? "pos-badge pos-badge-ok" : "pos-badge pos-badge-accent"),
      );
      cardBody.append(metaRow, el("div", `${Decimal.parse(tk.qty).normalize().toString()} × ${tk.line_id[1]}`, "pos-kds-item"));
      if (tk.note) cardBody.append(el("div", `${t("Kitchen note")}: ${tk.note}`, "pos-kds-note"));
      card.append(cardBody);

      const advance = (nextState: "ready" | "served") => runOperation(async () => {
        if (!register) return;
        const lineRows = (await env.rpc.call("pos.restaurant.line", "read", {
          ids: [tk.line_id[0]],
          fields: ["check_id"],
          context: { ...baseCtx, allowed_company_ids: [register.company_id[0]] },
        })) as { check_id?: [number, string] }[];
        const checkId = lineRows[0]?.check_id?.[0] ?? ownerCheck?.id;
        if (!checkId) return;
        const freshCheck = checkById.get(checkId) ?? (await restApi.readCheck(checkId, register.company_id[0]));
        try {
          await restApi.updateTicket(freshCheck.id, register.company_id[0], freshCheck.revision, tk.id, nextState);
        } catch (err) {
          if (isRevisionConflict(err)) {
            const reloaded = await restApi.readCheck(freshCheck.id, register.company_id[0]);
            await restApi.updateTicket(reloaded.id, register.company_id[0], reloaded.revision, tk.id, nextState);
          } else {
            throw err;
          }
        }
        await refreshBoardData();
        render();
      });

      if (tk.state === "sent" || tk.state === "ready") {
        const foot = el("div", undefined, "pos-kds-card-foot");
        if (tk.state === "sent") {
          foot.append(button(t("Mark Ready"), () => advance("ready"), "pos-btn pos-btn-primary pos-btn-lg pos-btn-block"));
        } else {
          foot.append(button(t("Mark Served"), () => advance("served"), "pos-btn pos-btn-primary pos-btn-lg pos-btn-block"));
        }
        card.append(foot);
      }
      grid.append(card);
    }
    container.append(grid);
    body.append(container);
    return body;
  }

  function render(): void {
    if (disposed) return;
    standalone.setStandalone(true);
    const scrolls = new Map(Array.from(root.querySelectorAll<HTMLElement>(".pos-floor-canvas, .pos-rest-order-layout .pos-pane-scroll"),
      area => [area.className, [area.scrollLeft, area.scrollTop] as const]));
    root.replaceChildren(live, renderTopbar());
    if (stale) {
      const warning = el("div", undefined, "pos-alert pos-alert-warn");
      warning.setAttribute("role", "status");
      warning.append(el("span", t("Updates paused. Tables and kitchen tickets may be out of date.")),
        button(t("Refresh"), () => { void refreshBoard(); }, "pos-btn"));
      root.append(warning);
    }
    if (alertMsg) {
      const bar = el("div", undefined, `pos-alert ${alertMsg.kind === "error" ? "pos-alert-error" : "pos-alert-warn"}`);
      bar.setAttribute("role", "alert");
      bar.append(el("span", alertMsg.text), button("×", () => { alertMsg = null; render(); }, "pos-btn"));
      root.append(bar);
    }
    if (choosingRegister) {
      const chooser = el("section", undefined, "pos-registers-container");
      chooser.append(el("h2", t("Choose a restaurant register"), "pos-title"));
      const grid = el("div", undefined, "pos-register-grid");
      for (const option of availableRegisters) {
        const select = button(option.name, () => {
          if (option.id === register?.id) { choosingRegister = false; render(); return; }
          navigateTo(() => env.open({ type: "ir.actions.client", tag: "pos_restaurant.terminal",
            name: t("Restaurant & Kitchen"), target: "current",
            params: { config_id: option.id, view: initialView } }));
        }, "pos-card pos-card-register");
        select.append(el("small", option.code, "pos-subtitle")); grid.append(select);
      }
      chooser.append(grid);
      if (register) chooser.append(button(t("Return to current register"), () => {
        choosingRegister = false; render();
      }, "pos-btn pos-btn-ghost"));
      root.append(chooser);
      return;
    }
    switch (view) {
      case "floors": root.append(renderFloorsView()); break;
      case "check": root.append(renderCheckView()); break;
      case "checkout": root.append(renderCheckoutView()); break;
      case "receipt": root.append(renderReceiptView()); break;
      case "kitchen": root.append(renderKitchenView()); break;
    }
    root.querySelectorAll<HTMLElement>(".pos-floor-canvas, .pos-rest-order-layout .pos-pane-scroll").forEach(area => {
      const scroll = scrolls.get(area.className);
      if (scroll) [area.scrollLeft, area.scrollTop] = scroll;
    });
  }

  await bootstrap();

  return {
    edits: {
      busy: () => operationPending || checkoutSubmitting,
      dirty: () => pendingChange() !== null,
      async save() { throw new Error(pendingChange() ?? t("Finish the current operation before leaving the register.")); },
      discard() {
        itemQtyInput = "1"; itemNoteInput = ""; checkoutTenders = []; checkoutAmountInput = ""; checkoutPromoCode = "";
        splitMode = "none"; splitAmountsInput = ""; splitItemSharesCount = 2; conflictAction = null; rerouteJob = null;
        if (view === "checkout") view = "check";
      },
    },
    captureState() {
      return {
        view,
        ...(register ? { configId: register.id } : {}),
        ...(session ? { sessionId: session.id } : {}),
        ...(currentCheck ? { checkId: currentCheck.id } : {}),
      };
    },
    dispose(): void {
      if (disposed) return;
      disposed = true;
      if (pollTimer !== null) clearTimeout(pollTimer);
      pollAbort?.abort();
      document.removeEventListener("visibilitychange", onVisibilityChange);
      bridge.dispose();
      standalone.dispose();
      root.remove();
      env.controls.replaceChildren();
    },
  };
}
