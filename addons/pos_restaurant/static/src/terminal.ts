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
import { PosApi, readOptionalParamId, type PosRegisterRecord } from "../../../point_of_sale/static/src/api.js";
import { Decimal, formatMoney, parseUserDecimal } from "../../../point_of_sale/static/src/decimal.js";
import {
  BrowserDeviceBridge,
  paperPreference,
  buildReceiptPrintJob,
  createPrintJobId,
  type BridgeCapabilities,
  type PosDeviceBridge,
  type PrinterInfo,
  type PrintJobRecord,
  type PrintJobRequest,
} from "../../../point_of_sale/static/src/devices.js";
import { positions, placeTables, serializePlan, type Positions } from "./floor.js";
import { ensurePosTranslations } from "../../../point_of_sale/static/src/i18n.js";
import { applyCatalogDelta, frozenUnitPrice, paymentTotal, type StoredCatalog } from "../../../point_of_sale/static/src/offline-pricing.js";
import { CatalogPage } from "../../../point_of_sale/static/src/catalog-page.js";
import { compactNavigation } from "../../../point_of_sale/static/src/navigation.js";
import { createPosStandaloneController } from "../../../point_of_sale/static/src/pwa.js";
import {
  buildReceiptDocument,
  maskMemberCard,
  printedAt,
  renderReceiptElement,
  type KitchenTicketDocument,
  type PaperWidthMm,
  type ReceiptDocument,
} from "../../../point_of_sale/static/src/receipt.js";
import { MAX_TENDERS, type QuotedLine, type RestaurantQuoteBillsResponse, type RestaurantSplitPlan, type TenderInput } from "../../../point_of_sale/static/src/wire.js";
import {
  RestaurantApi,
  type HandoverShift,
  type RestaurantCheck,
  type RestaurantFloor,
  type RestaurantLine,
  type RestaurantShift,
  type RestaurantStation,
  type RestaurantTable,
  type RestaurantTicket,
} from "./api.js";

type RestaurantView = "floors" | "check" | "checkout" | "receipt" | "kitchen";

interface PendingConflictAction {
  readonly description: string;
  readonly retry: (latestRevision: number) => Promise<void>;
}

/** A kitchen slip that did not come out, or that nobody can vouch for. */
interface FailedSlip {
  readonly request: PrintJobRequest & { readonly kitchenTicket: KitchenTicketDocument };
  readonly status: "failed_before_send" | "uncertain";
  readonly reason: string;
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
    "Number of guests": "Jumlah tamu",
    "Set guests": "Ubah jumlah tamu",
    "Enter 1 to 1000 guests.": "Masukkan 1 hingga 1000 tamu.",
    "All served": "Semua sudah disajikan",
    "Enter the voucher code and an amount up to the balance due.": "Masukkan kode voucer dan nominal hingga sebesar sisa tagihan.",
    "Use at most {count} tenders.": "Gunakan paling banyak {count} pembayaran.",
    "No matching customer or member.": "Pelanggan atau member tidak ditemukan.",
    "Ask a Retail Manager to add a Preparation Station for this register.": "Minta Manajer Ritel menambahkan Stasiun Persiapan untuk kasir ini.",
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
    "Print or dismiss the failed kitchen slips before leaving the register.": "Cetak atau abaikan slip dapur yang gagal sebelum meninggalkan register.",
    "Slip #{ticket} for {station} did not print: {reason}": "Slip #{ticket} untuk {station} tidak tercetak: {reason}",
    "Slip #{ticket} for {station} may not have printed. Check the paper: {reason}": "Slip #{ticket} untuk {station} mungkin tidak tercetak. Periksa kertasnya: {reason}",
    "Print again": "Cetak lagi",
    "Print on {printer}": "Cetak di {printer}",
    "Print slip": "Cetak slip",
    "Cancelled: {count}": "Dibatalkan: {count}",
    "New kitchen tickets: {count}": "Pesanan dapur baru: {count}",
    "Only {cashier} or a retail manager takes payments on this shift.": "Hanya {cashier} atau manajer retail yang menerima pembayaran pada shift ini.",
    "Handed over to {shift}. Take the payment once that shift is open.": "Sudah diserahkan ke {shift}. Terima pembayaran setelah shift itu dibuka.",
    "Hand over checks": "Serahkan pesanan",
    "Hand over": "Serahkan",
    "Next shift": "Shift berikutnya",
    "Open and unserved checks move to the shift you choose. Receipts and cash stay in this shift.": "Pesanan yang masih terbuka atau belum disajikan pindah ke shift yang dipilih. Struk dan uang kas tetap di shift ini.",
    "Schedule the next shift of this register first, then hand over the checks.": "Jadwalkan dulu shift berikutnya untuk register ini, lalu serahkan pesanannya.",
    "Checks handed over: {count}. You can close this shift now.": "Pesanan yang diserahkan: {count}. Shift ini sekarang dapat ditutup.",
    "Bill {n}": "Tagihan {n}",
    "Quantity of {name} on bill {n}": "Jumlah {name} di tagihan {n}",
    "Enter what each further guest pays for. Bill 1 keeps the rest.": "Isi yang dibayar tamu berikutnya. Tagihan 1 menampung sisanya.",
    "Enter positive amounts separated by commas.": "Isi nominal positif yang dipisahkan koma.",
    "Bills 2 and up can hold at most {qty} × {name}. Correct the quantities.": "Tagihan 2 dan seterusnya paling banyak memuat {qty} × {name}. Perbaiki jumlahnya.",
    "Bill {n} has no items. Enter a quantity for it or lower the number of bills.": "Tagihan {n} belum berisi menu. Isi jumlahnya atau kurangi jumlah tagihan.",
    "The bills changed. Choose Preview Bills first.": "Tagihan berubah. Tekan Pratinjau Tagihan dahulu.",
    "Print bills": "Cetak tagihan",
    "Print split bills": "Cetak tagihan terpisah",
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
  let session: RestaurantShift | null = null;
  let shiftSeenAt = 0;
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
  /** Null until the first load, so that an empty kitchen still announces its next order. */
  let knownSentTicketIds: ReadonlySet<number> | null = null;
  let handoverShifts: HandoverShift[] | null = null;
  let handoverTarget: number | null = null;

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
  let failedSlips: FailedSlip[] = [];

