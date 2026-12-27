/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
// Exercise an installed Helpdesk on a disposable loopback database. Reads
// {origin,login,password,disposable:true} on stdin and provisions separate browser accounts.
import assert from "node:assert/strict";
import { randomBytes, randomUUID } from "node:crypto";
import { chromium } from "playwright";

let input = "";
for await (const part of process.stdin) input += part;
const { origin, login, password, disposable } = JSON.parse(input);
const url = new URL(origin);
assert.equal(disposable, true, "This test creates disposable ERP records.");
assert.ok(["localhost", "127.0.0.1", "[::1]"].includes(url.hostname) && url.origin === origin, "Use a loopback test origin.");
const browser = await chromium.launch({ headless: true, executablePath: process.env.CHROME_BIN ??
  (process.platform === "darwin" ? "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome" : "/usr/bin/google-chrome") });
const suffix = randomUUID().slice(0, 8);
const userSecret = randomBytes(32).toString("base64url");

async function signIn(loginName, secret, portal) {
  const page = await browser.newPage();
  page.setDefaultTimeout(25_000);
  await page.goto(origin + "/erp/login");
  await page.locator('input[name="login"]').fill(loginName);
  try { await page.locator('input[name="password"]').fill(secret); }
  catch { throw new Error("Password field unavailable."); }
  await page.getByRole("button", { name: "Sign in", exact: true }).click();
  if (portal) {
    await page.getByRole("tab", { name: "My Support Tickets", exact: true }).click();
    await page.getByRole("heading", { name: "My support tickets", exact: true }).waitFor();
  } else await page.locator(".user-button").waitFor();
  return page;
}

