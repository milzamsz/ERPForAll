// SPDX-License-Identifier: MIT OR Apache-2.0
//! Taking a customer charge back, the net price of a rebilled cost, a used-up advance, and what the
//! claimant and Finance may do with a claim and its project.
use super::*;
use erp_fields::{RecId, Result};
use erp_orm::{BeginOptions, Command, OperationIdentity, UserId};
use erp_sdk::prelude::Domain;

const CLAIM: &str = "hr.expense";

fn amount(n: i64) -> Cell {
    Cell::Decimal(Decimal::from(n))
}
fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}
fn id(value: i64) -> RecId {
    RecId::from_real(value).unwrap()
}
fn day() -> Cell {
    Cell::Date(Date::from_ymd(2026, 11, 30).unwrap())
}
fn record(tx: &Transaction, model: &str, id: i64) -> Records {
    tx.env().records(model).unwrap().browse([id]).unwrap()
}
async fn system(orm: &Orm, company: i64) -> Transaction {
    erp_testkit::begin_audited_fixture_with(
        orm,
        BeginOptions::new(SUPERUSER_ID).context(Context::new().with_company_id(company)),
    )
    .await
    .unwrap()
}
async fn refusal<T>(
    tx: &mut Transaction,
    call: impl AsyncFnOnce(&mut Transaction) -> Result<T>,
) -> String {
    let result = tx.savepoint(call).await.map(|_| ());
    result.unwrap_err().to_string()
}
async fn open(tx: &mut Transaction, on: &Records, action: &'static str) -> Result<Value> {
    on.call(tx, action, ()).await
}
async fn step(tx: &mut Transaction, on: &Records, action: &'static str) -> Result<()> {
    on.call(tx, action, ()).await
}

/// One claimant, a category that posts to the demo ledger, and a customer project.
struct Office {
    company: i64,
    person: i64,
    people: ExpenseActors,
    currency: i64,
    category: i64,
    customer: i64,
    project: i64,
}

