/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
// Exercise the compiled-in public assets against their file and JSON wire contracts.
import assert from "node:assert/strict";
import { readFile, mkdir } from "node:fs/promises";
import { createServer } from "node:http";
import { join } from "node:path";
import axe from "axe-core";
import { chromium } from "playwright";

const invite = `7.${"i".repeat(43)}`;
const session = `7.${"s".repeat(43)}`;
const uploadToken = "a".repeat(64);
const downloadToken = "b".repeat(64);
const sign = "/erp/sign";
const share = "/erp/shared-file";
const survey = "/erp/survey";
const surveyToken = "s".repeat(43);
const publicToken = "p".repeat(43);
const options = [{ id: 21, label: "Online" }, { id: 22, label: "In person" }];
const questions = [
  { id: 1, kind: "text", title: "Comments", required: true },
  { id: 2, kind: "number", title: "Travel hours", required: true },
  { id: 3, kind: "single", title: "Preferred format", options, required: true },
  { id: 4, kind: "multiple", title: "Available formats", options, required: true },
  { id: 5, kind: "matrix", title: "Format per session", options, required: true,
    rows: [{ id: 31, label: "Workshop" }, { id: 32, label: "Discussion" }] },
  { id: 6, kind: "file", title: "Proposal", required: true },
  { id: 7, kind: "file", title: "Supporting file", required: false },
  { id: 8, kind: "text", title: "Other feedback", required: false },
];
let surveySubmissions = 0;
const assets = new Map();
for (const [route, addon] of [[sign, "sign"], [share, "documents"], [survey, "survey"]]) {
  for (const [suffix, file] of [["", "index.html"], ["/client.js", "client.js"]]) {
    assets.set(route + suffix, await readFile(new URL(`../../addons/${addon}/static/public/${file}`, import.meta.url)));
  }
}
const pdf = await readFile(new URL("../../crates/erp-pdf/tests/fixtures/xmp/pdfbox-generated/qualified-and-nested.pdf", import.meta.url));
const pdfName = "Supplier services agreement and scope confirmation.pdf";
const uploadName = "Penawaran Türkiye 日本.txt";
const policies = {
  "cache-control": "no-store", "referrer-policy": "no-referrer", "x-content-type-options": "nosniff",
  "content-security-policy": "default-src 'none'; script-src 'self'; style-src 'unsafe-inline'; connect-src 'self'; frame-src blob:; img-src 'self' data: blob:; frame-ancestors 'none'; form-action 'none'; base-uri 'none'",
};
const errors = [];
const actions = [];
const fields = [
  { key: "signature", kind: "signature", page: 1, required: true },
  { key: "initials", kind: "initials", page: 1, required: true },
  { key: "note", kind: "text", page: 1, required: true },
  { key: "date", kind: "date", page: 1, required: true },
  { key: "checkbox", kind: "checkbox", page: 2, required: true },
  { key: "selection", kind: "selection", page: 2, options: ["First", "Second"] },
  { key: "radio", kind: "radio", page: 2, options: ["Approved", "Review"], required: true },
  { key: "stamp", kind: "stamp", page: 2 },
];
let completed = false;
let uploaded = false;
let origin;

