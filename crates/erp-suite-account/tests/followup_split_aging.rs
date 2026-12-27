// SPDX-License-Identifier: MIT OR Apache-2.0
//! Follow-up aging of posted invoices with several payment-term installments: each open installment
//! ages on its own maturity, an invoice counts once as overdue, and the drill-down lists the invoices
//! with overdue receivables in company currency.
#![allow(clippy::unwrap_used, reason = "integration test fixtures")]

use erp_sdk::serde_json::Value as Json;
use erp_sdk::{Command, prelude::*};
use erp_testkit::Harness;

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

fn amount(value: &str) -> Cell {
    Cell::Decimal(value.parse().unwrap())
}

fn dec(value: &str) -> Decimal {
    value.parse().unwrap()
}

async fn create(tx: &mut Transaction, env: &Env, model: &str, vals: RawVals) -> Result<i64> {
    Ok(env.records(model)?.create(tx, vec![vals]).await?.ids()[0])
}

async fn account(tx: &mut Transaction, env: &Env, code: &str, kind: &str) -> Result<i64> {
    create(
        tx,
        env,
        "account.account",
        RawVals::new()
            .set_cell("name", text(code))
            .set_cell("code", text(code))
            .set_cell("account_type", text(kind)),
    )
    .await
}

/// A company with a receivable, an income and a bank account, a sales journal and one follow-up level.
struct Books {
    env: Env,
    currency: i64,
    company: i64,
    journal: i64,
    receivable: i64,
    income: i64,
    bank: i64,
    level: i64,
    today: Date,
}