impl Office {
    async fn open(tx: &mut Transaction, company: i64) -> Self {
        let person = ensure_admin(tx, company).await;
        let people = ExpenseActors::create(tx, company).await;
        // Advances are kept on an account that is reconciled.
        let asset = external(tx, "account", "account_demo_prepaid_rent").await;
        record(tx, "account.account", asset)
            .write(tx, RawVals::new().set_cell("reconcile", Cell::Bool(true)))
            .await
            .unwrap();
        let currency = record(tx, "res.company", company)
            .related(tx, "currency_id")
            .await
            .unwrap()
            .int()
            .unwrap();
        let category = RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("name", text("Site costs"))
            .set_cell("requires_receipt", Cell::Bool(false));
        let category = category
            .set_cell(
                "journal_id",
                Cell::Id(external(tx, "account", "journal_demo_general").await),
            )
            .set_cell(
                "account_id",
                Cell::Id(external(tx, "account", "account_demo_purchases").await),
            )
            .set_cell(
                "payable_id",
                Cell::Id(external(tx, "account", "account_demo_payable").await),
            )
            .set_cell(
                "clearing_id",
                Cell::Id(external(tx, "account", "account_demo_bank").await),
            );
        let category = create(tx, "hr.expense.category", category)
            .await
            .int()
            .unwrap();
        let customer = external(tx, "base", "partner_demo_griya_persada").await;
        let mut office = Self {
            company,
            person,
            people,
            currency,
            category,
            customer,
            project: 0,
        };
        office.project = office
            .project(tx, "Customer works", Some(customer), "company")
            .await;
        office
    }
    async fn project(
        &self,
        tx: &mut Transaction,
        name: &str,
        customer: Option<i64>,
        visible: &str,
    ) -> i64 {
        create(
            tx,
            "project.project",
            RawVals::new()
                .set_cell("name", text(name))
                .set_cell("company_id", Cell::Id(self.company))
                .set_cell("partner_id", customer.map_or(Cell::Null, Cell::Id))
                .set_cell("privacy_visibility", text(visible)),
        )
        .await
        .int()
        .unwrap()
    }
    fn claim(&self, employee: i64, name: &str, total: i64) -> RawVals {
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("employee_id", Cell::Id(employee))
            .set_cell("date", day())
            .set_cell("category_id", Cell::Id(self.category))
            .set_cell("currency_id", Cell::Id(self.currency))
            .set_cell("amount_total", amount(total))
    }
    async fn posted(&self, tx: &mut Transaction, vals: RawVals) -> Records {
        let claim = create(tx, CLAIM, vals).await;
        step(tx, &claim, "action_submit").await.unwrap();
        step(tx, &claim, "action_approve").await.unwrap();
        open(tx, &claim, "action_post").await.unwrap();
        claim
    }
    async fn billable(&self, tx: &mut Transaction, name: &str, total: i64) -> Records {
        let vals = self
            .claim(self.people.employee, name, total)
            .set_cell("billable", Cell::Bool(true))
            .set_cell("project_id", Cell::Id(self.project));
        self.posted(tx, vals).await
    }
    /// A confirmed order with one service that is billed by delivery, so only charges are invoiced.
    async fn order(&self, tx: &mut Transaction, product: i64) -> Records {
        let order = create(
            tx,
            "sale.order",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(self.customer))
                .set_cell("company_id", Cell::Id(self.company)),
        )
        .await;
        create(
            tx,
            "sale.order.line",
            RawVals::new()
                .set_cell("order_id", Cell::Id(order.int().unwrap()))
                .set_cell("product_id", Cell::Id(product))
                .set_cell("product_uom_qty", amount(1))
                .set_cell("price_unit", amount(90)),
        )
        .await;
        step(tx, &order, "action_confirm").await.unwrap();
        order
    }
    /// The charge of a posted claim on `order`, as somebody whose name the order can note.
    async fn charge(
        &self,
        tx: &mut Transaction,
        claim: &Records,
        order: &Records,
        product: i64,
    ) -> (Records, Records) {
        open(tx, claim, "action_release_to_sales").await.unwrap();
        let charge = claim.related(tx, "charge_ids").await.unwrap();
        charge
            .write(
                tx,
                RawVals::new()
                    .set_cell("order_id", Cell::Id(order.int().unwrap()))
                    .set_cell("product_id", Cell::Id(product)),
            )
            .await
            .unwrap();
        open(tx, &charge, "action_add_to_order").await.unwrap();
        let line = charge.related(tx, "sale_line_id").await.unwrap();
        (
            charge.with_env(tx.env().with_user(self.person).sudo(true)),
            line,
        )
    }
}

async fn service(tx: &mut Transaction, name: &str, taxes: &[i64]) -> i64 {
    let unit = external(tx, "uom", "product_uom_unit").await;
    create(
        tx,
        "product.product",
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("type", text("service"))
            .set_cell("invoice_policy", text("delivery"))
            .set_cell("uom_id", Cell::Id(unit))
            .set_commands(
                "taxes_id",
                [Command::set(
                    taxes.iter().map(|tax| id(*tax)).collect::<Vec<_>>(),
                )],
            ),
    )
    .await
    .int()
    .unwrap()
}

async fn tax_in_price(tx: &mut Transaction, company: i64) -> i64 {
    let country = external(tx, "base", "us").await;
    let group = create(
        tx,
        "account.tax.group",
        RawVals::new().set_cell("name", text("Sales tax")),
    )
    .await
    .int()
    .unwrap();
    create(
        tx,
        "account.tax",
        RawVals::new()
            .set_cell("name", text("11% in the price"))
            .set_cell("country_id", Cell::Id(country))
            .set_cell("amount_type", text("percent"))
            .set_cell("amount", amount(11))
            .set_cell("price_include_override", text("tax_included"))
            .set_cell("type_tax_use", text("sale"))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("tax_group_id", Cell::Id(group)),
    )
    .await
    .int()
    .unwrap()
}

