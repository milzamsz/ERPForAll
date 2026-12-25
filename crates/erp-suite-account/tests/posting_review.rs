// SPDX-License-Identifier: MIT OR Apache-2.0
//! The same protected posting boundary handles direct, partial and full customer credits.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration fixture")]

#[allow(dead_code, reason = "shared installation fixture")]
mod installed;
use erp_sdk::{Command, Orm, SUPERUSER_ID, UserId, prelude::*, serde_json::json};
use installed::*;

fn day() -> Date {
    Date::from_ymd(2024, 3, 14).unwrap()
}

async fn user(tx: &mut Transaction, company: i64, group: i64, name: &str) -> i64 {
    let partner = tx
        .env()
        .records("res.partner")
        .unwrap()
        .create(tx, vec![RawVals::new().set_cell("name", text(name))])
        .await
        .unwrap()
        .int()
        .unwrap();
    tx.env()
        .records("res.users")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("login", text(&format!("{name}@example.invalid")))
                    .set_cell("partner_id", Cell::Id(partner))
                    .set_cell("company_id", Cell::Id(company))
                    .set_commands("company_ids", vec![Command::link(rec(company))])
                    .set_commands("group_ids", vec![Command::link(rec(group))]),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap()
}

struct Books {
    company: i64,
    journal: i64,
    general: i64,
    purchase: i64,
    expense: i64,
    income: i64,
    partner: i64,
    accountant: i64,
    manager: i64,
    finance: i64,
    currency: i64,
}

async fn setup(orm: &Orm, automatic: bool) -> Books {
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let main = xml_id(&mut tx, "base", "main_company").await;
    let company = company(&mut tx, main, "Contoh Retail").await;
    let manager_group = xml_id(&mut tx, "account", "group_account_manager").await;
    let user_group = xml_id(&mut tx, "account", "group_account_user").await;
    let accountant = user(&mut tx, company, user_group, "posting").await;
    let manager = user(&mut tx, company, manager_group, "accounting").await;
    let finance = user(&mut tx, company, manager_group, "finance").await;
    let director = user(&mut tx, company, manager_group, "director").await;
    let income = account(&mut tx, company, "4010", "income").await;
    let ar = account(&mut tx, company, "1210", "asset_receivable").await;
    let expense = account(&mut tx, company, "6010", "expense").await;
    let ap = account(&mut tx, company, "2110", "liability_payable").await;
    let general = journal(&mut tx, company, "GL").await;
    let purchase = journal(&mut tx, company, "BUY").await;
    tx.execute(
        "UPDATE account_journal SET type='purchase',default_account_id=$2 WHERE id=$1",
        &[&purchase, &expense],
    )
    .await
    .unwrap();
    let journal = journal(&mut tx, company, "BILL").await;
    tx.execute(
        "UPDATE account_journal SET type='sale',default_account_id=$2 WHERE id=$1",
        &[&journal, &income],
    )
    .await
    .unwrap();
    let env = tx.env().with_company(company).unwrap();
    let partner = env
        .records("res.partner")
        .unwrap()
        .create(
            &mut tx,
            vec![RawVals::new().set_cell("name", text("Contoh Customer"))],
        )
        .await
        .unwrap();
    partner
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("property_account_receivable_id", Cell::Id(ar))
                .set_cell("property_account_payable_id", Cell::Id(ap)),
        )
        .await
        .unwrap();
    let currency = env
        .records("res.currency")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("XEU"))
                    .set_cell("symbol", text("XEU"))
                    .set_cell("rounding", Cell::Decimal("0.01".parse().unwrap()))
                    .set_cell("active", Cell::Bool(true)),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap();
    env.records("res.currency.rate")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("currency_id", Cell::Id(currency))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("name", Cell::Date(Date::from_ymd(2024, 1, 1).unwrap()))
                    .set_cell("rate", Cell::Decimal(Decimal::from(2))),
            ],
        )
        .await
        .unwrap();
    let steps = json!([
        {"name":"Accounting","user_ids":[manager],"group_ids":[]},
        {"name":"Finance","user_ids":[finance],"group_ids":[],"include_when":[["company_amount",">=",10000000]]},
        {"name":"Director","user_ids":[director],"group_ids":[],"include_when":[["company_amount",">=",50000000]]}
    ]);
    env.records("ir.approval.policy")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Customer credit notes"))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("principal_kind", text("user"))
                    .set_cell("effect", text("write"))
                    .set_cell("model", text("account.move"))
                    .set_cell("method", text("action_post"))
                    .set_cell("outcome", text("approve"))
                    .set_cell("review_mode", text("workflow"))
                    .set_cell("auto_execute", Cell::Bool(automatic))
                    .set_cell("auto_cancel", Cell::Bool(automatic))
                    .set_cell("applies_when", text(r#"[["move_type","=","out_refund"]]"#))
                    .set_cell("review_steps", Cell::Json(Arc::new(steps))),
            ],
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    periods(orm, company).await;
    Books {
        company,
        journal,
        general,
        purchase,
        expense,
        income,
        partner: partner.int().unwrap(),
        accountant,
        manager,
        finance,
        currency,
    }
}

