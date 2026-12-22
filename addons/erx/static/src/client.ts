/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { priorityRank } from "./work.js";
import {
  button, el, errorMessage, icon, recordFormAction, registerClientAction,
  type ClientActionEnvironment, type ClientActionHandle,
} from "@erpforall/client";

const stages = ["ready", "scheduled", "completed", "recorded"] as const;
type Stage = typeof stages[number];
type Filter = Stage | "total";
type Quotation = {
  order_id: number;
  priority_rank: number;
  name: string;
  validity_date: string;
  date_deadline: string;
  priority: "today" | "upcoming";
  status: Stage;
  activity_ref: number | null;
  source_revision: string;
};
type Preview = Record<Filter, number> & {
  from_date: string;
  through_date: string;
  document_count: number;
  truncated: boolean;
  rows: Quotation[];
};

function id(value: unknown): value is number {
  return typeof value === "number" && Number.isSafeInteger(value) && value > 0;
}

function date(value: unknown): value is string {
  return typeof value === "string" && /^\d{4}-\d{2}-\d{2}$/.test(value)
    && Number.isFinite(Date.parse(value)) && new Date(value).toISOString().slice(0, 10) === value;
}

function preview(value: unknown): value is Preview {
  if (!value || typeof value !== "object") return false;
  const data = value as Preview;
  return date(data.from_date) && date(data.through_date) && data.from_date <= data.through_date
    && Number.isSafeInteger(data.document_count) && data.document_count >= 0
    && data.truncated === (data.document_count > 100) && Array.isArray(data.rows)
    && data.rows.length === data.total && data.total === Math.min(data.document_count, 100)
    && data.rows.every((row, index) => {
      const previous = data.rows[index - 1];
      return row && row.priority_rank === index + 1 && id(row.order_id) && typeof row.name === "string" && row.name.trim()
        && date(row.validity_date) && row.validity_date >= data.from_date && row.validity_date <= data.through_date
        && (!previous || previous.validity_date < row.validity_date
          || (previous.validity_date === row.validity_date && previous.order_id < row.order_id))
        && date(row.date_deadline) && row.priority === (row.validity_date === data.from_date ? "today" : "upcoming")
        && stages.includes(row.status)
        // A previous owner's receipt can cover the quotation without disclosing the activity.
        && (row.activity_ref === null ? row.status === "ready" || row.status === "recorded"
          : row.status !== "ready" && id(row.activity_ref))
        && typeof row.source_revision === "string" && row.source_revision.length > 0;
    })
    && new Set(data.rows.map(row => row.order_id)).size === data.total
    && stages.every(stage => data[stage] === data.rows.filter(row => row.status === stage).length);
}