async fn setup(tx: &mut Transaction) -> Result<Books> {
    let system = tx.env().clone();
    for (module, name) in [
        ("base", "group_system"),
        ("base", "group_user"),
        ("base", "group_erp_manager"),
        ("account", "group_account_manager"),
        ("account", "group_account_user"),
        ("account", "group_account_readonly"),
    ] {
        let row = tx.query("INSERT INTO res_groups(name) VALUES (jsonb_build_object('en_US',$1::text)) RETURNING id::int8", &[&name]).await?;
        let group: i64 = row[0].get(0);
        tx.execute(
            "INSERT INTO ir_model_data(module,name,model,res_id) VALUES ($1,$2,'res.groups',$3)",
            &[&module, &name, &group],
        )
        .await?;
    }
    let currency = create(
        tx,
        &system,
        "res.currency",
        RawVals::new()
            .set_cell("name", text("USD"))
            .set_cell("symbol", text("$"))
            .set_cell("rounding", amount("0.01")),
    )
    .await?;
    let company = create(
        tx,
        &system,
        "res.company",
        RawVals::new()
            .set_cell("name", text("Retail"))
            .set_cell("currency_id", Cell::Id(currency)),
    )
    .await?;
    let env = system.with_company(company)?;
    let receivable = create(
        tx,
        &env,
        "account.account",
        RawVals::new()
            .set_cell("name", text("1201"))
            .set_cell("code", text("1201"))
            .set_cell("account_type", text("asset_receivable"))
            .set_cell("reconcile", Cell::Bool(true)),
    )
    .await?;
    let income = account(tx, &env, "4010", "income").await?;
    let bank = account(tx, &env, "1010", "asset_cash").await?;
    let journal = create(
        tx,
        &env,
        "account.journal",
        RawVals::new()
            .set_cell("name", text("Sales"))
            .set_cell("code", text("SALE"))
            .set_cell("type", text("sale"))
            .set_cell("default_account_id", Cell::Id(income)),
    )
    .await?;
    let level = create(
        tx,
        &env,
        "account.followup.level",
        RawVals::new()
            .set_cell("name", text("First Reminder"))
            .set_cell("delay", Cell::Int(15))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await?;
    let today = erp_addon_base::company_calendar::business_date(tx, company).await?;
    Ok(Books {
        env,
        currency,
        company,
        journal,
        receivable,
        income,
        bank,
        level,
        today,
    })
}

async fn customer(tx: &mut Transaction, books: &Books, name: &str) -> Result<i64> {
    let pid = create(
        tx,
        &books.env,
        "res.partner",
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("is_company", Cell::Bool(true)),
    )
    .await?;
    books
        .env
        .records("res.partner")?
        .browse([pid])?
        .write(
            tx,
            RawVals::new().set_cell("property_account_receivable_id", Cell::Id(books.receivable)),
        )
        .await?;
    Ok(pid)
}

/// Each line specifies its kind, value and number of days after the invoice date.
async fn payment_term(
    tx: &mut Transaction,
    books: &Books,
    lines: &[(&str, &str, i32)],
) -> Result<i64> {
    let commands: Vec<Command> = lines
        .iter()
        .map(|&(kind, value, days)| {
            Command::create(
                RawVals::new()
                    .set_cell("value", text(kind))
                    .set_cell("value_amount", amount(value))
                    .set_cell("nb_days", Cell::Int(days)),
            )
        })
        .collect();
    create(
        tx,
        &books.env,
        "account.payment.term",
        RawVals::new()
            .set_cell("name", text("Installments"))
            .set_commands("line_ids", commands),
    )
    .await
}

/// A posted 100.00 customer invoice dated 60 days before the business date, on `term`.
async fn invoice(tx: &mut Transaction, books: &Books, partner: i64, term: i64) -> Result<i64> {
    let invoice_day = Date::from_days(books.today.days() - 60);
    let inv = create(
        tx,
        &books.env,
        "account.move",
        RawVals::new()
            .set_cell("move_type", text("out_invoice"))
            .set_cell("partner_id", Cell::Id(partner))
            .set_cell("journal_id", Cell::Id(books.journal))
            .set_cell("date", Cell::Date(invoice_day))
            .set_cell("invoice_date", Cell::Date(invoice_day))
            .set_cell("invoice_payment_term_id", Cell::Id(term))
            .set_commands(
                "invoice_line_ids",
                [Command::create(
                    RawVals::new()
                        .set_cell("name", text("Service"))
                        .set_cell("quantity", amount("1"))
                        .set_cell("price_unit", amount("100"))
                        .set_cell("account_id", Cell::Id(books.income)),
                )],
            ),
    )
    .await?;
    books
        .env
        .records("account.move")?
        .browse([inv])?
        .call::<_, ()>(tx, "action_post", ())
        .await?;
    Ok(inv)
}

#[derive(Debug, PartialEq)]
struct Followup {
    total_due: Decimal,
    total_overdue: Decimal,
    overdue_count: i64,
    max_days: i64,
    level: Option<i64>,
    status: String,
    summary: String,
}

/// Creates a follow-up statement for `partner` and reads back its computed values.
async fn followup(tx: &mut Transaction, books: &Books, partner: i64) -> Result<(i64, Followup)> {
    let report = create(
        tx,
        &books.env,
        "account.followup.report",
        RawVals::new()
            .set_cell("partner_id", Cell::Id(partner))
            .set_cell("company_id", Cell::Id(books.company)),
    )
    .await?;
    Ok((report, read_followup(tx, report).await?))
}

async fn read_followup(tx: &mut Transaction, report: i64) -> Result<Followup> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT total_due::text, total_overdue::text, overdue_invoice_count::int8, \
                    max_days_overdue::int8, followup_level_id::int8, status::text, COALESCE(summary, '') \
             FROM account_followup_report WHERE id=$1",
            &[&report],
        )
        .await?;
    let row = &rows[0];
    let values = Followup {
        total_due: row.get::<_, String>(0).parse().unwrap(),
        total_overdue: row.get::<_, String>(1).parse().unwrap(),
        overdue_count: row.get(2),
        max_days: row.get(3),
        level: row.get(4),
        status: row.get(5),
        summary: row.get(6),
    };
    Ok(values)
}

/// The account-move ids in the drill-down of `action_view_overdue_invoices`, sorted.
async fn drill_ids(tx: &mut Transaction, books: &Books, report: i64) -> Result<Vec<i64>> {
    let view = books
        .env
        .records("account.followup.report")?
        .browse([report])?
        .call::<_, Value>(tx, "action_view_overdue_invoices", ())
        .await?;
    let Value::Json(action) = view else {
        return Err(Error::invariant(
            "action_view_overdue_invoices returned no action.",
        ));
    };
    assert_eq!(action["res_model"], "account.move");
    let domain = Domain::from_json(&action["domain"])?;
    let mut ids: Vec<i64> = books
        .env
        .records("account.move")?
        .search(tx, &domain)
        .await?
        .ids()
        .to_vec();
    ids.sort_unstable();
    Ok(ids)
}

