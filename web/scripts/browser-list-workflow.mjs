/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
// Native Chromium keyboard and scrolling with the list controller and synthetic RPC rows.
import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";
import { fileURLToPath } from "node:url";
import { build } from "esbuild";
import { chromium } from "playwright";

const web = fileURLToPath(new URL("../", import.meta.url));
const bundle = await build({
  stdin: { loader: "ts", resolveDir: web, contents: `
    import { HumanApp } from "../addons/web/static/src/client/app.ts";
    import { configureClientTemplates } from "../addons/web/static/src/client/registry.ts";
    configureClientTemplates([{ name: "web.HumanControlPanel", render() {
      const node = document.createElement("section");
      node.dataset.controlPanel = "";
      for (const key of ["breadcrumbs", "search", "actions", "extension", "tools"]) {
        const slot = document.createElement("div"); slot.setAttribute("data-control-" + key, ""); node.append(slot);
      }
      return node;
    } }]);
    const app = new HumanApp(document.getElementById("app"), {
      wire_major: 1, registry_version: "r1", asset_version: "a1", identity: { uid: 2, name: "Operator", internal: true },
      companies: [{ id: 1, name: "Contoh" }], current_company_id: 1, allowed_company_ids: [1], active_company_ids: [1],
      locale: { lang: "en_US", tz: "UTC", date_format: "%m/%d/%Y", time_format: "%H:%M:%S", decimal_point: ".", thousands_sep: ",", grouping: [3, 0] },
      csrf: { logout: "fixture" }
    });
    await app.start();
  ` },
  bundle: true, write: false, format: "esm", target: "es2023",
  alias: { "@erpforall/elang": web + "src/index.ts", "@erpforall/expr": web + "packages/expr/src/index.ts" }
});
const css = await readFile(web + "../addons/web/static/src/client/client.css", "utf8");
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN ?? "/usr/bin/google-chrome" });
try {
  for (const model of ["sale.order", "purchase.order"]) {
    const page = await browser.newPage({ viewport: { width: 1200, height: 800 } });
    page.setDefaultTimeout(7000);
    const columns = ["name", "date_order"], rows = Array.from({ length: 1200 }, (_, i) => ({
      id: i + 1, name: "Order " + (i + 1), date_order: "2026-02-12 05:00:00"
    }));
    const fields = Object.fromEntries(columns.map((name, index) => [name, {
      type: index ? "datetime" : "char", label: index ? "Order date" : "Reference", required: true, readonly: false,
      relation: null, relation_field: null, selection: null
    }]));
    const views = ["list", "form"].map((type, i) => ({
      type, identity: { kind: "stored", id: i + 1 }, schema_major: 1, renderer: "web." + type, root: 0,
      nodes: [{ kind: type, children: [1, 2], ...(i ? { record_mode: "record" } : { page_limit: 80 }) },
        ...columns.map(name => ({ kind: "field", field: { model, name }, force_save: false, label: fields[name].label,
          options: {}, widget: fields[name].type, modifiers: { readonly: null, required: null, invisible: null } }))]
    }));
    const action = { wire_major: 1, id: 20, name: "Orders", model, target: "current",
      views: views.map(view => ({ type: view.type, id: view.identity.id })), domain: null, context: null };
    const description = { wire_major: 1, registry_version: "r1", description_version: "d1", model, fields: { [model]: fields }, views, notices: [] };
    const reads = [], errors = [];
    page.on("pageerror", error => errors.push(error.message));
    await page.route("**/*", async route => {
      const request = route.request(), path = new URL(request.url()).pathname;
      if (path === "/entry.js") return route.fulfill({ contentType: "text/javascript", body: bundle.outputFiles[0].text });
      if (path === "/client.css") return route.fulfill({ contentType: "text/css", body: css });
      if (request.isNavigationRequest()) return route.fulfill({ contentType: "text/html", body: `<!doctype html><link rel="stylesheet" href="/client.css">
        <div id="app"><div data-client-header></div><div data-client-navigation></div><div data-client-notice></div><div data-client-content></div></div>
        <script type="module" src="/entry.js"></script>` });
      const body = request.postDataJSON() ?? {};
      let json = [];
      if (path.endsWith("erp_load_web_menus")) json = { wire_major: 1, registry_version: "r1", roots: [10],
        nodes: [{ module: null, id: 10, parent_id: null, label: "Orders", action_id: 20, children: [], icon: null }] };
      if (path.endsWith("erp_load_web_action_views")) json = { action, views: description };
      if (path.endsWith("erp_load_web_action")) json = action;
      if (path.endsWith("get_views")) json = description;
      if (path.endsWith("erp_impex_rights")) json = { export: false, import: false };
      if (path.endsWith("web_read")) json = [rows[body.ids[0] - 1]];
      if (path.endsWith("web_search_read")) {
        reads.push(body);
        const matches = body.domain.length ? rows.filter(row => row.name.includes(body.domain[0][2])) : rows;
        json = { records: matches.slice(body.offset, body.offset + body.limit), length: matches.length };
      }
      await route.fulfill({ json });
    });
    await page.goto("http://erpforall.example.id/erp/action-20");
    const viewport = page.locator(".list-results");
    const first = page.locator("tr[data-id='1'] .list-row-select");
    await first.check();
    assert.ok(await page.locator("tbody tr[data-id]").count() < 80);
    await viewport.evaluate(box => { box.scrollTop = box.scrollHeight; });
    await page.locator("tr[data-id='80']").waitFor();
    assert.equal(await first.count(), 0);
    await viewport.evaluate(box => { box.scrollTop = 0; });
    assert.ok(await first.isChecked());
    assert.equal(reads.length, 1);
    await page.locator("tr[data-id='1'] [data-record-open]").press("ArrowDown");
    await page.keyboard.press("ArrowRight");
    assert.ok(await page.locator("tr[data-id='2'] td:nth-child(3):focus").count());
    await page.keyboard.press("Enter");
    await page.locator(".form-pager").waitFor();
    await page.goBack();
    await page.locator("tr[data-id='2'] td:nth-child(3):focus").waitFor();
    await page.getByRole("button", { name: "Filter Reference" }).click();
    await page.locator(".list-input-panel input").fill("Order 1200");
    await page.getByRole("button", { name: "Apply", exact: true }).click();
    await page.locator("tr[data-id='1200']").waitFor();
    assert.deepEqual(reads.at(-1).domain, [["name", "ilike", "Order 1200"]]);
    assert.ok(reads.every(read => read.limit === 80 && read.offset === 0));
    await page.locator(".chip-remove-btn").click();
    await first.waitFor();
    assert.deepEqual(errors, []);
    await page.close();
    console.log(model + " keyboard, filtering and windowed selection passed");
  }
} finally { await browser.close(); }