  // Split & Checkout state
  let splitMode: "none" | "amounts" | "items" = "none";
  let splitAmountsInput = "";
  let splitItemSharesCount = 2;
  /** Per receipt line the quantities typed for bills 2 and up. */
  let splitAllocation = new Map<string, string[]>();
  let quotedPlan = "";
  let billQuote: RestaurantQuoteBillsResponse | null = null;
  let checkoutTenders: (TenderInput & { methodName: string })[] = [];
  let checkoutMethodId: number | null = null;
  let checkoutAmountInput = "";
  let reservation: string | null = null;
  let checkoutPromoCode = "";
  type Customer = { label: string; partnerId: number; memberId: number | null };
  let customer: Customer | null = null;
  let customerResults: Customer[] | null = null;
  let invoice = false;
  let checkoutSubmitting = false;
  let settledReceiptDoc: ReceiptDocument | null = null;
  let settledOrderId: number | null = null;
  let lastReceiptPrint: PrintJobRecord | null = null;
  let settledBillDocs: ReceiptDocument[] = [];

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
    if (failedSlips.length) return t("Print or dismiss the failed kitchen slips before leaving the register.");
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
    // Takeaway registers can operate without a floor. Every dish needs a station.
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
    decorate = await printLayouts()?.receipt(env.rpc, register.company_id[0], env.editorLocale.lang).catch(() => {
      env.notice(t("Custom receipt unavailable. Using the standard layout."));
      return undefined;
    });
    currency = await posApi.readCurrencySymbol(register.currency_id[0], register.company_id[0]);
    paperWidth = paperPreference(register.company_id[0], register.id);
    floors = await restApi.listFloors(register.id, register.company_id[0]);
    activeFloorId = floors[0]?.id ?? null;
    tables = await restApi.listTables(floors.map(f => f.id), register.company_id[0]);
    stations = await restApi.listStations(register.id, register.company_id[0]);
    selectedStationId = stations[0]?.id ?? null;
    bridgeCaps = await bridge.capabilities();