/// The journal dashboard's Late stat: its count, amount and the account-move ids its drill matches.
async fn late_stat(tx: &mut Transaction, books: &Books) -> Result<(i64, Decimal, Vec<i64>)> {
    tx.flush().await?;
    let journal = books
        .env
        .records("account.journal")?
        .browse([books.journal])?;
    let Cell::Str(card) = journal.cell(tx, "dashboard_card").await? else {
        return Err(Error::invariant("dashboard_card is not text."));
    };
    let card: Json = erp_sdk::serde_json::from_str(&card).unwrap();
    let late = card["stats"]
        .as_array()
        .unwrap()
        .iter()
        .find(|s| s["label"] == "Late")
        .ok_or_else(|| Error::invariant("The journal dashboard has no Late stat."))?;
    let domain = if late["domain"].is_null() {
        &late["action"]["domain"]
    } else {
        &late["domain"]
    };
    let count = late["count"].to_string().trim_matches('"').parse().unwrap();
    let amount = late["amount"]
        .to_string()
        .trim_matches('"')
        .parse()
        .unwrap();
    let mut ids: Vec<i64> = books
        .env
        .records("account.move")?
        .search(tx, &Domain::from_json(domain)?)
        .await?
        .ids()
        .to_vec();
    ids.sort_unstable();
    Ok((count, amount, ids))
}

#[tokio::test]
async fn split_installments_age_each_line_on_its_own_maturity() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    straddling_installments(&mut tx).await.unwrap();
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

/// One installment 60 days overdue and one 50 days in the future: only the first is overdue.
async fn straddling_installments(tx: &mut Transaction) -> Result<()> {
    let books = setup(tx).await?;
    let pid = customer(tx, &books, "Straddling").await?;
    let term = payment_term(tx, &books, &[("percent", "50", 0), ("percent", "50", 110)]).await?;
    let inv = invoice(tx, &books, pid, term).await?;
    let (report, f) = followup(tx, &books, pid).await?;
    assert_eq!(f.total_due, dec("100"));
    assert_eq!(f.total_overdue, dec("50"));
    assert_eq!(f.overdue_count, 1);
    assert_eq!(f.max_days, 60);
    assert_eq!(f.level, Some(books.level));
    assert_eq!(f.status, "in_need_of_action");
    assert!(f.summary.contains("60 day(s) overdue"), "{}", f.summary);
    assert!(f.summary.contains("not yet due"), "{}", f.summary);
    assert_eq!(drill_ids(tx, &books, report).await?, vec![inv]);
    assert_eq!(late_stat(tx, &books).await?, (1, dec("50"), vec![inv]));
    Ok(())
}

#[tokio::test]
async fn two_overdue_installments_count_one_invoice() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    two_overdue_installments(&mut tx).await.unwrap();
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

/// Two overdue installments on one invoice count as one overdue invoice. Another customer's
/// invoice on the same term is not part of this customer's statement or drill-down.
async fn two_overdue_installments(tx: &mut Transaction) -> Result<()> {
    let books = setup(tx).await?;
    let pid = customer(tx, &books, "Two late").await?;
    let other = customer(tx, &books, "Other customer").await?;
    let term = payment_term(tx, &books, &[("percent", "50", 0), ("percent", "50", 30)]).await?;
    let inv = invoice(tx, &books, pid, term).await?;
    let other_inv = invoice(tx, &books, other, term).await?;
    let (report, f) = followup(tx, &books, pid).await?;
    assert_eq!(f.total_due, dec("100"));
    assert_eq!(f.total_overdue, dec("100"));
    assert_eq!(f.overdue_count, 1);
    assert_eq!(f.max_days, 60);
    assert_eq!(f.level, Some(books.level));
    assert_eq!(f.status, "in_need_of_action");
    assert_eq!(drill_ids(tx, &books, report).await?, vec![inv]);
    let (other_report, other_f) = followup(tx, &books, other).await?;
    assert_eq!(other_f.total_overdue, dec("100"));
    assert_eq!(other_f.overdue_count, 1);
    assert_eq!(drill_ids(tx, &books, other_report).await?, vec![other_inv]);
    Ok(())
}