async function rpc(page, model, method, args) {
  // As with client RPC, use a same-origin fetch in the authenticated browser.
  const result = await page.evaluate(async ({model,method,args}) => {
    const response = await fetch("/erp/json/2/" + model + "/" + method, {
      method: "POST", headers: { "Content-Type": "application/json" }, body: JSON.stringify(args)
    });
    if (response.ok) return { status: response.status, result: await response.json() };
    const error = response.headers.get("content-type")?.includes("json") ? await response.json() : {};
    return { status: response.status, message: typeof error.message === "string" ? error.message : "" };
  }, {model,method,args});
  if (result.status !== 200) throw new Error(model + "." + method + " returned HTTP " + result.status + " " + result.message);
  return result.result;
}
async function xid(admin, module, name) {
  const rows = await rpc(admin, "ir.model.data", "search_read", { domain: [["module","=",module],["name","=",name]], fields:["res_id"], limit:1 });
  assert.equal(rows.length,1, "Missing " + module + "." + name);
  return rows[0].res_id;
}
async function create(admin, model, values) {
  const ids = await rpc(admin, model, "create", { vals_list: [values] });
  assert.ok(Array.isArray(ids) && ids.length === 1 && Number.isSafeInteger(ids[0]), "Missing new " + model);
  return ids[0];
}
async function account(admin, company, org, group, role) {
  const name = "hd-" + role + "-" + suffix;
  const contact = await create(admin, "res.partner", {name,parent_id:org,company_id:company});
  const uid = await create(admin, "res.users", {name,login:name,password:userSecret,company_id:company,
    company_ids:[[6,0,[company]]],group_ids:[[6,0,[group]]],partner_id:contact,lang:"en_US",tz:"Asia/Jakarta"});
  return { name, contact, uid };
}
const button = (page, name) => page.getByRole("button",{name,exact:true});
let stage = "signing in to the disposable database";
try {
  const admin = await signIn(login, password, false);
  stage = "provisioning the test company, customer organization and roles";
  const [company, portal, agentGroup, ticketAction, boardAction, team] = await Promise.all([
    xid(admin,"base","main_company"), xid(admin,"base","group_portal"), xid(admin,"helpdesk","group_helpdesk_agent"),
    xid(admin,"helpdesk","action_tickets"), xid(admin,"helpdesk","action_board"), xid(admin,"helpdesk","team_support"),
  ]);
  const org = await create(admin,"res.partner",{name:"Helpdesk browser client " + suffix,company_id:company});
  const reporter = await account(admin,company,org,portal,"reporter");
  const pic = await account(admin,company,org,portal,"supervisor");
  const agent = await account(admin,company,org,agentGroup,"agent");
  const grant = await create(admin,"helpdesk.portal.grant",{contact_id:pic.contact,organization_id:org,company_id:company});
  await rpc(admin,"helpdesk.team","write",{ids:[team],vals:{member_ids:[[4,agent.uid]]}});
  stage = "opening the reporter portal";
  const customer = await signIn(reporter.name,userSecret,true);
  await button(customer,"New ticket").click();
  const title = "Browser delivery " + suffix;
  await customer.getByLabel("Subject",{exact:true}).fill(title);
  await customer.getByLabel("Description",{exact:true}).fill("The delivered replacement is damaged.");
  const saved = customer.waitForResponse(r => r.url().endsWith("/helpdesk.ticket/portal_create"));
  await button(customer,"Submit ticket").click();
  const savedResponse = await saved;
  assert.equal(savedResponse.status(),200,"portal_create failed");
  const ticket = await savedResponse.json();
  await customer.getByRole("heading",{name:title}).waitFor();
  await customer.getByText("Next update",{exact:true}).waitFor();
  stage = "submitting the reporter's attachment";
  await customer.getByLabel("Message",{exact:true}).fill("Photo transcript attached.");
  await customer.locator('input[type="file"]').setInputFiles({ name:"transcript.txt", mimeType:"text/plain", buffer:Buffer.from("Public evidence") });
  await button(customer,"Send reply").click();
  await button(customer,"transcript.txt").waitFor();
  stage = "reviewing organization tickets as the customer's supervisor";
  const supervisor = await signIn(pic.name,userSecret,true);
  await supervisor.getByRole("button",{name:new RegExp(ticket.reference)}).click();
  await supervisor.getByText("Photo transcript attached.",{exact:true}).waitFor();
  assert.equal(await supervisor.locator("textarea").count(),0);
  const downloaded = supervisor.waitForEvent("download");
  await button(supervisor,"transcript.txt").click();
  const attachment = await downloaded;
  assert.equal(attachment.suggestedFilename(), "transcript.txt");
  const chunks = [];
  for await (const chunk of await attachment.createReadStream()) chunks.push(chunk);
  assert.equal(Buffer.concat(chunks).toString(), "Public evidence");
  stage = "replying as an agent on the actual ticket form";
  const support = await signIn(agent.name,userSecret,false);
  const formUrl = origin + "/erp/action-" + ticketAction + "?id=" + ticket.id + "&view_type=form";
  await support.goto(formUrl);
  const publicReply = button(support, "Reply to customer");
  try { await publicReply.waitFor(); }
  catch {
    const visible = (await support.locator("body").innerText()).slice(0, 1200);
    throw new Error("Ticket form could not be opened. " + visible);
  }
  await publicReply.click();
  const composer = support.locator(".helpdesk-portal form").filter({
    has: support.getByRole("heading", { name: "Reply to customer", exact: true }),
  });
  await composer.getByLabel("Message", { exact: true }).fill("A replacement is on its way.");
  const posted = support.waitForResponse(r => r.url().endsWith("/helpdesk.ticket/agent_reply"));
  await composer.getByRole("button", { name: "Send reply", exact: true }).click();
  const response = await posted;
  if (!response.ok()) {
    const failure = await response.json();
    throw new Error("Publishing the agent reply returned HTTP " + response.status() + " " + (failure.message ?? ""));
  }
  await support.getByText("A replacement is on its way.",{exact:true}).waitFor();
  stage = "opening the support queue and ticket board";
  await support.goto(origin + "/erp/action-" + ticketAction + "?view_type=list");
  await support.getByRole("row").filter({ has: support.getByText(title, { exact: true }) }).waitFor();
  await support.goto(origin + "/erp/action-" + boardAction + "?view_type=kanban");
  await support.getByText(title, { exact: true }).waitFor();
  stage = "resolving and rating the ticket";
  await support.goto(formUrl);
  const resolving = support.waitForResponse(r => r.url().endsWith("/helpdesk.ticket/action_resolve"));
  await button(support,"Resolve").click();
  const resolved = await resolving;
  if (!resolved.ok()) throw new Error("Resolve returned HTTP " + resolved.status() + " " + (await resolved.json()).message);
  await button(support,"Reopen").waitFor();
  await customer.reload();
  await customer.getByText("A replacement is on its way.",{exact:true}).waitFor();
  const rating = customer.locator(".helpdesk-portal form").filter({
    has: customer.getByRole("heading", { name: "Rate the resolution", exact: true }),
  });
  try { await rating.getByRole("combobox").selectOption("4"); }
  catch {
    throw new Error("Resolution rating was unavailable. " + (await customer.locator("body").innerText()).slice(-1400));
  }
  const rated = customer.waitForResponse(r=>r.url().endsWith("/helpdesk.ticket/portal_rate"));
  await button(customer,"Save rating").click();
  assert.equal((await (await rated).json()).rating,4);
  await button(customer,"Reopen ticket").click();
  await customer.getByRole("heading",{name:"Reply to support"}).waitFor();
  stage = "revoking the supervisor mandate";
  await rpc(admin,"helpdesk.portal.grant","unlink",{ids:[grant]});
  await supervisor.reload();
  await supervisor.getByText("This ticket is unavailable.",{exact:true}).waitFor();
  await button(supervisor,"Back to tickets").click();
  await supervisor.getByText("You have no support tickets.",{exact:true}).waitFor();
  console.log("Installed Helpdesk passed in four Chrome sessions: reporter, customer supervisor, support agent and administrator.");
} catch (error) {
  console.error("Helpdesk browser check failed while " + stage + ".");
  // Avoid dumping browser request arguments or any credentials.
  if (error instanceof Error) console.error(error.message.replaceAll(userSecret,"[redacted]").replaceAll(password,"[redacted]"));
  process.exitCode = 1;
} finally { await browser.close(); }
