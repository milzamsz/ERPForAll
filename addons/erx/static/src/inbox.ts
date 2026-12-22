/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { button, el, errorMessage, recordFormAction, type ClientActionEnvironment } from "@erpforall/client";

interface Evidence {
  status: string; state: string; amount: string; currency: string; due?: string;
  assigned: boolean; scheduled: boolean; resolved: boolean; at: string;
}
interface Case {
  id: number; source: number; name: string; model: string; rule: string; hint: string;
  occurrence: number; owner: string | null; mine: boolean; history: Evidence[];
  bucket: "attention" | "review" | "resolved";
}

export function operationsInbox(env: ClientActionEnvironment, signal: AbortSignal, context: Record<string, unknown>) {
  const tr = (en: string, id: string) => env.editorLocale.lang.startsWith("id") ? id : en;
  const area = el("details", undefined, "erx-inbox");
  const title = el("summary", tr("Operations Inbox", "Kotak masuk operasional"));
  const body = el("div");
  area.append(title, body);
  const labels = {
    attention: tr("Needs attention", "Perlu perhatian"),
    review: tr("For review", "Dalam tinjauan"),
    resolved: tr("Resolved", "Selesai"),
  };
  let busy = false;
  function evidence(event: Evidence) {
    return [event.at + " UTC", event.state, event.status, event.currency + " " + event.amount,
      event.due && tr("Due ", "Jatuh tempo ") + event.due,
      event.assigned && tr("Assigned", "Ditugaskan"), event.scheduled && tr("Activity scheduled", "Aktivitas dijadwalkan"),
      event.resolved && labels.resolved].filter(Boolean).join(" · ");
  }
  function render(rows: Case[]) {
    const sections = [];
    for (const bucket of ["attention", "review", "resolved"] as const) {
      const cases = rows.filter(row => row.bucket === bucket);
      const section = el("section");
      section.append(el("h3", labels[bucket] + " (" + cases.length + ")"));
      for (const row of cases) {
        const line = el("article");
        const link = button(row.name, () => env.run(() => env.open(recordFormAction(row.model, row.source, row.name),
          { sourceCompanyId: env.currentCompanyId! })), "erx-link");
        const previous = el("details");
        previous.append(el("summary", tr("History", "Riwayat") + " · " + row.history.length));
        for (const event of row.history) previous.append(el("p", evidence(event)));
        const last = row.history.at(-1)!;
        line.append(link, el("strong", row.rule + " #" + row.occurrence), el("p", row.hint), el("p", evidence(last)), previous);
        if (last.assigned) line.append(el("span", row.owner ?? tr("Assigned", "Ditugaskan")));
        if (bucket === "attention") line.append(button(tr("Take case", "Ambil kasus"), () => env.run(() => load(row.id, "take")), "erp-button"));
        if (bucket === "review" && row.mine && !last.scheduled) line.append(button(tr("Schedule activity", "Jadwalkan aktivitas"), () => env.run(() => load(row.id, "activity")), "erp-button"));
        section.append(line);
      }
      sections.push(section);
    }
    body.replaceChildren(el("p", tr("Counts are cases. A document may have multiple occurrences.",
      "Jumlah menunjukkan kasus. Satu dokumen dapat muncul beberapa kali.")), ...sections);
  }
  async function load(case_id?: number, action?: string) {
    if (!area.open || signal.aborted || busy) return;
    busy = true;
    body.replaceChildren(el("p", tr("Checking records…", "Memeriksa dokumen…")));
    try {
      const result = await env.rpc.call("erx.work", action ? "erp_review_case" : "erp_inbox",
        action ? { context, case_id, action } : { context }, { write: true, signal }) as { company_id: number; cases: Case[] };
      if (signal.aborted) return;
      if (result.company_id !== env.currentCompanyId || !Array.isArray(result.cases)
        || result.cases.some(row => !["sale.order", "account.move"].includes(row.model) || !Object.hasOwn(labels, row.bucket)
          || !Number.isSafeInteger(row.id) || row.id <= 0 || !Number.isSafeInteger(row.source) || row.source <= 0
          || !Array.isArray(row.history) || !row.history.length)) throw new Error(tr("Invalid case data.", "Data kasus tidak valid."));
      render(result.cases);
    } catch (error) {
      if (!signal.aborted) {
        const alert = el("p", errorMessage(error), "erx-work-error"); alert.setAttribute("role","alert");
        body.replaceChildren(alert, button(tr("Refresh", "Muat ulang"), () => env.run(() => load()), "erp-button"));
      }
    } finally { busy = false; }
  }
  area.addEventListener("toggle", () => { if (area.open) env.run(() => load()); else body.replaceChildren(); });
  return { area, load };
}