const server = createServer(async (request, response) => {
  const send = (status, type, body, headers = {}) => response.writeHead(status, {
    ...policies, "content-type": type, ...headers,
  }).end(body);
  const json = (value) => send(200, "application/json", JSON.stringify(value));
  const notFound = () => send(404, "text/plain", "Unavailable");
  try {
    const url = request.url;
    assert.ok(!url.includes("?") && !url.includes("#"));
    if (request.method === "GET") {
      assert.ok(!request.headers.authorization);
      if (!assets.has(url)) return notFound();
      return send(200, url.endsWith(".js") ? "text/javascript" : "text/html", assets.get(url));
    }
    assert.equal(request.method, "POST");
    assert.equal(request.headers.origin, origin);
    assert.equal(request.headers["sec-fetch-site"], "same-origin");
    assert.ok(!request.headers.cookie && !request.headers.referer);
    const data = [];
    for await (const bytes of request) data.push(bytes);
    const body = Buffer.concat(data);
    const authorization = request.headers.authorization;
    if (url === share + "/upload") {
      assert.equal(authorization, "Bearer " + uploadToken);
      assert.equal(request.headers["content-type"], "application/octet-stream");
      assert.equal(Buffer.from(request.headers["x-file-name"], "base64url").toString(), uploadName);
      assert.equal(body.toString(), "Portal upload fixture");
      uploaded = true;
      return json({ status: "received" });
    }
    assert.equal(request.headers["content-type"], "application/json");
    const value = JSON.parse(body);
    actions.push(value.action);
    if (url === survey + "/action") {
      if (authorization === "Bearer " + publicToken) {
        if (value.action === "preview") {
          return json({ title: "Follow-up", scored: false, certification: false,
            questions: [{ ...questions[4], required: false }, questions[7]] });
        }
        assert.deepEqual(value, { action: "submit", answers: [
          { question_id: 5, value: [{ row_id: 31, option_id: 21 }] },
        ] });
        return json({ state: "done", scored: false, passed: null, score: null, certified: false, certificate: null });
      }
      assert.equal(authorization, "Bearer " + surveyToken);
      if (surveySubmissions === 2) return notFound();
      if (value.action === "preview") {
        assert.deepEqual(value, { action: "preview" });
        return json({ title: "Course <b>evaluation</b>", questions, scored: true, pass_mark: 75, certification: true });
      }
      assert.deepEqual(value, { action: "submit", answers: [
        { question_id: 1, value: "More workshops" },
        { question_id: 2, value: 0 },
        { question_id: 3, value: 21 },
        { question_id: 4, value: [21, 22] },
        { question_id: 5, value: [{ row_id: 31, option_id: 22 }, { row_id: 32, option_id: 21 }] },
        { question_id: 6, value: { name: "Proposal.PDF", data: pdf.toString("base64") } },
      ] });
      surveySubmissions++;
      if (surveySubmissions === 1) return send(422, "text/plain", "Validation failed");
      return json({ state: "done", scored: true, score: 75, passed: true, certified: true, certificate: "TEST-75" });
    }
    if (url === share + "/action") {
      if (value.action === "preview" && authorization === "Bearer " + uploadToken) return json({ purpose: "upload" });
      if (value.action === "preview" && authorization === "Bearer " + downloadToken) return json({ purpose: "download" });
      if (value.action === "download" && authorization === "Bearer " + downloadToken) {
        return send(200, "application/octet-stream", pdf, { "content-disposition": "attachment; filename*=UTF-8''Surat%20penawaran.pdf" });
      }
      return notFound();
    }
    assert.equal(url, sign + "/action");
    const beforeVerification = ["preview", "request_code", "verify_code"].includes(value.action);
    assert.equal(authorization, "Bearer " + (beforeVerification ? invite : session));
    switch (value.action) {
      case "preview": return json({ status: "verification_required" });
      case "request_code": return json({ status: "code_requested" });
      case "verify_code": return json(value.code === "432109" ? { status: "verified", session } : { status: "invalid_code" });
      case "detail": return json({
        status: completed ? "completed" : "ready",
        request: "Supplier services agreement", recipient: "Test recipient",
        documents: [{ id: 18, name: pdfName, fields }],
      });
      case "source":
      case "download":
        assert.equal(value.document_id, 18);
        return send(200, "application/pdf", pdf);
      case "submit":
        assert.equal(value.consent, true);
        assert.match(value.values.signature, /^data:image\/png;base64,/);
        assert.match(value.values.initials, /^data:image\/png;base64,/);
        assert.match(value.values.stamp, /^data:image\/png;base64,/);
        assert.deepEqual(Object.fromEntries(["note", "date", "checkbox", "selection", "radio"].map(key => [key, value.values[key]])),
          { note: "Approved services", date: "2026-11-30", checkbox: "true", selection: "Second", radio: "Approved" });
        completed = true;
        return json({ status: "signed" });
      case "decline":
        assert.equal(value.reason, "Please revise the terms");
        return json({ status: "declined" });
      default: return notFound();
    }
  } catch (error) {
    errors.push(error.message);
    send(500, "text/plain", "Fixture error");
  }
});

await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
origin = `http://127.0.0.1:${server.address().port}`;
const browser = await chromium.launch({ executablePath: process.env.CHROME_BIN, headless: true });
const evidence = process.env.ERP_PUBLIC_PORTAL_BROWSER_OUTPUT;
if (evidence) await mkdir(evidence, { recursive: true });

