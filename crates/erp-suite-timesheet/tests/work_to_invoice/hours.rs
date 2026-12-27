// SPDX-License-Identifier: MIT OR Apache-2.0
//! Approved hours after the first review: billing them in parts, taking them back, opening a week
//! again and closing the time of an employee who left.
use super::*;
use erp_addon_base::{
    ir_actions::ActionId,
    server_action::{RunRequest, run_server_action},
};
use erp_fields::{Date, RealId, Result};
use erp_orm::{BeginOptions, Orm, UserId};
use erp_sdk::serde_json::Value as Json;
use erp_testkit::TestDb;

const ENTRY: &str = "hr.timesheet.entry";
const WEEK: &str = "hr.timesheet.week";

/// A customer project with one task for the worker, and confirmed orders of 20 hours at 90.
struct Office {
    _db: TestDb,
    orm: Orm,
    company: i64,
    users: Vec<i64>,
    manager: i64,
    project: i64,
    task: i64,
    orders: Vec<(i64, i64)>,
}

impl Office {
    async fn open(modules: &[&str], people: &[(&str, &[(&str, &str)])], orders: usize) -> Self {
        let (db, installed) = support::installed(modules, true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        support::ensure_admin(&mut tx, company).await;
        let internal = xid(&mut tx, "base", "group_user").await;
        let mut users = Vec::new();
        for (login, roles) in people {
            let mut groups = vec![internal];
            for (module, group) in *roles {
                groups.push(xid(&mut tx, module, group).await);
            }
            users.push(user(&mut tx, company, login, &groups).await);
        }
        let lead = user(&mut tx, company, "department-lead", &[internal]).await;
        let manager = create(&mut tx, "hr.employee", employee(company, lead, "Lead")).await;
        users.push(lead);
        let customer = xid(&mut tx, "base", "partner_demo_griya_persada").await;
        let project = create(
            &mut tx,
            "project.project",
            RawVals::new()
                .set_cell("name", Cell::Str("Installation".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("partner_id", Cell::Id(customer)),
        )
        .await
        .int()
        .unwrap();
        let task = create(
            &mut tx,
            "project.task",
            RawVals::new()
                .set_cell("name", Cell::Str("Wire the cabinet".into()))
                .set_cell("project_id", Cell::Id(project))
                .set_commands("user_ids", [Command::link(real(users[0]))]),
        )
        .await
        .int()
        .unwrap();
        let template = xid(&mut tx, "product", "product_demo_konsultasi").await;
        tx.env()
            .records("product.template")
            .unwrap()
            .browse([template])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("invoice_policy", Cell::Str("delivery".into())),
            )
            .await
            .unwrap();
        let product: i64 = tx
            .query(
                "SELECT id FROM product_product WHERE product_tmpl_id=$1 ORDER BY id LIMIT 1",
                &[&template],
            )
            .await
            .unwrap()[0]
            .get(0);
        let mut confirmed = Vec::new();
        for _ in 0..orders {
            let order = create(
                &mut tx,
                "sale.order",
                RawVals::new()
                    .set_cell("partner_id", Cell::Id(customer))
                    .set_cell("company_id", Cell::Id(company)),
            )
            .await;
            let rate = create(
                &mut tx,
                "sale.order.line",
                RawVals::new()
                    .set_cell("order_id", Cell::Id(order.int().unwrap()))
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("product_uom_qty", number(20))
                    .set_cell("price_unit", number(90)),
            )
            .await;
            order
                .call::<_, ()>(&mut tx, "action_confirm", ())
                .await
                .unwrap();
            confirmed.push((order.int().unwrap(), rate.int().unwrap()));
        }
        if modules.contains(&"hr_leave_timesheet") {
            share_reviews(&mut tx, company).await;
        }
        tx.commit().await.unwrap();
        drop(tx);
        let orm = support::policy_orm(&db, &installed).await;
        Self {
            _db: db,
            orm,
            company,
            users,
            manager: manager.int().unwrap(),
            project,
            task,
            orders: confirmed,
        }
    }

    async fn begin(&self, user: i64) -> Transaction {
        self.orm
            .begin_with(
                UserId::new(user).unwrap(),
                Context::new().with_company_id(self.company),
            )
            .await
            .unwrap()
    }

    /// The system, with an operation identity for the audited changes.
    async fn system(&self) -> Transaction {
        erp_testkit::begin_audited_fixture_with(
            &self.orm,
            BeginOptions::new(SUPERUSER_ID).context(Context::new().with_company_id(self.company)),
        )
        .await
        .unwrap()
    }

    async fn hire(&self, user: i64, name: &'static str, cost: Option<i64>) -> i64 {
        let mut tx = self.system().await;
        let mut vals =
            employee(self.company, user, name).set_cell("parent_id", Cell::Id(self.manager));
        if let Some(cost) = cost {
            vals = vals.set_cell("hourly_cost", number(cost));
        }
        let id = create(&mut tx, "hr.employee", vals).await.int().unwrap();
        tx.commit().await.unwrap();
        id
    }

    /// Submit the week of an entry as its employee.
    async fn submit(&self, user: i64, entry: i64) -> i64 {
        let mut tx = self.begin(user).await;
        let week = week_of(&mut tx, entry).await;
        decide(&mut tx, week, "submit", "").await.unwrap();
        tx.commit().await.unwrap();
        week
    }

    async fn review(&self, user: i64, week: i64, decision: &str, reason: &str) {
        let mut tx = self.begin(user).await;
        decide(&mut tx, week, decision, reason).await.unwrap();
        tx.commit().await.unwrap();
    }
}

fn number(value: i64) -> Cell {
    Cell::Decimal(Decimal::from(value))
}
fn real(id: i64) -> RecId {
    RecId::from_real(id).unwrap()
}
fn employee(company: i64, user: i64, name: &'static str) -> RawVals {
    RawVals::new()
        .set_cell("name", Cell::Str(name.into()))
        .set_cell("company_id", Cell::Id(company))
        .set_cell("user_id", Cell::Id(user))
        .set_cell("tz", Cell::Str("Asia/Jakarta".into()))
}
fn record(tx: &Transaction, model: &str, id: i64) -> Records {
    tx.env().records(model).unwrap().browse([id]).unwrap()
}
async fn week_of(tx: &mut Transaction, entry: i64) -> i64 {
    record(tx, ENTRY, entry)
        .related(tx, "week_id")
        .await
        .unwrap()
        .int()
        .unwrap()
}
async fn log(
    tx: &mut Transaction,
    date: &str,
    source: (&str, i64),
    minutes: i64,
    billable: bool,
) -> Result<i64> {
    let args = (
        date.to_owned(),
        source.0.to_owned(),
        source.1,
        format!("Work of {minutes} minutes"),
        minutes,
        billable,
    );
    let entries = tx.env().records(ENTRY).unwrap();
    entries.call(tx, "log_work", args).await
}
async fn correct(tx: &mut Transaction, entry: i64, date: &str, minutes: i64) -> Result<i64> {
    let args = (date.to_owned(), minutes, format!("Correct {minutes}"));
    record(tx, ENTRY, entry)
        .call(tx, "correct_entry", args)
        .await
}
async fn decide(tx: &mut Transaction, week: i64, decision: &str, reason: &str) -> Result<()> {
    record(tx, WEEK, week)
        .call(tx, "decide", (decision.to_owned(), reason.to_owned()))
        .await
}
/// The text of a refusal, without what the call did before it.
async fn refusal<T>(
    tx: &mut Transaction,
    call: impl AsyncFnOnce(&mut Transaction) -> Result<T>,
) -> String {
    match tx.savepoint(call).await {
        Ok(_) => panic!("expected a refusal"),
        Err(error) => error.to_string(),
    }
}
async fn release(tx: &mut Transaction, entry: i64) -> Result<Json> {
    let action: Value = record(tx, ENTRY, entry)
        .call(tx, "action_release_hours", ())
        .await?;
    erp_fields::convert::value_to_json(&action)
}
async fn withdraw(tx: &mut Transaction, entry: i64) -> Result<()> {
    record(tx, ENTRY, entry)
        .call(tx, "action_withdraw_hours", ())
        .await
}
/// Order, delivered quantity and price of every line that was made for an entry, oldest first.
async fn lines(tx: &mut Transaction, entry: i64) -> Vec<(i64, Decimal, Decimal)> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT order_id::bigint, qty_delivered, price_unit FROM sale_order_line
         WHERE name LIKE '% · TS-' || $1::bigint ORDER BY id",
        &[&entry],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1), row.get(2)))
    .collect()
}
/// What Approved Billable Time shows with the filter it opens with.
async fn to_release(tx: &mut Transaction) -> Vec<i64> {
    let domain = erp_sdk::Domain::from_json(&erp_sdk::serde_json::json!([
        ["billable", "=", true],
        ["state", "=", "approved"],
        ["release_ids", "=", false]
    ]))
    .unwrap();
    let mut found = tx
        .env()
        .records(ENTRY)
        .unwrap()
        .search(tx, &domain)
        .await
        .unwrap()
        .ids();
    found.sort_unstable();
    found
}
/// What the menu Awaiting My Approval lists for the user of the transaction.
async fn awaiting(tx: &mut Transaction) -> Vec<i64> {
    let action = xid(tx, "hr_timesheet", "review_action").await;
    let action = record(tx, "ir.actions.act_window", action).sudo(true);
    let Cell::Str(domain) = action.cell(tx, "domain").await.unwrap() else {
        panic!("the action has no domain");
    };
    let mut domain = domain.to_string();
    let user = tx.env().uid().to_string();
    for (python, json) in [
        ("(", "["),
        (")", "]"),
        ("'", "\""),
        ("False", "false"),
        ("uid", user.as_str()),
    ] {
        domain = domain.replace(python, json);
    }
    let domain: Json = domain.parse().unwrap();
    let domain = erp_sdk::Domain::from_json(&domain).unwrap();
    let weeks = tx.env().records(WEEK).unwrap();
    weeks.search(tx, &domain).await.unwrap().ids()
}
/// Register a departure, and give the message that HR reads.
async fn depart(tx: &mut Transaction, employee: i64, archive: &str) -> String {
    let reason = xid(tx, "hr", "hr_departure_reason_resigned").await;
    let mut vals = RawVals::new()
        .set_cell("employee_id", Cell::Id(employee))
        .set_cell("departure_reason_id", Cell::Id(reason))
        .set_cell("departure_date", Cell::Date(Date::today()));
    for option in ["archive_employee", "archive_user"] {
        vals = vals.set_cell(option, Cell::Bool(option == archive));
    }
    let departure = create(tx, "hr.departure.wizard", vals).await;
    let notice: Value = departure
        .call(tx, "action_register_departure", ())
        .await
        .unwrap();
    let notice = erp_fields::convert::value_to_json(&notice).unwrap();
    notice["params"]["message"].as_str().unwrap().to_owned()
}
/// Hourly cost, labour cost, and the number, minutes and cost of the analytic shares.
async fn cost(tx: &mut Transaction, entry: i64) -> (Decimal, Decimal, i64, i64, Decimal) {
    tx.flush().await.unwrap();
    let rows = tx
        .query(
            "SELECT COALESCE(e.hourly_cost,-1), COALESCE(e.labour_cost,-1), count(s.id),
                    COALESCE(sum(s.minutes),0)::bigint, COALESCE(sum(s.labour_cost),0)
             FROM hr_timesheet_entry e LEFT JOIN hr_timesheet_cost_share s ON s.entry_id=e.id
             WHERE e.id=$1 GROUP BY e.id",
            &[&entry],
        )
        .await
        .unwrap();
    let row = &rows[0];
    (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4))
}
fn valued(rate: i64, minutes: i64) -> (Decimal, Decimal, i64, i64, Decimal) {
    let amount = Decimal::from(rate * minutes / 60);
    (Decimal::from(rate), amount, 1, minutes, amount)
}
async fn history(tx: &mut Transaction, week: i64) -> Vec<(String, i64)> {
    tx.query(
        "SELECT name, actor_id::bigint FROM hr_timesheet_review WHERE week_id=$1 ORDER BY id",
        &[&week],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1)))
    .collect()
}
async fn contract(tx: &mut Transaction, office: &Office, project: i64, rate: i64) -> i64 {
    create(
        tx,
        "sale.timesheet.contract",
        RawVals::new()
            .set_cell("company_id", Cell::Id(office.company))
            .set_cell("project_id", Cell::Id(project))
            .set_cell("rate_line_id", Cell::Id(rate)),
    )
    .await
    .int()
    .unwrap()
}
async fn hours(tx: &mut Transaction, contract: i64) -> [Cell; 3] {
    let contract = record(tx, "sale.timesheet.contract", contract);
    [
        contract.cell(tx, "sold_hours").await.unwrap(),
        contract.cell(tx, "released_hours").await.unwrap(),
        contract.cell(tx, "remaining_hours").await.unwrap(),
    ]
}

