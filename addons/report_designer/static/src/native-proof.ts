/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { el, openWorkspacePdf } from "@erpforall/client";
import { action, group } from "./controls.js";

/** Keep record data out of the design and its history. Only render a requested record.
 * Coalesce edits while the previous server render is in flight. */
export function proof(render: (record: number) => Promise<unknown>) {
  const node = el("div", undefined, "rd-native-proof");
  const notice = el("span");
  notice.setAttribute("role", "status");
  const canvas = el("canvas");
  const prev = action("Previous page", () => void draw(page - 1), "arrow-left", "", true);
  const next = action("Next page", () => void draw(page + 1));
  node.append(group(prev, notice, next), canvas);
  node.hidden = true;
  let pdf: Awaited<ReturnType<typeof openWorkspacePdf>> | undefined;
  let page = 1,
    record = 0,
    generation = 0,
    busy = false,
    pending = false;
  let timer: ReturnType<typeof setTimeout> | undefined;
  let controller: AbortController | undefined;
  function message(text: string) {
    notice.textContent = text;
    prev.disabled = next.disabled = true;
  }
  const fail = (e: unknown) => {
    canvas.hidden = true;
    message(e instanceof Error ? e.message : "Report preview unavailable.");
  };
  async function draw(n: number) {
    if (!pdf) return;
    controller?.abort();
    const ctrl = (controller = new AbortController());
    page = n;
    message(n + " / " + pdf.pages);
    try {
      const size = await pdf.size(n);
      if (ctrl.signal.aborted) return;
      await pdf.draw(n, canvas, Math.min(2, 1440 / size.width), 0, ctrl.signal);
      if (ctrl.signal.aborted) return;
      canvas.hidden = false;
      prev.disabled = n === 1;
      next.disabled = n === pdf.pages;
    } catch (e) {
      if (!ctrl.signal.aborted) fail(e);
    }
  }
  function clear() {
    generation++;
    controller?.abort();
    clearTimeout(timer);
    pending = false;
    void pdf?.close();
    pdf = undefined;
  }
  async function load() {
    if (busy) {
      pending = true;
      return;
    }
    busy = true;
    const id = generation;
    try {
      const raw = await render(record);
      if (id !== generation) return;
      if (typeof raw !== "string") throw new Error("Report preview unavailable.");
      const opened = await openWorkspacePdf(Uint8Array.from(atob(raw), (c) => c.charCodeAt(0)).buffer);
      if (id !== generation) {
        await opened.close();
        return;
      }
      pdf = opened;
      await draw(Math.min(page, pdf.pages));
    } catch (e) {
      if (id === generation) fail(e);
    } finally {
      busy = false;
      if (pending) {
        pending = false;
        void load();
      }
    }
  }
  function refresh(delay = 550) {
    if (node.hidden) return;
    clear();
    message("Rendering PDF…");
    timer = setTimeout(() => void load(), delay);
  }
  return {
    node,
    refresh,
    show(id: number) {
      page = 1;
      record = id;
      node.hidden = false;
      canvas.hidden = true;
      refresh(0);
    },
    hide() {
      clear();
      record = 0;
      node.hidden = true;
      canvas.width = 0;
    },
  };
}