/// The draft credit note of `invoice`.
async fn credit(tx: &mut Transaction, invoice: &Records, method: &str) -> Records {
    let wizard = create(
        tx,
        "account.move.reversal",
        RawVals::new()
            .set_cell("move_id", Cell::Id(invoice.int().unwrap()))
            .set_cell("refund_method", text(method))
            .set_cell("reason", text("Wrong customer")),
    )
    .await;
    let action = open(tx, &wizard, "reverse_moves").await.unwrap();
    let action = erp_fields::convert::value_to_json(&action).unwrap();
    record(tx, "account.move", action["res_id"].as_i64().unwrap())
}

#[test]
fn charges_and_used_up_advances_can_be_taken_back() {
    run(|| async {
        let (db, installed) = installed(&["hr_expense", "sale_expense"], true).await;
        let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
        let company = external(&mut tx, "base", "main_company").await;
        drop(tx);
        let mut tx = system(&installed, company).await;
        let office = Office::open(&mut tx, company).await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = ui_orm(&db, &installed).await;
        let mut tx = system(&orm, company).await;
        let product = service(&mut tx, "Rebilled costs", &[]).await;
        // Product labels use the reader's policy even for a direct system read.
        let service = record(&tx, "product.product", product);
        assert_eq!(
            service.cell(&mut tx, "display_name").await.unwrap(),
            text("Rebilled costs")
        );
        invoiced_charge(&mut tx, &office, product).await;
        cancelled_order(&mut tx, &office, product).await;
        tax_in_the_price(&mut tx, &office).await;
        used_up_advance(&mut tx, &office).await;
        tx.rollback().await.unwrap();
    });
}

/// Only a full credit frees the charge: no draft, no other unit and no other amount may be left.
async fn invoiced_charge(tx: &mut Transaction, office: &Office, product: i64) {
    let order = office.order(tx, product).await;
    let claim = office.billable(tx, "Crane hire", 100).await;
    let (charge, line) = office.charge(tx, &claim, &order, product).await;
    open(tx, &charge, "action_invoice").await.unwrap();
    let rows = tx
        .query(
            "SELECT i.move_id::bigint FROM sale_invoice_item k
             JOIN account_move_line i ON i.id=k.invoice_item_id WHERE k.sale_line_id=$1",
            &[&line.int().unwrap()],
        )
        .await
        .unwrap();
    let invoice = record(tx, "account.move", rows[0].get(0));
    let still_billed = async |tx: &mut Transaction, when: &str| {
        let refused = refusal(tx, async |tx| open(tx, &charge, "action_withdraw").await).await;
        assert!(refused.contains("post a credit note"), "{when}: {refused}");
    };
    still_billed(tx, "draft invoice").await;
    invoice
        .write(
            tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(Date::today())),
        )
        .await
        .unwrap();
    step(tx, &invoice, "action_post").await.unwrap();
    still_billed(tx, "posted invoice").await;
    let price = credit(tx, &invoice, "price").await;
    let items = price.related(tx, "invoice_line_ids").await.unwrap();
    let five = RawVals::new().set_cell("price_unit", amount(5));
    price
        .write(
            tx,
            RawVals::new().set_commands(
                "invoice_line_ids",
                [Command::update(id(items.int().unwrap()), five)],
            ),
        )
        .await
        .unwrap();
    step(tx, &price, "action_post").await.unwrap();
    still_billed(tx, "price correction").await;
    let rest = credit(tx, &invoice, "refund").await;
    assert_eq!(rest.cell(tx, "amount_total").await.unwrap(), amount(95));
    still_billed(tx, "draft credit note").await;
    step(tx, &rest, "action_post").await.unwrap();
    open(tx, &charge, "action_withdraw").await.unwrap();
    for field in ["product_uom_qty", "qty_delivered", "qty_to_invoice"] {
        assert_eq!(line.cell(tx, field).await.unwrap(), amount(0), "{field}");
    }
    assert!(claim.related(tx, "charge_ids").await.unwrap().is_empty());
    open(tx, &claim, "action_reverse").await.unwrap();
    let actual: Decimal = tx
        .query(
            "SELECT sum(actual) FROM hr_expense_posting WHERE expense_id=$1",
            &[&claim.int().unwrap()],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(actual, Decimal::ZERO);
}

