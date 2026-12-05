/*! SPDX-License-Identifier: MIT OR Apache-2.0 */
import { readFileSync } from "node:fs";
import { join, dirname } from "node:path";
import { fileURLToPath } from "node:url";
import { expect, test } from "vitest";

const addons = join(dirname(fileURLToPath(import.meta.url)), "../../addons");

function record(file: string, id: string): Element {
  const doc = new DOMParser().parseFromString(readFileSync(join(addons, file), "utf8"), "application/xml");
  expect(doc.querySelector("parsererror")).toBeNull();
  const node = doc.querySelector(`record[id="${id}"]`);
  if (!node) throw new Error(`Missing ${id} in ${file}`);
  return node;
}

test("the ticket form edits named portal contacts through the grant model's views", () => {
  const file = "helpdesk/views/tickets.xml";
  const page = record(file, "view_ticket_form").querySelector('page[name="portal_contacts"]')!;
  expect(page.getAttribute("groups")).toBe("helpdesk.group_helpdesk_manager");
  const field = page.querySelector('field[name="portal_contact_ids"]')!;
  expect(field.children).toHaveLength(0);
  expect(field.getAttribute("invisible")).toBe("not portal_named_only");
  for (const kind of ["list", "form"]) {
    const id = `view_ticket_contact_${kind}`;
    expect(field.getAttribute("context")).toContain(`'${kind}_view_ref':'helpdesk.${id}'`);
    const view = record(file, id);
    expect(view.querySelector('field[name="model"]')?.textContent).toBe("helpdesk.portal.ticket.grant");
    expect(view.querySelector(kind)?.hasAttribute("editable")).toBe(false);
    expect(Array.from(view.querySelectorAll(`${kind} field`), node => node.getAttribute("name"))).toEqual([
      "contact_id", "listed", "can_reply", "can_reopen", "can_rate",
    ]);
  }
});

test("transfers, stock moves and journal entries expose their linked documents only to Accounting", () => {
  const file = "valuation/views/ledger_views.xml";
  for (const [view, parent, action, field, label] of [
    ["stock_transfer_valuation_journals", "stock.view_picking_form", "action_open_valuation_journals", "valuation_journal_count", "Jurnal Valuasi"],
    ["stock_move_valuation_journals", "stock.view_stock_move_form", "action_open_valuation_journals", "valuation_journal_count", "Jurnal Valuasi"],
    ["inventory_journal_sources", "account.view_move_form", "action_open_valued_stock_moves", "valued_stock_move_count", "Mutasi Stok"],
  ] as const) {
    const definition = record(file, view);
    expect(definition.querySelector('[name="inherit_id"]')?.getAttribute("ref")).toBe(parent);
    const button = definition.querySelector(`button.oe_stat_button[name="${action}"]`)!;
    expect(button.getAttribute("groups")).toBe("account.group_account_readonly");
    expect(button.getAttribute("invisible")).toBe(`${field} == 0`);
    expect(button.querySelector(`field[name="${field}"][widget="statinfo"]`)?.getAttribute("string")).toBe(label);
  }
});

test("Cost Distributions opens the evidence list first and preserves the stock and accounting links", () => {
  const file = "valuation/views/ledger_views.xml";
  const action = record(file, "action_distribution");
  expect(action.querySelector('[name="view_mode"]')?.textContent).toBe("list,pivot,graph,form");
  expect(action.querySelector('[name="view_id"]')?.getAttribute("ref")).toBe("distribution_list");
  const list = record(file, "distribution_list").querySelector("list")!;
  expect(Array.from(list.children, field => field.getAttribute("name"))).toEqual([
    "recognition_date", "product_id", "event", "quantity", "value", "currency_id", "move_id", "account_move_id",
  ]);
  const form = record(file, "distribution_form");
  expect(form.querySelector('header button[name="action_open_stock_move"]')?.getAttribute("invisible")).toBe("not move_id");
  expect(form.querySelector('page[name="source"] field[name="move_id"]')?.getAttribute("options")).toBeNull();
  expect(form.querySelector('page[name="journal"] field[name="account_move_id"]')).not.toBeNull();
});

