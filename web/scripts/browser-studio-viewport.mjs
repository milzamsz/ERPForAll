/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
// Real studio catalogues in the standard and sidebar shells, with synthetic RPC data.
import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { chromium } from "playwright";

const root = fileURLToPath(new URL("../../", import.meta.url));
const bundle = await build({
  stdin: { resolveDir: root, contents: `
    export { Studio as views } from "./addons/view_editor/static/src/studio.ts";
    export { Studio as reports } from "./addons/report_designer/static/src/studio.ts";` },
  bundle: true, write: false, globalName: "editors", format: "iife", target: "es2023",
  tsconfig: root + "web/tsconfig.json",
  alias: {
    "@erpforall/elang/abi": root + "web/src/runtime/abi-impl.ts",
    "@erpforall/human-templates": root + "web/tests/fixtures/client-landmark-templates.ts",
  },
});

const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN });
try {
  const page = await browser.newPage();
  // A secure, synthetic origin gives the designer its normal browser APIs.
  await page.route("https://erpforall.example.id/", route => route.fulfill({
    contentType: "text/html",
    body: `<!doctype html><div class="erp-client"><header class="app-bar"></header>
    <nav class="app-navigation"></nav><div class="client-notice"></div>
    <main data-client-content id="erp-content"></main></div>`,
  }));
  await page.goto("https://erpforall.example.id/");
  for (const css of ["web/static/src/client/client.css", "theme_office_blue/static/src/theme.css",
    "view_editor/static/src/designer.css", "report_designer/static/src/designer.css"]) {
    await page.addStyleTag({ path: root + "addons/" + css });
  }
  await page.addScriptTag({ content: bundle.outputFiles[0].text });
  for (const [name, list, item] of [["views", ".ve-library", ".ve-result"], ["reports", ".rd-catalogue", ".rd-report"]]) {
    await page.evaluate(async name => {
      const host = document.querySelector("main");
      const entries = Array.from({ length: 40 }, (_, i) => ({
        name: "Example " + i, model: "sample.contact", id: i + 1, kind: "form", state: null, report: "sample.report" + i,
      }));
      const rpc = { async call(_, method) {
        if (method === "erp_editor_catalogue") return { company: 1, views: entries };
        if (method === "erp_installed_reports") return entries;
        if (method === "search_read") return [];
        throw new Error(method);
      } };
      window.studio = await new window.editors[name]({ host, currentCompanyId: 1, companies: [{id: 1, name: "Contoh"}], rpc }).mount();
    }, name);
    for (const sidebar of [false, true]) {
      await page.evaluate(sidebar => {
        const nav = document.querySelector(".app-navigation");
        if (sidebar) {
          document.documentElement.dataset.officeTheme = "office-blue";
          document.querySelector(".app-bar").after(nav);
        } else {
          delete document.documentElement.dataset.officeTheme;
          document.querySelector(".app-bar").append(nav);
        }
      }, sidebar);
      for (const [width, height, notice] of [[1512, 821, ""], [390, 844, "Notice"], [844, 390, ""]]) {
        await page.setViewportSize({ width, height });
        await page.locator(".client-notice").evaluate((node, text) => { node.textContent = text; }, notice);
        await page.locator(list).evaluate(node => { node.scrollTop = node.scrollHeight; });
        const bounds = await page.locator("main > div").boundingBox();
        const last = await page.locator(item).last().boundingBox();
        const label = `${name} at ${width}×${height}, sidebar=${sidebar}`;
        assert.ok(Math.abs(bounds.y + bounds.height - height) <= 1, label);
        assert.ok(last.y >= bounds.y && last.y + last.height <= height + 1, label);
        assert.equal(await page.evaluate(() => document.documentElement.scrollHeight), height, label);
      }
    }
    await page.evaluate(() => window.studio.dispose());
  }
} finally {
  await browser.close();
}