/// A cancelled order keeps its cancelled draft invoice, but no longer the expense.
async fn cancelled_order(tx: &mut Transaction, office: &Office, product: i64) {
    let lost = office.order(tx, product).await;
    let next = office.order(tx, product).await;
    let claim = office.billable(tx, "Permit", 300).await;
    let (charge, line) = office.charge(tx, &claim, &lost, product).await;
    open(tx, &charge, "action_invoice").await.unwrap();
    step(tx, &lost, "action_cancel").await.unwrap();
    let refused = refusal(tx, async |tx| {
        charge
            .write(
                tx,
                RawVals::new().set_cell("order_id", Cell::Id(next.int().unwrap())),
            )
            .await
    })
    .await;
    assert!(refused.contains("Withdraw the charge"), "{refused}");
    open(tx, &charge, "action_withdraw").await.unwrap();
    assert_eq!(line.cell(tx, "product_uom_qty").await.unwrap(), amount(0));
    let (charge, line) = office.charge(tx, &claim, &next, product).await;
    assert_eq!(line.cell(tx, "price_subtotal").await.unwrap(), amount(300));
    assert_eq!(next.cell(tx, "amount_untaxed").await.unwrap(), amount(390));
    open(tx, &charge, "action_withdraw").await.unwrap();
    open(tx, &claim, "action_reverse").await.unwrap();
}

/// The company paid the net cost, so the customer pays that cost plus the tax.
async fn tax_in_the_price(tx: &mut Transaction, office: &Office) {
    let tax = tax_in_price(tx, office.company).await;
    let taxed = service(tx, "Rebilled costs with tax", &[tax]).await;
    let order = office.order(tx, taxed).await;
    for (cost, price) in [(1_000_000, Some(1_110_000)), (333_333, None)] {
        let claim = office.billable(tx, "Materials", cost).await;
        let (_, line) = office.charge(tx, &claim, &order, taxed).await;
        assert_eq!(line.cell(tx, "price_subtotal").await.unwrap(), amount(cost));
        if let Some(price) = price {
            assert_eq!(line.cell(tx, "price_unit").await.unwrap(), amount(price));
            assert_eq!(
                line.cell(tx, "price_tax").await.unwrap(),
                amount(price - cost)
            );
        }
    }
}

/// Claims beyond the advance are payable to the employee, also when nothing of it is left.
async fn used_up_advance(tx: &mut Transaction, office: &Office) {
    let asset = external(tx, "account", "account_demo_prepaid_rent").await;
    let advance = RawVals::new()
        .set_cell("employee_id", Cell::Id(office.people.employee))
        .set_cell("name", text("Trip float"))
        .set_cell("date", day())
        .set_cell("amount", amount(1_000_000))
        .set_cell("asset_id", Cell::Id(asset))
        .set_cell(
            "journal_id",
            Cell::Id(external(tx, "account", "journal_demo_bank").await),
        )
        .set_cell(
            "liquidity_id",
            Cell::Id(external(tx, "account", "account_demo_bank").await),
        );
    let advance = create(tx, "hr.expense.advance", advance).await;
    open(tx, &advance, "action_issue").await.unwrap();
    let mut claims = Vec::new();
    for (total, payable, left) in [
        (800_000, 0, 200_000),
        (500_000, 300_000, 0),
        (100_000, 100_000, 0),
    ] {
        let vals = office
            .claim(office.people.employee, "Trip", total)
            .set_cell("advance_id", Cell::Id(advance.int().unwrap()));
        let claim = office.posted(tx, vals).await;
        assert_eq!(
            claim.cell(tx, "outstanding").await.unwrap(),
            amount(payable)
        );
        assert_eq!(
            advance.cell(tx, "available_balance").await.unwrap(),
            amount(left)
        );
        claims.push(claim);
    }
    for (claim, left) in claims.iter().rev().zip([0, 200_000, 1_000_000]) {
        open(tx, claim, "action_reverse").await.unwrap();
        assert_eq!(claim.cell(tx, "outstanding").await.unwrap(), amount(0));
        assert_eq!(
            advance.cell(tx, "available_balance").await.unwrap(),
            amount(left)
        );
    }
}