/// Sales bills approved time without a Project role: in hundredths of an hour, on a locked order,
/// one entry or a selection at a time. Hours that are not invoiced can be taken back and billed
/// again at another price or on another order.
#[test]
fn sales_releases_rounded_hours_and_takes_them_back() {
    support::run(|| async {
        let office = Office::open(
            &["sale_timesheet"],
            &[
                ("site-worker", &[("project", "group_project_user")]),
                ("sales-manager", &[("sales_team", "group_sale_manager")]),
                (
                    "sales-colleague",
                    &[("sales_team", "group_sale_salesman_all_leads")],
                ),
            ],
            3,
        )
        .await;
        let [worker, manager, seller, lead] = office.users[..] else {
            panic!("four users");
        };
        office.hire(worker, "Site worker", Some(100)).await;
        let [(first, rate), (second, second_rate), (third, third_rate)] = office.orders[..] else {
            panic!("three orders");
        };

        // The sales manager links projects with a customer to their orders.
        let mut tx = office.system().await;
        let customer = record(&tx, "project.project", office.project)
            .cell(&mut tx, "partner_id")
            .await
            .unwrap();
        let other_project = create(
            &mut tx,
            "project.project",
            RawVals::new()
                .set_cell("name", Cell::Str("Maintenance".into()))
                .set_cell("company_id", Cell::Id(office.company))
                .set_cell("partner_id", customer),
        )
        .await
        .int()
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(manager).await;
        for kind in ["list", "form"] {
            let model = "sale.timesheet.contract";
            form(&mut tx, model, Value::False, kind, "remaining_hours").await;
        }
        let agreed = contract(&mut tx, &office, office.project, rate).await;
        let moved = contract(&mut tx, &office, other_project, second_rate).await;
        assert_eq!(
            hours(&mut tx, agreed).await,
            [number(20), number(0), number(20)]
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.system().await;
        record(&tx, "project.project", office.project)
            .write(
                &mut tx,
                RawVals::new().set_cell("privacy_visibility", Cell::Str("followers".into())),
            )
            .await
            .unwrap();
        record(&tx, "sale.order", first)
            .call::<_, ()>(&mut tx, "action_lock", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        // Somebody assigned to a task of an invitation-only project logs time on the task only.
        let mut tx = office.begin(worker).await;
        let project = ("project.project", office.project);
        assert!(log(&mut tx, "2020-02-05", project, 20, true).await.is_err());
        let task = ("project.task", office.task);
        let short = log(&mut tx, "2020-02-05", task, 20, true).await.unwrap();
        let hour = log(&mut tx, "2020-02-05", task, 60, true).await.unwrap();
        let long = log(&mut tx, "2020-02-06", task, 90, true).await.unwrap();
        let elsewhere = ("project.project", other_project);
        let other = log(&mut tx, "2020-02-06", elsewhere, 60, true)
            .await
            .unwrap();
        let entry = record(&tx, ENTRY, short);
        assert_eq!(
            entry.cell(&mut tx, "task_id").await.unwrap(),
            Cell::Id(office.task)
        );
        assert_eq!(
            entry.cell(&mut tx, "project_id").await.unwrap(),
            Cell::Id(office.project)
        );
        tx.commit().await.unwrap();
        drop(tx);
        let week = office.submit(worker, short).await;
        office.review(lead, week, "approve", "").await;

        let mut tx = office.begin(seller).await;
        for (name, kind, control) in [
            ("billable_search", "search", "to_release"),
            ("billable_list", "list", "released_order_id"),
            ("time_entry_sales_form", "form", "action_withdraw_hours"),
        ] {
            let view = xid(&mut tx, "sale_timesheet", name).await;
            form(&mut tx, ENTRY, Value::Int(view), kind, control).await;
        }
        assert!(
            record(&tx, "project.project", office.project)
                .cell(&mut tx, "name")
                .await
                .is_err()
        );
        assert_eq!(to_release(&mut tx).await, [short, hour, long, other]);
        for _ in 0..2 {
            assert_eq!(release(&mut tx, short).await.unwrap()["res_id"], first);
        }
        let third_of_an_hour = Decimal::new(33, 2);
        assert_eq!(
            lines(&mut tx, short).await,
            [(first, third_of_an_hour, Decimal::from(90))]
        );
        assert_eq!(
            record(&tx, ENTRY, short)
                .cell(&mut tx, "released_order_id")
                .await
                .unwrap(),
            Cell::Id(first)
        );
        assert_eq!(
            record(&tx, "sale.order", first)
                .cell(&mut tx, "locked")
                .await
                .unwrap(),
            Cell::Bool(true)
        );
        tx.commit().await.unwrap();
        drop(tx);

        // An invoice holds the hours, a credit note frees them. The agreed price was wrong.
        let mut tx = office.system().await;
        let order = record(&tx, "sale.order", first);
        order
            .call::<_, Value>(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap();
        let invoiced = tx
            .query(
                "SELECT i.move_id::bigint, i.quantity FROM sale_invoice_item x
                 JOIN account_move_line i ON i.id=x.invoice_item_id
                 JOIN sale_order_line l ON l.id=x.sale_line_id WHERE l.order_id=$1",
                &[&first],
            )
            .await
            .unwrap();
        assert_eq!(invoiced.len(), 1);
        assert_eq!(invoiced[0].get::<_, Decimal>(1), third_of_an_hour);
        let invoice: i64 = invoiced[0].get(0);
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(seller).await;
        let refused = refusal(&mut tx, async |tx| withdraw(tx, short).await).await;
        assert!(refused.contains("on an invoice"), "{refused}");
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = office.system().await;
        let document = record(&tx, "account.move", invoice);
        document
            .write(
                &mut tx,
                RawVals::new().set_cell("invoice_date", Cell::Date(Date::today())),
            )
            .await
            .unwrap();
        document
            .call::<_, ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let wizard = create(
            &mut tx,
            "account.move.reversal",
            RawVals::new()
                .set_cell("move_id", Cell::Id(invoice))
                .set_cell("refund_method", Cell::Str("cancel".into()))
                .set_cell("reason", Cell::Str("Wrong price".into())),
        )
        .await;
        wizard
            .call::<_, Value>(&mut tx, "reverse_moves", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(seller).await;
        withdraw(&mut tx, short).await.unwrap();
        let refused = refusal(&mut tx, async |tx| withdraw(tx, short).await).await;
        assert!(refused.contains("not released"), "{refused}");
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.system().await;
        let order = record(&tx, "sale.order", first);
        assert_nothing_to_invoice(&mut tx, &order).await;
        order
            .call::<_, ()>(&mut tx, "action_unlock", ())
            .await
            .unwrap();
        record(&tx, "sale.order.line", rate)
            .write(&mut tx, RawVals::new().set_cell("price_unit", number(120)))
            .await
            .unwrap();
        order
            .call::<_, ()>(&mut tx, "action_lock", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(seller).await;
        release(&mut tx, short).await.unwrap();
        assert_eq!(
            lines(&mut tx, short).await,
            [
                (first, Decimal::ZERO, Decimal::from(90)),
                (first, third_of_an_hour, Decimal::from(120))
            ]
        );
        tx.commit().await.unwrap();
        drop(tx);

        // Two corrections of ten minutes take back exactly the third of an hour.
        let mut tx = office.begin(worker).await;
        let mut corrections = Vec::new();
        for (entry, minutes) in [(short, -10), (short, -10), (hour, -30)] {
            corrections.push(
                correct(&mut tx, entry, "2020-02-12", minutes)
                    .await
                    .unwrap(),
            );
        }
        tx.commit().await.unwrap();
        drop(tx);
        let week = office.submit(worker, corrections[0]).await;
        office.review(lead, week, "approve", "").await;
        let mut tx = office.begin(seller).await;
        let selection: Vec<RealId> = [corrections[2], corrections[1], corrections[0], long, hour]
            .iter()
            .map(|id| RealId::new(*id).unwrap())
            .collect();
        let action = xid(&mut tx, "sale_timesheet", "action_release_selected").await;
        let request = RunRequest::new(ActionId::new(action).unwrap(), ENTRY, &selection);
        let env = tx.env();
        let opened = run_server_action(&mut tx, &env, &request)
            .await
            .unwrap()
            .unwrap()
            .into_value();
        assert_eq!(opened["res_id"], first);
        assert_eq!(to_release(&mut tx).await, [other]);
        let mut quantities = Vec::new();
        for entry in [corrections[0], corrections[1], corrections[2], hour, long] {
            let made = lines(&mut tx, entry).await;
            assert_eq!(made.len(), 1);
            quantities.push(made[0].1);
        }
        assert_eq!(
            quantities,
            [
                Decimal::new(-16, 2),
                Decimal::new(-17, 2),
                Decimal::new(-5, 1),
                Decimal::ONE,
                Decimal::new(15, 1)
            ]
        );
        let refused = refusal(&mut tx, async |tx| withdraw(tx, hour).await).await;
        assert!(
            refused.contains(&format!("TS-{}", corrections[2])),
            "{refused}"
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(manager).await;
        assert_eq!(
            hours(&mut tx, agreed).await,
            [number(20), number(2), number(18)]
        );
        tx.commit().await.unwrap();
        drop(tx);

        // The hours on a cancelled order go to its replacement and never come back to the first.
        let mut tx = office.begin(seller).await;
        assert_eq!(release(&mut tx, other).await.unwrap()["res_id"], second);
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.system().await;
        let cancelled = record(&tx, "sale.order", second);
        cancelled
            .call::<_, ()>(&mut tx, "action_cancel", ())
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(seller).await;
        let refused = refusal(&mut tx, async |tx| release(tx, other).await).await;
        assert!(refused.contains("cancelled sales order"), "{refused}");
        withdraw(&mut tx, other).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(manager).await;
        record(&tx, "sale.timesheet.contract", moved)
            .write(
                &mut tx,
                RawVals::new().set_cell("rate_line_id", Cell::Id(third_rate)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(seller).await;
        assert_eq!(release(&mut tx, other).await.unwrap()["res_id"], third);
        assert_eq!(
            lines(&mut tx, other).await,
            [
                (second, Decimal::ZERO, Decimal::from(90)),
                (third, Decimal::ONE, Decimal::from(90))
            ]
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.system().await;
        let cancelled = record(&tx, "sale.order", second);
        for step in ["action_draft", "action_confirm"] {
            cancelled.call::<_, ()>(&mut tx, step, ()).await.unwrap();
        }
        assert_nothing_to_invoice(&mut tx, &cancelled).await;
        let notes: i64 = tx
            .query(
                "SELECT count(*) FROM mail_message WHERE model='sale.order' AND res_id=$1
                 AND body LIKE '%no longer billed%'",
                &[&second],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(notes, 1);
        tx.rollback().await.unwrap();
    });
}

/// The reviewer opens an approved week again while nobody uses its hours, an analyst values time
/// that was approved without a rate, and the reviewer or HR closes the weeks of people who left.
#[test]
fn approved_weeks_are_reopened_valued_and_closed_for_people_who_left() {
    support::run(|| async {
        let office = Office::open(
            &["sale_timesheet", "helpdesk_timesheet", "hr_leave_timesheet"],
            &[
                (
                    "site-worker",
                    &[
                        ("project", "group_project_user"),
                        ("helpdesk", "group_helpdesk_agent"),
                    ],
                ),
                ("newcomer", &[]),
                ("time-reviewer", &[]),
                (
                    "sales-colleague",
                    &[
                        ("sales_team", "group_sale_manager"),
                        ("project", "group_project_user"),
                    ],
                ),
                ("cost-analyst", &[("hr_timesheet", "group_cost")]),
                ("project-manager", &[("project", "group_project_manager")]),
                ("hr-manager", &[("hr", "group_hr_manager")]),
            ],
            1,
        )
        .await;
        let [
            worker,
            newcomer,
            reviewer,
            seller,
            analyst,
            planner,
            hr,
            lead,
        ] = office.users[..]
        else {
            panic!("eight users");
        };
        let person = office.hire(worker, "Site worker", Some(150_000)).await;
        let joiner = office.hire(newcomer, "Newcomer", None).await;
        let task = ("project.task", office.task);
        let internal = ("internal", 0);

        let mut tx = office.begin(worker).await;
        let wednesday = log(&mut tx, "2020-02-05", task, 60, true).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(lead).await;
        let week = week_of(&mut tx, wednesday).await;
        let refused = refusal(&mut tx, async |tx| {
            decide(tx, week, "approve", "Late").await
        })
        .await;
        assert!(refused.contains("The week has changed"), "{refused}");
        tx.rollback().await.unwrap();
        drop(tx);
        assert_eq!(office.submit(worker, wednesday).await, week);
        office.review(lead, week, "approve", "").await;

        // Friday was forgotten. The reviewer that HR assigned meanwhile opens the week again.
        let mut tx = office.system().await;
        assert_eq!(cost(&mut tx, wednesday).await, valued(150_000, 60));
        record(&tx, "hr.employee", person)
            .write(
                &mut tx,
                RawVals::new().set_cell("timesheet_reviewer_id", Cell::Id(reviewer)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(worker).await;
        assert!(log(&mut tx, "2020-02-07", task, 90, true).await.is_err());
        let refused = refusal(&mut tx, async |tx| decide(tx, week, "reopen", "Mine").await).await;
        assert!(refused.contains("Only the owner can submit"), "{refused}");
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = office.begin(reviewer).await;
        let grid: Value = tx
            .env()
            .records(WEEK)
            .unwrap()
            .call(&mut tx, "weekly", (String::new(), week))
            .await
            .unwrap();
        let grid = erp_fields::convert::value_to_json(&grid).unwrap();
        assert_eq!(grid["state"], "approved");
        assert_eq!(grid["manager"], true);
        assert_eq!(grid["gone"], false);
        let refused = refusal(&mut tx, async |tx| decide(tx, week, "reopen", " ").await).await;
        assert!(refused.contains("Explain why"), "{refused}");
        decide(&mut tx, week, "reopen", "Friday was forgotten")
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(worker).await;
        let none = (
            Decimal::NEGATIVE_ONE,
            Decimal::NEGATIVE_ONE,
            0,
            0,
            Decimal::ZERO,
        );
        assert_eq!(cost(&mut tx, wednesday).await, none);
        let friday = log(&mut tx, "2020-02-07", task, 90, true).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        office.submit(worker, friday).await;
        office.review(reviewer, week, "approve", "").await;
        let mut tx = office.system().await;
        assert_eq!(cost(&mut tx, wednesday).await, valued(150_000, 60));
        assert_eq!(cost(&mut tx, friday).await, valued(150_000, 90));
        assert_eq!(
            history(&mut tx, week).await,
            [
                ("Submitted".to_owned(), worker),
                ("Approved".to_owned(), lead),
                ("Reopened".to_owned(), reviewer),
                ("Submitted".to_owned(), worker),
                ("Approved".to_owned(), reviewer),
            ]
        );
        tx.rollback().await.unwrap();
        drop(tx);

        // The project manager sees how much was worked, not who did it.
        let mut tx = office.begin(planner).await;
        for (model, id) in [
            ("project.project", office.project),
            ("project.task", office.task),
        ] {
            form(&mut tx, model, Value::False, "form", "logged_hours").await;
            assert_eq!(
                record(&tx, model, id)
                    .cell(&mut tx, "logged_hours")
                    .await
                    .unwrap(),
                Cell::Decimal(Decimal::new(25, 1))
            );
        }
        // The open form keeps the total when the project is taken off the task.
        let changed = record(&tx, "project.task", office.task)
            .web_call(
                &mut tx,
                "onchange",
                &erp_orm::ir_default::json_to_value(&erp_sdk::serde_json::json!({
                    "values": {"project_id": false},
                    "field_names": ["project_id"],
                    "fields_spec": {"project_id": {}, "logged_hours": {}},
                })),
            )
            .await
            .unwrap();
        let changed = erp_fields::convert::value_to_json(&changed).unwrap();
        assert_eq!(changed["value"].get("logged_hours"), None, "{changed}");
        assert!(
            record(&tx, ENTRY, friday)
                .cell(&mut tx, "name")
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
        drop(tx);

        // Approved hours wait for their release in this company, so their project does not leave it.
        let mut tx = office.system().await;
        let to = |company: i64| RawVals::new().set_cell("company_id", Cell::Id(company));
        let currency = record(&tx, "res.company", office.company)
            .cell(&mut tx, "currency_id")
            .await
            .unwrap();
        let elsewhere = create(
            &mut tx,
            "res.company",
            RawVals::new()
                .set_cell("name", Cell::Str("Sister company".into()))
                .set_cell("currency_id", currency),
        )
        .await
        .int()
        .unwrap();
        let project = record(&tx, "project.project", office.project);
        let refused = refusal(&mut tx, async |tx| project.write(tx, to(elsewhere)).await).await;
        assert!(
            refused.contains("time entries of another company"),
            "{refused}"
        );
        for (model, id) in [
            ("project.project", office.project),
            ("project.task", office.task),
        ] {
            let company = record(&tx, model, id).cell(&mut tx, "company_id").await;
            assert_eq!(company.unwrap(), Cell::Id(office.company), "{model}");
        }
        // Every company may share it, and it may go back to the company of the time.
        let shared = RawVals::new().set_cell("company_id", Cell::Null);
        for vals in [shared, to(office.company)] {
            project.write(&mut tx, vals).await.unwrap();
        }
        // A project without time moves freely.
        let unused = to(office.company).set_cell("name", Cell::Str("Not started".into()));
        let unused = create(&mut tx, "project.project", unused).await;
        unused.write(&mut tx, to(elsewhere)).await.unwrap();
        tx.rollback().await.unwrap();
        drop(tx);

        // Hours on an order, and hours that a later correction builds on, stay approved.
        let mut tx = office.begin(seller).await;
        contract(&mut tx, &office, office.project, office.orders[0].1).await;
        release(&mut tx, wednesday).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(reviewer).await;
        let refused = refusal(&mut tx, async |tx| {
            decide(tx, week, "reopen", "Again").await
        })
        .await;
        assert!(refused.contains("Ask Sales to withdraw"), "{refused}");
        assert!(refused.contains("Work of 60 minutes"), "{refused}");
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = office.begin(seller).await;
        withdraw(&mut tx, wednesday).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        // An agent logs ticket time also when the ticket's follow-up work is not theirs to read.
        let mut tx = office.system().await;
        let private = create(
            &mut tx,
            "project.project",
            RawVals::new()
                .set_cell("name", Cell::Str("Board matters".into()))
                .set_cell("privacy_visibility", Cell::Str("followers".into()))
                .set_cell("company_id", Cell::Id(office.company)),
        )
        .await;
        let hidden = create(
            &mut tx,
            "project.task",
            RawVals::new()
                .set_cell("name", Cell::Str("Hidden follow-up".into()))
                .set_cell("project_id", Cell::Id(private.int().unwrap())),
        )
        .await;
        let team = xid(&mut tx, "helpdesk", "team_support").await;
        let ticket = create(
            &mut tx,
            "helpdesk.ticket",
            RawVals::new()
                .set_cell("name", Cell::Str("Printer".into()))
                .set_cell("team_id", Cell::Id(team))
                .set_cell("followup_task_id", Cell::Id(hidden.int().unwrap())),
        )
        .await
        .int()
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(worker).await;
        let correction = correct(&mut tx, wednesday, "2020-02-12", -30)
            .await
            .unwrap();
        let support = log(
            &mut tx,
            "2020-02-12",
            ("helpdesk.ticket", ticket),
            30,
            false,
        )
        .await
        .unwrap();
        let entry = record(&tx, ENTRY, support);
        for (field, expected) in [
            ("ticket_id", Cell::Id(ticket)),
            ("task_id", Cell::Null),
            ("project_id", Cell::Null),
        ] {
            assert_eq!(entry.cell(&mut tx, field).await.unwrap(), expected);
        }
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(reviewer).await;
        let refused = refusal(&mut tx, async |tx| {
            decide(tx, week, "reopen", "Again").await
        })
        .await;
        assert!(refused.contains("was corrected on 2020-02-12"), "{refused}");
        tx.rollback().await.unwrap();
        drop(tx);

        // Time approved without a rate is valued later, together with its corrections.
        let mut tx = office.begin(newcomer).await;
        let unvalued = log(&mut tx, "2020-02-05", internal, 60, false)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let approved = office.submit(newcomer, unvalued).await;
        office.review(lead, approved, "approve", "").await;
        let mut tx = office.begin(newcomer).await;
        let shorter = correct(&mut tx, unvalued, "2020-02-12", -30).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let approved = office.submit(newcomer, shorter).await;
        office.review(lead, approved, "approve", "").await;
        let without_cost = async |tx: &mut Transaction| {
            let domain = erp_sdk::Domain::from_json(&erp_sdk::serde_json::json!([
                ["state", "=", "approved"],
                "|",
                ["hourly_cost", "=", 0],
                ["hourly_cost", "=", false]
            ]))
            .unwrap();
            let entries = tx.env().records(ENTRY).unwrap();
            let mut found = entries.search(tx, &domain).await.unwrap().ids();
            found.sort_unstable();
            found
        };
        let value = async |tx: &mut Transaction| {
            let entries = tx.env().records(ENTRY).unwrap();
            let entries = entries.browse([shorter, unvalued]).unwrap();
            entries.call::<_, ()>(tx, "action_value_time", ()).await
        };
        let mut tx = office.begin(analyst).await;
        form(&mut tx, ENTRY, Value::False, "search", "without_cost").await;
        assert_eq!(without_cost(&mut tx).await, [unvalued, shorter]);
        assert_eq!(
            cost(&mut tx, unvalued).await,
            (Decimal::ZERO, Decimal::ZERO, 1, 60, Decimal::ZERO)
        );
        let refused = refusal(&mut tx, value).await;
        assert!(refused.contains("Ask HR to set"), "{refused}");
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = office.system().await;
        record(&tx, "hr.employee", joiner)
            .write(
                &mut tx,
                RawVals::new().set_cell("hourly_cost", number(150_000)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(lead).await;
        let refused = refusal(&mut tx, value).await;
        assert!(refused.contains("labour cost analyst"), "{refused}");
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = office.begin(analyst).await;
        let action = xid(&mut tx, "hr_timesheet", "action_value_selected").await;
        let selection = [shorter, unvalued].map(|id| RealId::new(id).unwrap());
        let request = RunRequest::new(ActionId::new(action).unwrap(), ENTRY, &selection);
        let env = tx.env();
        run_server_action(&mut tx, &env, &request).await.unwrap();
        assert_eq!(cost(&mut tx, unvalued).await, valued(150_000, 60));
        assert_eq!(cost(&mut tx, shorter).await, valued(150_000, -30));
        assert!(without_cost(&mut tx).await.is_empty());
        let refused = refusal(&mut tx, value).await;
        assert!(refused.contains("already has an hourly cost"), "{refused}");
        tx.commit().await.unwrap();
        drop(tx);

        // The newcomer leaves with an open week and a running timer.
        let mut tx = office.begin(newcomer).await;
        let last = log(&mut tx, "2020-03-03", internal, 60, false)
            .await
            .unwrap();
        let grid: Value = tx
            .env()
            .records(WEEK)
            .unwrap()
            .call(&mut tx, "weekly", (String::new(), 0_i64))
            .await
            .unwrap();
        let grid = erp_fields::convert::value_to_json(&grid).unwrap();
        let today = grid["date"].as_str().unwrap().to_owned();
        let timer = log(&mut tx, &today, internal, 0, false).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.system().await;
        let message = depart(&mut tx, joiner, "archive_employee").await;
        assert!(message.contains("The employee is archived"), "{message}");
        assert!(message.contains("2020-03-02"), "{message}");
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(lead).await;
        let open = week_of(&mut tx, last).await;
        assert!(awaiting(&mut tx).await.contains(&open));
        let refused = refusal(&mut tx, async |tx| decide(tx, open, "approve", "").await).await;
        assert!(refused.contains("Explain why"), "{refused}");
        decide(&mut tx, open, "approve", "Left on the last working day")
            .await
            .unwrap();
        assert_eq!(cost(&mut tx, last).await, valued(150_000, 60));
        assert_eq!(
            history(&mut tx, open).await,
            [("Approved on behalf".to_owned(), lead)]
        );
        let timed = week_of(&mut tx, timer).await;
        let refused = refusal(&mut tx, async |tx| {
            decide(tx, timed, "approve", "Left").await
        })
        .await;
        assert!(refused.contains("discard the active timer"), "{refused}");
        record(&tx, ENTRY, timer)
            .call::<_, ()>(&mut tx, "discard_entry", ())
            .await
            .unwrap();
        let shorter = correct(&mut tx, last, "2020-03-10", -30).await.unwrap();
        let corrected = week_of(&mut tx, shorter).await;
        decide(&mut tx, corrected, "approve", "Left early that day")
            .await
            .unwrap();
        assert_eq!(cost(&mut tx, shorter).await, valued(150_000, -30));
        tx.commit().await.unwrap();
        drop(tx);

        // The newcomer returns with an assigned reviewer, and HR later closes only the login.
        let mut tx = office.system().await;
        let returned = record(&tx, "hr.employee", joiner);
        returned
            .call::<_, Value>(&mut tx, "action_cancel_departure", ())
            .await
            .unwrap();
        returned
            .write(
                &mut tx,
                RawVals::new().set_cell("timesheet_reviewer_id", Cell::Id(reviewer)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(newcomer).await;
        let late = log(&mut tx, "2020-03-17", internal, 60, false)
            .await
            .unwrap();
        let open = week_of(&mut tx, late).await;
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(reviewer).await;
        let hidden = tx.env().records(WEEK).unwrap();
        let hidden = hidden.search(&mut tx, &erp_sdk::Domain::TRUE).await;
        assert!(!hidden.unwrap().ids().contains(&open));
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = office.system().await;
        let message = depart(&mut tx, joiner, "archive_user").await;
        assert!(message.contains("The departure is saved"), "{message}");
        assert!(message.contains("2020-03-16"), "{message}");
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(reviewer).await;
        assert!(awaiting(&mut tx).await.contains(&open));
        decide(&mut tx, open, "approve", "The login is closed")
            .await
            .unwrap();
        assert_eq!(cost(&mut tx, late).await, valued(150_000, 60));
        let shorter = correct(&mut tx, late, "2020-03-24", -30).await.unwrap();
        let corrected = week_of(&mut tx, shorter).await;
        assert!(awaiting(&mut tx).await.contains(&corrected));
        tx.commit().await.unwrap();
        drop(tx);
        // An employee without any login is no different.
        let mut tx = office.system().await;
        record(&tx, "hr.employee", joiner)
            .write(&mut tx, RawVals::new().set_cell("user_id", Cell::Null))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(reviewer).await;
        assert!(awaiting(&mut tx).await.contains(&corrected));
        decide(&mut tx, corrected, "approve", "Left early that day")
            .await
            .unwrap();
        assert_eq!(cost(&mut tx, shorter).await, valued(150_000, -30));
        assert_eq!(
            history(&mut tx, corrected).await,
            [("Approved on behalf".to_owned(), reviewer)]
        );
        tx.commit().await.unwrap();
        drop(tx);

        // The worker moves to a sister company. A submitted week is decided before the move, an
        // open one goes to HR of the first company.
        let moving = office.submit(worker, correction).await;
        let mut tx = office.system().await;
        let currency = record(&tx, "res.company", office.company)
            .cell(&mut tx, "currency_id")
            .await
            .unwrap();
        let sister = create(
            &mut tx,
            "res.company",
            RawVals::new()
                .set_cell("name", Cell::Str("Sister company".into()))
                .set_cell("currency_id", currency),
        )
        .await
        .int()
        .unwrap();
        record(&tx, "res.users", worker)
            .write(
                &mut tx,
                RawVals::new().set_commands("company_ids", [Command::link(real(sister))]),
            )
            .await
            .unwrap();
        let transfer = async |tx: &mut Transaction| {
            record(tx, "hr.employee", person)
                .write(
                    tx,
                    RawVals::new()
                        .set_cell("company_id", Cell::Id(sister))
                        .set_cell("timesheet_reviewer_id", Cell::Null)
                        .set_cell("parent_id", Cell::Null),
                )
                .await
        };
        let refused = refusal(&mut tx, transfer).await;
        assert!(
            refused.contains("2020-02-10 waits for approval"),
            "{refused}"
        );
        tx.commit().await.unwrap();
        drop(tx);
        office
            .review(reviewer, moving, "return", "The employee moves first")
            .await;
        let mut tx = office.system().await;
        transfer(&mut tx).await.unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = office.begin(hr).await;
        decide(&mut tx, moving, "approve", "Moved to the sister company")
            .await
            .unwrap();
        assert_eq!(cost(&mut tx, correction).await, valued(150_000, -30));
        assert_eq!(cost(&mut tx, support).await, valued(150_000, 30));
        assert_eq!(
            history(&mut tx, moving).await.last().unwrap(),
            &("Approved on behalf".to_owned(), hr)
        );
        tx.rollback().await.unwrap();
    });
}