test("a landed valuation adjustment opens its source cost line", () => {
  const file = "stock_landed_costs/views/stock_landed_costs_views.xml";
  const field = record(file, "view_stock_valuation_adjustment_line_form").querySelector('field[name="cost_line_id"]');
  expect(field?.getAttribute("readonly")).toBe("1");
  expect(field?.getAttribute("options")).toBeNull();
});

test("valuation charts use the signed book value and allow opening their contributing records", () => {
  const file = "valuation/views/ledger_views.xml";
  for (const type of ["pivot", "graph"]) {
    const view = record(file, `distribution_${type}`).querySelector(type)!;
    expect(view.getAttribute("disable_linking")).toBeNull();
    expect(view.querySelector('field[type="measure"]')?.getAttribute("name")).toBe("value");
    expect(view.querySelector('field[name="event"]')).not.toBeNull();
    if (type === "pivot") {
      expect(Array.from(view.querySelectorAll('[type="row"]'), field => field.getAttribute("name"))).toEqual(["site_id", "product_id"]);
      expect(view.querySelector('[type="col"]')?.getAttribute("name")).toBe("event");
    } else {
      expect(view.getAttribute("type")).toBe("bar");
    }
  }
  expect(record(file, "action_distribution").querySelector('[name="search_view_id"]')?.getAttribute("ref")).toBe("distribution_search");
  const search = record(file, "distribution_search");
  expect(search.querySelector('filter[name="customer_return"]')?.getAttribute("domain")).toBe("[('event', '=', 'customer_return')]");
  for (const field of ["book_id", "currency_id", "product_id"]) expect(search.querySelector(`search > field[name="${field}"]`)).not.toBeNull();
});

test("Contacts overview counts use the native directory's company and individual filters", () => {
  const contacts = "contacts/views/contacts_views.xml";
  expect(record(contacts, "contacts_overview_action").querySelector('[name="search_view_id"]')?.getAttribute("ref")).toBe("base.partner_search");
  const dashboard = record(contacts, "contacts_overview_list");
  const search = record("base/data/partner_views.xml", "partner_search");
  for (const [filter, value] of [["companies", "True"], ["individuals", "False"]]) {
    expect(dashboard.querySelector(`dashboard > count[filter="${filter}"]`)).not.toBeNull();
    expect(search.querySelector(`filter[name="${filter}"]`)?.getAttribute("domain")).toBe(`[('is_company', '=', ${value})]`);
  }
});

test("Catalog identifies active products without a category and active goods with zero sales price", () => {
  const file = "product/views/product_template_views.xml";
  const overview = record(file, "catalog_overview_list");
  expect(overview.querySelector('count[name="uncategorized"]')?.getAttribute("domain")).toBe("[('active', '=', True), ('categ_id', '=', False)]");
  expect(overview.querySelector('count[name="zero_price"]')?.getAttribute("domain")).toBe("[('active', '=', True), ('type', '=', 'consu'), ('list_price', '=', 0)]");
  expect(record(file, "product_template_action").querySelector('[name="view_id"]')?.getAttribute("ref")).toBe("product_template_tree_view");
});

test("Employees lands on the workforce dashboard and keeps legacy window actions available", () => {
  const file = "hr/views/hr_employee_views.xml";
  const dashboard = record(file, "workforce_overview_action");
  expect(dashboard.getAttribute("model")).toBe("ir.actions.client");
  expect(dashboard.querySelector('[name="tag"]')?.textContent).toBe("hr.workforce_overview");
  for (const id of ["employee_overview_action", "hr_employee_action", "hr_employee_directory_action", "hr_employee_reporting_action"]) {
    expect(record(file, id).getAttribute("model"), id).toBe("ir.actions.act_window");
  }
  const menus = new DOMParser().parseFromString(readFileSync(join(addons, "hr/views/hr_menus.xml"), "utf8"), "application/xml");
  expect(menus.querySelector("#hr_overview_menu")?.getAttribute("name")).toBe("Dashboard");
  expect(menus.querySelector("#hr_overview_menu")?.getAttribute("action")).toBe("workforce_overview_action");
  expect(menus.querySelector("#hr_employee_menu")?.getAttribute("active")).toBe("False");
  expect(menus.querySelector("#hr_directory_menu")?.getAttribute("groups")).toBe("base.group_user");
  expect(menus.querySelector("#hr_reporting_menu")?.getAttribute("groups")).toBe("hr.group_hr_user");
  expect(record(file, "hr_employee_directory_action").querySelector('[name="group_ids"]')).toBeNull();
  for (const id of ["hr_employee_action", "hr_employee_activity_action", "hr_employee_reporting_action"]) {
    expect(record(file, id).querySelector('[name="group_ids"]')?.getAttribute("eval"), id).toContain("hr.group_hr_user");
  }
});