async function newPage(width, height, locale = "en-US") {
  const context = await browser.newContext({ viewport: { width, height }, locale, acceptDownloads: true });
  await context.addCookies([{ name: "fixture_cookie", value: "ignored", url: origin }]);
  const page = await context.newPage();
  page.setDefaultTimeout(10_000);
  page.on("pageerror", (error) => errors.push(error.message));
  return page;
}
const button = (page, name) => page.getByRole("button", { name, exact: true });
async function assess(page, name) {
  assert.ok(await page.evaluate(() => document.documentElement.scrollWidth <= innerWidth + 1), "portal fits its viewport");
  await page.evaluate(axe.source);
  const failures = await page.evaluate(async () => (await window.axe.run(document)).violations.map(v => ({
    id: v.id, targets: v.nodes.map(node => node.target),
  })));
  assert.deepEqual(failures, [], `${name} has accessibility violations`);
  if (evidence) await page.screenshot({ path: join(evidence, `${name}.png`), fullPage: true });
}
async function address(page, path, token) {
  await page.goto(origin + path + (token ? "#" + token : ""));
  await page.waitForFunction(() => !location.hash);
  assert.equal(await page.evaluate(() => location.hash), "", "the fragment is cleared after startup");
  assert.equal(await page.evaluate(() => localStorage.length + sessionStorage.length), 0);
}
async function verify(page) {
  await address(page, sign, invite);
  await button(page, "Send code").click();
  const code = page.getByLabel("Verification code");
  await code.fill("000000");
  await button(page, "Verify code").click();
  await page.getByRole("alert").getByText(/code is incorrect/).waitFor();
  await code.fill("432109");
  await code.press("Enter");
  await page.getByRole("heading", { name: "Supplier services agreement", exact: true }).waitFor();
}

