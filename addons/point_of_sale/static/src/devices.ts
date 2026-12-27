/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
/**
 * POS Device Bridge port (`capabilities`, `submitPrint`, `getPrintStatus`, `onScan`, `dispose`),
 * idempotent print job semantics, browser print adapter, and deterministic mock bridge adapter.
 */
import type { BridgeScanFrame } from "./scanner.js";
import type { KitchenTicketDocument, PaperWidthMm, ReceiptDocument } from "./receipt.js";
import { receiptContentHash, renderKitchenTicketElement, renderReceiptElement } from "./receipt.js";

// Persist only the mechanical width, never a receipt or a printer credential.
export function paperPreference(company: number, register: number, width?: PaperWidthMm): PaperWidthMm {
  const key = "pos.paper.v1:" + company + ":" + register;
  try {
    if (width) localStorage.setItem(key, String(width));
    return localStorage.getItem(key) === "58" ? 58 : 80;
  } catch {
    return width ?? 80;
  }
}

export type PrintJobStatus =
  | "queued"
  | "handed_off"
  | "confirmed"
  | "failed_before_send"
  | "uncertain";

export type PrintDocumentKind = "receipt" | "test" | "kitchen_ticket";

export interface PrinterInfo {
  readonly id: string;
  readonly name: string;
  readonly role: "receipt" | "kitchen";
  readonly stationId?: number;
  readonly widthMm: PaperWidthMm;
  readonly connected: boolean;
  readonly paperStatus: "ok" | "out" | "busy" | "offline";
}

export interface BridgeCapabilities {
  readonly adapter: "browser" | "mock_bridge" | "local_bridge";
  readonly directPrint: boolean;
  readonly cashDrawer: boolean;
  readonly scannerBridge: boolean;
  readonly printers: readonly PrinterInfo[];
}

export interface PrintJobRequest {
  readonly job_id: string;
  readonly register_id: number;
  readonly printer_id: string;
  readonly document_kind: PrintDocumentKind;
  readonly document_id: number | string;
  readonly template_version: number;
  readonly content_hash: string;
  readonly copy_status: "original" | "duplicate" | "test";
  readonly open_drawer: boolean;
  readonly width_mm: PaperWidthMm;
  readonly receipt?: ReceiptDocument;
  readonly kitchenTicket?: KitchenTicketDocument;
}

export interface PrintJobRecord {
  readonly job_id: string;
  readonly printer_id: string;
  readonly document_kind: PrintDocumentKind;
  readonly document_id: number | string;
  readonly content_hash: string;
  readonly copy_status: "original" | "duplicate" | "test";
  readonly status: PrintJobStatus;
  readonly open_drawer_executed: boolean;
  readonly error?: string;
  readonly updated_at_ms: number;
}

export interface PosDeviceBridge {
  capabilities(): Promise<BridgeCapabilities>;
  submitPrint(job: PrintJobRequest): Promise<PrintJobRecord>;
  getPrintStatus(jobId: string): Promise<PrintJobRecord | null>;
  onScan(listener: (frame: BridgeScanFrame) => void): () => void;
  dispose(): void;
}

export function createPrintJobId(input: {
  printerId: string;
  kind: PrintDocumentKind;
  documentId: number | string;
  templateVersion?: number;
  attemptKey: string;
}): string {
  return `${input.printerId}:${input.kind}:${input.documentId}:v${input.templateVersion ?? 1}:${input.attemptKey}`;
}

export function buildReceiptPrintJob(input: {
  registerId: number;
  printerId: string;
  documentId: number | string;
  receipt: ReceiptDocument;
  widthMm: PaperWidthMm;
  copyStatus: "original" | "duplicate" | "test";
  attemptKey: string;
  openDrawer?: boolean;
}): PrintJobRequest {
  // Policy: reprints and test prints NEVER open the cash drawer.
  const openDrawer = input.copyStatus === "original" && Boolean(input.openDrawer);
  return {
    job_id: createPrintJobId({
      printerId: input.printerId,
      kind: input.copyStatus === "test" ? "test" : "receipt",
      documentId: input.documentId,
      attemptKey: input.attemptKey,
    }),
    register_id: input.registerId,
    printer_id: input.printerId,
    document_kind: input.copyStatus === "test" ? "test" : "receipt",
    document_id: input.documentId,
    template_version: 1,
    content_hash: receiptContentHash(input.receipt, input.widthMm),
    copy_status: input.copyStatus,
    open_drawer: openDrawer,
    width_mm: input.widthMm,
    receipt: input.receipt,
  };
}

