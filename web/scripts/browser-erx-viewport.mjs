/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
// Real ERX screens with synthetic read-only RPC replies. Set ERX_SCREENSHOT_DIR for PNGs.
import assert from "node:assert/strict";
import { mkdir } from "node:fs/promises";
import { join } from "node:path";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { chromium } from "playwright";

const root = fileURLToPath(new URL("../../", import.meta.url));
const output = process.env.ERX_SCREENSHOT_DIR;
if (output) await mkdir(output, { recursive: true });
const bundle = await build({
  stdin: { resolveDir: root, contents: `
    export { work } from "./addons/erx/static/src/work.ts";
    export { queue } from "./addons/erx/static/src/client.ts";` },
  bundle: true, write: false, globalName: "erx", format: "iife", target: "es2023",
  tsconfig: root + "web/tsconfig.json",
  alias: {
    "@erpforall/elang/abi": root + "web/src/runtime/abi-impl.ts",
    "@erpforall/human-templates": root + "web/tests/fixtures/client-landmark-templates.ts",
  },
});

const today = "2026-12-14";
const operations = [
  ["sale_expiring", "sale.order", "Penjualan", "Penawaran saya yang berakhir hari ini",
    "Periksa penawaran terkirim yang berakhir hari ini sebelum menghubungi pelanggan.", "due", 2],
  ["crm_due", "crm.lead", "CRM", "Target penutupan telah tiba",
    "Periksa prospek dan peluang terbuka dengan target penutupan hari ini atau sebelumnya.", "due", 5],
  ["finance_receivable", "account.move", "Keuangan", "Faktur pelanggan jatuh tempo",
    "Periksa faktur yang sudah dibukukan dan jatuh tempo hingga hari ini namun belum lunas.", "due", 12],
  ["project_due", "project.task", "Proyek", "Tugas terbuka jatuh tempo",
    "Periksa kendala tugas aktif yang jatuh tempo hingga hari ini sebelum memperbarui kemajuan.", "due", 3],
  ["purchase_review", "purchase.order", "Pembelian", "Pesanan menunggu persetujuan",
    "Tinjau syarat pembelian dan periksa status persetujuan pada pesanan.", "ready", 4],
  ["stock_ready", "stock.picking", "Persediaan", "Transfer siap diproses",
    "Periksa jumlah yang direservasi dan rincian lot sebelum memvalidasi transfer yang siap diproses.", "ready", 24],
];
const activities = [
  ["account.move", "Faktur dan tagihan", 3, 2, 4],
  ["sale.order", "Pesanan penjualan", 2, 1, 3],
  ["crm.lead", "Peluang penjualan", 1, 1, 2],
  ["project.task", "Tugas proyek", 0, 2, 1],
  ["purchase.order", "Pesanan pembelian", 0, 1, 0],
  ["stock.picking", "Transfer persediaan", 0, 0, 3],
];
const quotations = [
  [1248, today, "ready", null],
  [1256, today, "scheduled", 832],
  [1262, "2026-12-15", "ready", null],
  [1273, "2026-12-17", "recorded", null], // Another owner's private receipt.
  [1279, "2026-12-18", "completed", 819],
];

function replies(variant) {
  const empty = variant === "empty";
  const long = variant === "long";
  const groups = empty ? [] : operations.map(([key, model, domain, name, hint, priority, count], i) => {
    if (long && i === 2) {
      name += " untuk seluruh cabang dan pusat distribusi regional";
      count = 12345;
    }
    return { key, model, domain, name, hint, priority, count, priority_rank: i + 1,
      document_count: count, truncated: count > 200 };
  });
  const reminders = empty ? [] : activities.map(([model, name, overdue_count, today_count, planned_count], i) => {
    const total_count = overdue_count + today_count;
    return { model, name, addon: model.split(".")[0], overdue_count, today_count, planned_count, total_count,
      activity_ids: Array.from({ length: total_count + planned_count }, (_, j) => 100 * (i + 1) + j) };
  });
  const rows = empty ? [] : quotations.map(([order_id, validity_date, status, activity_ref], i) => ({
    order_id, validity_date, status, activity_ref, priority_rank: i + 1, source_revision: "v1",
    name: "SO/2026/" + order_id + (long ? "/DISTRIBUSIREGIONAL".repeat(4) : ""),
    priority: validity_date === today ? "today" : "upcoming", date_deadline: today,
  }));
  return {
    "erx.work.erp_erx_work": { company_id: 1, today, groups },
    "mail.activity.erp_activity_groups": { activity_counter: empty ? 0 : 13, groups: reminders },
    "ir.approval.request.erp_queue": { total: empty ? 0 : 4, items: [] },
    "erx.execution.preview": {
      from_date: today, through_date: "2026-12-20", rows, total: rows.length, document_count: rows.length,
      truncated: false, ready: empty ? 0 : 2, scheduled: empty ? 0 : 1, recorded: empty ? 0 : 1, completed: empty ? 0 : 1,
    },
  };
}