try {
  const signer = await newPage(1440, 900);
  await verify(signer);
  await assess(signer, "sign-desktop");
  await button(signer, "Review PDF").click();
  await signer.locator("iframe").waitFor();
  const [sourceDownload] = await Promise.all([
    signer.waitForEvent("download"), signer.getByRole("link", { name: "Download PDF" }).click(),
  ]);
  assert.equal(sourceDownload.suggestedFilename(), pdfName);
  await button(signer, "Hide PDF").click();
  await signer.setViewportSize({ width: 390, height: 844 });
  await assess(signer, "sign-mobile");
  await signer.locator("#language").selectOption("id");
  await button(signer, "Tanda tangani dan kirim").waitFor();
  await signer.locator("#language").selectOption("en");
  await signer.locator("#field-0").fill("Test Recipient");
  await signer.locator("#field-1-mode").selectOption("draw");
  await signer.locator("canvas:visible").scrollIntoViewIfNeeded();
  const pad = await signer.locator("canvas:visible").boundingBox();
  assert.ok(pad);
  await signer.mouse.move(pad.x + 14, pad.y + 24);
  await signer.mouse.down();
  await signer.mouse.move(pad.x + 64, pad.y + 28, { steps: 4 });
  await signer.mouse.up();
  await signer.locator("#field-2").fill("Approved services");
  await signer.locator("#field-3").fill("2026-11-30");
  await signer.locator("#field-4").check();
  await signer.locator("#field-5").selectOption("Second");
  await signer.getByRole("radio", { name: "Approved" }).check();
  const png = Buffer.from("iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mP8/x8AAwMCAO+/G1sAAAAASUVORK5CYII=", "base64");
  await signer.locator("#field-7-file").setInputFiles({ name: "stamp.png", mimeType: "image/png", buffer: png });
  await signer.locator("#consent").check();
  await button(signer, "Sign and submit").click();
  await signer.getByRole("status").getByText(/signature was submitted/).waitFor();
  await button(signer, "Check status").click();
  const [signedDownload] = await Promise.all([
    signer.waitForEvent("download"), button(signer, "Download signed PDF").click(),
  ]);
  assert.equal(signedDownload.suggestedFilename(), pdfName);
  await signer.context().close();

  completed = false;
  const decline = await newPage(390, 844);
  await verify(decline);
  await decline.getByText("Decline request", { exact: true }).click();
  await decline.getByLabel("Reason for declining").fill("Please revise the terms");
  await button(decline, "Confirm decline").click();
  await decline.getByRole("status").getByText(/request was declined/).waitFor();
  await decline.context().close();

  const upload = await newPage(390, 844, "id-ID");
  await address(upload, share, uploadToken);
  await button(upload, "Unggah berkas").waitFor();
  await assess(upload, "share-mobile");
  await upload.getByLabel("Berkas yang akan diunggah").setInputFiles({
    name: uploadName, mimeType: "text/plain", buffer: Buffer.from("Portal upload fixture"),
  });
  await button(upload, "Unggah berkas").click();
  await upload.getByRole("status").getByText("Berkas Anda berhasil diunggah.").waitFor();
  assert.ok(uploaded);
  await upload.context().close();

  const shared = await newPage(1440, 900);
  await address(shared, share, downloadToken);
  await button(shared, "Download file").waitFor();
  await assess(shared, "share-desktop");
  const [sharedDownload] = await Promise.all([
    shared.waitForEvent("download"), button(shared, "Download file").click(),
  ]);
  assert.equal(sharedDownload.suggestedFilename(), "Surat penawaran.pdf");
  await address(shared, share, "c".repeat(64));
  await shared.getByRole("alert").getByText(/link is unavailable/).waitFor();
  assert.ok(await button(shared, "Download file").isHidden());
  await address(shared, sign);
  await shared.getByRole("alert").getByText(/link is unavailable/).waitFor();
  assert.ok(actions.includes("source") && actions.includes("submit") && actions.includes("decline"));

  const respondent = await newPage(360, 800);
  await address(respondent, survey, surveyToken);
  await respondent.getByRole("heading", { name: "Course <b>evaluation</b>" }).waitFor();
  await assess(respondent, "survey-mobile");
  await respondent.getByLabel(/Comments/).fill("More workshops");
  await respondent.getByLabel(/Travel hours/).fill("0");
  await respondent.getByRole("radio", { name: "Online" }).check();
  await respondent.getByLabel("Workshop").selectOption("22");
  await respondent.getByLabel("Discussion").selectOption("21");
  await respondent.getByLabel(/Proposal/).setInputFiles({ name: "Proposal.PDF", mimeType: "application/pdf", buffer: pdf });
  await button(respondent, "Submit answers").click();
  assert.equal(await respondent.evaluate(() => document.activeElement.type), "checkbox");
  await respondent.getByRole("checkbox", { name: "Online" }).check();
  await respondent.getByRole("checkbox", { name: "In person" }).check();
  const supporting = respondent.getByLabel(/Supporting file/);
  await supporting.setInputFiles({ name: "TooLarge.png", mimeType: "image/png", buffer: Buffer.alloc(512 * 1024) });
  await button(respondent, "Submit answers").click();
  await respondent.getByRole("alert").getByText(/combined limit/).waitFor();
  assert.equal(surveySubmissions, 0);
  await supporting.setInputFiles([]);
  await button(respondent, "Submit answers").click();
  await respondent.getByRole("alert").getByText(/Check your answers/).waitFor();
  await respondent.locator("#language").selectOption("id");
  await button(respondent, "Kirim jawaban").click();
  await respondent.getByText("Lulus", { exact: true }).waitFor();
  await respondent.getByText("TEST-75").waitFor();
  assert.equal(surveySubmissions, 2);
  assert.equal(await respondent.locator("form input").count(), 0);
  await assess(respondent, "survey-completed");
  await address(respondent, survey, surveyToken);
  await respondent.getByRole("alert").getByText(/link is unavailable/).waitFor();
  assert.ok(await respondent.locator("form").isHidden());
  await respondent.context().close();

  const anonymous = await newPage(1280, 900);
  await address(anonymous, survey);
  await anonymous.getByRole("alert").getByText(/link is unavailable/).waitFor();
  await address(anonymous, survey, publicToken);
  await button(anonymous, "Submit answers").click();
  await anonymous.getByRole("alert").getByText(/at least one question/).waitFor();
  await anonymous.getByLabel("Workshop").selectOption("21");
  await button(anonymous, "Submit answers").click();
  await anonymous.getByRole("heading", { name: "Thank you for your response." }).waitFor();
  assert.ok(await anonymous.locator("#outcome").isHidden());
  assert.ok(await anonymous.locator("#certificate").isHidden());
  await anonymous.context().close();
  assert.deepEqual(errors, []);
  console.log("PASS public Sign, shared-file and survey portals, capability transport, signing, decline, upload, download, survey answers, mobile reflow and axe");
} finally {
  await browser.close();
  server.close();
}