fn document(b: &Books, kind: &str, amount: i64) -> RawVals {
    let (journal, account) = match kind {
        "in_invoice" | "in_refund" => (b.purchase, b.expense),
        _ => (b.journal, b.income),
    };
    RawVals::new()
        .set_cell("move_type", text(kind))
        .set_cell("company_id", Cell::Id(b.company))
        .set_cell("journal_id", Cell::Id(journal))
        .set_cell("date", Cell::Date(day()))
        .set_cell("invoice_date", Cell::Date(day()))
        .set_cell("partner_id", Cell::Id(b.partner))
        .set_commands(
            "invoice_line_ids",
            [Command::create(
                RawVals::new()
                    .set_cell("name", text("Service"))
                    .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                    .set_cell("price_unit", Cell::Decimal(Decimal::from(amount)))
                    .set_cell("account_id", Cell::Id(account)),
            )],
        )
}

async fn submit(tx: &mut Transaction, docs: &Records) -> Result<()> {
    docs.call(tx, "action_post", ()).await
}

async fn request(tx: &mut Transaction, id: i64) -> (i64, String, i32) {
    let rows = tx
        .query(
            "SELECT id,state,jsonb_array_length(document_stages) FROM ir_approval_request
      WHERE target_model='account.move' AND document_id=$1 ORDER BY id DESC LIMIT 1",
            &[&id],
        )
        .await
        .unwrap();
    (rows[0].get(0), rows[0].get(1), rows[0].get(2))
}

async fn begin(orm: &Orm, user: i64) -> Transaction {
    erp_testkit::begin_audited_fixture(orm, UserId::new(user).unwrap())
        .await
        .unwrap()
}

async fn decide(orm: &Orm, user: i64, id: i64, approve: bool) {
    let mut tx = begin(orm, user).await;
    let doc = tx
        .env()
        .records("account.move")
        .unwrap()
        .browse([id])
        .unwrap();
    erp_addon_approvals::documents::decide(&mut tx, &doc, approve, "Check")
        .await
        .unwrap();
    tx.commit().await.unwrap();
}

async fn reverse(tx: &mut Transaction, invoice: i64, method: &str) -> Result<i64> {
    let wizard = tx
        .env()
        .records("account.move.reversal")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_id", Cell::Id(invoice))
                    .set_cell("date", Cell::Date(day()))
                    .set_cell("refund_method", text(method)),
            ],
        )
        .await
        .unwrap();
    let Value::Json(action) = wizard.call::<_, Value>(tx, "reverse_moves", ()).await? else {
        panic!("Expected a reversal action");
    };
    Ok(action["res_id"].as_i64().unwrap())
}

#[test]
fn conditional_review_precedes_posting_and_full_refund_reconciliation() {
    big_stack(run);
}

