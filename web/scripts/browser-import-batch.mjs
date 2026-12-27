/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
// The database suite exercises commit/recovery. This fixture covers client-side
// selection, retry admission, duplicate clicks and stale permission cleanup.
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { chromium } from "playwright";

const web = fileURLToPath(new URL("../", import.meta.url));
const bundle = await build({
  entryPoints: [web + "../addons/web/static/src/client/import-batch.ts"], globalName: "monitor",
  bundle: true, write: false, format: "iife", target: "es2023",
  alias: { "@erpforall/elang": web + "src/index.ts", "@erpforall/expr": web + "packages/expr/src/index.ts" },
});
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN });
try {
  const page = await browser.newPage();
  page.setDefaultTimeout(8000);
  await page.addScriptTag({ content: bundle.outputFiles[0].text });
  await page.evaluate(() => {
    const profiles = [], files = new Map();
    window.received = [];
    const rpc = {
      async call(model, method, args) {
        if (window.revoked || model !== "web.import.batch") throw new Error("Denied");
        if (method === "save_profile") { profiles.push(args); return true; }
        if (method !== "monitor") throw new Error("Unexpected operation");
        return { profiles, files: [...files.values()] };
      },
      async postImport(method, file, { format, batch }) {
        if (method !== "import" || batch.name !== file.name || !["csv", "xlsx"].includes(format)) throw new Error("Bad payload");
        window.received.push(batch);
        const state = !batch.retry && file.name.startsWith("bad") ? "failed" : "successful";
        const item = files.get(file.name) ?? { ...batch, attempts: [] };
        item.state = state;
        item.count = state === "successful" ? 1 : 0;
        item.attempts.push({ state, started_at: "09:00", finished_at: "09:01",
          row: state === "failed" ? 2 : null, field: "amount", error: state === "failed" ? "Invalid number" : null });
        files.set(file.name, item);
        return { state };
      },
    };
    const batch = window.monitor.importBatch({ model: "sample.entry", rpc, context: {}, csrf: "" },
      () => ({ header: ["Amount"], fields: ["amount"], separator: ",", decimal: ".", sheet: null }), () => {});
    document.body.append(batch.area);
  });
  await page.getByText("Batch monitor").click();
  await page.getByText(/Recent files/).waitFor();
  await page.getByLabel("New profile name").fill("Daily");
  await page.getByText("Save current mapping").click();
  const files = Array.from({ length: 100 }, (_, n) => ({ name: (n % 25 ? "ok" : "bad") + n + ".csv",
    mimeType: "text/csv", buffer: Buffer.from("Amount\n" + (n % 25 ? "1" : "x")) }));
  const picker = page.getByLabel("CSV or Excel files");
  await picker.setInputFiles(files);
  await page.getByText("Queue files").click();
  await page.getByText(/successful 96 · failed 4/).waitFor();
  assert.equal(await page.getByText(/Row 2 · amount · Invalid number/).count(), 4);
  await picker.setInputFiles([...files.map(file => ({ ...file, buffer: Buffer.from("Amount\n1") }))]);
  await page.getByText("Retry failed files only").evaluate(button => { button.click(); button.click(); });
  await page.getByText(/successful 100 · failed 0/).waitFor();
  const admitted = await page.evaluate(() => window.received);
  assert.equal(admitted.length, 104);
  assert.deepEqual(admitted.filter(r => r.retry).map(r => r.name), ["bad0.csv", "bad25.csv", "bad50.csv", "bad75.csv"]);
  assert.equal(await page.locator("tbody details summary", { hasText: "2" }).count(), 4);
  await page.evaluate(() => { window.revoked = true; });
  await page.getByText("Refresh").click();
  await page.getByText(/Cannot load/).waitFor();
  assert.equal(await page.locator("tbody tr").count(), 0);
  console.log("Batch monitor verified 100 uploads, four replacements, attempt history and access loss.");
} finally { await browser.close(); }