async function checkWidth(page, label) {
  const overflow = await page.evaluate(() => {
    const targets = document.querySelectorAll("html, main, .erx-work, .erx-queue, .erx-operation, .erx-row, .erx-preview, button");
    return [...targets].filter(node => {
      const bounds = node.getBoundingClientRect();
      return bounds.left < -1 || bounds.right > innerWidth + 1 || node.scrollWidth > node.clientWidth + 1;
    }).map(node => node.className || node.tagName);
  });
  assert.deepEqual(overflow, [], label + " overflows horizontally: " + overflow.join(", "));
}

const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN });
try {
  const page = await browser.newPage({ locale: "id-ID", reducedMotion: "reduce" });
  await page.route("https://erpforall.example.id/", route => route.fulfill({
    contentType: "text/html",
    body: '<!doctype html><html lang="id"><meta charset="utf-8"><div class="erp-client"><main data-client-content id="erp-content"></main></div></html>',
  }));
  await page.goto("https://erpforall.example.id/");
  for (const css of ["web/static/src/client/client.css", "erx/static/src/queue.css", "erx/static/src/work.css"]) {
    await page.addStyleTag({ path: root + "addons/" + css });
  }
  await page.addScriptTag({ content: bundle.outputFiles[0].text });
  for (const [size, width, height] of [["desktop", 1440, 960], ["tablet", 1024, 768], ["mobile", 390, 844], ["compact", 320, 640]]) {
    await page.setViewportSize({ width, height });
    for (const variant of ["standard", "empty", "long"]) {
      const capture = async name => {
        if (output && variant === "standard") {
          await page.screenshot({ path: join(output, `erx-${name}-${size}.png`), fullPage: true, animations: "disabled" });
        }
        await checkWidth(page, `${name} ${variant} ${size}`);
      };
      for (const name of ["work", "queue"]) {
        await page.evaluate(async ({ name, variant, data }) => {
          const rpc = { async call(model, method, args, options) {
            const key = model + "." + method;
            if (options?.write || !Object.hasOwn(data, key)) throw new Error("Unexpected RPC " + key);
            return data[key];
          } };
          window.screenHandle = await window.erx[name]({
            host: document.querySelector("main"), rpc, currentCompanyId: 1, activeCompanyIds: [1],
            companies: [{ id: 1, name: variant === "long" ? "Contoh Distribusi dan Logistik Nusantara Cabang Regional" : "Contoh" }],
            editorLocale: { lang: "id_ID", tz: "Asia/Jakarta" }, run: job => job(),
            openActivities: async () => {}, openApprovals: async () => {}, openMenuAction: async () => {},
          });
          window.scrollTo(0, 0);
        }, { name, variant, data: replies(variant) });
        assert.deepEqual(await page.locator('[role="alert"]').allTextContents(), []);
        const isWork = name === "work";
        const expected = isWork ? operations.length : quotations.length;
        assert.equal(await page.locator(isWork ? ".erx-operation" : ".erx-row").count(), variant === "empty" ? 0 : expected);
        if (variant === "empty") assert.ok(await page.locator(isWork ? ".erx-operations .erx-work-empty" : ".erx-empty").isVisible());
        await capture(name);
        if (!isWork && variant !== "empty") {
          assert.equal(await page.locator(".erx-review").count(), 2);
          assert.equal(await page.locator(".erx-row").nth(3).locator(".erx-ref, .erx-review").count(), 0);
          await page.locator(".erx-review").first().click();
          assert.ok(await page.locator(".erx-preview").isVisible());
          assert.ok(await page.locator(".erx-preview button:first-child").evaluate(node => node === document.activeElement));
          await capture("preview");
          await page.keyboard.press("Enter");
          assert.equal(await page.locator(".erx-preview").count(), 0);
          assert.ok(await page.locator(".erx-review").first().evaluate(node => node === document.activeElement));
        }
        await page.evaluate(() => window.screenHandle.dispose());
      }
    }
  }
} finally {
  await browser.close();
}