async fn run() {
    let (db, installed) = install("account_approvals").await;
    let b = setup(&installed, false).await;
    let orm = policy_orm(&db, &installed).await;
    let mut tx = begin(&orm, b.accountant).await;
    let moves = tx.env().records("account.move").unwrap();
    // A source that must settle immediately cannot record success or leave an orphan
    // request when its generated document needs independent review.
    let generated = moves
        .create(&mut tx, vec![document(&b, "out_refund", 100)])
        .await
        .unwrap();
    assert!(
        generated
            .call::<_, ()>(&mut tx, "_post_required", ())
            .await
            .is_err()
    );
    assert_eq!(
        generated.cell(&mut tx, "state").await.unwrap(),
        text("draft")
    );
    assert!(tx.query("SELECT id FROM ir_approval_request WHERE target_model='account.move' AND document_id=$1", &[&generated.int().unwrap()]).await.unwrap().is_empty());
    for (amount, steps) in [
        (9_999_999, 1),
        (10_000_000, 2),
        (49_999_999, 2),
        (50_000_000, 3),
    ] {
        let doc = moves
            .create(&mut tx, vec![document(&b, "out_refund", amount)])
            .await
            .unwrap();
        submit(&mut tx, &doc).await.unwrap();
        let review = request(&mut tx, doc.int().unwrap()).await;
        assert_eq!(review.2, steps);
        assert_eq!(review.1, "pending");
        assert_eq!(doc.cell(&mut tx, "state").await.unwrap(), text("draft"));
        submit(&mut tx, &doc).await.unwrap();
        assert_eq!(request(&mut tx, doc.int().unwrap()).await, review);
    }
    let currency = tx
        .env()
        .records("res.company")
        .unwrap()
        .browse([b.company])
        .unwrap()
        .cell(&mut tx, "currency_id")
        .await
        .unwrap();
    let leg = |id, amount: i64| {
        Command::create(
            RawVals::new()
                .set_cell("name", text("Reclassification"))
                .set_cell("account_id", Cell::Id(id))
                .set_cell("balance", Cell::Decimal(Decimal::from(amount)))
                .set_cell("amount_currency", Cell::Decimal(Decimal::from(amount)))
                .set_cell("currency_id", currency.clone()),
        )
    };
    let entry = RawVals::new()
        .set_cell("company_id", Cell::Id(b.company))
        .set_cell("move_type", text("entry"))
        .set_cell("journal_id", Cell::Id(b.general))
        .set_cell("date", Cell::Date(day()))
        .set_commands("line_ids", [leg(b.expense, 100), leg(b.income, -100)]);
    for vals in [
        document(&b, "out_invoice", 500_000_000),
        document(&b, "in_invoice", 50_000_000),
        document(&b, "in_refund", 50_000_000),
        entry,
    ] {
        let doc = moves.create(&mut tx, vec![vals]).await.unwrap();
        submit(&mut tx, &doc).await.unwrap();
        assert_eq!(doc.cell(&mut tx, "state").await.unwrap(), text("posted"));
        assert!(tx.query("SELECT id FROM ir_approval_request WHERE target_model='account.move' AND document_id=$1", &[&doc.int().unwrap()]).await.unwrap().is_empty());
    }
    let foreign = moves
        .create(
            &mut tx,
            vec![
                document(&b, "out_refund", 15_000_000)
                    .set_cell("currency_id", Cell::Id(b.currency)),
            ],
        )
        .await
        .unwrap();
    submit(&mut tx, &foreign).await.unwrap();
    assert_eq!(request(&mut tx, foreign.int().unwrap()).await.2, 1);
    let mixed = moves
        .create(
            &mut tx,
            vec![
                document(&b, "out_invoice", 3),
                document(&b, "out_refund", 3),
            ],
        )
        .await
        .unwrap();
    assert!(submit(&mut tx, &mixed).await.is_err());
    assert_eq!(
        mixed.cells(&mut tx, "state").await.unwrap(),
        vec![text("draft"), text("draft")]
    );

    let invoice = moves
        .create(&mut tx, vec![document(&b, "out_invoice", 9_000_000)])
        .await
        .unwrap();
    submit(&mut tx, &invoice).await.unwrap();
    assert_eq!(
        invoice.cell(&mut tx, "state").await.unwrap(),
        text("posted")
    );
    let source = invoice.int().unwrap();
    let partial = reverse(&mut tx, source, "refund").await.unwrap();
    let draft = moves.browse([partial]).unwrap();
    submit(&mut tx, &draft).await.unwrap();
    assert_eq!(request(&mut tx, partial).await.2, 1);
    let second = reverse(&mut tx, source, "refund").await.unwrap();
    submit(&mut tx, &moves.browse([second]).unwrap())
        .await
        .unwrap();
    let full = reverse(&mut tx, source, "cancel").await.unwrap();
    assert!(reverse(&mut tx, source, "cancel").await.is_err());
    assert_eq!(request(&mut tx, full).await.1, "pending");
    assert_eq!(
        moves
            .browse([full])
            .unwrap()
            .cell(&mut tx, "state")
            .await
            .unwrap(),
        text("draft")
    );
    tx.commit().await.unwrap();
    decide(&orm, b.manager, partial, true).await;
    decide(&orm, b.manager, second, true).await;
    decide(&orm, b.manager, full, true).await;

    let mut tx = begin(&orm, b.accountant).await;
    let moves = tx.env().records("account.move").unwrap();
    let partial_doc = moves.browse([partial]).unwrap();
    partial_doc
        .related(&mut tx, "invoice_line_ids")
        .await
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("price_unit", Cell::Decimal(Decimal::from(12_000_000))),
        )
        .await
        .unwrap();
    assert!(submit(&mut tx, &partial_doc).await.is_err());
    partial_doc
        .call::<_, ()>(&mut tx, "action_withdraw_posting_review", ())
        .await
        .unwrap();
    submit(&mut tx, &partial_doc).await.unwrap();
    assert_eq!(request(&mut tx, partial).await.2, 2);
    let full_doc = moves.browse([full]).unwrap();
    submit(&mut tx, &full_doc).await.unwrap();
    assert_eq!(request(&mut tx, full).await.1, "executed");
    assert_eq!(
        full_doc.cell(&mut tx, "state").await.unwrap(),
        text("posted")
    );
    assert!(submit(&mut tx, &full_doc).await.is_err());
    // Approval of a competing draft cannot reserve the original balance.
    let stale = moves.browse([second]).unwrap();
    let before = request(&mut tx, second).await;
    let error = submit(&mut tx, &stale).await.unwrap_err();
    assert!(error.message().contains("credit"), "{error:?}");
    assert_eq!(request(&mut tx, second).await, before);
    assert_eq!(stale.cell(&mut tx, "state").await.unwrap(), text("draft"));
    let rows = tx
        .query(
            "SELECT count(*) FROM account_move_line WHERE move_id=ANY($1)
        AND display_type='payment_term' AND full_reconcile_id IS NOT NULL",
            &[&vec![source, full]],
        )
        .await
        .unwrap();
    assert_eq!(rows[0].get::<_, i64>(0), 2);
    tx.commit().await.unwrap();
    decide(&orm, b.manager, partial, true).await;
    decide(&orm, b.finance, partial, false).await;
    let mut tx = begin(&orm, b.accountant).await;
    assert_eq!(request(&mut tx, partial).await.1, "denied");
    assert_eq!(
        tx.env()
            .records("account.move")
            .unwrap()
            .browse([partial])
            .unwrap()
            .cell(&mut tx, "state")
            .await
            .unwrap(),
        text("draft")
    );
    tx.rollback().await.unwrap();
}