test("Sales Overview opens this month first and offers an all-periods card with its own drill-down", () => {
  const file = "sale/views/sale_analysis_views.xml";
  const menus = new DOMParser().parseFromString(readFileSync(join(addons, "sale/views/sale_menus.xml"), "utf8"), "application/xml");
  const choices = [...menus.querySelectorAll("#menu_sale_teams_dashboard > menuitem")];
  expect(choices.map(choice => choice.getAttribute("name"))).toEqual(["This Month", "All Periods"]);
  for (const [index, choice] of choices.entries()) {
    const action = record(file, choice.getAttribute("action")!);
    expect(action.querySelector('[name="name"]')!.textContent).toContain(choice.getAttribute("name"));
    const viewId = action.querySelector('[name="view_id"]')!.getAttribute("ref")!;
    const board = record(file, viewId).querySelector("kanban")!;
    expect(board.getAttribute("can_open")).toBe("0");
    const field = index === 0 ? "sale_dashboard_card" : "sale_dashboard_all_periods_card";
    expect(board.querySelector(`field[name="${field}"][widget="dashboard_card"]`)).not.toBeNull();
  }
});

test("Sales and Purchase worklists use visible search defaults that leave every state accessible when cleared", () => {
  const sale = "sale/views/sale_order_views.xml";
  const purchase = "purchase/views/purchase_views.xml";
  for (const [file, id, search, filter, states] of [
    [sale, "action_quotations", "view_sales_order_filter", "draft", "[('state', 'in', ('draft', 'sent'))]"],
    [sale, "action_orders", "view_sales_order_filter", "sales", "[('state', '=', 'sale')]"],
    [purchase, "purchase_rfq", "purchase_order_search", "open_rfq", "[('state', 'in', ['draft', 'sent', 'to approve'])]"],
  ] as const) {
    const action = record(file, id);
    expect(action.querySelector('[name="domain"]'), id).toBeNull();
    expect(action.querySelector('[name="context"]')?.textContent).toBe(`{'search_default_${filter}': 1}`);
    expect(action.querySelector('[name="search_view_id"]')?.getAttribute("ref")).toBe(search);
    expect(record(file, search).querySelector(`filter[name="${filter}"]`)?.getAttribute("domain")).toBe(states);
  }
});

test("Purchase Overview shows a cross-stage follow-up queue while RFQs open a dedicated worklist", () => {
  const file = "purchase/views/purchase_views.xml";
  const action = record(file, "purchase_overview_action");
  expect(action.querySelector('[name="domain"]')).toBeNull();
  expect(action.querySelector('[name="context"]')?.textContent).toBe("{'search_default_needs_follow_up': 1}");
  expect(action.querySelector('[name="view_id"]')?.getAttribute("ref")).toBe("purchase_overview_list");
  const dashboard = record(file, "purchase_overview_list");
  expect(Array.from(dashboard.querySelectorAll("dashboard > count"), item => item.getAttribute("filter"))).toEqual(["draft", "sent", "to_approve", "waiting_bills"]);
  const filter = record(file, "purchase_order_search").querySelector('filter[name="needs_follow_up"]');
  expect(filter?.getAttribute("domain")).toBe("['|', ('state', 'in', ['draft', 'sent', 'to approve']), '&', ('state', '=', 'purchase'), ('invoice_status', '=', 'to invoice')]");
  expect(record(file, "purchase_order_list").querySelector("dashboard")).toBeNull();
});