#[tokio::test]
async fn single_overdue_installment_control() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    single_overdue_installment(&mut tx).await.unwrap();
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

/// A single installment 60 days overdue: the statement, drill-down and dashboard all agree.
async fn single_overdue_installment(tx: &mut Transaction) -> Result<()> {
    let books = setup(tx).await?;
    let pid = customer(tx, &books, "Single").await?;
    let term = payment_term(tx, &books, &[("percent", "100", 0)]).await?;
    let inv = invoice(tx, &books, pid, term).await?;
    let (report, f) = followup(tx, &books, pid).await?;
    assert_eq!(f.total_due, dec("100"));
    assert_eq!(f.total_overdue, dec("100"));
    assert_eq!(f.overdue_count, 1);
    assert_eq!(f.max_days, 60);
    assert_eq!(f.level, Some(books.level));
    assert_eq!(f.status, "in_need_of_action");
    assert_eq!(drill_ids(tx, &books, report).await?, vec![inv]);
    assert_eq!(late_stat(tx, &books).await?, (1, dec("100"), vec![inv]));
    Ok(())
}

#[tokio::test]
async fn missing_maturity_uses_header_due_date_in_statement_and_drill() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    missing_maturity(&mut tx).await.unwrap();
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

async fn missing_maturity(tx: &mut Transaction) -> Result<()> {
    let books = setup(tx).await?;
    let pid = customer(tx, &books, "Missing maturity").await?;
    let late_term = payment_term(tx, &books, &[("percent", "100", 20)]).await?;
    let future_term = payment_term(tx, &books, &[("percent", "100", 110)]).await?;
    let late = invoice(tx, &books, pid, late_term).await?;
    let future = invoice(tx, &books, pid, future_term).await?;
    let terms = Domain::field("move_id")?.in_(vec![late, future])
        & Domain::field("display_type")?.eq("payment_term");
    let lines = books
        .env
        .records("account.move.line")?
        .search(tx, &terms)
        .await?;
    assert_eq!(lines.len(), 2);
    lines
        .write(tx, RawVals::new().set_cell("date_maturity", Cell::Null))
        .await?;

    // Removing the item dates does not turn a term invoice into an immediate one.
    let moves = books.env.records("account.move")?.browse([late, future])?;
    assert_eq!(
        moves.cells(tx, "invoice_date_due").await?,
        vec![
            Cell::Date(Date::from_days(books.today.days() - 40)),
            Cell::Date(Date::from_days(books.today.days() + 50)),
        ]
    );
    let (report, f) = followup(tx, &books, pid).await?;
    assert_eq!(f.total_due, dec("200"));
    assert_eq!(f.total_overdue, dec("100"));
    assert_eq!(f.max_days, 40);
    assert_eq!(f.overdue_count, 1);
    assert_eq!(drill_ids(tx, &books, report).await?, vec![late]);
    Ok(())
}

#[tokio::test]
async fn past_credit_installment_does_not_open_a_future_invoice() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    past_credit_installment(&mut tx).await.unwrap();
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

async fn past_credit_installment(tx: &mut Transaction) -> Result<()> {
    let books = setup(tx).await?;
    let pid = customer(tx, &books, "Credit installment").await?;
    let term = payment_term(tx, &books, &[("fixed", "-50", 0), ("percent", "100", 110)]).await?;
    invoice(tx, &books, pid, term).await?;
    let (report, f) = followup(tx, &books, pid).await?;
    assert_eq!(f.total_due, dec("100"));
    assert_eq!(f.total_overdue, Decimal::ZERO);
    assert_eq!(f.overdue_count, 0);
    assert!(drill_ids(tx, &books, report).await?.is_empty());
    Ok(())
}

#[tokio::test]
async fn settled_overdue_installment_is_not_reported() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    settled_overdue_installment(&mut tx).await.unwrap();
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