#[test]
fn credit_notes_can_be_posted_or_cancelled_automatically() {
    big_stack(automatic_actions);
}

async fn automatic_actions() {
    let (db, installed) = install("account_approvals").await;
    let b = setup(&installed, true).await;
    let orm = policy_orm(&db, &installed).await;
    let runner = erp_orm::jobs::JobRunner::builder(
        orm.clone(),
        erp_security::jobs::SecurityJobPrincipalResolver,
    )
    .exclude_elevated()
    .build()
    .unwrap();
    for approve in [true, false] {
        let mut tx = begin(&orm, b.accountant).await;
        let moves = tx.env().records("account.move").unwrap();
        let draft = moves
            .create(&mut tx, vec![document(&b, "out_refund", 100)])
            .await
            .unwrap();
        let id = draft.int().unwrap();
        submit(&mut tx, &draft).await.unwrap();
        let pending = erp_sdk::Domain::field("approval_request_ids.state")
            .unwrap()
            .eq("pending");
        assert_eq!(moves.search(&mut tx, &pending).await.unwrap().ids(), [id]);
        tx.commit().await.unwrap();
        drop(tx);
        decide(&orm, b.manager, id, approve).await;
        let job = runner
            .claim(8)
            .await
            .unwrap()
            .into_iter()
            .find(|job| job.kind().name == "base.approval_action")
            .unwrap();
        runner.run_claimed(job).await.unwrap();
        let mut tx = begin(&orm, b.accountant).await;
        let moves = tx.env().records("account.move").unwrap();
        assert!(moves.search(&mut tx, &pending).await.unwrap().is_empty());
        assert_eq!(
            moves
                .browse([id])
                .unwrap()
                .cell(&mut tx, "state")
                .await
                .unwrap(),
            text(if approve { "posted" } else { "cancel" })
        );
        assert_eq!(
            request(&mut tx, id).await.1,
            if approve { "executed" } else { "denied" }
        );
        tx.rollback().await.unwrap();
    }
}

