// SPDX-License-Identifier: MIT OR Apache-2.0
// Rendered finance access in a real browser against an installed native server. Each check signs in with the
// session cookies of one role and reads what the page shows. Nothing is intercepted and no page state is written.
//
// Input (stdin, JSON): `origin` and `checks`. A check has `name`, `cookies` (the role's session), `path` (the
// action route, numeric ids) and one of:
//   - `denied`: the exact text the refusal page must show, and none of `forbidden` (text the role must not see);
//   - `open`: the page loads a form or list; `menus` opens each named menu (`Actions`, `Print`, `Export`'s
//     menu is the list's `Actions`); then `shows` and `hides` are exact visible control names, read after the
//     menus are open, `present` text must be in the page, and `forbidden` text must be absent from the page;
//   - `list` (optional): the page is a list; its Actions menu waits for the export-rights answer before reading;
//   - `issue` (optional): a known open defect this check is expected to fail on; reported with a failure, never a skip;
//   - `download`: clicking the named button saves a file whose first bytes are `%PDF`;
//   - `noDownload`: clicking the named button starts no download within a 3 second window.
// Every named control must exist for a check to pass (a missing button is a failure, never a skip).
import assert from "node:assert/strict";
import { mkdtemp, readFile, rm } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import { chromium } from "playwright";

let input = "";
for await (const chunk of process.stdin) input += chunk;
const { origin, checks } = JSON.parse(input);
const executablePath =
  process.env.CHROME_BIN ??
  (process.platform === "darwin"
    ? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome"
    : "/usr/bin/chromium");
const dir = await mkdtemp(path.join(tmpdir(), "erp-account-controls-"));
const browser = await chromium.launch({
  executablePath,
  headless: true,
  args: ["--no-sandbox", "--disable-dev-shm-usage"],
});
const results = [];

// Names of the controls a user can see: buttons and menu items that are not hidden.
async function visibleNames(page) {
  return page.evaluate(() => {
    const names = new Set();
    for (const node of document.querySelectorAll("button, [role='menuitem'], a[role='menuitem']")) {
      const style = getComputedStyle(node);
      if (node.closest("[hidden]") || style.display === "none" || style.visibility === "hidden") continue;
      const name = (node.getAttribute("aria-label") || node.textContent || "").trim();
      if (name) names.add(name);
    }
    return [...names].sort();
  });
}

async function openMenu(page, name) {
  const toggle = page.getByRole("button", { name, exact: true });
  await toggle.first().click({ timeout: 20000 });
}

async function runCheck(check) {
  const context = await browser.newContext({ viewport: { width: 1280, height: 860 }, acceptDownloads: true });
  await context.addCookies(
    check.cookies.split(/;\s*/).map((pair) => {
      const sep = pair.indexOf("=");
      return { url: origin, name: pair.slice(0, sep), value: pair.slice(sep + 1) };
    }),
  );
  const page = await context.newPage();
  page.setDefaultTimeout(20000);
  const result = { name: check.name, path: check.path, observed: {} };
  try {
    await page.goto(`${origin}${check.path}`, { waitUntil: "networkidle" });
    if (check.denied) {
      await page.getByText(check.denied).first().waitFor();
      const body = await page.locator("body").innerText();
      for (const marker of check.forbidden ?? []) {
        assert.ok(!body.includes(marker), `${check.name}: refused page shows ${marker}`);
      }
      result.observed.denied = check.denied;
    }
    if (check.open) {
      for (const menu of check.menus ?? []) {
        // A list's Actions menu adds Export/Import only once the export-rights call answers, so a "hides" check
        // must wait for that answer or it passes before the item could appear. Attached to the click, so a
        // missing answer is a failed check, not an unhandled rejection.
        if (menu === "Actions" && check.list) {
          await Promise.all([
            page.waitForResponse((response) => response.url().includes("erp_impex_rights")),
            openMenu(page, menu),
          ]);
        } else {
          await openMenu(page, menu);
        }
      }
      const names = await visibleNames(page);
      for (const text of check.present ?? []) {
        await page.getByText(text, { exact: true }).first().waitFor();
      }
      result.observed.names = names;
      for (const name of check.shows ?? []) {
        assert.ok(names.includes(name), `${check.name}: ${name} not shown; shown ${JSON.stringify(names)}`);
      }
      for (const name of check.hides ?? []) {
        assert.ok(!names.includes(name), `${check.name}: ${name} shown; shown ${JSON.stringify(names)}`);
      }
      const after = await page.locator("body").innerText();
      for (const text of check.present ?? []) {
        assert.ok(after.includes(text), `${check.name}: ${text} not on the page`);
      }
      for (const marker of check.forbidden ?? []) {
        assert.ok(!after.includes(marker), `${check.name}: page shows ${marker}`);
      }
    }
    if (check.download) {
      // A single invoice is saved at once by the Print menu item; a larger job opens a dialog whose
      // "Download PDF" button saves it. Either way the file is the download and it must be a PDF.
      await openMenu(page, "Print");
      const item = page.getByRole("menuitem", { name: check.download.report, exact: true });
      await item.waitFor();
      const [file] = await Promise.all([page.waitForEvent("download"), item.click()]);
      const target = path.join(dir, `${check.name}.pdf`);
      await file.saveAs(target);
      const bytes = await readFile(target);
      assert.ok(bytes.subarray(0, 4).equals(Buffer.from("%PDF")), `${check.name}: download is not a PDF`);
      result.observed.downloadBytes = bytes.length;
    }
    if (check.noDownload) {
      // On a refused page there is no Print menu; the check then asserts only that nothing downloads.
      if ((await page.getByRole("button", { name: "Print", exact: true }).count()) > 0) await openMenu(page, "Print");
      const item = page.getByRole("menuitem", { name: check.noDownload.report, exact: true });
      const offered = (await item.count()) > 0;
      result.observed.printItemOffered = offered;
      let started = false;
      page.on("download", () => { started = true; });
      if (offered) await item.click();
      await page.waitForTimeout(3000);
      assert.equal(started, false, `${check.name}: a refused print started a download`);
      result.observed.downloadStarted = false;
    }
    result.status = "passed";
  } catch (error) {
    result.status = "failed";
    if (check.issue) result.issue = check.issue;
    result.error = String(error?.message ?? error);
    result.url = page.url();
    result.pageText = (await page.locator("body").innerText().catch(() => "")).slice(0, 1200);
    await page.screenshot({ path: path.join(dir, `${check.name}.png`), fullPage: true }).catch(() => {});
  } finally {
    await context.close();
  }
  results.push(result);
}

try {
  for (const check of checks) await runCheck(check);
} finally {
  await browser.close();
  process.stdout.write(`${JSON.stringify({ results }, null, 2)}\n`);
  await rm(dir, { recursive: true, force: true });
}
if (results.some((result) => result.status !== "passed")) process.exitCode = 1;