/// The same office through the access rules, one transaction per person.
struct Team {
    orm: Orm,
    office: Office,
}

impl Team {
    fn as_user(&self, user: i64) -> BeginOptions {
        BeginOptions::new(UserId::new(user).unwrap())
            .operation_identity(OperationIdentity::generate().unwrap())
            .context(Context::new().with_company_id(self.office.company))
    }
    async fn actor(&self, user: i64) -> Transaction {
        self.orm.begin_opts(self.as_user(user)).await.unwrap()
    }
    async fn draft(&self, user: i64, model: &str, vals: RawVals) -> i64 {
        let mut tx = self.actor(user).await;
        let id = create(&mut tx, model, vals).await.int().unwrap();
        tx.commit().await.unwrap();
        id
    }
    async fn act(&self, user: i64, model: &str, id: i64, action: &'static str) {
        let mut tx = self.actor(user).await;
        let document = record(&tx, model, id);
        step(&mut tx, &document, action).await.unwrap();
        tx.commit().await.unwrap();
    }
}

#[test]
fn a_claimant_and_finance_complete_a_claim_with_their_own_rights() {
    run(|| async {
        let (db, installed) = installed(&["hr_expense", "sale_expense"], true).await;
        let mut tx = installed.begin(SUPERUSER_ID).await.unwrap();
        let company = external(&mut tx, "base", "main_company").await;
        drop(tx);
        let mut tx = system(&installed, company).await;
        let office = Office::open(&mut tx, company).await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = ui_orm(&db, &installed).await;
        let team = Team { orm, office };
        customer_project(&team).await;
        company_currency(&team).await;
        same_receipt(&team).await;
        unsubmitted_drafts(&team).await;
    });
}