#[test]
fn budget_review_is_company_scoped_and_survives_deactivation() {
    big_stack(budgets);
}

async fn set_budget_review(orm: &Orm, company: i64, value: bool) {
    use erp_addon_base::ir_config_setting::{read_values, write_values};
    use erp_sdk::views::wire::{SettingsScope, WireId};
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let env = tx.env().with_company(company).unwrap();
    let scope = || SettingsScope::Company {
        company_id: WireId::try_from(u64::try_from(company).unwrap()).unwrap(),
    };
    let key = "account_approvals.budget_review";
    let current = read_values(&env, &mut tx, scope(), vec![key.into()])
        .await
        .unwrap();
    let revision = json!(current)["revision"].as_str().unwrap().to_owned();
    write_values(
        &env,
        &mut tx,
        scope(),
        revision,
        vec![(key.into(), Value::Bool(value))],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

async fn budgets() {
    let (db, installed) = install("account_approvals").await;
    let b = setup(&installed, false).await;
    let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
        .await
        .unwrap();
    let internal = xml_id(&mut tx, "base", "group_user").await;
    let avc = xml_id(&mut tx, "account", "group_budget_avc").await;
    tx.execute(
        "INSERT INTO res_groups_implied_rel(gid,hid) VALUES ($1,$2) ON CONFLICT DO NOTHING",
        &[&internal, &avc],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    set_budget_review(&installed, b.company, true).await;
    let orm = policy_orm(&db, &installed).await;
    let mut tx = begin(&orm, b.accountant).await;
    let from = Cell::Date(Date::from_ymd(2024, 1, 1).unwrap());
    let to = Cell::Date(Date::from_ymd(2024, 12, 31).unwrap());
    let budget = tx
        .env()
        .with_company(b.company)
        .unwrap()
        .records("account.budget")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(b.company))
                    .set_cell("name", text("Annual revenue"))
                    .set_cell("budget_type", text("revenue"))
                    .set_cell("date_from", from.clone())
                    .set_cell("date_to", to.clone())
                    .set_commands(
                        "line_ids",
                        [Command::create(
                            RawVals::new()
                                .set_cell("name", text("Services"))
                                .set_cell("account_id", Cell::Id(b.income))
                                .set_cell("date_from", from)
                                .set_cell("date_to", to)
                                .set_cell("original_amount", Cell::Decimal(Decimal::from(100))),
                        )],
                    ),
            ],
        )
        .await
        .unwrap();
    let id = budget.int().unwrap();
    let line = budget.related(&mut tx, "line_ids").await.unwrap();
    let line_id = line.int().unwrap();
    assert!(
        tx.savepoint(async |tx| budget.call::<_, ()>(tx, "action_budget_validate", ()).await)
            .await
            .is_err()
    );
    budget
        .call::<_, ()>(&mut tx, "action_budget_confirm", ())
        .await
        .unwrap();
    assert!(
        tx.savepoint(async |tx| line
            .write(tx, RawVals::new().set_cell("name", text("Changed")))
            .await)
            .await
            .is_err()
    );
    tx.commit().await.unwrap();

    let mut tx = begin(&orm, b.manager).await;
    let budget = tx
        .env()
        .records("account.budget")
        .unwrap()
        .browse([id])
        .unwrap();
    budget
        .call::<_, ()>(&mut tx, "action_budget_validate", ())
        .await
        .unwrap();
    assert_eq!(
        budget.cell(&mut tx, "state").await.unwrap(),
        text("validate")
    );
    tx.commit().await.unwrap();

    let mut tx = begin(&orm, b.accountant).await;
    let amendment = tx
        .env()
        .records("account.budget.amendment")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("budget_id", Cell::Id(id))
                    .set_cell("name", text("Additional revenue"))
                    .set_cell("date", Cell::Date(day()))
                    .set_cell("amendment_type", text("supplement"))
                    .set_commands(
                        "line_ids",
                        [Command::create(
                            RawVals::new()
                                .set_cell("budget_line_id", Cell::Id(line_id))
                                .set_cell("amount", Cell::Decimal(Decimal::from(25))),
                        )],
                    ),
            ],
        )
        .await
        .unwrap();
    let amendment_id = amendment.int().unwrap();
    amendment
        .call::<_, ()>(&mut tx, "action_submit", ())
        .await
        .unwrap();
    let lines = amendment.related(&mut tx, "line_ids").await.unwrap();
    assert!(
        tx.savepoint(async |tx| {
            lines
                .write(
                    tx,
                    RawVals::new().set_cell("amount", Cell::Decimal(Decimal::from(90))),
                )
                .await
        })
        .await
        .is_err()
    );
    assert!(
        tx.savepoint(async |tx| {
            lines
                .create(
                    tx,
                    vec![
                        RawVals::new()
                            .set_cell("amendment_id", Cell::Id(amendment_id))
                            .set_cell("budget_line_id", Cell::Id(line_id))
                            .set_cell("amount", Cell::Decimal(Decimal::from(90))),
                    ],
                )
                .await
        })
        .await
        .is_err()
    );
    tx.commit().await.unwrap();
    set_budget_review(&installed, b.company, false).await;
    let mut tx = begin(&orm, b.manager).await;
    let amendment = tx
        .env()
        .records("account.budget.amendment")
        .unwrap()
        .browse([amendment_id])
        .unwrap();
    erp_addon_approvals::documents::decide(&mut tx, &amendment, true, "Reviewed")
        .await
        .unwrap();
    assert_eq!(
        amendment.cell(&mut tx, "state").await.unwrap(),
        text("approved")
    );
    let amounts = tx
        .query(
            "SELECT planned_amount FROM account_budget_line WHERE id=$1",
            &[&line_id],
        )
        .await
        .unwrap();
    assert_eq!(amounts[0].get::<_, Decimal>(0), Decimal::from(125));
    tx.commit().await.unwrap();
}