export async function queue(env: ClientActionEnvironment): Promise<ClientActionHandle> {
  const { lang, tz } = env.editorLocale;
  const tr = (en: string, id: string) => lang.startsWith("id") ? id : en;
  if (!env.currentCompanyId) throw new Error(tr("Select a company to review quotations.", "Pilih perusahaan untuk meninjau penawaran."));
  const company = env.currentCompanyId;
  const context = { allowed_company_ids: [company], lang, tz };
  const dates = new Intl.DateTimeFormat(lang.replaceAll("_", "-"), { dateStyle: "medium", timeZone: "UTC" });
  const numbers = new Intl.NumberFormat(lang.replaceAll("_", "-"));
  const labels = {
    total: tr("All quotations", "Semua penawaran"),
    ready: tr("Needs follow-up", "Perlu tindak lanjut"),
    scheduled: tr("Scheduled", "Terjadwal"),
    completed: tr("Completed", "Selesai"),
    recorded: tr("In the log", "Tercatat"),
  };
  const explanation = {
    ready: tr("No follow-up scheduled", "Belum ada jadwal tindak lanjut"),
    scheduled: tr("Activity due", "Tenggat aktivitas"),
    completed: tr("Follow-up completed for this expiry", "Tindak lanjut periode ini selesai"),
    recorded: tr("Check the log before taking further action", "Periksa riwayat sebelum melanjutkan"),
  };
  const filters: Filter[] = ["total", ...stages];
  let filter = filters.find(key => env.restored === key) ?? "total";
  const abort = new AbortController();
  let busy = false;
  let selected: number | undefined;
  const root = el("section", undefined, "erx-queue");
  const header = el("header"), titles = el("div"), actions = el("div", undefined, "erx-actions");
  const scope = el("p", env.companies.find(c => c.id === company)?.name, "erx-company");
  scope.prepend(icon("workflow"));
  const period = el("p", undefined, "erx-period");
  const contextLine = el("div", undefined, "erx-context");
  contextLine.append(scope, period);
  titles.append(el("h1", tr("My quotation follow-ups", "Tindak lanjut penawaran saya")), contextLine);
  const refresh = button(tr("Refresh", "Muat ulang"), () => env.run(() => load()), "erp-button");
  refresh.prepend(icon("refresh-cw"));
  const log = env.openMenuAction;
  if (log) {
    const open = button(tr("Follow-up log", "Riwayat tindak lanjut"), () => env.run(() => log("erx.action_executions")), "erp-button");
    open.prepend(icon("clipboard-list"));
    actions.append(open);
  }
  actions.append(refresh);
  header.append(titles, actions);
  const message = el("div", undefined, "erx-message");
  message.setAttribute("role", "status");
  const panel = el("div", undefined, "erx-panel");
  root.append(header, message, panel);
  env.host.append(root);

  function link(model: string, record: number, label: string) {
    const target = button(label, () => env.run(() => env.open(recordFormAction(model, record, label),
      { sourceCompanyId: company })), "erx-link");
    target.append(icon("external-link"));
    return target;
  }

  // A failed request may have committed. Discard the snapshot and require a fresh read.
  function failure(error: unknown) {
    if (abort.signal.aborted) return;
    panel.replaceChildren();
    period.textContent = "";
    const alert = el("p", errorMessage(error), "erx-error");
    alert.setAttribute("role", "alert");
    alert.append(" ", tr("Refresh to check the current status.", "Muat ulang untuk memeriksa status terbaru."));
    panel.append(alert);
  }

  async function schedule(row: Quotation) {
    if (busy || abort.signal.aborted || selected !== row.order_id) return;
    busy = true;
    refresh.disabled = true;
    panel.inert = true;
    message.textContent = tr("Checking the quotation…", "Memeriksa penawaran…");
    try {
      const result = await env.rpc.call("erx.execution", "action_schedule", {
        context, order_id: row.order_id, source_revision: row.source_revision,
      }, { write: true }) as Record<string, unknown>;
      if (abort.signal.aborted) return;
      if (!result || result["order_id"] !== row.order_id || !id(result["execution_id"])
          || !id(result["activity_ref"]) || result["date_deadline"] !== row.date_deadline
          || typeof result["replayed"] !== "boolean") {
        throw new Error(tr("The scheduling receipt could not be verified.", "Bukti penjadwalan tidak dapat diverifikasi."));
      }
      const summary = result["replayed"]
        ? tr("Previously scheduled", "Sudah dijadwalkan sebelumnya")
        : tr("Activity scheduled", "Aktivitas dijadwalkan");
      message.replaceChildren(icon("shield-check"), el("strong", `${row.name} · ${summary}`),
        link("erx.execution", result["execution_id"], tr("View receipt", "Lihat bukti")));
    } catch (error) {
      message.replaceChildren();
      failure(error);
      return;
    } finally {
      panel.inert = false;
      refresh.disabled = false;
      busy = false;
    }
    await load(true);
  }

  function render(data: Preview) {
    const strip = el("div", undefined, "erx-filters");
    strip.setAttribute("role", "group");
    strip.setAttribute("aria-label", tr("Filter by activity status", "Saring menurut status aktivitas"));
    const list = el("ol", undefined, "erx-list");
    const empty = el("div", undefined, "erx-empty");
    empty.append(icon("inbox"), el("strong", data.total
      ? tr("No quotations with this status in the preview", "Tidak ada penawaran dengan status ini dalam pratinjau")
      : tr("No sent quotations expire in this period", "Tidak ada penawaran terkirim yang berakhir pada periode ini")));
    panel.replaceChildren(strip);
    if (data.truncated) {
      const shown = numbers.format(data.total), full = numbers.format(data.document_count);
      panel.append(el("p", tr(
        `Preview of ${shown} of ${full} quotations by earliest expiry. Status counts and filters apply only to this preview.`,
        `Pratinjau ${shown} dari ${full} penawaran yang paling cepat berakhir. Jumlah dan filter status hanya berlaku untuk pratinjau ini.`,
      ), "erx-limit"));
    }
    const columns = el("div", undefined, "erx-columns");
    columns.setAttribute("aria-hidden", "true");
    for (const label of [tr("Priority", "Prioritas"), tr("Quotation", "Penawaran"), tr("Expiration", "Masa berlaku"),
      tr("Status", "Status"), tr("Activity", "Aktivitas")]) columns.append(el("span", label));
    panel.append(columns, list, empty);
    function showRows() {
      selected = undefined;
      list.replaceChildren();
      for (const row of data.rows) {
        if (filter !== "total" && row.status !== filter) continue;
        const item = el("li", undefined, "erx-row");
        item.value = row.priority_rank;
        const source = el("div", undefined, "erx-source");
        const detail = row.status === "scheduled"
          ? explanation.scheduled + " " + dates.format(new Date(row.date_deadline))
          : explanation[row.status];
        source.append(link("sale.order", row.order_id, row.name), el("span", detail));
        const expiry = el("div", undefined, "erx-expiry");
        const today = row.priority === "today";
        expiry.append(el("span", today ? tr("Expires today", "Berakhir hari ini") : tr("Expires", "Berakhir")),
          el("strong", dates.format(new Date(row.validity_date))));
        expiry.dataset["priority"] = row.priority;
        const status = el("span", labels[row.status], "erx-status");
        status.dataset["stage"] = row.status;
        item.append(priorityRank(row.priority_rank, lang), source, expiry, status);
        if (row.status === "ready") {
          const review = button(tr("Review", "Tinjau"), () => {
            if (busy) return;
            if (selected !== undefined) {
              list.querySelector(".erx-preview")?.remove();
              list.querySelector('[aria-expanded="true"]')?.setAttribute("aria-expanded", "false");
            }
            if (selected === row.order_id) { selected = undefined; return; }
            selected = row.order_id;
            review.setAttribute("aria-expanded", "true");
            const detail = el("div", undefined, "erx-preview");
            const info = el("div");
            info.append(el("strong", tr("Internal activity for me", "Aktivitas internal untuk saya") + " · " + row.name),
              el("p", tr("Due", "Tenggat") + " " + dates.format(new Date(row.date_deadline)) + ". " +
                tr("The customer will not receive a message.", "Pelanggan tidak akan menerima pesan.")));
            const controls = el("div", undefined, "erx-actions");
            const cancel = button(tr("Cancel", "Batal"), () => { review.click(); review.focus(); }, "erp-button");
            const confirm = button(tr("Schedule activity", "Jadwalkan aktivitas"),
              () => env.run(() => schedule(row)), "erp-button erp-button-primary");
            controls.append(cancel, confirm);
            detail.append(info, controls);
            item.append(detail);
            cancel.focus();
          }, "erp-button erx-review");
          review.setAttribute("aria-expanded", "false");
          review.setAttribute("aria-label", review.textContent + " " + row.name);
          item.append(review);
        } else if (row.activity_ref !== null) {
          item.append(el("span", tr("Activity", "Aktivitas") + " #" + row.activity_ref, "erx-ref"));
        }
        list.append(item);
      }
      empty.hidden = list.childElementCount !== 0;
      columns.hidden = !empty.hidden;
    }
    for (const key of filters) {
      const control = button("", () => {
        if (busy) return;
        filter = key;
        strip.querySelector('[aria-pressed="true"]')?.setAttribute("aria-pressed", "false");
        control.setAttribute("aria-pressed", "true");
        showRows();
      }, "erx-filter");
      control.setAttribute("aria-pressed", String(key === filter));
      control.dataset["stage"] = key;
      const count = key === "total" ? data.document_count : data[key];
      control.append(el("span", labels[key]), el("strong", numbers.format(count)));
      strip.append(control);
    }
    showRows();
  }

  async function load(keepReceipt = false) {
    if (busy || abort.signal.aborted) return;
    busy = true;
    refresh.disabled = true;
    selected = undefined;
    if (!keepReceipt) message.replaceChildren();
    panel.replaceChildren(el("p", tr("Checking sent quotations…", "Memeriksa penawaran terkirim…"), "erx-loading"));
    try {
      const data = await env.rpc.call("erx.execution", "preview", { context }, { signal: abort.signal });
      if (abort.signal.aborted) return;
      if (!preview(data)) throw new Error(tr("Invalid quotation preview.", "Pratinjau penawaran tidak valid."));
      period.textContent = tr("Sent quotations expiring", "Penawaran terkirim yang berakhir pada") + " " +
        dates.formatRange(new Date(data.from_date), new Date(data.through_date));
      render(data);
    } catch (error) {
      failure(error);
    } finally {
      refresh.disabled = false;
      busy = false;
    }
  }
  await load();
  return {
    captureState: () => filter,
    dispose() { abort.abort(); root.remove(); },
  };
}

registerClientAction("erx.queue", { create: queue });