export class PrintJobConflictError extends Error {
  constructor(jobId: string) {
    super(`Print job "${jobId}" already exists with different content.`);
    this.name = "PrintJobConflictError";
  }
}

/**
 * Browser print adapter: renders a dedicated print container and calls `window.print()`.
 * Because `window.print()` returning does not prove physical paper completion, it honestly
 * records `"handed_off"` rather than claiming `"confirmed"`.
 */
export class BrowserDeviceBridge implements PosDeviceBridge {
  private readonly jobs = new Map<string, PrintJobRecord>();
  private readonly scanListeners = new Set<(frame: BridgeScanFrame) => void>();
  private printHost: HTMLElement | null = null;
  private disposed = false;

  private cleanupTimer: ReturnType<typeof setTimeout> | undefined;
  private waiting: (() => void)[] = [];
  private readonly printed = () => this.clearPrintHost();

  constructor(private readonly printFn?: () => void) {}

  async capabilities(): Promise<BridgeCapabilities> {
    return {
      adapter: "browser",
      directPrint: false,
      cashDrawer: false,
      scannerBridge: false,
      printers: [
        {
          id: "browser-default",
          name: "Browser System Print",
          role: "receipt",
          widthMm: 80,
          connected: !!this.printFn || typeof globalThis.window?.print === "function",
          paperStatus: this.printFn || typeof globalThis.window?.print === "function" ? "ok" : "offline",
        },
      ],
    };
  }

  async submitPrint(job: PrintJobRequest): Promise<PrintJobRecord> {
    // One course can print at several stations. The next slip waits for the open print dialog.
    while (this.printHost) await new Promise<void>(resolve => { this.waiting.push(resolve); });
    const existing = this.jobs.get(job.job_id);
    if (existing) {
      if (existing.content_hash !== job.content_hash) throw new PrintJobConflictError(job.job_id);
      if (existing.status !== "failed_before_send") return existing;
    }
    if (this.disposed) {
      return this.store(job, "failed_before_send", false, "Device bridge has been disposed.");
    }
    if (!this.printFn && typeof globalThis.window?.print !== "function") {
      return this.store(job, "failed_before_send", false, "System printing is unavailable on this device.");
    }
    const element = job.receipt
      ? renderReceiptElement(job.receipt, job.width_mm)
      : job.kitchenTicket
        ? renderKitchenTicketElement(job.kitchenTicket, job.width_mm)
        : null;
    if (!element) {
      return this.store(job, "failed_before_send", false, "Missing printable document payload.");
    }

    try {
      if (typeof document !== "undefined") {
        this.clearPrintHost();
        const host = document.createElement("div");
        host.className = "pos-print-root";
        host.append(element);
        document.body.append(host);
        this.printHost = host;
      }
      if (this.printFn) {
        this.printFn();
        this.clearPrintHost();
      } else {
        // Android print services can snapshot the page after print() returns.
        window.addEventListener("afterprint", this.printed, { once: true });
        this.cleanupTimer = setTimeout(this.printed, 60_000);
        window.print();
      }
      return this.store(job, "handed_off", false);
    } catch (error) {
      this.clearPrintHost();
      return this.store(
        job,
        "failed_before_send",
        false,
        error instanceof Error ? error.message : "System print dialog failed.",
      );
    }
  }

  private store(
    job: PrintJobRequest,
    status: PrintJobStatus,
    drawerOpened: boolean,
    error?: string,
  ): PrintJobRecord {
    const rec: PrintJobRecord = {
      job_id: job.job_id,
      printer_id: job.printer_id,
      document_kind: job.document_kind,
      document_id: job.document_id,
      content_hash: job.content_hash,
      copy_status: job.copy_status,
      status,
      open_drawer_executed: drawerOpened,
      ...(error ? { error } : {}),
      updated_at_ms: Date.now(),
    };
    this.jobs.set(job.job_id, rec);
    return rec;
  }

  async getPrintStatus(jobId: string): Promise<PrintJobRecord | null> {
    return this.jobs.get(jobId) ?? null;
  }

  onScan(listener: (frame: BridgeScanFrame) => void): () => void {
    this.scanListeners.add(listener);
    return () => this.scanListeners.delete(listener);
  }