#[test]
fn an_advance_waits_for_its_review_before_its_payment_is_booked() {
    big_stack(advance_payment);
}

async fn advance_payment() {
    let (db, installed) = install("account_approvals").await;
    let b = setup(&installed, false).await;
    let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
        .await
        .unwrap();
    let env = tx.env().with_company(b.company).unwrap();
    // the rule of the fixture covers credit notes only: payments are free
    let company = env
        .records("res.company")
        .unwrap()
        .browse([b.company])
        .unwrap();
    let on_payment = || RawVals::new().set_cell("advance_recognition", text("payment"));
    company.write(&mut tx, on_payment()).await.unwrap();
    company
        .write(
            &mut tx,
            RawVals::new().set_cell("advance_recognition", text("document")),
        )
        .await
        .unwrap();
    tx.flush().await.unwrap();
    for (when, covers) in [
        (r#"[["company_amount",">",1]]"#, true),
        (r#"[["move_type","=","out_invoice"]]"#, false),
    ] {
        tx.execute(
            "UPDATE ir_approval_policy SET applies_when=$2 WHERE company_id=$1",
            &[&b.company, &when],
        )
        .await
        .unwrap();
        let changed = tx
            .savepoint(async |tx| company.write(tx, on_payment()).await)
            .await;
        assert_eq!(changed.is_err(), covers, "{when}");
    }

    let cash = account(&mut tx, b.company, "1010", "asset_cash").await;
    let transit = account(&mut tx, b.company, "1110", "asset_current").await;
    let bank = env
        .records("account.journal")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Bank"))
                    .set_cell("code", text("BNK"))
                    .set_cell("type", text("bank"))
                    .set_cell("company_id", Cell::Id(b.company))
                    .set_cell("default_account_id", Cell::Id(cash)),
            ],
        )
        .await
        .unwrap();
    let methods = bank
        .related(&mut tx, "payment_method_line_ids")
        .await
        .unwrap();
    methods
        .write(
            &mut tx,
            RawVals::new().set_cell("payment_account_id", Cell::Id(transit)),
        )
        .await
        .unwrap();
    let invoice = env
        .records("account.move")
        .unwrap()
        .create(&mut tx, vec![document(&b, "out_invoice", 100)])
        .await
        .unwrap();
    tx.flush().await.unwrap();
    // accounting has no orders: the draft of a request is made by hand here
    tx.execute(
        "WITH r AS (
            INSERT INTO account_payment_request
                (name, company_id, currency_id, partner_id, customer, source_order, date, state)
            SELECT 'PAYREQ/1', m.company_id, m.currency_id, m.partner_id, true, 1, $2, 'open'
            FROM account_move m WHERE m.id=$1 RETURNING id, company_id, currency_id),
         l AS (
            INSERT INTO account_payment_request_line
                (request_id, company_id, currency_id, amount_total, amount_untaxed)
            SELECT id, company_id, currency_id, 100, 100 FROM r)
         UPDATE account_move m SET payment_request_id=r.id, request_payment_date=$2,
            request_split='[[[],\"100\",\"100\"]]',
            request_journal_id=$3,
            request_method_line_id=(SELECT min(id) FROM account_payment_method_line
                                    WHERE journal_id=$3 AND payment_type='inbound')
         FROM r WHERE m.id=$1",
        &[&invoice.int().unwrap(), &day(), &bank.int().unwrap()],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();

    let orm = policy_orm(&db, &installed).await;
    let payments = "SELECT count(*)::int8 FROM account_payment";
    let mut tx = begin(&orm, b.accountant).await;
    let draft = tx
        .env()
        .records("account.move")
        .unwrap()
        .browse(invoice.ids())
        .unwrap();
    submit(&mut tx, &draft).await.unwrap();
    assert_eq!(draft.cell(&mut tx, "state").await.unwrap(), text("draft"));
    assert_eq!(
        tx.query(payments, &[]).await.unwrap()[0].get::<_, i64>(0),
        0
    );
    tx.commit().await.unwrap();
    decide(&orm, b.manager, invoice.int().unwrap(), true).await;
    let mut tx = begin(&orm, b.accountant).await;
    let draft = tx
        .env()
        .records("account.move")
        .unwrap()
        .browse(invoice.ids())
        .unwrap();
    submit(&mut tx, &draft).await.unwrap();
    assert_eq!(draft.cell(&mut tx, "state").await.unwrap(), text("posted"));
    assert_eq!(
        draft.cell(&mut tx, "amount_residual").await.unwrap(),
        Cell::Decimal(Decimal::ZERO)
    );
    assert_eq!(
        tx.query(payments, &[]).await.unwrap()[0].get::<_, i64>(0),
        1
    );
}
