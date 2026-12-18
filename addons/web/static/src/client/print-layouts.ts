/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import type { RpcClient } from "./transport.js";

/** Optional client contribution. Keep ordinary report and device paths independent of the designer. */
export interface LayoutPrint {
  name: string;
  report: string;
  render(ids: readonly number[]): Promise<void>;
}
export type ReceiptDecorator = (paper: HTMLElement, width: number, data: Readonly<Record<string, string>>) => void;
interface PrintLayouts {
  readonly source: string;
  reports(rpc: RpcClient, company: number, model: string, locale: string): Promise<LayoutPrint[]>;
  /** `locale` is the application language of the user printing (a `res.lang` code such as `id_ID`). */
  receipt(rpc: RpcClient, company: number, locale: string): Promise<ReceiptDecorator | undefined>;
}
let layouts: PrintLayouts | undefined;
export function registerPrintLayouts(provider: PrintLayouts): void {
  if (layouts) throw new Error("A print layout provider is already registered.");
  layouts = provider;
}
export function printLayouts(): PrintLayouts | undefined {
  return layouts;
}