    await loadShift();
    await refreshBoardData();
    const check = session && remembered === register.id
      ? activeChecks.find(c => c.id === readOptionalParamId(previous, "checkId")) : null;
    if (check && previous["view"] === "check") { await reloadCurrentCheck(check.id); view = "check"; }
    render();
    schedulePoll();
  }

  /** Waiters and kitchen screens share the open shift of the register, whoever runs it. */
  async function loadShift(signal?: AbortSignal): Promise<void> {
    if (!register) return;
    const { shift, catalog: menu } = await restApi.diningShift(register.id, register.company_id[0], session?.id ?? null, signal);
    if (disposed || signal?.aborted) return;
    shiftSeenAt = Date.now();
    if (shift?.id !== session?.id) handoverShifts = null;
    session = shift;
    if (!shift && view === "check") { view = "floors"; currentCheck = null; }
    if (!menu) return;
    catalog = applyCatalogDelta(null, menu);
    selectedProductId = menuProducts()[0]?.product_id ?? null;
  }

  /** A check has no place for a lot, a serial number or bundle choices, so the server refuses such items. */
  function menuProducts() {
    return (catalog?.products ?? []).filter(p => !p.bundle && !p.bundle_unavailable
      && (!p.storable || !p.tracking || p.tracking === "none"));
  }

  /** Several floors can each have a table 1. */
  function tableLabel(id: number, name: string): string {
    const floor = floors.length > 1 ? tables.find(tb => tb.id === id)?.floor_id[1] : undefined;
    return floor ? `${floor} · ${name}` : name;
  }

  function checkLabel(check: RestaurantCheck): string {
    if (!check.table_id) return check.name;
    const table = tableLabel(...check.table_id);
    return check.name === check.table_id[1] ? table : `${table} · ${check.name}`;
  }

  async function refreshBoardData(): Promise<void> {
    if (!register || disposed) return;
    pollAbort?.abort();
    const ac = new AbortController();
    pollAbort = ac;
    try {
      const checks = await restApi.listActiveChecks(register.id, register.company_id[0], ac.signal);
      if (ac.signal.aborted || disposed) return;
      // Open checks keep their shift open. Look for the next shift when they moved on or none are left.
      const shiftId = session?.id;
      const movedOn = shiftId !== undefined && checks.some(c => c.session_id[0] !== shiftId);
      if (movedOn || ((!shiftId || !checks.length) && Date.now() - shiftSeenAt >= 30_000)) {
        await loadShift(ac.signal);
        if (ac.signal.aborted || disposed) return;
      }
      const checkIds = checks.map(c => c.id);
      const company = register.company_id[0];
      const [pending, served] = checkIds.length ? await Promise.all([
        restApi.listTickets(company, { checkIds, states: ["sent", "ready"] }, ac.signal),
        restApi.listTickets(company, { checkIds, states: ["served"] }, ac.signal),
      ]) : [[], []] as const;
      // A ticket can become served between the two reads.
      const latestTickets = [...new Map([...pending, ...served].map(tk => [tk.id, tk])).values()];
      if (ac.signal.aborted || disposed) return;
      const sent = latestTickets.filter(tk => tk.state === "sent").map(tk => tk.id);
      const arrived = sent.filter(id => knownSentTicketIds && !knownSentTicketIds.has(id)).length;
      if (arrived > 0) {
        announce(t("New kitchen tickets: {count}", { count: arrived }));
        if (soundEnabled) playKitchenChime();
      }
      knownSentTicketIds = new Set(sent);
      tickets = latestTickets;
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

  async function printSentTickets(check: RestaurantCheck, ticketIds: readonly number[]): Promise<void> {
    if (!register || ticketIds.length === 0) return;
    const sent = (await restApi.listTickets(register.company_id[0], { checkIds: [check.id] }))
      .filter(ticket => ticketIds.includes(ticket.id));
    await printSlips(check, sent.map(ticket => ({ ticket, qty: Decimal.parse(ticket.qty) })));
  }

  /** One slip per station and course. */
  async function printSlips(
    check: RestaurantCheck,
    portions: readonly { readonly ticket: RestaurantTicket; readonly qty: Decimal }[],
    kind?: "copy" | "cancel",
  ): Promise<void> {
    const slips = new Map<string, (typeof portions)[number][]>();
    for (const portion of portions) {
      const key = `c${portion.ticket.course}-s${portion.ticket.station_id[0]}`;
      slips.set(key, [...(slips.get(key) ?? []), portion]);
    }
    for (const [key, group] of slips) {
      const { id, course, station_id: [stationId, stationName] } = group[0]!.ticket;
      const printer = bridgeCaps?.printers.find(p => p.role === "kitchen" && p.stationId === stationId)
        ?? bridgeCaps?.printers.find(p => p.role === "kitchen")
        ?? bridgeCaps?.printers[0];
      await submitSlip(slipRequest({
        ...(kind ? { kind } : {}),
        stationName,
        tableLabel: check.table_id ? tableLabel(...check.table_id) : t("Takeaway"),
        checkName: check.name,
        course,
        ticketId: id,
        timestamp: printedAt(env.editorLocale.tz).slice(11),
        items: group.map(({ ticket, qty }) => ({
          name: ticket.line_id[1], qty: qty.normalize().toString(), note: ticket.note || null,
        })),
      }, `${check.id}-${key}-t${id}`, printer ?? { id: `station-${stationId}`, widthMm: 80 }));
    }
  }

  function slipRequest(
    doc: KitchenTicketDocument,
    documentId: string,
    printer: Pick<PrinterInfo, "id" | "widthMm">,
  ): FailedSlip["request"] {
    return {
      job_id: createPrintJobId({
        printerId: printer.id, kind: "kitchen_ticket", documentId, attemptKey: doc.kind ? newRequestId() : "send",
      }),
      register_id: register!.id,
      printer_id: printer.id,
      document_kind: "kitchen_ticket",
      document_id: documentId,
      template_version: 1,
      content_hash: JSON.stringify(doc),
      copy_status: doc.kind === "copy" ? "duplicate" : "original",
      open_drawer: false,
      width_mm: bridgeCaps?.adapter === "browser" ? paperWidth : printer.widthMm,
      kitchenTicket: doc,
    };
  }

  /** The order is already saved, so a slip that fails must neither stop the others nor get lost. */
  async function submitSlip(request: FailedSlip["request"]): Promise<void> {
    let job: Pick<PrintJobRecord, "status" | "error">;
    try {
      job = await bridge.submitPrint(request);
    } catch (err) {
      job = { status: "uncertain", error: errorMessage(err) };
    }
    if (job.status === "failed_before_send" || job.status === "uncertain") {
      failedSlips = [...failedSlips, { request, status: job.status, reason: job.error ?? job.status }];
    }
  }

  /** Tell a kitchen that works from paper what it no longer has to cook. */
  async function withCancelSlips(check: RestaurantCheck, change: () => Promise<unknown>): Promise<void> {
    const read = () => restApi.listTickets(register!.company_id[0], { checkIds: [check.id] });
    const before = new Map((await read()).map(ticket => [ticket.id, Decimal.parse(ticket.cancelled_qty)]));
    await change();
    await printSlips(check, (await read()).flatMap(ticket => {
      const qty = Decimal.parse(ticket.cancelled_qty).sub(before.get(ticket.id) ?? Decimal.ZERO);
      return qty.isPositive() ? [{ ticket, qty }] : [];
    }), "cancel");
  }

  async function changeQuantity(line: RestaurantLine, step: Decimal): Promise<void> {
    const next = Decimal.parse(line.qty).add(step).max(Decimal.ZERO);
    await withConflictHandling(`Set ${line.product_id[1]} qty to ${next.toString()}`, async rev => {
      const check = currentCheck!;
      const change = () => restApi.changeQuantity(check.id, register!.company_id[0], rev, line.id, next.toString());
      await (step.isNegative() ? withCancelSlips(check, change) : change());
    });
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
    if (draft || disposed || !register || document.visibilityState === "hidden") return;
    pollTimer = setTimeout(() => { void refreshBoard(); }, session ? pollBackoffMs : Math.max(30_000, pollBackoffMs));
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
    const serving = session !== null;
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
      // The server gives a nameless takeaway the next number of the shift.
      const opened = await restApi.openCheck(session!.id, register!.company_id[0], "", 1, null);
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
    if (!draft && serving && runsShift() && activeChecks.some(c => c.session_id[0] === session!.id)) {
      tools.append(button(t("Hand over checks"), () => runOperation(async () => {
        handoverShifts = await restApi.listHandoverShifts(session!.id, register!.company_id[0]);
        handoverTarget = handoverShifts[0]?.id ?? null;
        render();
      }), "pos-btn"));
    }
    if (!draft && serving) tools.append(takeawayBtn);
    if (draft) toolbar.classList.add("pos-plan-editing");
    toolbar.append(leftGroup, tools);
    shell.append(toolbar);
    if (handoverShifts && serving && !draft) shell.append(renderHandover(handoverShifts));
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

  /** The cashier who counts the drawer, or a manager. */
  function runsShift(): boolean {
    return session?.cashier_id[0] === uid || env.action.params["can_manager"] === true;
  }

  function renderHandover(shifts: readonly HandoverShift[]): HTMLElement {
    const box = el("div", undefined, "pos-alert pos-alert-warn");
    const close = () => { handoverShifts = null; render(); };
    if (!shifts.length) {
      box.append(el("span", t("Schedule the next shift of this register first, then hand over the checks.")),
        button(t("Dismiss"), close, "pos-btn"));
      return box;
    }
    const choice = document.createElement("select");
    choice.className = "pos-select";
    choice.setAttribute("aria-label", t("Next shift"));
    for (const shift of shifts) {
      const start = printedAt(env.editorLocale.tz, new Date(`${shift.starts_at.replace(" ", "T")}Z`)).slice(0, 16);
      const option = document.createElement("option");
      option.value = String(shift.id);
      option.textContent = `${shift.name} · ${shift.cashier} · ${start}`;
      choice.append(option);
    }
    choice.value = String(handoverTarget);
    choice.addEventListener("change", () => { handoverTarget = Number(choice.value); });
    box.append(
      el("span", t("Open and unserved checks move to the shift you choose. Receipts and cash stay in this shift.")),
      choice,
      button(t("Hand over"), () => runOperation(async () => {
        const count = await restApi.handOverChecks(session!.id, register!.company_id[0], handoverTarget!);
        handoverShifts = null;
        await refreshBoardData();
        const done = t("Checks handed over: {count}. You can close this shift now.", { count });
        alertMsg = { kind: "warn", text: done };
        announce(done);
        render();
      }), "pos-btn pos-btn-primary"),
      button(t("Dismiss"), close, "pos-btn"),
    );
    return box;
  }

  function renderFailedSlip(slip: FailedSlip): HTMLElement {
    const { request, status, reason } = slip;
    const doc = request.kitchenTicket;
    const box = el("div", undefined, "pos-alert pos-alert-warn");
    box.setAttribute("role", "alert");
    const drop = () => { failedSlips = failedSlips.filter(other => other !== slip); };
    // Paper may already hang in the kitchen, so a second print says that it is a copy.
    const printOn = (printer: Pick<PrinterInfo, "id" | "widthMm">) => runOperation(async () => {
      drop();
      await submitSlip(status === "failed_before_send" && printer.id === request.printer_id ? request : slipRequest(
        status === "uncertain" && !doc.kind ? { ...doc, kind: "copy" } : doc, String(request.document_id), printer));
      render();
    });
    const values = { ticket: doc.ticketId, station: doc.stationName, reason };
    box.append(
      el("span", status === "uncertain"
        ? t("Slip #{ticket} for {station} may not have printed. Check the paper: {reason}", values)
        : t("Slip #{ticket} for {station} did not print: {reason}", values)),
      button(t("Print again"), () => printOn({ id: request.printer_id, widthMm: request.width_mm }), "pos-btn pos-btn-primary"),
    );
    for (const printer of (bridgeCaps?.printers ?? []).filter(p => p.id !== request.printer_id && p.connected)) {
      box.append(button(t("Print on {printer}", { printer: printer.name }), () => printOn(printer), "pos-btn"));
    }
    box.append(button(t("Dismiss"), () => { drop(); render(); }, "pos-btn pos-btn-ghost"));
    return box;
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

    const addDish = (productId: number, qtyStr = itemQtyInput) => {
      if (currentCheck?.state !== "open") return;
      if (!selectedStationId) {
        setError(new Error(t("Ask a Retail Manager to add a Preparation Station for this register.")));
        return;
      }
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
      const count = document.createElement("input");
      count.type = "number";
      count.min = "1";
      count.max = "1000";
      count.value = String(currentCheck.guests);
      count.className = "pos-input";
      count.setAttribute("aria-label", t("Number of guests"));
      opsDrawer.append(count, button(t("Set guests"), () => {
        const guests = count.valueAsNumber;
        if (!Number.isInteger(guests) || guests < 1 || guests > 1000) {
          setError(new Error(t("Enter 1 to 1000 guests.")));
          return;
        }
        void withConflictHandling(t("Set guests"), async rev => {
          await restApi.setGuests(currentCheck!.id, register!.company_id[0], rev, guests);
          tableOpsOpen = false;
        });
      }, "pos-btn pos-btn-sm"));
      const freeTables = tables.filter(tb => !activeChecks.some(c => c.table_id?.[0] === tb.id));
      if (freeTables.length > 0) {
        const moveSel = document.createElement("select");
        moveSel.className = "pos-select";
        for (const ft of freeTables) {
          const opt = document.createElement("option");
          opt.value = String(ft.id);
          opt.textContent = tableLabel(ft.id, ft.name);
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
          opt.textContent = `${checkLabel(mc)} (rev ${mc.revision})`;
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
              const check = currentCheck!;
              await withCancelSlips(check, () => restApi.cancelCheck(check.id, register!.company_id[0], rev));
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
            await printSentTickets(currentCheck!, res.ticket_ids);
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
            button("−", () => { void changeQuantity(line, Decimal.ONE.neg()); }, "pos-btn"),
            el("span", Decimal.parse(line.qty).normalize().toString(), "pos-qty-input"),
            button("+", () => { void changeQuantity(line, Decimal.ONE); }, "pos-btn"),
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
    if ((currentCheck.state === "open" || currentCheck.state === "paid") && !totalUnsentQty.isPositive()
        && currentTickets.some(ticket => ticket.state === "sent" || ticket.state === "ready")) {
      checkFoot.append(button(t("All served"), () => {
        void withConflictHandling(t("All served"), async rev => {
          await restApi.serveAll(currentCheck!.id, register!.company_id[0], rev);
          if (currentCheck!.state === "paid") {
            currentCheck = null;
            view = "floors";
          }
        });
      }, "pos-btn pos-btn-lg"));
    }

    if (currentCheck.state === "open") {
      const padGrid = el("div", undefined, "pos-actionpad-grid");
      const fireCourse = primaryUnsentCourse ?? courses[0] ?? selectedCourse;
      const fireBtn = button(
        totalUnsentQty.isPositive() ? t("Send Course {n}", { n: fireCourse }) : t("Send Kitchen"),
        () => {
          void withConflictHandling(`Send course ${fireCourse} to kitchen`, async rev => {
            const res = await restApi.sendCourse(currentCheck!.id, register!.company_id[0], rev, fireCourse);
            await printSentTickets(currentCheck!, res.ticket_ids);
          });
        },
        totalUnsentQty.isPositive() ? "pos-btn pos-btn-primary pos-btn-lg" : "pos-btn pos-btn-lg",
      );
      fireBtn.disabled = !totalUnsentQty.isPositive();
      fireBtn.prepend(icon("coffee"));

      const payBtn = button(t("Split & Pay"), () => runOperation(async () => {
        resetCheckout();
        await quoteBills(null);
        view = "checkout";
        render();
      }), totalUnsentQty.isPositive() ? "pos-btn pos-btn-lg" : "pos-btn pos-btn-primary pos-btn-lg");
      const payHint = currentCheck.session_id[0] !== session.id
        ? t("Handed over to {shift}. Take the payment once that shift is open.", { shift: currentCheck.session_id[1] })
        : runsShift() ? null
          : t("Only {cashier} or a retail manager takes payments on this shift.", { cashier: session.cashier_id[1] });
      payBtn.disabled = activeLines.length === 0 || payHint !== null;
      payBtn.prepend(icon("credit-card"));

      padGrid.append(fireBtn, payBtn);
      checkFoot.append(padGrid);
      if (payHint) checkFoot.append(el("p", payHint, "pos-subtitle"));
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
      const targetId = selectedProductId ?? menuProducts()[0]?.product_id ?? null;
      if (targetId) addDish(targetId, itemQtyInput);
    }, "pos-btn pos-btn-sm");
    quickAddBtn.disabled = currentCheck.state !== "open" || !menuProducts().length;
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
      const all = menuProducts();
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

  /** How many of a line each bill gets: bills 2 and up as typed, bill 1 the rest. Null when that is not possible. */
  function lineShares(line: QuotedLine): Decimal[] | null {
    let rest = Decimal.parse(line.qty);
    const further: Decimal[] = [];
    for (let i = 0; i < splitItemSharesCount - 1; i++) {
      const typed = splitAllocation.get(line.key)?.[i]?.trim();
      const qty = typed ? parseUserDecimal(typed, locale) : Decimal.ZERO;
      if (!qty || qty.isNegative()) return null;
      rest = rest.sub(qty);
      further.push(qty);
    }
    return rest.isNegative() ? null : [rest, ...further];
  }

  function buildCurrentSplitPlan(): RestaurantSplitPlan | null {
    if (splitMode === "none") return null;
    if (splitMode === "amounts") {
      return {
        amounts: splitAmountsInput.split(",").map(text => {
          const amount = parseUserDecimal(text, locale);
          if (!amount?.isPositive()) throw new Error(t("Enter positive amounts separated by commas."));
          return amount.normalize().toString();
        }),
      };
    }
    const bills = Array.from({ length: splitItemSharesCount }, (): Record<string, string> => ({}));
    for (const line of billQuote?.quote.lines ?? []) {
      const shares = lineShares(line);
      if (!shares) {
        throw new Error(t("Bills 2 and up can hold at most {qty} × {name}. Correct the quantities.", { qty: line.qty, name: line.name }));
      }
      shares.forEach((qty, i) => { if (qty.isPositive()) bills[i]![line.key] = qty.normalize().toString(); });
    }
    const empty = bills.findIndex(bill => Object.keys(bill).length === 0);
    if (empty >= 0) {
      throw new Error(t("Bill {n} has no items. Enter a quantity for it or lower the number of bills.", { n: empty + 1 }));
    }
    return { items: bills };
  }

  function checkoutOptions() {
    return {
      payments: checkoutTenders.map(({ methodName: _, ...payment }) => payment),
      code: checkoutPromoCode.trim() || null,
      partner_id: customer?.partnerId ?? null,
      member_id: customer?.memberId ?? null,
      invoice,
    };
  }

  function planKey(plan: RestaurantSplitPlan | null): string {
    return JSON.stringify([checkoutPromoCode.trim(), customer?.partnerId, customer?.memberId, invoice, plan]);
  }

  async function quoteBills(plan: RestaurantSplitPlan | null): Promise<void> {
    const check = currentCheck!;
    const key = planKey(plan);
    billQuote = await restApi.quoteBills(check.id, register!.company_id[0], check.revision, checkoutOptions(), plan);
    quotedPlan = key;
    if (!checkoutTenders.length) {
      checkoutAmountInput = paymentTotal(billQuote.quote, catalog?.payment_methods ?? [], checkoutTenders, checkoutMethodId).toString();
    }
  }

  /** The split on screen, only if it is the one that the shown amounts belong to. */
  function previewedPlan(): RestaurantSplitPlan | null {
    const plan = buildCurrentSplitPlan();
    if (planKey(plan) !== quotedPlan) throw new Error(t("The bills changed. Choose Preview Bills first."));
    return plan;
  }

  async function removeTender(tender: (typeof checkoutTenders)[number]): Promise<void> {
    if (tender.voucher_id && tender.reservation) {
      await posApi.releaseVoucher(tender.voucher_id, tender.reservation, register!.company_id[0]);
    }
    checkoutTenders = checkoutTenders.filter(item => item !== tender);
  }

  function resetCheckout(): void {
    reservation = null;
    checkoutMethodId = catalog?.payment_methods.find(m => m.kind !== "voucher" || register?.membership_program_id)?.id ?? null;
    customer = null;
    customerResults = null;
    invoice = false;
    checkoutTenders = [];
    checkoutAmountInput = "";
    checkoutPromoCode = "";
    splitMode = "none";
    splitAmountsInput = "";
    splitItemSharesCount = 2;
    splitAllocation = new Map();
    billQuote = null;
  }

  /** What each guest is asked to pay, or paid as a part of the receipt named. */
  function billDocuments(quoted: RestaurantQuoteBillsResponse, originalReceipt?: string): ReceiptDocument[] {
    const check = currentCheck!;
    return quoted.bills.map((bill, i) => {
      let subtotal = Decimal.ZERO;
      let discount = Decimal.ZERO;
      const lines = quoted.quote.lines.flatMap(line => {
        const share = bill.lines[line.key];
        if (!share) return [];
        const total = Decimal.parse(share.total);
        const net = total.sub(Decimal.parse(share.tax));
        if (!line.is_gift) {
          // Work back from the shares the server rounded, so that the slip adds up to the bill.
          const taxOnTop = Decimal.parse(line.qty).mul(Decimal.parse(line.unit_price)).sub(Decimal.parse(line.discount))
            .eq(Decimal.parse(line.net));
          subtotal = subtotal.add(taxOnTop ? net : total).add(Decimal.parse(share.discount));
          discount = discount.add(Decimal.parse(share.discount));
        }
        return [{ ...line, ...share, net: net.toString() }];
      });
      const count = quoted.bills.length;
      return {
        ...buildReceiptDocument({
          decorate,
          storeName: register!.name,
          registerCode: register!.code,
          cashierName: session!.cashier_id[1],
          referenceKey: `restaurant-${check.id}${count > 1 ? `-${i + 1}` : ""}`,
          receipt: {
            order_id: 0,
            receipt: `${checkLabel(check)}${count > 1 ? ` · ${i + 1}/${count}` : ""}`,
            state: "paid",
            currency_id: register!.currency_id[0],
            business_date: quoted.quote.business_date,
            rounding: quoted.quote.rounding,
            partner_id: quoted.quote.partner_id,
            lines,
            total: bill.total,
            signed_total: bill.total,
            tax: bill.tax,
            discount: discount.toString(),
            change: "0",
            payments: [],
          },
          paymentMethods: [],
          timestamp: printedAt(env.editorLocale.tz),
          currencySymbol: currency.symbol,
          currencyPosition: currency.position,
          locale,
          ...(originalReceipt ? { originalReceipt } : {}),
        }),
        // A split by amount does not say who had what.
        subtotal: lines.length ? subtotal.toString() : bill.net,
        ...(originalReceipt ? {} : { state: "bill" as const }),
      };
    });
  }

  function printBills(documents: () => readonly ReceiptDocument[]): void {
    runOperation(async () => {
      try {
        const printer = bridgeCaps?.printers.find(p => p.role === "receipt");
        if (!printer) throw new Error(t("No receipt printer is configured."));
        alertMsg = null;
        for (const doc of documents()) {
          const result = await bridge.submitPrint(buildReceiptPrintJob({
            registerId: register!.id,
            printerId: printer.id,
            documentId: doc.referenceKey,
            receipt: doc,
            widthMm: paperWidth,
            copyStatus: "original",
            attemptKey: newRequestId(),
          }));
          if (result.status === "failed_before_send") throw new Error(t("Printing failed. Check the printer and try again."));
          if (result.status === "uncertain") throw new Error(t("Check the printer before reprinting."));
        }
        render();
      } catch (err) {
        setError(err);
      }
    });
  }

  async function previewBills(): Promise<void> {
    try {
      // A promo code or member change can alter the lines that must be split.
      if (splitMode === "items") await quoteBills(null);
      await quoteBills(buildCurrentSplitPlan());
      alertMsg = null;
      render();
    } catch (err) {
      setError(err);
    }
  }

  function changeCustomer(next: Customer | null, issueInvoice: boolean): void {
    runOperation(async () => {
      customer = next;
      invoice = issueInvoice;
      customerResults = null;
      billQuote = null;
      await previewBills();
    });
  }

  function customerControls(config: PosRegisterRecord): HTMLElement {
    const box = el("div", undefined, "pos-field");
    box.append(el("strong", t("Customer & Member")));
    const row = el("div", undefined, "pos-search-inline");
    if (customer) {
      row.append(el("span", customer.label), button(t("Remove"), () => changeCustomer(null, false), "pos-btn pos-btn-sm"));
      const label = el("label", undefined, "pos-checkbox-row");
      const check = document.createElement("input");
      check.type = "checkbox";
      check.checked = invoice;
      check.addEventListener("change", () => changeCustomer(customer, check.checked));
      label.append(check, el("span", t("Issue customer invoice")));
      box.append(row, label);
      return box;
    }
    const input = document.createElement("input");
    input.className = "pos-input";
    input.placeholder = t("Find member card or customer…");
    const company = config.company_id[0];
    const program = config.membership_program_id?.[0];
    const lookup = (member: boolean) => runOperation(async () => {
      try {
        customerResults = member && program
          ? (await posApi.searchMemberCards(input.value, program, company)).map(card => ({
            label: [card.partner_id[1], t("Member"), maskMemberCard(card.name)].filter(Boolean).join(" · "),
            partnerId: card.partner_id[0], memberId: card.id,
          }))
          : (await posApi.searchPartners(input.value, company)).map(p => ({
            label: p.phone ? `${p.name} (${p.phone})` : p.name, partnerId: p.id, memberId: null,
          }));
        render();
      } catch (err) {
        setError(err);
      }
    });
    row.append(input, button(t("Customer"), () => lookup(false), "pos-btn pos-btn-sm"));
    if (program) row.append(button(t("Member"), () => lookup(true), "pos-btn pos-btn-sm"));
    box.append(row);
    if (customerResults?.length === 0) box.append(el("span", t("No matching customer or member.")));
    for (const entry of customerResults ?? []) {
      box.append(button(entry.label, () => changeCustomer(entry, false), "pos-btn pos-btn-sm"));
    }
    return box;
  }

  function renderCheckoutView(): HTMLElement {
    const body = el("div", undefined, "pos-body");
    if (!currentCheck || !register || !session) return body;
    const split = el("div", undefined, "pos-split-screen");

    // Left: Split controls & Bill allocation preview
    const left = el("div", undefined, "pos-card");
    const head = el("div", undefined, "pos-card-header");
    const headLeft = el("div", undefined, "pos-row");
    const backCheck = button(t("Cancel payment"), () => runOperation(async () => {
      try {
        for (const tender of checkoutTenders) {
          if (tender.voucher_id) await removeTender(tender);
        }
        resetCheckout(); view = "check"; alertMsg = null; render();
      } catch (err) {
        setError(err);
      }
    }), "pos-btn pos-btn-ghost");
    backCheck.prepend(icon("chevron-left"));
    headLeft.append(backCheck, el("h2", t("Split & Pay"), "pos-title"));
    head.append(headLeft);
    left.append(head, customerControls(register));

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
      inGuests.addEventListener("change", () => {
        splitItemSharesCount = Math.max(2, Math.min(20, Math.trunc(Number(inGuests.value)) || 2));
        render();
      });
      fGuests.append(inGuests);
      left.append(fGuests, el("p", t("Enter what each further guest pays for. Bill 1 keeps the rest."), "pos-subtitle"));
      for (const line of billQuote?.quote.lines ?? []) {
        const row = el("div", undefined, "pos-cart-row");
        const shares = el("div", undefined, "pos-row");
        const rest = el("span", undefined, "pos-num");
        const showRest = () => {
          rest.textContent = `${t("Bill {n}", { n: 1 })}: ${lineShares(line)?.[0]?.normalize().toString() ?? "—"}`;
        };
        showRest();
        shares.append(rest);
        for (let bill = 2; bill <= splitItemSharesCount; bill++) {
          const group = el("label", undefined, "pos-inline-group");
          const input = document.createElement("input");
          input.className = "pos-input";
          input.style.inlineSize = "3.75rem";
          input.inputMode = "decimal";
          input.value = splitAllocation.get(line.key)?.[bill - 2] ?? "";
          input.setAttribute("aria-label", t("Quantity of {name} on bill {n}", { name: line.name, n: bill }));
          input.addEventListener("input", () => {
            const typed = splitAllocation.get(line.key) ?? [];
            typed[bill - 2] = input.value;
            splitAllocation.set(line.key, typed);
            showRest();
          });
          group.append(el("span", t("Bill {n}", { n: bill }), "pos-inline-label"), input);
          shares.append(group);
        }
        row.append(el("span", `${Decimal.parse(line.qty).normalize().toString()} × ${line.name}`, "pos-cart-row-name"), shares);
        left.append(row);
      }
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

    left.append(button(t("Preview Bills"), () => runOperation(previewBills), "pos-btn"));

    if (billQuote) {
      for (let i = 0; i < billQuote.bills.length; i++) {
        const b = billQuote.bills[i]!;
        const row = el("div", undefined, "pos-cart-row");
        row.append(
          el("strong", t("Bill {n}: {total}", { n: i + 1, total: money(b.total) })),
          el("span", t("Net {net} · Tax {tax} · Disc {disc}", { net: money(b.net), tax: money(b.tax), disc: money(b.discount) }), "pos-subtitle"),
        );
        if (splitMode === "items") {
          row.append(el("span", billQuote.quote.lines.flatMap(line => b.items[line.key] ? [`${b.items[line.key]} × ${line.name}`] : []).join(", "), "pos-subtitle"));
        }
        left.append(row);
      }
      left.append(button(t("Print bills"), () => printBills(() => {
        previewedPlan();
        return billDocuments(billQuote!);
      }), "pos-btn"));
    }

    // Right: Shared retail tender payment & single checkout
    const right = el("div", undefined, "pos-card");
    const totalVal = billQuote?.quote.total ?? "0";
    const totalDec = paymentTotal(billQuote?.quote, catalog?.payment_methods ?? [], checkoutTenders, checkoutMethodId);
    const adjustment = totalDec.sub(Decimal.parse(totalVal));
    let paidDec = Decimal.ZERO;
    for (const tnd of checkoutTenders) paidDec = paidDec.add(Decimal.parse(tnd.amount));
    const remDec = totalDec.sub(paidDec).max(Decimal.ZERO);
    const chgDec = paidDec.sub(totalDec).max(Decimal.ZERO);

    const rightHead = el("div", undefined, "pos-card-header");
    rightHead.append(el("h2", t("Payment"), "pos-title"));
    right.append(rightHead);

    const kpiBox = el("div", undefined, "pos-kpi-box");
    const sum = el("div", undefined, "pos-summary-grid");
    if (!adjustment.isZero()) sum.append(el("span", t("Cash rounding")), el("span", money(adjustment), "pos-num"));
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
    for (const m of catalog?.payment_methods ?? []) {
      if (m.kind === "voucher" && !register.membership_program_id) continue;
      mRow.append(button(m.name, () => {
        checkoutMethodId = m.id;
        if (billQuote?.quote.cash_rule) {
          const due = paymentTotal(billQuote.quote, catalog?.payment_methods ?? [], checkoutTenders, checkoutMethodId);
          checkoutAmountInput = due.sub(paidDec).max(Decimal.ZERO).toString();
        }
        render();
      }, checkoutMethodId === m.id ? "pos-btn pos-btn-active" : "pos-btn"));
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
    const method = catalog?.payment_methods.find(x => x.id === checkoutMethodId);
    const voucher = method?.kind === "voucher";
    const code = document.createElement("input");
    code.className = "pos-input";
    code.placeholder = t("Voucher code");
    code.autocomplete = "off";
    if (voucher) amtRow.append(code);
    const applyRestTender = () => runOperation(async () => {
      if (!method) return;
      try {
        if (checkoutTenders.length >= MAX_TENDERS) throw new Error(t("Use at most {count} tenders.", { count: MAX_TENDERS }));
        const parsed = parseUserDecimal(amtIn.value, locale);
        if (voucher && (!code.value.trim() || !parsed?.isPositive() || parsed.gt(remDec))) {
          throw new Error(t("Enter the voucher code and an amount up to the balance due."));
        }
        if (!parsed?.isPositive()) return;
        const amount = parsed.normalize().toString();
        const payment = { method_id: method.id, methodName: method.name, amount };
        if (voucher) {
          previewedPlan();
          // Reuse the reference if the server accepted the reservation but the reply was lost.
          reservation ??= newRequestId();
          const id = await posApi.reserveVoucher(code.value.trim(), reservation, amount, register!.company_id[0]);
          checkoutTenders.push({ ...payment, voucher_id: id, reservation });
          reservation = null;
        } else {
          checkoutTenders.push(payment);
        }
        checkoutAmountInput = "";
        alertMsg = null;
        render();
      } catch (err) {
        setError(err);
      }
    });
    amtIn.addEventListener("keydown", e => {
      if (e.key === "Enter") {
        e.preventDefault();
        applyRestTender();
      }
    });
    const addTnd = button(voucher ? t("Reserve Voucher") : t("Add Tender"), applyRestTender, "pos-btn pos-btn-primary pos-btn-lg");
    amtRow.append(amtIn, addTnd);
    right.append(mRow, quickRow, amtRow);

    if (!voucher && remDec.isPositive()) {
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
        r.append(el("span", `${tnd.methodName}: ${money(tnd.amount)}`), button(tnd.voucher_id ? t("Release Voucher") : t("Remove"), () => runOperation(async () => {
          try {
            await removeTender(tnd);
            render();
          } catch (err) {
            setError(err);
          }
        }), "pos-btn pos-btn-sm pos-btn-danger"));
        tList.append(r);
      }
      right.append(tList);
    }

    const confirmBtn = button(t("Confirm Checkout"), () => {
      if (operationPending || navigating || checkoutSubmitting || !billQuote) return;
      const quoted = billQuote;
      let plan: RestaurantSplitPlan | null;
      try { plan = previewedPlan(); } catch (err) { setError(err); return; }
      checkoutSubmitting = true;
      render();
      void withConflictHandling("Checkout restaurant check", async rev => {
        try {
          const res = await restApi.checkout(
            currentCheck!.id,
            register!.company_id[0],
            rev,
            {
              ...checkoutOptions(), expected_total: quoted.quote.total,
              ...(quoted.quote.cash_rule ? { expected_cash_rounding: adjustment.toString() } : {}),
            },
            plan,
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
          settledBillDocs = quoted.bills.length > 1 ? billDocuments(quoted, official.receipt) : [];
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
          receipt: duplicate ? { ...settledReceiptDoc, duplicate: true, duplicateAt: printedAt(env.editorLocale.tz) } : settledReceiptDoc,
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
      ...(settledBillDocs.length ? [button(t("Print split bills"), () => printBills(() => settledBillDocs), "pos-btn pos-btn-lg")] : []),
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
      const owner = checkById.get(tk.check_id[0]);
      const cancelled = Decimal.parse(tk.cancelled_qty);
      const qty = Decimal.parse(tk.qty).sub(cancelled);
      const elapsed = formatElapsed(tk.create_date);

      const banner = el("div", undefined, "pos-kds-card-banner");
      banner.append(
        el("span", owner ? checkLabel(owner) : tk.check_id[1], "pos-kds-banner-title"),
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
      cardBody.append(metaRow, el("div", `${qty.normalize().toString()} × ${tk.line_id[1]}`, "pos-kds-item"));
      if (cancelled.isPositive()) {
        cardBody.append(el("div", t("Cancelled: {count}", { count: cancelled.normalize().toString() }), "pos-kds-note"));
      }
      if (tk.note) cardBody.append(el("div", `${t("Kitchen note")}: ${tk.note}`, "pos-kds-note"));
      card.append(cardBody);

      const advance = (nextState: "ready" | "served") => runOperation(async () => {
        if (!register) return;
        const freshCheck = owner ?? (await restApi.readCheck(tk.check_id[0], register.company_id[0]));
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

      const foot = el("div", undefined, "pos-kds-card-foot");
      if (tk.state === "sent") {
        foot.append(button(t("Mark Ready"), () => advance("ready"), "pos-btn pos-btn-primary pos-btn-lg pos-btn-block"));
      } else if (tk.state === "ready") {
        foot.append(button(t("Mark Served"), () => advance("served"), "pos-btn pos-btn-primary pos-btn-lg pos-btn-block"));
      }
      foot.append(button(t("Print slip"), () => runOperation(async () => {
        await printSlips(owner ?? (await restApi.readCheck(tk.check_id[0], register!.company_id[0])), [{ ticket: tk, qty }], "copy");
        render();
      }), "pos-btn pos-btn-block"));
      card.append(foot);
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
    root.append(...failedSlips.map(renderFailedSlip));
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
      // The host discards synchronously. Release reservations here before leaving.
      busy: () => operationPending || checkoutSubmitting || (view === "checkout" && checkoutTenders.some(p => p.voucher_id)),
      dirty: () => pendingChange() !== null,
      async save() { throw new Error(pendingChange() ?? t("Finish the current operation before leaving the register.")); },
      discard() {
        itemQtyInput = "1"; itemNoteInput = ""; conflictAction = null; failedSlips = [];
        resetCheckout();
        if (view === "checkout") view = "check";
      },
    },
    captureState() {
      return {
        view,
        ...(register ? { configId: register.id } : {}),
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