/// The claimant without a Project role chooses the project, and the accountant bills one that he
/// may not open.
async fn customer_project(team: &Team) {
    let (office, people) = (&team.office, &team.office.people);
    let customer = Some(office.customer);
    let mut tx = system(&team.orm, office.company).await;
    let private = office
        .project(&mut tx, "Private works", customer, "followers")
        .await;
    let inside = office.project(&mut tx, "Own office", None, "company").await;
    let hidden = office
        .claim(people.employee, "Private supplies", 40)
        .set_cell("billable", Cell::Bool(true))
        .set_cell("project_id", Cell::Id(private));
    let hidden = office.posted(&mut tx, hidden).await.int().unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = team.actor(people.claimant).await;
    let found = tx
        .env()
        .records("project.project")
        .unwrap()
        .search(&mut tx, &Domain::TRUE)
        .await
        .unwrap()
        .ids();
    assert!(found.contains(&office.project));
    assert!(!found.contains(&private) && !found.contains(&inside));
    let project = record(&tx, "project.project", office.project);
    refusal(&mut tx, async |tx| {
        project
            .write(tx, RawVals::new().set_cell("name", text("Mine")))
            .await
    })
    .await;
    let vals = office
        .claim(people.employee, "Site boots", 70)
        .set_cell("billable", Cell::Bool(true));
    let claim = create(&mut tx, CLAIM, vals).await;
    let refused = refusal(&mut tx, async |tx| step(tx, &claim, "action_submit").await).await;
    assert!(refused.contains("Choose the customer project"), "{refused}");
    assert_eq!(claim.cell(&mut tx, "state").await.unwrap(), text("draft"));
    claim
        .write(
            &mut tx,
            RawVals::new().set_cell("project_id", Cell::Id(office.project)),
        )
        .await
        .unwrap();
    step(&mut tx, &claim, "action_submit").await.unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = team.actor(people.accountant).await;
    let project = record(&tx, "project.project", private);
    refusal(&mut tx, async |tx| project.cell(tx, "name").await).await;
    let claim = record(&tx, CLAIM, hidden);
    for _ in 0..2 {
        open(&mut tx, &claim, "action_release_to_sales")
            .await
            .unwrap();
    }
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = system(&team.orm, office.company).await;
    let charged = tx
        .query(
            "SELECT customer_id::bigint, project_id::bigint, cost FROM sale_expense_charge
             WHERE expense_id=$1",
            &[&hidden],
        )
        .await
        .unwrap();
    assert_eq!(charged.len(), 1);
    assert_eq!(charged[0].get::<_, i64>(0), office.customer);
    assert_eq!(charged[0].get::<_, i64>(1), private);
    assert_eq!(charged[0].get::<_, Decimal>(2), Decimal::from(40));
    tx.rollback().await.unwrap();
}

/// The amounts are kept in the currency of the company, whatever a request writes.
async fn company_currency(team: &Team) {
    let (office, people) = (&team.office, &team.office.people);
    let mut tx = team.actor(people.claimant).await;
    let claim = create(&mut tx, CLAIM, office.claim(people.employee, "Lunch", 30)).await;
    let foreign = external(&mut tx, "base", "EUR").await;
    for (field, value) in [
        ("company_currency_id", Cell::Id(foreign)),
        ("department_id", Cell::Null),
    ] {
        let refused = refusal(&mut tx, async |tx| {
            claim.write(tx, RawVals::new().set_cell(field, value)).await
        })
        .await;
        assert!(refused.contains("expense workflow"), "{field}: {refused}");
    }
    let copy = claim.copy(&mut tx, None).await.unwrap();
    assert_eq!(
        copy.cell(&mut tx, "company_currency_id").await.unwrap(),
        Cell::Id(office.currency)
    );
    tx.rollback().await.unwrap();
}

