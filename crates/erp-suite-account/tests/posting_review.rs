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
        "in_invoice" | "in_refund" | "in_receipt" => (b.purchase, b.expense),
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

    // The steps of a journal entry follow its amount in company currency, whatever the currency
    // of its items or of the entry is.
    let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
        .await
        .unwrap();
    tx.execute(
        "UPDATE ir_approval_policy SET applies_when=$2 WHERE company_id=$1",
        &[&b.company, &r#"[["move_type","=","entry"]]"#],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let mut tx = begin(&orm, b.accountant).await;
    let moves = tx.env().records("account.move").unwrap();
    let Cell::Id(home) = currency else {
        panic!("The company has no currency");
    };
    let leg = |id, currency: i64, balance: i64, amount: i64| {
        Command::create(
            RawVals::new()
                .set_cell("name", text("Reclassification"))
                .set_cell("account_id", Cell::Id(id))
                .set_cell("balance", Cell::Decimal(Decimal::from(balance)))
                .set_cell("amount_currency", Cell::Decimal(Decimal::from(amount)))
                .set_cell("currency_id", Cell::Id(currency)),
        )
    };
    let foreign = b.currency;
    for (header, legs, total, steps) in [
        (
            home,
            [
                leg(b.expense, foreign, 160_000_000, 10_000),
                leg(b.income, home, -160_000_000, -160_000_000),
            ],
            160_000_000,
            3,
        ),
        (
            foreign,
            [
                leg(b.expense, foreign, 20_000_000, 100),
                leg(b.income, foreign, -20_000_000, -100),
            ],
            100,
            2,
        ),
    ] {
        let entry = RawVals::new()
            .set_cell("company_id", Cell::Id(b.company))
            .set_cell("journal_id", Cell::Id(b.general))
            .set_cell("date", Cell::Date(day()))
            .set_cell("currency_id", Cell::Id(header))
            .set_commands("line_ids", legs);
        let doc = moves.create(&mut tx, vec![entry]).await.unwrap();
        submit(&mut tx, &doc).await.unwrap();
        assert_eq!(
            doc.cell(&mut tx, "amount_total").await.unwrap(),
            Cell::Decimal(Decimal::from(total))
        );
        let review = request(&mut tx, doc.int().unwrap()).await;
        assert_eq!((review.1.as_str(), review.2), ("pending", steps));
        assert_eq!(doc.cell(&mut tx, "state").await.unwrap(), text("draft"));
    }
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

/// The reviewer of a vendor bill approves the bank account it is paid to, not only which record
/// holds it.
#[test]
fn an_approved_vendor_bill_waits_when_its_bank_account_changes() {
    big_stack(changed_bank_account);
}

async fn changed_bank_account() {
    let (db, installed) = install("account_approvals").await;
    let b = setup(&installed, false).await;
    let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
        .await
        .unwrap();
    tx.execute(
        "UPDATE ir_approval_policy SET applies_when=$2 WHERE company_id=$1",
        &[&b.company, &r#"[["move_type","=","in_invoice"]]"#],
    )
    .await
    .unwrap();
    let bank = tx
        .env()
        .records("res.partner.bank")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("partner_id", Cell::Id(b.partner))
                    .set_cell("account_number", text("1234567890")),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let orm = policy_orm(&db, &installed).await;
    let mut tx = begin(&orm, b.accountant).await;
    let bill = tx
        .env()
        .records("account.move")
        .unwrap()
        .create(
            &mut tx,
            vec![document(&b, "in_invoice", 100).set_cell("partner_bank_id", Cell::Id(bank))],
        )
        .await
        .unwrap()
        .int()
        .unwrap();
    let bill_of = |tx: &Transaction| {
        tx.env()
            .records("account.move")
            .unwrap()
            .browse([bill])
            .unwrap()
    };
    let doc = bill_of(&tx);
    submit(&mut tx, &doc).await.unwrap();
    assert_eq!(request(&mut tx, bill).await.1, "pending");
    tx.commit().await.unwrap();
    drop(tx);
    decide(&orm, b.manager, bill, true).await;

    for (number, posts) in [("9999999999", false), ("1234567890", true)] {
        let mut tx = begin(&orm, b.accountant).await;
        tx.env()
            .records("res.partner.bank")
            .unwrap()
            .browse([bank])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("account_number", text(number)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = begin(&orm, b.accountant).await;
        let doc = bill_of(&tx);
        let posted = submit(&mut tx, &doc).await;
        if posts {
            posted.unwrap();
            assert_eq!(doc.cell(&mut tx, "state").await.unwrap(), text("posted"));
            tx.commit().await.unwrap();
        } else {
            let error = posted.unwrap_err();
            assert!(error.message().contains("changed"), "{}", error.message());
            tx.rollback().await.unwrap();
            drop(tx);
            let mut tx = begin(&orm, b.accountant).await;
            let doc = bill_of(&tx);
            assert_eq!(doc.cell(&mut tx, "state").await.unwrap(), text("draft"));
            tx.rollback().await.unwrap();
        }
    }
}

/// The deferral entry of a bill is posted with it, so a workflow that covers journal entries of its
/// journal stops the bill: the refusal says which journal to leave out. The original journal of an
/// adopted schedule has a draft of its own, so it is submitted from there.
#[test]
fn an_approved_bill_with_a_service_period_names_the_entry_that_a_workflow_stops() {
    big_stack(deferred_bill);
}

/// A schedule of one period of 48,000,000 that was adopted with its original draft journal.
async fn adopted_schedule(tx: &mut Transaction, b: &Books, prepaid: i64) -> (i64, i64) {
    let env = tx.env().with_company(b.company).unwrap();
    let total = Decimal::from(48_000_000);
    let leg = |account: i64, side: &'static str| {
        Command::create(
            RawVals::new()
                .set_cell("name", text("Original period"))
                .set_cell("account_id", Cell::Id(account))
                .set_cell(side, Cell::Decimal(total)),
        )
    };
    let journal = RawVals::new()
        .set_cell("move_type", text("entry"))
        .set_cell("journal_id", Cell::Id(b.general))
        .set_cell("date", Cell::Date(day()))
        .set_commands(
            "line_ids",
            [leg(b.expense, "debit"), leg(prepaid, "credit")],
        );
    let original = env
        .records("account.move")
        .unwrap()
        .create(tx, vec![journal])
        .await
        .unwrap()
        .int()
        .unwrap();
    let vals = RawVals::new()
        .set_cell("name", text("Original rent"))
        .set_cell("entry_kind", text("deferred_expense"))
        .set_cell("company_id", Cell::Id(b.company))
        .set_cell("journal_id", Cell::Id(b.general))
        .set_cell("debit_account_id", Cell::Id(b.expense))
        .set_cell("credit_account_id", Cell::Id(prepaid))
        .set_cell("start_date", Cell::Date(day()))
        .set_cell("total_periods", Cell::Int(1))
        .set_cell("total_amount", Cell::Decimal(total));
    let schedule = env
        .records("account.recurring.entry")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap();
    let id = schedule.int().unwrap();
    tx.execute(
        "INSERT INTO ir_model_data(module, name, model, res_id, noupdate) \
         VALUES ('posting_test', 'schedule', 'account.recurring.entry', $1, true), \
                ('posting_test', 'journal', 'account.move', $2, true)",
        &[&id, &original],
    )
    .await
    .unwrap();
    schedule
        .call::<_, ()>(
            tx,
            "action_adopt_issued_schedule",
            (
                "posting_test.schedule".to_owned(),
                vec!["posting_test.journal".to_owned()],
                vec![day().to_string()],
                vec![total.to_string()],
                0i64,
                "open".to_owned(),
                total.to_string(),
                total.to_string(),
                1i64,
                b.expense,
                prepaid,
                Vec::<String>::new(),
            ),
        )
        .await
        .unwrap();
    (id, original)
}

async fn deferred_bill() {
    let (db, installed) = install("account_approvals").await;
    let b = setup(&installed, false).await;
    let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
        .await
        .unwrap();
    let prepaid = account(&mut tx, b.company, "1410", "asset_current").await;
    tx.env()
        .records("res.company")
        .unwrap()
        .browse([b.company])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("deferral_from_lines", Cell::Bool(true))
                .set_cell("deferral_start", text("automatic"))
                .set_cell("deferral_method", text("equal"))
                .set_cell("expense_accrual_account_id", Cell::Id(prepaid))
                .set_cell("automatic_entry_default_journal_id", Cell::Id(b.general)),
        )
        .await
        .unwrap();
    let amount = r#"["company_amount",">=",40000000]"#;
    let conditions = async |tx: &mut Transaction, conditions: String| {
        tx.execute(
            "UPDATE ir_approval_policy SET applies_when = $2 WHERE company_id = $1",
            &[&b.company, &conditions],
        )
        .await
        .unwrap();
    };
    conditions(&mut tx, format!("[{amount}]")).await;
    let (adopted, original) = adopted_schedule(&mut tx, &b, prepaid).await;
    tx.commit().await.unwrap();
    drop(tx);

    let orm = policy_orm(&db, &installed).await;
    let mut tx = begin(&orm, b.accountant).await;
    let bill = tx
        .env()
        .records("account.move")
        .unwrap()
        .create(&mut tx, vec![document(&b, "in_invoice", 48_000_000)])
        .await
        .unwrap();
    bill.related(&mut tx, "invoice_line_ids")
        .await
        .unwrap()
        .write(
            &mut tx,
            RawVals::new()
                .set_cell(
                    "service_start_date",
                    Cell::Date(Date::from_ymd(2024, 1, 1).unwrap()),
                )
                .set_cell(
                    "service_end_date",
                    Cell::Date(Date::from_ymd(2024, 12, 31).unwrap()),
                ),
        )
        .await
        .unwrap();
    submit(&mut tx, &bill).await.unwrap();
    let id = bill.int().unwrap();
    assert_eq!(request(&mut tx, id).await.2, 2);
    let schedule = |tx: &Transaction| {
        tx.env()
            .records("account.recurring.entry")
            .unwrap()
            .browse([adopted])
            .unwrap()
    };
    let refused = tx
        .savepoint(async |tx| {
            let schedule = schedule(tx);
            schedule
                .call::<_, ()>(tx, "action_post_next_entry", ())
                .await
        })
        .await
        .unwrap_err();
    assert!(
        refused
            .message()
            .contains("Submit it separately from its draft"),
        "{refused}"
    );
    let journal = tx
        .env()
        .records("account.move")
        .unwrap()
        .browse([original])
        .unwrap();
    assert_eq!(journal.cell(&mut tx, "state").await.unwrap(), text("draft"));
    submit(&mut tx, &journal).await.unwrap();
    assert_eq!(request(&mut tx, original).await.1, "pending");
    tx.commit().await.unwrap();
    drop(tx);
    for document in [id, original] {
        decide(&orm, b.manager, document, true).await;
        decide(&orm, b.finance, document, true).await;
    }

    let mut tx = begin(&orm, b.accountant).await;
    schedule(&tx)
        .call::<_, ()>(&mut tx, "action_post_next_entry", ())
        .await
        .unwrap();
    let posted = tx
        .query(
            "SELECT e.state::text, m.state::text FROM account_recurring_entry e \
             JOIN account_move m ON m.id = e.last_move_id WHERE e.id = $1 AND m.id = $2",
            &[&adopted, &original],
        )
        .await
        .unwrap();
    assert_eq!(posted.len(), 1);
    assert_eq!(posted[0].get::<_, String>(0), "done");
    assert_eq!(posted[0].get::<_, String>(1), "posted");
    let bill = tx
        .env()
        .records("account.move")
        .unwrap()
        .browse([id])
        .unwrap();
    let approved = request(&mut tx, id).await;
    let refused = tx
        .savepoint(async |tx| submit(tx, &bill).await)
        .await
        .unwrap_err();
    assert!(
        refused.message().contains("Deferral: ") && refused.message().contains("journal GL"),
        "{refused}"
    );
    assert_eq!(bill.cell(&mut tx, "state").await.unwrap(), text("draft"));
    assert_eq!(request(&mut tx, id).await, approved);

    // the entries of the automatic journal are left out, as the message says
    conditions(
        &mut tx,
        format!(r#"[["journal_id","!=",{}],{amount}]"#, b.general),
    )
    .await;
    submit(&mut tx, &bill).await.unwrap();
    assert_eq!(bill.cell(&mut tx, "state").await.unwrap(), text("posted"));
    let schedule = tx
        .query(
            "SELECT e.state::text, e.total_amount, m.state::text FROM account_recurring_entry e \
             JOIN account_move m ON m.id = e.deferral_move_id WHERE e.origin_move_id = $1",
            &[&id],
        )
        .await
        .unwrap();
    assert_eq!(schedule.len(), 1);
    assert_eq!(schedule[0].get::<_, String>(0), "running");
    assert_eq!(schedule[0].get::<_, Decimal>(1), Decimal::from(48_000_000));
    assert_eq!(schedule[0].get::<_, String>(2), "posted");
    tx.rollback().await.unwrap();
}

/// The requester alone uses the signatures. While that person is away, a manager returns the
/// document to the draft and a colleague submits it again.
#[test]
fn a_manager_releases_a_review_so_that_a_colleague_can_carry_on() {
    big_stack(carry_on);
}

async fn carry_on() {
    let (db, installed) = install("account_approvals").await;
    let b = setup(&installed, false).await;
    let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
        .await
        .unwrap();
    let group = xml_id(&mut tx, "account", "group_account_user").await;
    let colleague = user(&mut tx, b.company, group, "colleague").await;
    tx.commit().await.unwrap();
    drop(tx);
    let orm = policy_orm(&db, &installed).await;
    let mut tx = begin(&orm, b.accountant).await;
    let credit = tx
        .env()
        .records("account.move")
        .unwrap()
        .create(&mut tx, vec![document(&b, "out_refund", 100)])
        .await
        .unwrap()
        .int()
        .unwrap();
    let credit_of = |tx: &Transaction| {
        tx.env()
            .records("account.move")
            .unwrap()
            .browse([credit])
            .unwrap()
    };
    let doc = credit_of(&tx);
    submit(&mut tx, &doc).await.unwrap();
    let title = async |tx: &mut Transaction| -> String {
        tx.query(
            "SELECT document_title FROM ir_approval_request WHERE target_model='account.move'
               AND document_id=$1 ORDER BY id DESC LIMIT 1",
            &[&credit],
        )
        .await
        .unwrap()[0]
            .get(0)
    };
    assert!(!title(&mut tx).await.contains("created by"));
    tx.commit().await.unwrap();
    drop(tx);
    decide(&orm, b.manager, credit, true).await;

    let mut tx = begin(&orm, colleague).await;
    let doc = credit_of(&tx);
    let error = submit(&mut tx, &doc).await.unwrap_err();
    assert!(
        error
            .message()
            .contains("Another user submitted this review"),
        "{error}"
    );
    assert_eq!(
        doc.cell(&mut tx, "posting_review_withdrawable")
            .await
            .unwrap(),
        Cell::Bool(false)
    );
    let error = doc
        .call::<_, ()>(&mut tx, "action_withdraw_posting_review", ())
        .await
        .unwrap_err();
    assert_eq!(error.kind(), erp_sdk::ErrorKind::Access, "{error}");
    tx.rollback().await.unwrap();
    drop(tx);
    // Finance signs nothing on a credit note of 100 and does not see its request.
    let mut tx = begin(&orm, b.finance).await;
    let doc = credit_of(&tx);
    assert_eq!(
        doc.cell(&mut tx, "posting_review_visible").await.unwrap(),
        Cell::Bool(false)
    );
    assert_eq!(
        doc.cell(&mut tx, "posting_review_withdrawable")
            .await
            .unwrap(),
        Cell::Bool(true)
    );
    doc.call::<_, ()>(&mut tx, "action_withdraw_posting_review", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = begin(&orm, colleague).await;
    let closed = tx
        .query(
            "SELECT state,decider_id,cancellation_reason FROM ir_approval_request
             WHERE target_model='account.move' AND document_id=$1",
            &[&credit],
        )
        .await
        .unwrap();
    assert_eq!(closed.len(), 1);
    assert_eq!(closed[0].get::<_, &str>(0), "cancelled");
    assert_eq!(closed[0].get::<_, i64>(1), b.finance);
    assert_eq!(closed[0].get::<_, &str>(2), "Withdrawn by a manager");
    let doc = credit_of(&tx);
    submit(&mut tx, &doc).await.unwrap();
    assert_eq!(request(&mut tx, credit).await.1, "pending");
    // The reviewer sees who prepared the credit note that the colleague submits.
    assert!(title(&mut tx).await.ends_with(" · created by posting"));
    tx.commit().await.unwrap();
    drop(tx);
    decide(&orm, b.manager, credit, true).await;
    let mut tx = begin(&orm, colleague).await;
    let doc = credit_of(&tx);
    submit(&mut tx, &doc).await.unwrap();
    assert_eq!(doc.cell(&mut tx, "state").await.unwrap(), text("posted"));
    assert_eq!(request(&mut tx, credit).await.1, "executed");
    tx.rollback().await.unwrap();
}

/// A document of a locked month takes its date on the day it posts. The review covers the draft,
/// so the decision still holds on the next day.
#[test]
fn a_decision_on_a_document_of_a_locked_month_holds_on_a_later_day() {
    big_stack(locked_month);
}

async fn locked_month() {
    let (db, installed) = install("account_approvals").await;
    let b = setup(&installed, true).await;
    let orm = policy_orm(&db, &installed).await;
    let mut tx = begin(&orm, b.accountant).await;
    let invoice = tx
        .env()
        .records("account.move")
        .unwrap()
        .create(&mut tx, vec![document(&b, "out_invoice", 100)])
        .await
        .unwrap();
    submit(&mut tx, &invoice).await.unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let zone = async |name: &str| {
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        tx.execute(
            "UPDATE res_company SET tz=$2 WHERE id=$1",
            &[&b.company, &name],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
    };
    let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
        .await
        .unwrap();
    tx.execute(
        "UPDATE account_journal SET sequence_reset='year' WHERE id=$1",
        &[&b.journal],
    )
    .await
    .unwrap();
    tx.execute(
        "UPDATE res_company SET fiscalyear_lock_date=
           date_trunc('year', now() AT TIME ZONE 'Pacific/Pago_Pago')::date - 1 WHERE id=$1",
        &[&b.company],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let runner = erp_orm::jobs::JobRunner::builder(
        orm.clone(),
        erp_security::jobs::SecurityJobPrincipalResolver,
    )
    .exclude_elevated()
    .build()
    .unwrap();
    for approve in [true, false] {
        zone("Pacific/Pago_Pago").await;
        let mut tx = begin(&orm, b.accountant).await;
        let draft = tx
            .env()
            .records("account.move")
            .unwrap()
            .create(&mut tx, vec![document(&b, "out_refund", 100)])
            .await
            .unwrap();
        let id = draft.int().unwrap();
        submit(&mut tx, &draft).await.unwrap();
        assert_eq!(request(&mut tx, id).await.1, "pending");
        tx.commit().await.unwrap();
        drop(tx);
        decide(&orm, b.manager, id, approve).await;
        // The calendar is a day or more further here at any moment.
        zone("Pacific/Kiritimati").await;
        let job = runner
            .claim(8)
            .await
            .unwrap()
            .into_iter()
            .find(|job| job.kind().name == "base.approval_action")
            .unwrap();
        runner.run_claimed(job).await.unwrap();
        let mut tx = begin(&orm, b.accountant).await;
        let row = tx
            .query(
                "SELECT m.state,m.date>c.fiscalyear_lock_date,
                    (SELECT r.automatic_action FROM ir_approval_request r
                     WHERE r.target_model='account.move' AND r.document_id=m.id)
                 FROM account_move m JOIN res_company c ON c.id=m.company_id WHERE m.id=$1",
                &[&id],
            )
            .await
            .unwrap();
        assert_eq!(row[0].get::<_, &str>(2), "Completed");
        assert_eq!(
            row[0].get::<_, &str>(0),
            if approve { "posted" } else { "cancel" }
        );
        assert_eq!(row[0].get::<_, bool>(1), approve);
        tx.rollback().await.unwrap();
    }
}

async fn applies_when(orm: &Orm, company: i64, rule: &str) {
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    tx.execute(
        "UPDATE ir_approval_policy SET applies_when=$2 WHERE company_id=$1",
        &[&company, &rule],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

#[test]
fn a_vendor_bill_exception_rule_requires_review_without_the_matching_addon() {
    big_stack(unavailable_match);
}

async fn unavailable_match() {
    let (db, installed) = install("account_approvals").await;
    let b = setup(&installed, false).await;
    applies_when(
        &installed,
        b.company,
        r#"[["move_type","=","in_invoice"],["purchase_match_status","!=","matched"]]"#,
    )
    .await;
    let orm = policy_orm(&db, &installed).await;
    let mut tx = begin(&orm, b.accountant).await;
    let bill = tx
        .env()
        .records("account.move")
        .unwrap()
        .create(&mut tx, vec![document(&b, "in_invoice", 100)])
        .await
        .unwrap();
    submit(&mut tx, &bill).await.unwrap();
    assert_eq!(bill.cell(&mut tx, "state").await.unwrap(), text("draft"));
    assert_eq!(request(&mut tx, bill.int().unwrap()).await.1, "pending");
    tx.rollback().await.unwrap();
}

/// A receipt is a document type of its own. An amount rule without a document type also covers
/// the entry of a payment, which is posted at once: the refusal says how to correct the rule.
#[test]
fn amount_rules_reach_receipts_and_explain_themselves_on_payments() {
    big_stack(amount_rules);
}

async fn amount_rules() {
    let (db, installed) = install("account_approvals").await;
    let b = setup(&installed, false).await;
    let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
        .await
        .unwrap();
    let cash = account(&mut tx, b.company, "1010", "asset_cash").await;
    let customers = account(&mut tx, b.company, "1220", "asset_receivable").await;
    let env = tx.env().with_company(b.company).unwrap();
    let mut ids = Vec::new();
    for (model, values) in [
        (
            "account.journal",
            RawVals::new()
                .set_cell("name", text("Operating Bank"))
                .set_cell("code", text("BNK"))
                .set_cell("type", text("bank"))
                .set_cell("company_id", Cell::Id(b.company))
                .set_cell("default_account_id", Cell::Id(cash)),
        ),
        (
            "account.payment.method",
            RawVals::new()
                .set_cell("name", text("Transfer"))
                .set_cell("code", text("transfer"))
                .set_cell("payment_type", text("inbound")),
        ),
    ] {
        let record = env
            .records(model)
            .unwrap()
            .create(&mut tx, vec![values])
            .await
            .unwrap();
        ids.push(record.int().unwrap());
    }
    let line = env
        .records("account.payment.method.line")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("journal_id", Cell::Id(ids[0]))
                    .set_cell("payment_method_id", Cell::Id(ids[1]))
                    .set_cell("payment_account_id", Cell::Id(cash)),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let orm = policy_orm(&db, &installed).await;

    applies_when(
        &installed,
        b.company,
        r#"[["move_type","=","in_receipt"],["company_amount",">=",50000000]]"#,
    )
    .await;
    let mut tx = begin(&orm, b.accountant).await;
    for (kind, amount, state) in [
        ("in_receipt", 50_000_000, "draft"),
        ("in_receipt", 49_999_999, "posted"),
        ("in_invoice", 50_000_000, "posted"),
    ] {
        let doc = tx
            .env()
            .records("account.move")
            .unwrap()
            .create(&mut tx, vec![document(&b, kind, amount)])
            .await
            .unwrap();
        submit(&mut tx, &doc).await.unwrap();
        assert_eq!(
            doc.cell(&mut tx, "state").await.unwrap(),
            text(state),
            "{kind} {amount}"
        );
        if state == "draft" {
            assert_eq!(request(&mut tx, doc.int().unwrap()).await.1, "pending");
        }
    }
    let payment = tx
        .env()
        .records("account.payment")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(b.company))
                    .set_cell("partner_id", Cell::Id(b.partner))
                    .set_cell("amount", Cell::Decimal(Decimal::from(15_000_000)))
                    .set_cell("journal_id", Cell::Id(ids[0]))
                    .set_cell("date", Cell::Date(day()))
                    .set_cell("payment_type", text("inbound"))
                    .set_cell("partner_type", text("customer"))
                    .set_cell("payment_method_line_id", Cell::Id(line))
                    .set_cell("destination_account_id", Cell::Id(customers)),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    for (rule, paid) in [
        (r#"[["company_amount",">=",10000000]]"#, false),
        (
            r#"[["move_type","=","in_invoice"],["company_amount",">=",10000000]]"#,
            true,
        ),
    ] {
        applies_when(&installed, b.company, rule).await;
        let mut tx = begin(&orm, b.accountant).await;
        let doc = tx
            .env()
            .records("account.payment")
            .unwrap()
            .browse([payment])
            .unwrap();
        let result = tx
            .savepoint(async |tx| doc.call::<_, ()>(tx, "action_post", ()).await)
            .await;
        if paid {
            result.unwrap();
            assert_eq!(doc.cell(&mut tx, "state").await.unwrap(), text("paid"));
        } else {
            let error = result.unwrap_err();
            for hint in ["approval workflow", "Document type"] {
                assert!(error.message().contains(hint), "{error}");
            }
            assert_eq!(doc.cell(&mut tx, "state").await.unwrap(), text("draft"));
            assert!(
                tx.query(
                    "SELECT 1 FROM account_move WHERE origin_payment_id=$1",
                    &[&payment]
                )
                .await
                .unwrap()
                .is_empty()
            );
        }
        tx.commit().await.unwrap();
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
    let active = tx
        .env()
        .records("account.budget")
        .unwrap()
        .browse([id])
        .unwrap();
    for action in [
        "action_budget_done",
        "action_budget_draft",
        "action_budget_cancel",
    ] {
        let denied = tx
            .savepoint(async |tx| active.call::<_, ()>(tx, action, ()).await)
            .await
            .unwrap_err();
        assert!(denied.message().contains("Accounting Manager"), "{denied}");
        assert_eq!(
            active.cell(&mut tx, "state").await.unwrap(),
            text("validate")
        );
    }
    let extra = RawVals::new()
        .set_cell("name", text("Additional services"))
        .set_cell("account_id", Cell::Id(b.income))
        .set_cell("date_from", Cell::Date(Date::from_ymd(2024, 1, 1).unwrap()))
        .set_cell("date_to", Cell::Date(Date::from_ymd(2024, 12, 31).unwrap()))
        .set_cell("planned_amount", Cell::Decimal(Decimal::from(80)));
    let lines = tx.env().records("account.budget.line").unwrap();
    // The owner check follows the insert. Roll back the whole refused create
    // before trying the same line on a draft in this transaction.
    let denied = tx
        .savepoint(async |tx| {
            lines
                .with_context([("default_budget_id", Value::Int(id))])
                .create(tx, vec![extra.clone()])
                .await
        })
        .await
        .unwrap_err();
    assert!(denied.message().contains("approved or closed"), "{denied}");
    assert!(!tx.is_poisoned());
    assert_eq!(
        active.related(&mut tx, "line_ids").await.unwrap().ids(),
        [line_id]
    );
    let other = tx
        .env()
        .records("account.budget")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(b.company))
                    .set_cell("name", text("Draft revenue"))
                    .set_cell("budget_type", text("revenue"))
                    .set_cell("date_from", Cell::Date(Date::from_ymd(2024, 1, 1).unwrap()))
                    .set_cell("date_to", Cell::Date(Date::from_ymd(2024, 12, 31).unwrap())),
            ],
        )
        .await
        .unwrap();
    let draft_line = lines
        .create(
            &mut tx,
            vec![extra.set_cell("budget_id", Cell::Id(other.int().unwrap()))],
        )
        .await
        .unwrap();
    let denied = tx
        .savepoint(async |tx| {
            draft_line
                .write(tx, RawVals::new().set_cell("budget_id", Cell::Id(id)))
                .await
        })
        .await
        .unwrap_err();
    assert!(
        denied.message().contains("cannot be transferred"),
        "{denied}"
    );
    assert_eq!(
        draft_line.cell(&mut tx, "budget_id").await.unwrap(),
        Cell::Id(other.int().unwrap())
    );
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
    let active = tx
        .env()
        .records("account.budget")
        .unwrap()
        .browse([id])
        .unwrap();
    active
        .call::<_, ()>(&mut tx, "action_budget_done", ())
        .await
        .unwrap();
    assert_eq!(active.cell(&mut tx, "state").await.unwrap(), text("done"));
    tx.commit().await.unwrap();
    let mut tx = begin(&orm, b.accountant).await;
    let closed = tx
        .env()
        .records("account.budget")
        .unwrap()
        .browse([id])
        .unwrap();
    let denied = closed
        .call::<_, ()>(&mut tx, "action_budget_reopen", ())
        .await
        .unwrap_err();
    assert!(denied.message().contains("Accounting Manager"), "{denied}");
    tx.rollback().await.unwrap();
    let mut tx = begin(&orm, b.manager).await;
    let closed = tx
        .env()
        .records("account.budget")
        .unwrap()
        .browse([id])
        .unwrap();
    closed
        .call::<_, ()>(&mut tx, "action_budget_reopen", ())
        .await
        .unwrap();
    assert_eq!(
        closed.cell(&mut tx, "state").await.unwrap(),
        text("validate")
    );
    assert_eq!(
        closed.cell(&mut tx, "total_planned").await.unwrap(),
        Cell::Decimal(Decimal::from(125))
    );
    tx.commit().await.unwrap();
}
