// SPDX-License-Identifier: MIT OR Apache-2.0
//! Customer follow-up escalation after ordinary posted credit notes. Credits offset the overdue
//! balance first, so the status and the matched level follow the net overdue amount. The gross
//! overdue count and age stay as posted, and the summary keeps every open line.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration fixtures"
)]

use erp_addon_base::company_calendar::business_date;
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

/// The id of the record a window action opens.
fn res_id(action: Value) -> i64 {
    match action {
        Value::Map(map) => match map.get("res_id") {
            Some(Value::Int(id)) => *id,
            other => panic!("no res_id in {other:?}"),
        },
        Value::Json(json) => json["res_id"].as_i64().unwrap(),
        other => panic!("not a window action: {other:?}"),
    }
}

fn shift(day: Date, days: i32) -> Date {
    Date::from_days(day.days() + days)
}

async fn customer(tx: &mut Transaction, env: &Env, name: &str, receivable: i64) -> Result<i64> {
    let partner = create(
        tx,
        env,
        "res.partner",
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("is_company", Cell::Bool(true)),
    )
    .await?;
    env.records("res.partner")?
        .browse([partner])?
        .write(
            tx,
            RawVals::new().set_cell("property_account_receivable_id", Cell::Id(receivable)),
        )
        .await?;
    Ok(partner)
}

/// One posted customer invoice: a single line, a hand-set due date and no payment terms.
struct Sale {
    company: i64,
    journal: i64,
    income: i64,
    partner: i64,
    price: &'static str,
    invoice_date: Date,
    due: Date,
}

async fn post_invoice(tx: &mut Transaction, env: &Env, sale: Sale) -> Result<i64> {
    let vals = RawVals::new()
        .set_cell("move_type", text("out_invoice"))
        .set_cell("partner_id", Cell::Id(sale.partner))
        .set_cell("journal_id", Cell::Id(sale.journal))
        .set_cell("company_id", Cell::Id(sale.company))
        .set_cell("date", Cell::Date(sale.invoice_date))
        .set_cell("invoice_date", Cell::Date(sale.invoice_date))
        .set_cell("invoice_date_due", Cell::Date(sale.due))
        .set_commands(
            "invoice_line_ids",
            [Command::create(
                RawVals::new()
                    .set_cell("name", text("Service"))
                    .set_cell("quantity", amount("1"))
                    .set_cell("price_unit", amount(sale.price))
                    .set_cell("account_id", Cell::Id(sale.income)),
            )],
        );
    let invoice = create(tx, env, "account.move", vals).await?;
    env.records("account.move")?
        .browse([invoice])?
        .call::<_, ()>(tx, "action_post", ())
        .await?;
    Ok(invoice)
}

/// Ordinary full credit: `action_reverse`, then post the credit as it is. No reconciliation.
async fn full_credit(tx: &mut Transaction, env: &Env, invoice: i64) -> Result<()> {
    let action: Value = env
        .records("account.move")?
        .browse([invoice])?
        .call(tx, "action_reverse", ())
        .await?;
    env.records("account.move")?
        .browse([res_id(action)])?
        .call::<_, ()>(tx, "action_post", ())
        .await?;
    Ok(())
}

/// Ordinary partial credit: the refund draft carries the full line, and its quantity is adjusted
/// to the returned part before posting. No reconciliation.
async fn partial_credit(
    tx: &mut Transaction,
    env: &Env,
    invoice: i64,
    day: Date,
    quantity: &str,
) -> Result<()> {
    let wizard = env
        .records("account.move.reversal")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_id", Cell::Id(invoice))
                    .set_cell("date", Cell::Date(day))
                    .set_cell("refund_method", text("refund")),
            ],
        )
        .await?;
    let action: Value = wizard.call(tx, "reverse_moves", ()).await?;
    let credit = res_id(action);
    let rows = tx
        .query(
            "SELECT id::int8 FROM account_move_line WHERE move_id = $1 AND display_type = 'product'",
            &[&credit],
        )
        .await?;
    let line: i64 = rows[0].get(0);
    env.records("account.move.line")?
        .browse([line])?
        .write(tx, RawVals::new().set_cell("quantity", amount(quantity)))
        .await?;
    env.records("account.move")?
        .browse([credit])?
        .call::<_, ()>(tx, "action_post", ())
        .await?;
    Ok(())
}