/// Two people claim one receipt. Finance is warned, and the claimant learns nothing about it.
async fn same_receipt(team: &Team) {
    let (office, people) = (&team.office, &team.office.people);
    let mut tx = system(&team.orm, office.company).await;
    let domain = Domain::field("user_id").unwrap().eq(people.manager);
    let staff = tx.env().records("hr.employee").unwrap();
    let colleague = staff.search(&mut tx, &domain).await.unwrap();
    colleague
        .write(
            &mut tx,
            RawVals::new().set_cell("expense_reviewer_id", Cell::Id(people.reviewer)),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut claims = Vec::new();
    for (user, employee, name, shop) in [
        (people.claimant, people.employee, "Taxi", "Toko Maju"),
        (
            people.manager,
            colleague.int().unwrap(),
            "Same taxi",
            " toko maju",
        ),
    ] {
        let vals = office
            .claim(employee, name, 100)
            .set_cell("merchant", text(shop));
        let id = team.draft(user, CLAIM, vals).await;
        team.act(user, CLAIM, id, "action_submit").await;
        claims.push(id);
    }
    let warning = async |user: i64| {
        let mut tx = team.actor(user).await;
        let claim = record(&tx, CLAIM, claims[0]);
        let cell = claim.cell(&mut tx, "duplicate_warning").await.unwrap();
        tx.rollback().await.unwrap();
        match cell {
            Cell::Str(warning) => warning.to_string(),
            _ => String::new(),
        }
    };
    let shown = warning(people.accountant).await;
    let twin = format!("Same taxi (Expense #{})", claims[1]);
    assert!(shown.contains(&twin), "{shown}");
    assert_eq!(warning(people.claimant).await, "");
    team.act(people.manager, CLAIM, claims[1], "action_withdraw")
        .await;
    assert_eq!(warning(people.accountant).await, "");
}

/// A draft may go until somebody has decided or posted something on it.
async fn unsubmitted_drafts(team: &Team) {
    let (office, people) = (&team.office, &team.office.people);
    let delete = async |user: i64, model: &str, id: i64| {
        let mut tx = team.actor(user).await;
        let result = record(&tx, model, id).unlink(&mut tx).await;
        if result.is_ok() {
            tx.commit().await.unwrap();
        } else {
            tx.rollback().await.unwrap();
        }
        result.map_err(|error| error.to_string())
    };
    let vals = office.claim(people.employee, "Typing mistake", 100);
    let claim = team.draft(people.claimant, CLAIM, vals.clone()).await;
    let sent = team.draft(people.claimant, CLAIM, vals).await;
    let mut tx = system(&team.orm, office.company).await;
    let center = external(&mut tx, "account", "demo_cc_sales").await;
    create(
        &mut tx,
        "hr.expense.split",
        RawVals::new()
            .set_cell("expense_id", Cell::Id(claim))
            .set_cell("center_id", Cell::Id(center))
            .set_cell("percent", amount(100)),
    )
    .await;
    let bank = external(&mut tx, "account", "account_demo_bank").await;
    let journal = external(&mut tx, "account", "journal_demo_bank").await;
    let asset = external(&mut tx, "account", "account_demo_prepaid_rent").await;
    let paid = office.claim(people.employee, "Paid claim", 40);
    let paid = office.posted(&mut tx, paid).await.int().unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    assert!(delete(people.accountant, CLAIM, claim).await.is_err());
    delete(people.claimant, CLAIM, claim).await.unwrap();
    team.act(people.claimant, CLAIM, sent, "action_submit")
        .await;
    let refused = delete(people.claimant, CLAIM, sent).await.unwrap_err();
    assert!(refused.contains("never submitted"), "{refused}");
    team.act(people.claimant, CLAIM, sent, "action_withdraw")
        .await;
    let refused = delete(people.claimant, CLAIM, sent).await.unwrap_err();
    assert!(refused.contains("approval history"), "{refused}");

    let advance = RawVals::new()
        .set_cell("employee_id", Cell::Id(people.employee))
        .set_cell("name", text("Float"))
        .set_cell("date", day())
        .set_cell("amount", amount(20))
        .set_cell("asset_id", Cell::Id(asset))
        .set_cell("journal_id", Cell::Id(journal))
        .set_cell("liquidity_id", Cell::Id(bank));
    let payment = RawVals::new()
        .set_cell("company_id", Cell::Id(office.company))
        .set_cell("expense_id", Cell::Id(paid))
        .set_cell("name", text("Payment"))
        .set_cell("date", day())
        .set_cell("amount", amount(40))
        .set_cell("journal_id", Cell::Id(journal))
        .set_cell("liquidity_id", Cell::Id(bank));
    for (model, vals, action) in [
        ("hr.expense.advance", advance, "action_issue"),
        ("hr.expense.settlement", payment, "action_post"),
    ] {
        let typo = team.draft(people.accountant, model, vals.clone()).await;
        delete(people.accountant, model, typo).await.unwrap();
        let used = team.draft(people.accountant, model, vals).await;
        let mut tx = team.actor(people.accountant).await;
        let document = record(&tx, model, used);
        open(&mut tx, &document, action).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let refused = delete(people.accountant, model, used).await.unwrap_err();
        assert!(refused.contains("never submitted"), "{model}: {refused}");
    }
}
