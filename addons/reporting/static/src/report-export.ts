/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
// PDF, XLSX and Print (design REPORTING.CORE §3, §12): the server recomputes the file from the options as the caller
// (`POST /erp/reporting/export`); the screen posts the report id, the options, the format and its own call context,
// never rows (DYNREP-037).
import { icon, saveFile } from "@erpforall/client";
import type { ClientActionEnvironment, IconName } from "@erpforall/client";
import type { Options } from "./report-data.js";

const FORMATS = { pdf: "application/pdf", xlsx: "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet" } as const;
type Format = keyof typeof FORMATS;

export interface ExportHost {
  readonly env: ClientActionEnvironment; readonly report: number;
  /** The options being shown, or undefined while nothing is shown yet. */
  options(): Options | undefined;
  /** The context of the screen's own report calls: the file covers the same companies, language and days. */
  readonly rpcContext: { context?: Record<string, unknown> };
  /** Called when an export starts or ends, so the screen can recompute which buttons are enabled. */
  changed(): void;
}
export interface Exports { readonly buttons: ReadonlyMap<string, HTMLButtonElement>; busy(): boolean }

export function exportButtons(host: ExportHost): Exports {
  let exporting = false;
  const run = (format: Format, print: boolean, allRows: boolean): void => {
    const options = host.options();
    if (!options || exporting) return;
    host.env.run(async () => {
      const viewer = print ? window.open("about:blank", "_blank") : null;
      if (viewer) viewer.opener = null;
      exporting = true; host.changed();
      try {
        const { blob, fileName } = await host.env.rpc.postFile("/erp/reporting/export", { report: host.report, options, format, ...(allRows ? { all_rows: true } : {}), ...host.rpcContext }, FORMATS[format]);
        if (viewer && !viewer.closed) {
          const url = URL.createObjectURL(blob);
          try { viewer.location.replace(url); }
          finally { setTimeout(() => URL.revokeObjectURL(url), 60_000); }
        } else saveFile(blob, fileName);
      } catch (error) {
        viewer?.close();
        throw error;
      } finally { exporting = false; host.changed(); }
    });
  };
  const buttons = new Map<string, HTMLButtonElement>();
  const add = (key: string, text: string, iconName: IconName | null, format: Format, print = false, allRows = false): void => {
    const node = document.createElement("button"); node.type = "button"; node.className = "erp-button report-button"; node.dataset["action"] = key;
    if (iconName) node.append(icon(iconName));
    node.append(text); node.addEventListener("click", () => run(format, print, allRows)); buttons.set(key, node);
  };
  add("pdf", "PDF", null, "pdf"); add("xlsx", "XLSX", null, "xlsx"); add("xlsx-all", "XLSX, all rows", null, "xlsx", false, true); add("print", "Print", "printer", "pdf", true);
  return { buttons, busy: () => exporting };
}
