// SPDX-License-Identifier: MIT OR Apache-2.0
//! Budgets see purchase orders and requests before their bills: with the account that the bill will
//! use, also from before the budget was approved, and in the budget year of the request.
use super::purchase_budget_billing::{document, set_finance_features};
use super::{create, installed, run};
use erp_sdk::prelude::*;
use erp_sdk::{Context, SUPERUSER_ID};

fn d(year: i32, month: u32, day: u32) -> Date {
    Date::from_ymd(year, month, day).unwrap()
}

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

fn number(value: i64) -> Cell {
    Cell::Decimal(value.into())
}

/// One company with two cost centers, a hard-stop budget profile and services that a bill posts to
/// the account of their category, of the product itself, or outside every budget.
struct Shop {
    company: i64,
    vendor: i64,
    profile: i64,
    /// Category account 6100.
    consulting: i64,
    /// Own account 6200, in the account group.
    printing: i64,
    /// Own account 6900.
    travel: i64,
    /// Own account 1700, a fixed asset.
    machine: i64,
    group: i64,
    expense: i64,
    centers: [i64; 2],
    buyer: i64,
    accountant: i64,
}

impl Shop {
    fn env(&self, tx: &Transaction) -> Env {
        tx.env().with_company(self.company).unwrap()
    }

    fn record(&self, tx: &Transaction, model: &str, id: i64) -> Records {
        self.env(tx).records(model).unwrap().browse([id]).unwrap()
    }
}

async fn external(tx: &mut Transaction, module: &str, name: &str) -> i64 {
    tx.query(
        "SELECT res_id::int8 FROM ir_model_data WHERE module=$1 AND name=$2",
        &[&module, &name],
    )
    .await
    .unwrap()[0]
        .get(0)
}