/// The stored follow-up report after its public `action_compute_overdue`.
struct Escalation {
    report: i64,
    total_due: Decimal,
    total_overdue: Decimal,
    overdue_count: i64,
    max_days_overdue: i64,
    level: Option<i64>,
    status: String,
    summary: String,
}

async fn compute(
    tx: &mut Transaction,
    env: &Env,
    partner: i64,
    company: i64,
) -> Result<Escalation> {
    let report = create(
        tx,
        env,
        "account.followup.report",
        RawVals::new()
            .set_cell("partner_id", Cell::Id(partner))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await?;
    env.records("account.followup.report")?
        .browse([report])?
        .call::<_, ()>(tx, "action_compute_overdue", ())
        .await?;
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT total_due::text, total_overdue::text, overdue_invoice_count::text, \
                    max_days_overdue::text, COALESCE(followup_level_id::text, ''), status::text, \
                    COALESCE(summary, '') \
             FROM account_followup_report WHERE id = $1",
            &[&report],
        )
        .await?;
    let row = &rows[0];
    let level: String = row.get(4);
    Ok(Escalation {
        report,
        total_due: row.get::<_, String>(0).parse().unwrap(),
        total_overdue: row.get::<_, String>(1).parse().unwrap(),
        overdue_count: row.get::<_, String>(2).parse().unwrap(),
        max_days_overdue: row.get::<_, String>(3).parse().unwrap(),
        level: level.parse().ok(),
        status: row.get(5),
        summary: row.get(6),
    })
}