/// The overdue installment is paid and reconciled; only the future installment stays open.
async fn settled_overdue_installment(tx: &mut Transaction) -> Result<()> {
    let books = setup(tx).await?;
    let pid = customer(tx, &books, "Settled").await?;
    let term = payment_term(tx, &books, &[("percent", "50", 0), ("percent", "50", 110)]).await?;
    let inv = invoice(tx, &books, pid, term).await?;
    tx.flush().await?;
    let overdue_day = Date::from_days(books.today.days() - 60);
    let overdue_line: i64 = tx
        .query(
            "SELECT id::int8 FROM account_move_line \
             WHERE move_id=$1 AND display_type='payment_term' AND date_maturity=$2::text::date",
            &[&inv, &overdue_day.to_string()],
        )
        .await?[0]
        .get(0);
    let payment = create(
        tx,
        &books.env,
        "account.move",
        RawVals::new()
            .set_cell("move_type", text("entry"))
            .set_cell("journal_id", Cell::Id(books.journal))
            .set_cell("date", Cell::Date(books.today))
            .set_commands(
                "line_ids",
                [
                    Command::create(
                        RawVals::new()
                            .set_cell("name", text("Payment"))
                            .set_cell("account_id", Cell::Id(books.receivable))
                            .set_cell("partner_id", Cell::Id(pid))
                            .set_cell("balance", amount("-50"))
                            .set_cell("amount_currency", amount("-50"))
                            .set_cell("currency_id", Cell::Id(books.currency)),
                    ),
                    Command::create(
                        RawVals::new()
                            .set_cell("name", text("Payment"))
                            .set_cell("account_id", Cell::Id(books.bank))
                            .set_cell("balance", amount("50"))
                            .set_cell("amount_currency", amount("50"))
                            .set_cell("currency_id", Cell::Id(books.currency)),
                    ),
                ],
            ),
    )
    .await?;
    books
        .env
        .records("account.move")?
        .browse([payment])?
        .call::<_, ()>(tx, "action_post", ())
        .await?;
    tx.flush().await?;
    // Even before this receipt is matched it offsets the overdue installment. Its
    // drill-down still shows the open invoice, and the credit is on the statement.
    let (report, open) = followup(tx, &books, pid).await?;
    assert_eq!(open.total_due, dec("50"));
    assert_eq!(open.total_overdue, Decimal::ZERO);
    assert_eq!(open.overdue_count, 1);
    assert_eq!(open.status, "no_action_needed");
    assert!(open.summary.contains("Open Credit -50"));
    assert_eq!(drill_ids(tx, &books, report).await?, vec![inv]);
    let payment_line: i64 = tx
        .query(
            "SELECT id::int8 FROM account_move_line WHERE move_id=$1 AND account_id=$2",
            &[&payment, &books.receivable],
        )
        .await?[0]
        .get(0);
    books
        .env
        .records("account.move.line")?
        .browse([overdue_line, payment_line])?
        .call::<_, ()>(tx, "reconcile", ())
        .await?;

    books
        .env
        .records("account.followup.report")?
        .browse([report])?
        .call::<_, ()>(tx, "action_compute_overdue", ())
        .await?;
    let f = read_followup(tx, report).await?;
    assert_eq!(f.total_due, dec("50"));
    assert_eq!(f.total_overdue, dec("0"));
    assert_eq!(f.overdue_count, 0);
    assert_eq!(f.max_days, 0);
    assert_eq!(f.level, None);
    assert_eq!(f.status, "no_action_needed");
    assert_eq!(drill_ids(tx, &books, report).await?, Vec::<i64>::new());
    assert_eq!(late_stat(tx, &books).await?, (0, dec("0"), Vec::new()));
    Ok(())
}

async fn harness() -> Harness {
    Harness::builder([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
        &erp_data::model_data::ADDON,
    ])
    .policy(
        erp_testkit::FieldPolicy::new()
            .member(90211, ["base.group_user"])
            .member(
                1,
                [
                    "account.group_account_manager",
                    "account.group_account_user",
                    "base.group_user",
                ],
            ),
    )
    .with_decls([erp_data::ir_model_data_decl()])
    .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .schema_sync_options(erp_testkit::SchemaSyncOptions::inline().lifecycle(true))
    .build()
    .await
    .unwrap()
}