async fn shop(tx: &mut Transaction) -> Shop {
    set_finance_features(tx, true).await;
    let company = external(tx, "base", "main_company").await;
    let unit = external(tx, "uom", "product_uom_unit").await;
    let env = tx.env().with_company(company).unwrap();
    let mut accounts = Vec::new();
    for (code, kind) in [
        ("BC2100", "liability_payable"),
        ("BC6100", "expense"),
        ("BC6200", "expense"),
        ("BC6900", "expense"),
        ("BC1700", "asset_fixed"),
    ] {
        let vals = RawVals::new()
            .set_cell("name", text(code))
            .set_cell("code", text(code))
            .set_cell("account_type", text(kind));
        accounts.push(create(tx, &env, "account.account", vals).await.ids()[0]);
    }
    let journal = RawVals::new()
        .set_cell("name", text("Budgeted bills"))
        .set_cell("code", text("BCB"))
        .set_cell("type", text("purchase"))
        .set_cell("company_id", Cell::Id(company))
        .set_cell("default_account_id", Cell::Id(accounts[3]));
    create(tx, &env, "account.journal", journal).await;
    env.records("res.company")
        .unwrap()
        .browse([company])
        .unwrap()
        .write(
            tx,
            RawVals::new()
                .set_cell("allow_posted_reset", Cell::Bool(true))
                .set_cell("tz", text("Asia/Jakarta")),
        )
        .await
        .unwrap();
    let parent = create(
        tx,
        &env,
        "product.category",
        RawVals::new()
            .set_cell("name", text("Bought services"))
            .set_cell("property_account_expense_categ_id", Cell::Id(accounts[1])),
    )
    .await
    .ids()[0];
    let category = create(
        tx,
        &env,
        "product.category",
        RawVals::new()
            .set_cell("name", text("Advice"))
            .set_cell("parent_id", Cell::Id(parent)),
    )
    .await
    .ids()[0];
    let mut products = Vec::new();
    for (name, account) in [
        ("Consulting", None),
        ("Printing", Some(accounts[2])),
        ("Travel", Some(accounts[3])),
        ("Machine", Some(accounts[4])),
    ] {
        let mut vals = RawVals::new()
            .set_cell("name", text(name))
            .set_cell("type", text("service"))
            .set_cell("categ_id", Cell::Id(category))
            .set_cell("uom_id", Cell::Id(unit));
        if let Some(account) = account {
            vals = vals.set_cell("property_account_expense_id", Cell::Id(account));
        }
        products.push(create(tx, &env, "product.product", vals).await.ids()[0]);
    }
    let vendor = create(
        tx,
        &env,
        "res.partner",
        RawVals::new().set_cell("name", text("Budget vendor")),
    )
    .await
    .ids()[0];
    let plan = create(
        tx,
        &env,
        "account.analytic.plan",
        RawVals::new().set_cell("name", text("Departments")),
    )
    .await
    .ids()[0];
    let mut centers = [0; 2];
    for (slot, code) in centers.iter_mut().zip(["BC-IT", "BC-HR"]) {
        let vals = RawVals::new()
            .set_cell("name", text(code))
            .set_cell("code", text(code))
            .set_cell("plan_id", Cell::Id(plan))
            .set_cell("company_id", Cell::Id(company));
        *slot = create(tx, &env, "account.analytic.account", vals)
            .await
            .ids()[0];
    }
    let profile = create(
        tx,
        &env,
        "account.budget.profile",
        RawVals::new()
            .set_cell("name", text("Strict"))
            .set_cell("code", text("BCSTOP"))
            .set_cell("avc_mode", text("hard_stop"))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await
    .ids()[0];
    let group = create(
        tx,
        &env,
        "account.budget.account.group",
        RawVals::new()
            .set_cell("name", text("Office costs"))
            .set_cell("company_id", Cell::Id(company))
            .set_commands(
                "account_ids",
                [Command::set([RecId::from_real(accounts[2]).unwrap()])],
            ),
    )
    .await
    .ids()[0];
    let mut users = Vec::new();
    for (login, module, role) in [
        ("budget-buyer", "purchase", "group_purchase_user"),
        ("budget-accountant", "account", "group_account_manager"),
    ] {
        let role = external(tx, module, role).await;
        let vals = RawVals::new()
            .set_cell("name", text(login))
            .set_cell("login", text(login))
            .set_cell("company_id", Cell::Id(company))
            .set_commands(
                "company_ids",
                [Command::set([RecId::from_real(company).unwrap()])],
            )
            .set_commands(
                "group_ids",
                [Command::set([RecId::from_real(role).unwrap()])],
            );
        users.push(create(tx, &env, "res.users", vals).await.ids()[0]);
    }
    Shop {
        company,
        vendor,
        profile,
        consulting: products[0],
        printing: products[1],
        travel: products[2],
        machine: products[3],
        group,
        expense: accounts[1],
        centers,
        buyer: users[0],
        accountant: users[1],
    }
}

/// A draft budget and its lines: the fields that narrow each line, and its amount.
async fn budget(
    tx: &mut Transaction,
    shop: &Shop,
    (from, to): (Date, Date),
    lines: &[(&[(&'static str, i64)], i64)],
) -> (Records, Vec<i64>) {
    let env = shop.env(tx);
    let head = RawVals::new()
        .set_cell("name", text(&format!("Budget {from}")))
        .set_cell("company_id", Cell::Id(shop.company))
        .set_cell("profile_id", Cell::Id(shop.profile))
        .set_cell("date_from", Cell::Date(from))
        .set_cell("date_to", Cell::Date(to));
    let head = create(tx, &env, "account.budget", head).await;
    let mut ids = Vec::new();
    for (scope, amount) in lines {
        let mut vals = RawVals::new()
            .set_cell("name", text("Limit"))
            .set_cell("budget_id", Cell::Id(head.ids()[0]))
            .set_cell("date_from", Cell::Date(from))
            .set_cell("date_to", Cell::Date(to))
            .set_cell("planned_amount", number(*amount));
        for &(field, id) in *scope {
            vals = vals.set_cell(field, Cell::Id(id));
        }
        ids.push(create(tx, &env, "account.budget.line", vals).await.ids()[0]);
    }
    (head, ids)
}

async fn order(
    tx: &mut Transaction,
    shop: &Shop,
    product: i64,
    (quantity, price): (i64, i64),
    center: i64,
    deadline: Option<DateTime>,
) -> Records {
    let env = shop.env(tx);
    let mut head = RawVals::new().set_cell("partner_id", Cell::Id(shop.vendor));
    if let Some(at) = deadline {
        head = head.set_cell("date_order", Cell::DateTime(at));
    }
    let order = create(tx, &env, "purchase.order", head).await;
    let line = RawVals::new()
        .set_cell("order_id", Cell::Id(order.ids()[0]))
        .set_cell("product_id", Cell::Id(product))
        .set_cell("product_qty", number(quantity))
        .set_cell("price_unit", number(price))
        .set_cell("analytic_account_id", Cell::Id(center));
    create(tx, &env, "purchase.order.line", line).await;
    order
}

/// A submitted request of one item, for a date and maybe a selected budget line.
async fn request(
    tx: &mut Transaction,
    shop: &Shop,
    product: i64,
    (quantity, price): (i64, i64),
    center: Option<i64>,
    date: Date,
    line: Option<i64>,
) -> Records {
    let env = shop.env(tx);
    let head = RawVals::new()
        .set_cell("vendor_id", Cell::Id(shop.vendor))
        .set_cell("date", Cell::Date(date));
    let request = create(tx, &env, "purchase.request", head).await;
    let item = RawVals::new()
        .set_cell("request_id", Cell::Id(request.ids()[0]))
        .set_cell("product_id", Cell::Id(product))
        .set_cell("product_qty", number(quantity))
        .set_cell("price_unit", number(price))
        .set_cell("analytic_account_id", center.map_or(Cell::Null, Cell::Id))
        .set_cell("budget_line_id", line.map_or(Cell::Null, Cell::Id));
    create(tx, &env, "purchase.request.line", item).await;
    call(tx, &request, "action_submit").await.unwrap();
    request
}

/// Carry `amount` and everything open to the matching line in `target`.
async fn carry(
    tx: &mut Transaction,
    shop: &Shop,
    (source, line): (&Records, i64),
    target: &Records,
    amount: i64,
) -> i64 {
    let vals = RawVals::new()
        .set_cell("name", text("Year end"))
        .set_cell("budget_id", Cell::Id(source.ids()[0]))
        .set_cell("target_budget_id", Cell::Id(target.ids()[0]))
        .set_cell("amendment_type", text("carryforward"))
        .set_cell("date", Cell::Date(d(2026, 12, 31)))
        .set_commands(
            "line_ids",
            [Command::create(
                RawVals::new()
                    .set_cell("budget_line_id", Cell::Id(line))
                    .set_cell("amount", number(amount)),
            )],
        );
    let carry = create(tx, &shop.env(tx), "account.budget.amendment", vals).await;
    call(tx, &carry, "action_approve").await.unwrap();
    tx.query(
        "SELECT l.id::int8 FROM account_budget_line l JOIN account_budget_line src ON src.id=$2
         WHERE l.budget_id=$1 AND l.analytic_account_id=src.analytic_account_id
           AND l.account_id IS NOT DISTINCT FROM src.account_id",
        &[&target.ids()[0], &line],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// Change the quantity of a one-item order.
async fn reorder(tx: &mut Transaction, order: &Records, quantity: i64) -> Result<()> {
    let line = order.related(tx, "order_line").await?;
    tx.savepoint(async |tx| {
        line.write(tx, RawVals::new().set_cell("product_qty", number(quantity)))
            .await
    })
    .await
}

async fn call(tx: &mut Transaction, records: &Records, method: &'static str) -> Result<()> {
    tx.savepoint(async |tx| records.call::<(), ()>(tx, method, ()).await)
        .await
}

async fn approve(tx: &mut Transaction, request: &Records) -> Result<()> {
    tx.savepoint(async |tx| request.call::<(), Value>(tx, "action_approve", ()).await)
        .await
        .map(drop)
}

/// The quotation of everything that `request` still needs.
async fn quote(tx: &mut Transaction, request: &Records) -> Records {
    let wizard = document(tx, request, "action_create_rfq", "purchase.request.rfq").await;
    document(tx, &wizard, "action_confirm", "purchase.order").await
}

/// Reserved, committed and actual amount of a budget line.
async fn stages(tx: &mut Transaction, line: i64) -> (Decimal, Decimal, Decimal) {
    let rows = tx
        .query(
            "SELECT reserved_amount,committed_amount,practical_amount FROM account_budget_line WHERE id=$1",
            &[&line],
        )
        .await
        .unwrap();
    (rows[0].get(0), rows[0].get(1), rows[0].get(2))
}

fn amounts(reserved: i64, committed: i64, actual: i64) -> (Decimal, Decimal, Decimal) {
    (reserved.into(), committed.into(), actual.into())
}

/// Status, open and billed amount of the commitment of a one-item order.
async fn commitment(tx: &mut Transaction, order: &Records) -> Vec<(String, Decimal, Decimal)> {
    tx.query(
        "SELECT c.state::text,c.open_amount,c.liquidated_amount FROM account_budget_commitment c
         JOIN purchase_order_line l ON l.id=c.source_id WHERE l.order_id=$1 AND c.state<>'cancelled' ORDER BY c.id",
        &[&order.ids()[0]],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1), row.get(2)))
    .collect()
}

/// Bill an order for `quantity` at `price` and post the bill.
async fn bill(tx: &mut Transaction, order: &Records, quantity: i64, price: i64) -> Records {
    let bill = document(tx, order, "action_create_vendor_bill", "account.move").await;
    let item: i64 = tx
        .query(
            "SELECT bill_line_id::int8 FROM purchase_direct_bill_line WHERE bill_id=$1",
            &[&bill.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    let today = tx.env().context_today().unwrap();
    order
        .env()
        .records("account.move.line")
        .unwrap()
        .browse([item])
        .unwrap()
        .write(
            tx,
            RawVals::new()
                .set_cell("quantity", number(quantity))
                .set_cell("price_unit", number(price)),
        )
        .await
        .unwrap();
    bill.write(
        tx,
        RawVals::new().set_cell("invoice_date", Cell::Date(today)),
    )
    .await
    .unwrap();
    call(tx, &bill, "action_post").await.unwrap();
    bill
}

const ALWAYS: (i32, i32) = (2000, 2099);

fn always() -> (Date, Date) {
    (d(ALWAYS.0, 1, 1), d(ALWAYS.1, 12, 31))
}

#[test]
fn orders_and_requests_use_the_budget_of_the_account_that_their_bill_will_use() {
    run(async {
        let (_db, orm, _) = installed().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let shop = shop(&mut tx).await;
        let [it, hr] = shop.centers;
        let (head, lines) = budget(
            &mut tx,
            &shop,
            always(),
            &[
                (
                    &[("account_id", shop.expense), ("analytic_account_id", it)],
                    1000,
                ),
                (&[("account_group_id", shop.group)], 20000),
                (&[("analytic_account_id", hr)], 5000),
            ],
        )
        .await;
        let [services, office, operating] = lines[..] else {
            panic!("three lines")
        };
        call(&mut tx, &head, "action_budget_validate")
            .await
            .unwrap();

        // an order without a request, confirmed by somebody without accounting rights
        let first = order(&mut tx, &shop, shop.consulting, (1, 600), it, None).await;
        call(&mut tx, &first.with_user(shop.buyer), "button_confirm")
            .await
            .unwrap();
        assert_eq!(stages(&mut tx, services).await, amounts(0, 600, 0));
        let second = order(&mut tx, &shop, shop.consulting, (1, 500), it, None).await;
        let refused = call(&mut tx, &second, "button_confirm").await.unwrap_err();
        assert!(
            refused
                .message()
                .contains("Budget Availability Control exceeded"),
            "{refused}"
        );
        assert_eq!(stages(&mut tx, services).await, amounts(0, 600, 0));
        // the next quotation of this vendor would otherwise join this one
        call(&mut tx, &second, "button_cancel").await.unwrap();
        bill(&mut tx, &first, 1, 600).await;
        assert_eq!(stages(&mut tx, services).await, amounts(0, 0, 600));

        // a request that selects a pooled line of an account group
        let date = d(2026, 6, 15);
        let pooled = request(
            &mut tx,
            &shop,
            shop.printing,
            (10, 10),
            None,
            date,
            Some(office),
        )
        .await;
        approve(&mut tx, &pooled).await.unwrap();
        assert_eq!(stages(&mut tx, office).await, amounts(100, 0, 0));
        let ordered = quote(&mut tx, &pooled).await;
        call(&mut tx, &ordered, "button_confirm").await.unwrap();
        assert_eq!(stages(&mut tx, office).await, amounts(0, 100, 0));
        let outside = request(
            &mut tx,
            &shop,
            shop.travel,
            (1, 10),
            None,
            date,
            Some(office),
        )
        .await;
        let refused = approve(&mut tx, &outside).await.unwrap_err();
        for part in ["did not reserve funds", "Travel", "BC6900", "Office costs"] {
            assert!(refused.message().contains(part), "{part}: {refused}");
        }

        // an asset is no operating expense, neither in the check nor in the actual amount
        let machine = order(&mut tx, &shop, shop.machine, (1, 9000), hr, None).await;
        call(&mut tx, &machine, "button_confirm").await.unwrap();
        assert!(commitment(&mut tx, &machine).await.is_empty());
        bill(&mut tx, &machine, 1, 9000).await;
        assert_eq!(stages(&mut tx, operating).await, amounts(0, 0, 0));
        let asset = request(
            &mut tx,
            &shop,
            shop.machine,
            (1, 10),
            Some(hr),
            date,
            Some(operating),
        )
        .await;
        let refused = approve(&mut tx, &asset).await.unwrap_err();
        assert!(refused.message().contains("only expenses"), "{refused}");

        // the whole quantity billed at a lower price leaves nothing to bill
        let cheap = order(&mut tx, &shop, shop.printing, (10, 1000), it, None).await;
        call(&mut tx, &cheap, "button_confirm").await.unwrap();
        assert_eq!(stages(&mut tx, office).await, amounts(0, 10100, 0));
        let billed = bill(&mut tx, &cheap, 10, 950).await;
        assert_eq!(stages(&mut tx, office).await, amounts(0, 100, 9500));
        let row = |state: &str, open: i64, billed: i64| {
            vec![(state.to_owned(), Decimal::from(open), Decimal::from(billed))]
        };
        assert_eq!(commitment(&mut tx, &cheap).await, row("closed", 0, 9500));
        let Value::Map(action) = billed
            .call::<(), Value>(&mut tx, "action_reverse", ())
            .await
            .unwrap()
        else {
            panic!("expected the credit note")
        };
        let Some(Value::Int(credit)) = action.get("res_id") else {
            panic!("expected the credit note")
        };
        let credit = shop.record(&tx, "account.move", *credit);
        let item: i64 = tx
            .query(
                "SELECT id::int8 FROM account_move_line WHERE move_id=$1 AND display_type='product'",
                &[&credit.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get(0);
        shop.record(&tx, "account.move.line", item)
            .write(&mut tx, RawVals::new().set_cell("quantity", number(4)))
            .await
            .unwrap();
        call(&mut tx, &credit, "action_post").await.unwrap();
        assert_eq!(
            commitment(&mut tx, &cheap).await,
            row("partially_billed", 4300, 5700)
        );
        assert_eq!(stages(&mut tx, office).await, amounts(0, 4400, 5700));
        call(&mut tx, &credit, "button_draft").await.unwrap();
        assert_eq!(commitment(&mut tx, &cheap).await, row("closed", 0, 9500));
        assert_eq!(stages(&mut tx, office).await, amounts(0, 100, 9500));

        // a confirmed order can still change after its product went to an account outside the group
        shop.record(&tx, "product.product", shop.printing)
            .write(
                &mut tx,
                RawVals::new().set_cell("property_account_expense_id", Cell::Id(shop.expense)),
            )
            .await
            .unwrap();
        reorder(&mut tx, &ordered, 8).await.unwrap();
        assert!(commitment(&mut tx, &ordered).await.is_empty());
        assert_eq!(stages(&mut tx, office).await, amounts(0, 0, 9500));

        // a cancelled budget holds no order: the one that replaced it decides on a raise
        call(&mut tx, &head, "action_budget_cancel").await.unwrap();
        let limit: [(&[(&'static str, i64)], i64); 1] = [(
            &[("account_id", shop.expense), ("analytic_account_id", it)],
            5000,
        )];
        let (second, lines) = budget(&mut tx, &shop, always(), &limit).await;
        let replaced = lines[0];
        call(&mut tx, &second, "action_budget_validate")
            .await
            .unwrap();
        assert_eq!(stages(&mut tx, replaced).await, amounts(0, 0, 600));
        reorder(&mut tx, &first, 2).await.unwrap();
        assert_eq!(
            commitment(&mut tx, &first).await,
            row("partially_billed", 600, 600)
        );
        assert_eq!(stages(&mut tx, replaced).await, amounts(0, 600, 600));
        assert_eq!(stages(&mut tx, services).await, amounts(0, 0, 600));

        // the same when the order was carried into the budget that is cancelled
        let later = (d(ALWAYS.1 + 1, 1, 1), d(ALWAYS.1 + 1, 12, 31));
        let (third, _) = budget(&mut tx, &shop, later, &[]).await;
        let carried = carry(&mut tx, &shop, (&second, replaced), &third, 1).await;
        // The old-year invoice stays in the old year. Only the open amount moves.
        assert_eq!(stages(&mut tx, carried).await, amounts(0, 600, 0));
        bill(&mut tx, &first, 1, 600).await;
        call(&mut tx, &third, "action_budget_cancel").await.unwrap();
        reorder(&mut tx, &first, 3).await.unwrap();
        assert_eq!(
            commitment(&mut tx, &first).await,
            row("partially_billed", 600, 1200)
        );
        assert_eq!(stages(&mut tx, replaced).await, amounts(0, 600, 1200));
        assert_eq!(stages(&mut tx, carried).await, amounts(0, 0, 0));
        tx.rollback().await.unwrap();
    });
}

#[test]
fn an_order_uses_the_budget_year_of_its_request_and_the_calendar_day_of_the_company() {
    run(async {
        let (_db, orm, _) = installed().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let shop = shop(&mut tx).await;
        let [it, hr] = shop.centers;
        let scope: [(&[(&'static str, i64)], i64); 2] = [
            (&[("analytic_account_id", it)], 500),
            (&[("analytic_account_id", hr)], 500),
        ];
        let (old, old_lines) =
            budget(&mut tx, &shop, (d(2026, 1, 1), d(2026, 12, 31)), &scope).await;
        let (new, new_lines) =
            budget(&mut tx, &shop, (d(2027, 1, 1), d(2027, 12, 31)), &scope).await;
        for head in [&old, &new] {
            call(&mut tx, head, "action_budget_validate").await.unwrap();
        }
        let december = d(2026, 12, 10);
        let mut requests = Vec::new();
        for (center, line, terms) in [
            (it, old_lines[0], (5, 40)),
            (hr, old_lines[1], (2, 50)),
            (hr, old_lines[1], (1, 20)),
        ] {
            let request = request(
                &mut tx,
                &shop,
                shop.consulting,
                terms,
                Some(center),
                december,
                Some(line),
            )
            .await;
            approve(&mut tx, &request).await.unwrap();
            requests.push(request);
        }
        assert_eq!(stages(&mut tx, old_lines[0]).await, amounts(200, 0, 0));
        assert_eq!(stages(&mut tx, old_lines[1]).await, amounts(120, 0, 0));
        let carried = carry(&mut tx, &shop, (&old, old_lines[0]), &new, 0).await;
        assert_eq!(carried, new_lines[0]);
        let target = shop.record(&tx, "account.budget.line", carried);
        assert_eq!(new.related(&mut tx, "line_ids").await.unwrap().len(), 2);
        assert_eq!(
            target.cell(&mut tx, "original_amount").await.unwrap(),
            number(500)
        );
        assert_eq!(
            target.cell(&mut tx, "revision_amount").await.unwrap(),
            number(500)
        );
        assert_eq!(
            target.cell(&mut tx, "planned_amount").await.unwrap(),
            number(1000)
        );
        assert_eq!(
            target.cell(&mut tx, "released_amount").await.unwrap(),
            number(1000)
        );
        assert_eq!(stages(&mut tx, carried).await, amounts(200, 0, 0));

        // ordered in January, in two parts: the reservation becomes a commitment where it is now
        let january = DateTime::from_parts(d(2027, 1, 5), 3, 0, 0, 0).unwrap();
        let part = quote(&mut tx, &requests[0]).await;
        part.write(
            &mut tx,
            RawVals::new().set_cell("date_order", Cell::DateTime(january)),
        )
        .await
        .unwrap();
        reorder(&mut tx, &part, 3).await.unwrap();
        call(&mut tx, &part, "button_confirm").await.unwrap();
        assert_eq!(stages(&mut tx, carried).await, amounts(80, 120, 0));
        let rest = quote(&mut tx, &requests[0]).await;
        rest.write(
            &mut tx,
            RawVals::new().set_cell("date_order", Cell::DateTime(january)),
        )
        .await
        .unwrap();
        call(&mut tx, &rest, "button_confirm").await.unwrap();
        assert_eq!(stages(&mut tx, carried).await, amounts(0, 200, 0));
        call(&mut tx, &rest, "button_cancel").await.unwrap();
        assert_eq!(stages(&mut tx, carried).await, amounts(80, 120, 0));
        assert_eq!(stages(&mut tx, old_lines[0]).await, amounts(0, 0, 0));
        assert_eq!(stages(&mut tx, new_lines[0]).await, amounts(80, 120, 0));
        // a refresh also corrects an order of the old year that was carried into this budget
        tx.execute(
            "UPDATE purchase_order SET date_order='2026-12-20' WHERE id=$1",
            &[&part.ids()[0]],
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE account_budget_commitment SET open_amount=open_amount+5
             WHERE budget_line_id=$1 AND state='open'",
            &[&carried],
        )
        .await
        .unwrap();
        tx.invalidate_model("account.budget.commitment", None)
            .await
            .unwrap();
        call(&mut tx, &new, "action_refresh_practical")
            .await
            .unwrap();
        assert_eq!(stages(&mut tx, carried).await, amounts(80, 120, 0));

        // without a carryforward the order stays with the budget that approved the request
        let late = quote(&mut tx, &requests[1]).await;
        late.write(
            &mut tx,
            RawVals::new().set_cell("date_order", Cell::DateTime(january)),
        )
        .await
        .unwrap();
        call(&mut tx, &late, "button_confirm").await.unwrap();
        assert_eq!(stages(&mut tx, old_lines[1]).await, amounts(20, 100, 0));
        assert_eq!(stages(&mut tx, new_lines[1]).await, amounts(0, 0, 0));

        // 1 January 01:30 in Jakarta is still 31 December in UTC
        for (hour, minute, price) in [(18, 30, 70), (16, 59, 30)] {
            let at = DateTime::from_parts(d(2026, 12, 31), hour, minute, 0, 0);
            let night = order(&mut tx, &shop, shop.consulting, (1, price), hr, at).await;
            call(&mut tx, &night, "button_confirm").await.unwrap();
        }
        assert_eq!(stages(&mut tx, new_lines[1]).await, amounts(0, 70, 0));
        assert_eq!(stages(&mut tx, old_lines[1]).await, amounts(20, 130, 0));

        let refused = call(&mut tx, &old, "action_budget_done").await.unwrap_err();
        assert!(
            refused.message().contains("carry them forward"),
            "{refused}"
        );
        assert_eq!(old.cell(&mut tx, "state").await.unwrap(), text("validate"));
        // Older installations could close a budget with open commitments. Simulate that
        // history to test existing orders and the manager's path back to an active budget.
        tx.execute(
            "UPDATE account_budget SET state='done' WHERE id=$1",
            &[&old.ids()[0]],
        )
        .await
        .unwrap();
        tx.invalidate_records(&old, Some(&["state"])).await.unwrap();
        // an order that is on it already stays, also when the next year is refreshed or it changes
        call(&mut tx, &new, "action_refresh_practical")
            .await
            .unwrap();
        assert_eq!(stages(&mut tx, old_lines[1]).await, amounts(20, 130, 0));
        reorder(&mut tx, &late, 1).await.unwrap();
        assert_eq!(stages(&mut tx, old_lines[1]).await, amounts(20, 80, 0));
        let blocked = quote(&mut tx, &requests[2]).await;
        let refused = call(&mut tx, &blocked, "button_confirm").await.unwrap_err();
        assert!(refused.message().contains("approve a new one"), "{refused}");
        // Reducing the January order left one approved unit at 50. Reopening the
        // December budget reserves it alongside the other request's 20, exactly once.
        let source = requests[1].related(&mut tx, "line_ids").await.unwrap();
        assert_eq!(
            source.cell(&mut tx, "remaining_qty").await.unwrap(),
            number(1)
        );
        call(&mut tx, &old, "action_budget_reopen").await.unwrap();
        assert_eq!(stages(&mut tx, old_lines[1]).await, amounts(70, 80, 0));
        call(&mut tx, &old, "action_refresh_practical")
            .await
            .unwrap();
        assert_eq!(stages(&mut tx, old_lines[1]).await, amounts(70, 80, 0));
        assert_eq!(stages(&mut tx, new_lines[1]).await, amounts(0, 70, 0));

        // Closing that request releases only its unused unit. The existing PO stays committed.
        call(&mut tx, &requests[1], "action_close").await.unwrap();
        assert_eq!(stages(&mut tx, old_lines[1]).await, amounts(20, 80, 0));
        call(&mut tx, &blocked, "button_confirm").await.unwrap();
        assert_eq!(stages(&mut tx, old_lines[1]).await, amounts(0, 100, 0));
        tx.rollback().await.unwrap();
    });
}

#[test]
fn approving_a_budget_counts_the_orders_and_requests_that_came_first() {
    run(async {
        let (db, orm, _) = installed().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let shop = shop(&mut tx).await;
        let [it, hr] = shop.centers;
        let (head, lines) = budget(
            &mut tx,
            &shop,
            always(),
            &[
                (
                    &[("account_id", shop.expense), ("analytic_account_id", it)],
                    1000,
                ),
                (&[("analytic_account_id", hr)], 100),
            ],
        )
        .await;
        let head = head.ids()[0];
        tx.commit().await.unwrap();
        drop(tx);

        // an approval that began before these documents were saved starts again
        let mut stale = orm.begin(SUPERUSER_ID).await.unwrap();
        stale.query("SELECT 1", &[]).await.unwrap();
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let first = order(&mut tx, &shop, shop.consulting, (6, 100), it, None).await;
        let large = order(&mut tx, &shop, shop.consulting, (5, 50), hr, None).await;
        for order in [&first, &large] {
            call(&mut tx, order, "button_confirm").await.unwrap();
        }
        let today = tx.env().context_today().unwrap();
        let wanted = request(
            &mut tx,
            &shop,
            shop.consulting,
            (1, 100),
            Some(it),
            today,
            None,
        )
        .await;
        approve(&mut tx, &wanted).await.unwrap();
        bill(&mut tx, &first, 2, 100).await;
        tx.commit().await.unwrap();
        drop(tx);
        let missed = shop
            .record(&stale, "account.budget", head)
            .call::<_, ()>(&mut stale, "action_budget_validate", ())
            .await
            .unwrap_err();
        assert_eq!(missed.sqlstate(), Some("40001"), "{missed}");
        stale.rollback().await.unwrap();
        drop(stale);

        // an accountant without purchase rights approves the budget
        let accountant = erp_sdk::UserId::new(shop.accountant).unwrap();
        let mut tx = orm
            .begin_with(accountant, Context::new().with_company_id(shop.company))
            .await
            .unwrap();
        let approved = shop.record(&tx, "account.budget", head);
        call(&mut tx, &approved, "action_budget_confirm")
            .await
            .unwrap();
        call(&mut tx, &approved, "action_budget_validate")
            .await
            .unwrap();
        let expected = [amounts(100, 400, 200), amounts(0, 250, 0)];
        for (line, expected) in lines.iter().zip(expected) {
            assert_eq!(stages(&mut tx, *line).await, expected);
        }
        // the second budget line is over its limit already: approved, and shown as exceeded
        let over = shop.record(&tx, "account.budget.line", lines[1]);
        assert_eq!(
            over.cell(&mut tx, "avc_status").await.unwrap(),
            text("exceeded")
        );
        call(&mut tx, &approved, "action_refresh_practical")
            .await
            .unwrap();
        assert_eq!(stages(&mut tx, lines[0]).await, expected[0]);
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let first = shop.record(&tx, "purchase.order", first.ids()[0]);
        assert_eq!(
            commitment(&mut tx, &first).await,
            [(
                "partially_billed".to_owned(),
                Decimal::from(400),
                Decimal::from(200)
            )]
        );
        let next = order(&mut tx, &shop, shop.consulting, (1, 400), it, None).await;
        let refused = call(&mut tx, &next, "button_confirm").await.unwrap_err();
        assert!(
            refused
                .message()
                .contains("Budget Availability Control exceeded"),
            "{refused}"
        );

        // a budget from before the upgrade gets what it missed
        for table in ["account_budget_commitment", "account_budget_reservation"] {
            tx.execute(&format!("DELETE FROM {table}"), &[])
                .await
                .unwrap();
        }
        tx.execute(
            "UPDATE account_budget_line SET reserved_amount=0,committed_amount=0",
            &[],
        )
        .await
        .unwrap();
        let upgrade = erp_modules::migrations::MIGRATIONS
            .iter()
            .find(|m| m.addon() == "purchase" && m.name() == "count_missed_purchases")
            .unwrap();
        for _ in 0..2 {
            (upgrade.run())(&mut tx, &erp_modules::SemverVersion::new(1, 22, 0))
                .await
                .unwrap();
        }
        for (line, expected) in lines.iter().zip(expected) {
            assert_eq!(stages(&mut tx, *line).await, expected);
        }
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn an_alternative_quotation_uses_the_same_demand_and_cost_center() {
    run(async {
        let (_db, orm, _) = installed().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let shop = shop(&mut tx).await;
        let env = shop.env(&tx);
        let wanted = request(
            &mut tx,
            &shop,
            shop.consulting,
            (3, 100),
            Some(shop.centers[0]),
            env.context_today().unwrap(),
            None,
        )
        .await;
        approve(&mut tx, &wanted).await.unwrap();
        let first = quote(&mut tx, &wanted).await;
        let vendor = create(
            &mut tx,
            &env,
            "res.partner",
            RawVals::new().set_cell("name", text("Other vendor")),
        )
        .await;
        let buyer = env.with_user(shop.buyer);
        let wizard = create(
            &mut tx,
            &buyer,
            "purchase.alternative.wizard",
            RawVals::new()
                .set_cell("origin_po_id", Cell::Id(first.ids()[0]))
                .set_cell("partner_id", Cell::Id(vendor.ids()[0])),
        )
        .await;
        let other = document(
            &mut tx,
            &wizard,
            "action_create_alternative",
            "purchase.order",
        )
        .await;
        let copy = other.related(&mut tx, "order_line").await.unwrap();
        let source = wanted.related(&mut tx, "line_ids").await.unwrap();
        assert_eq!(
            copy.cell(&mut tx, "request_line_id").await.unwrap(),
            Cell::Id(source.ids()[0])
        );
        assert_eq!(
            copy.cell(&mut tx, "analytic_account_id").await.unwrap(),
            Cell::Id(shop.centers[0])
        );
        copy.write(&mut tx, RawVals::new().set_cell("price_unit", number(90)))
            .await
            .unwrap();
        call(&mut tx, &other, "button_confirm").await.unwrap();
        assert_eq!(
            source.cell(&mut tx, "remaining_qty").await.unwrap(),
            number(0)
        );
        let error = call(&mut tx, &first, "button_confirm").await.unwrap_err();
        assert!(
            error
                .message()
                .contains("exceed the approved purchase request"),
            "{error}"
        );
    });
}