  private clearPrintHost(): void {
    clearTimeout(this.cleanupTimer);
    if (typeof window !== "undefined") window.removeEventListener("afterprint", this.printed);
    this.printHost?.remove();
    this.printHost = null;
    for (const resume of this.waiting.splice(0)) resume();
  }

  dispose(): void {
    this.disposed = true;
    this.scanListeners.clear();
    this.clearPrintHost();
  }
}

/**
 * Configurable mock bridge for pilot simulation and unit tests:
 * supports printer offline/paper-out/disconnect-after-spooling, cash drawer verification,
 * kitchen station routing, and synthetic bridge scan frames.
 */
export class MockDeviceBridge implements PosDeviceBridge {
  private readonly jobs = new Map<string, PrintJobRecord>();
  private readonly scanListeners = new Set<(frame: BridgeScanFrame) => void>();
  private printers: PrinterInfo[];
  private disconnectAfterSpool = new Set<string>();
  readonly executedJobs: PrintJobRequest[] = [];

  constructor(printers?: readonly PrinterInfo[]) {
    this.printers = printers
      ? [...printers]
      : [
          { id: "receipt-80", name: "Thermal 80mm", role: "receipt", widthMm: 80, connected: true, paperStatus: "ok" },
          { id: "kitchen-main", name: "Dapur Utama", role: "kitchen", stationId: 1, widthMm: 80, connected: true, paperStatus: "ok" },
          { id: "kitchen-bar", name: "Bar Minuman", role: "kitchen", stationId: 2, widthMm: 58, connected: true, paperStatus: "ok" },
        ];
  }

  setPrinterStatus(printerId: string, patch: Partial<Pick<PrinterInfo, "connected" | "paperStatus">>): void {
    this.printers = this.printers.map(p => (p.id === printerId ? { ...p, ...patch } : p));
  }

  setDisconnectAfterSpool(printerId: string, enabled: boolean): void {
    if (enabled) this.disconnectAfterSpool.add(printerId);
    else this.disconnectAfterSpool.delete(printerId);
  }

  emitScan(frame: BridgeScanFrame): void {
    for (const listener of [...this.scanListeners]) listener(frame);
  }

  async capabilities(): Promise<BridgeCapabilities> {
    return {
      adapter: "mock_bridge",
      directPrint: true,
      cashDrawer: true,
      scannerBridge: true,
      printers: [...this.printers],
    };
  }

  async submitPrint(job: PrintJobRequest): Promise<PrintJobRecord> {
    const existing = this.jobs.get(job.job_id);
    if (existing) {
      if (existing.content_hash !== job.content_hash) throw new PrintJobConflictError(job.job_id);
      if (existing.status !== "failed_before_send") return existing;
    }
    const printer = this.printers.find(p => p.id === job.printer_id);
    if (!printer || !printer.connected || printer.paperStatus === "offline") {
      return this.record(job, "failed_before_send", false, "Printer is offline.");
    }
    if (printer.paperStatus === "out") {
      return this.record(job, "failed_before_send", false, "Printer paper is out.");
    }
    if (printer.paperStatus === "busy") {
      return this.record(job, "failed_before_send", false, "Printer is busy.");
    }
    this.executedJobs.push(job);
    if (this.disconnectAfterSpool.has(job.printer_id)) {
      return this.record(job, "uncertain", false, "Connection lost after spooler accepted job. Check physical paper before printing a duplicate.");
    }
    const drawer = job.copy_status === "original" && job.open_drawer;
    return this.record(job, "confirmed", drawer);
  }

  private record(job: PrintJobRequest, status: PrintJobStatus, drawer: boolean, error?: string): PrintJobRecord {
    const rec: PrintJobRecord = {
      job_id: job.job_id,
      printer_id: job.printer_id,
      document_kind: job.document_kind,
      document_id: job.document_id,
      content_hash: job.content_hash,
      copy_status: job.copy_status,
      status,
      open_drawer_executed: drawer,
      ...(error ? { error } : {}),
      updated_at_ms: Date.now(),
    };
    this.jobs.set(job.job_id, rec);
    return rec;
  }

  async getPrintStatus(jobId: string): Promise<PrintJobRecord | null> {
    return this.jobs.get(jobId) ?? null;
  }

  onScan(listener: (frame: BridgeScanFrame) => void): () => void {
    this.scanListeners.add(listener);
    return () => this.scanListeners.delete(listener);
  }

  dispose(): void {
    this.scanListeners.clear();
  }
}