#[tokio::test]
async fn followup_credit_escalation_follows_net_overdue() {
    let h = Harness::builder([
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
    .unwrap();
    let mut tx = h.begin().await.unwrap();
    exercise(&mut tx).await.unwrap();
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

async fn exercise(tx: &mut Transaction) -> Result<()> {
    let system = tx.env().clone();
    for (module, name) in [
        ("base", "group_system"),
        ("base", "group_user"),
        ("base", "group_erp_manager"),
        ("account", "group_account_manager"),
        ("account", "group_account_user"),
        ("account", "group_account_readonly"),
    ] {
        let row = tx
            .query(
                "INSERT INTO res_groups(name) VALUES (jsonb_build_object('en_US',$1::text)) RETURNING id::int8",
                &[&name],
            )
            .await?;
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
            .set_cell("name", text("Followup Credit"))
            .set_cell("currency_id", Cell::Id(currency)),
    )
    .await?;
    let env = system.with_company(company)?;
    let today = business_date(tx, company).await?;

    let receivable = account(tx, &env, "1201", "asset_receivable").await?;
    let income = account(tx, &env, "4010", "income").await?;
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
    let reminder = create(
        tx,
        &env,
        "account.followup.level",
        RawVals::new()
            .set_cell("name", text("Reminder"))
            .set_cell("delay", Cell::Int(5))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await?;

    let sale = |partner, price, invoice_date, due| Sale {
        company,
        journal,
        income,
        partner,
        price,
        invoice_date,
        due,
    };

    // A 100 invoice, 10 days overdue, is fully credited. A 200 invoice is not yet due.
    let a = customer(tx, &env, "Customer A", receivable).await?;
    let a_overdue = post_invoice(
        tx,
        &env,
        sale(a, "100", shift(today, -40), shift(today, -10)),
    )
    .await?;
    post_invoice(tx, &env, sale(a, "200", today, shift(today, 20))).await?;
    full_credit(tx, &env, a_overdue).await?;
    let e = compute(tx, &env, a, company).await?;
    assert_eq!(e.total_due, dec("200"));
    assert_eq!(e.total_overdue, Decimal::ZERO);
    assert_eq!(e.level, None);
    assert_eq!(e.status, "no_action_needed");
    assert_eq!(e.overdue_count, 1);
    assert_eq!(e.max_days_overdue, 10);
    assert!(e.summary.contains("Remaining 100.00 (10 day(s) overdue)"));
    assert!(e.summary.contains("(Credit Note)"));
    assert!(e.summary.contains("Open Credit -100.00"));
    assert!(e.summary.contains("Remaining 200.00 (not yet due)"));
    let report = env.records("account.followup.report")?.browse([e.report])?;
    let err = report
        .call::<_, Value>(tx, "action_send_reminder", ())
        .await
        .unwrap_err();
    assert!(err.message().contains("no overdue balance"));
    assert_eq!(report.cell(tx, "last_reminder_date").await?, Cell::Null);
    assert_eq!(report.cell(tx, "next_reminder_date").await?, Cell::Null);
    assert_eq!(report.cell(tx, "summary").await?, text(&e.summary));

    // Control without any credit: the same two invoices keep the escalation.
    let d = customer(tx, &env, "Customer D", receivable).await?;
    post_invoice(
        tx,
        &env,
        sale(d, "100", shift(today, -40), shift(today, -10)),
    )
    .await?;
    post_invoice(tx, &env, sale(d, "200", today, shift(today, 20))).await?;
    let e = compute(tx, &env, d, company).await?;
    assert_eq!(e.total_due, dec("300"));
    assert_eq!(e.total_overdue, dec("100"));
    assert_eq!(e.level, Some(reminder));
    assert_eq!(e.status, "in_need_of_action");
    assert_eq!(e.overdue_count, 1);
    assert_eq!(e.max_days_overdue, 10);

    // A 40 partial credit on the 100 overdue invoice leaves 60 overdue, which stays actionable.
    let p = customer(tx, &env, "Customer P", receivable).await?;
    let p_overdue = post_invoice(
        tx,
        &env,
        sale(p, "100", shift(today, -40), shift(today, -10)),
    )
    .await?;
    post_invoice(tx, &env, sale(p, "200", today, shift(today, 20))).await?;
    partial_credit(tx, &env, p_overdue, today, "0.4").await?;
    let e = compute(tx, &env, p, company).await?;
    assert_eq!(e.total_due, dec("260"));
    assert_eq!(e.total_overdue, dec("60"));
    assert_eq!(e.level, Some(reminder));
    assert_eq!(e.status, "in_need_of_action");
    assert_eq!(e.overdue_count, 1);
    assert_eq!(e.max_days_overdue, 10);
    assert!(e.summary.contains("Open Credit -40.00"));
    let report = env.records("account.followup.report")?.browse([e.report])?;
    // Retrying on the same day keeps one reminder for the net overdue amount.
    for _ in 0..2 {
        report
            .call::<_, Value>(tx, "action_send_reminder", ())
            .await?;
        assert_eq!(
            report.cell(tx, "last_reminder_date").await?,
            Cell::Date(today)
        );
        assert_eq!(
            report.cell(tx, "next_reminder_date").await?,
            Cell::Date(shift(today, 7))
        );
        report
            .call::<_, ()>(tx, "action_compute_overdue", ())
            .await?;
        assert_eq!(report.cell(tx, "status").await?, text("no_action_needed"));
        assert_eq!(report.cell(tx, "summary").await?, text(&e.summary));
        assert_eq!(
            report.cell(tx, "reminder_log").await?,
            text(&format!(
                "Reminder logged on {today} — Net Overdue: {}",
                e.total_overdue
            ))
        );
    }
    let reminder_log = report.cell(tx, "reminder_log").await?;
    let refused = report
        .write(tx, RawVals::new().set_cell("reminder_log", Cell::Null))
        .await;
    assert!(refused.unwrap_err().message().contains("reminder_log"));
    // Changing the next date or reaching a higher level brings the customer back.
    for (date, status) in [
        (today, "in_need_of_action"),
        (shift(today, 7), "no_action_needed"),
    ] {
        report
            .write(
                tx,
                RawVals::new().set_cell("next_reminder_date", Cell::Date(date)),
            )
            .await?;
        assert_eq!(report.cell(tx, "status").await?, text(status));
    }
    let higher = create(
        tx,
        &env,
        "account.followup.level",
        RawVals::new()
            .set_cell("name", text("Second reminder"))
            .set_cell("delay", Cell::Int(10))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await?;
    let customer = customer(tx, &env, "New overdue customer", receivable).await?;
    post_invoice(
        tx,
        &env,
        sale(customer, "25", shift(today, -40), shift(today, -10)),
    )
    .await?;
    let refresh = env
        .records("account.followup.refresh")?
        .create(
            tx,
            vec![RawVals::new().set_cell("company_id", Cell::Id(company))],
        )
        .await?;
    for _ in 0..2 {
        refresh.call::<_, Value>(tx, "action_refresh", ()).await?;
        let added = env
            .records("account.followup.report")?
            .search(tx, &Domain::field("partner_id")?.eq(customer))
            .await?;
        assert_eq!(added.len(), 1);
        assert_eq!(added.cell(tx, "total_overdue").await?, amount("25"));
        assert_eq!(added.cell(tx, "as_of").await?, Cell::Date(today));
        assert_eq!(
            report.cell(tx, "followup_level_id").await?,
            Cell::Id(higher)
        );
        assert_eq!(report.cell(tx, "status").await?, text("in_need_of_action"));
        assert_eq!(report.cell(tx, "reminder_log").await?, reminder_log);
    }
    // Older installations could have separate reports on a company and its contact.
    let contact = create(
        tx,
        &env,
        "res.partner",
        RawVals::new()
            .set_cell("name", text("Billing"))
            .set_cell("parent_id", Cell::Id(p)),
    )
    .await?;
    tx.flush().await?;
    let archived: i64 = tx
        .query(
            "INSERT INTO account_followup_report
         (name, partner_id, company_id, active, status, summary, last_reminder_date)
         VALUES ('Prior', $1, $2, true, 'no_action_needed',
                 E'Previous statement\\n[Reminder logged on 2024-01-01 — Net Overdue: 10]', $3)
         RETURNING id::int8",
            &[&contact, &company, &shift(today, -1)],
        )
        .await?[0]
        .get(0);
    let prior = erp_sdk::migrations::SemverVersion::new(1, 50, 0);
    for _ in 0..2 {
        erp_addon_account::followup::merge_followup_reports(tx, &prior).await?;
        erp_addon_account::followup::keep_followup_reminders(tx, &prior).await?;
        let rows = tx.query(
            "SELECT active, summary::text, reminder_log::text FROM account_followup_report WHERE id = $1",
            &[&archived],
        ).await?;
        assert!(!rows[0].get::<_, bool>(0));
        assert_eq!(rows[0].get::<_, String>(1), "Previous statement");
        assert_eq!(
            rows[0].get::<_, String>(2),
            "Reminder logged on 2024-01-01 — Net Overdue: 10"
        );
        assert_eq!(report.cell(tx, "reminder_log").await?, reminder_log);
    }
    Ok(())
}

#[allow(dead_code, reason = "shared installation fixture")]
mod installed;

#[test]
fn a_daily_followup_refresh_belongs_to_the_accountant_and_is_unique_per_company() {
    installed::big_stack(schedule_body);
}

async fn schedule_body() {
    use erp_sdk::SUPERUSER_ID;
    use installed::{install, policy_orm, user, xml_id};

    assert_eq!(erp_addon_account::followup::job_kinds().len(), 1);
    let (db, orm) = install("account").await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let company = xml_id(&mut tx, "base", "main_company").await;
    let group = xml_id(&mut tx, "account", "group_account_user").await;
    let owner = user(&mut tx, company, group, "Schedule owner").await;
    let colleague = user(&mut tx, company, group, "Other accountant").await;
    tx.commit().await.unwrap();
    drop(tx);
    let policy = policy_orm(&db, &orm).await;
    for (uid, mode, expected, count) in [
        (owner, "manual", None, 0_i64),
        (owner, "daily", None, 1),
        (owner, "daily", None, 1),
        (colleague, "daily", Some("Another daily follow-up"), 1),
        (colleague, "stop", Some("No daily refresh of yours"), 1),
        (owner, "manual", None, 1),
        (owner, "stop", None, 0),
    ] {
        let mut tx =
            erp_testkit::begin_audited_fixture(&policy, erp_orm::UserId::new(uid).unwrap())
                .await
                .unwrap();
        let wizard = tx
            .env()
            .with_company(company)
            .unwrap()
            .records("account.followup.refresh")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("schedule", text(mode)),
                ],
            )
            .await
            .unwrap();
        let result = wizard.call::<_, Value>(&mut tx, "action_refresh", ()).await;
        if let Some(reason) = expected {
            let error = result.unwrap_err();
            assert!(error.message().contains(reason), "{error}");
            tx.rollback().await.unwrap();
        } else {
            result.unwrap();
            tx.commit().await.unwrap();
        }
        drop(tx);
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let jobs = tx
            .query(
                "SELECT run_as_user FROM erp_job WHERE kind='account.refresh_followups'",
                &[],
            )
            .await
            .unwrap();
        assert_eq!(jobs.len() as i64, count);
        assert!(jobs.iter().all(|row| row.get::<_, i64>(0) == owner));
        tx.rollback().await.unwrap();
    }
    drop(policy);
    drop(orm);
    db.cleanup().await.unwrap();
}
