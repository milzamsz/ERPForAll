// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration fixture")]
use erp_sdk::expr::{EvalContext, ExprValue, eval_ast, parse, wire::ValidatedAst};
use erp_sdk::prelude::*;
#[path = "../../erp-cli/tests/support/accounting.rs"]
mod accounting;
#[allow(dead_code, reason = "Only the common ledger fixture is used here.")]
mod history_fixture;
#[allow(dead_code, reason = "Only the large-stack runner is used here.")]
mod installed;
use history_fixture::{create, d, dec};

#[test]
fn an_inbound_deposit_settles_its_original_batch_and_can_be_rematched_after_undo() {
    installed::big_stack(|| match_combined_deposit(false));
}

#[test]
fn a_foreign_deposit_at_another_rate_books_the_exchange_difference_of_each_payment() {
    installed::big_stack(|| match_combined_deposit(true));
}

#[test]
fn a_lock_date_of_the_parent_company_keeps_a_branch_statement_posted() {
    installed::big_stack(reopen_a_branch_statement);
}

#[test]
fn a_bank_line_settles_a_dollar_invoice_and_books_the_exchange_difference() {
    accounting::big_stack(match_dollar_invoices);
}

#[test]
fn a_statement_keeps_its_transactions_in_its_account_and_continues_the_previous_one() {
    accounting::big_stack(keep_statements_apart);
}

#[test]
fn one_transaction_settles_several_documents_and_a_charge() {
    accounting::big_stack(settle_several_documents);
}

#[test]
fn a_vendor_batch_and_single_payments_meet_their_bank_transactions() {
    accounting::big_stack(match_registered_payments);
}

#[test]
fn a_cancelled_payment_leaves_its_draft_batch() {
    accounting::big_stack(cancel_in_a_batch);
}

#[test]
fn a_wrong_bank_match_is_undone_and_the_transaction_matched_again() {
    accounting::big_stack(undo_a_bank_match);
}

#[test]
fn a_refund_that_the_bank_paid_is_paid_and_not_reversed() {
    accounting::big_stack(pay_refunds_by_bank);
}

/// A bank journal of `company` whose payments wait on the clearing account, if there is one.
async fn bank(
    tx: &mut Transaction,
    company: i64,
    code: &str,
    currency: Option<i64>,
    clearing: Option<i64>,
) -> (i64, i64) {
    use accounting::{account, text};
    let cash = account(tx, company, &format!("10{code}"), "asset_cash").await;
    let env = tx.env().with_company(company).unwrap();
    let mut vals = RawVals::new()
        .set_cell("name", text(code))
        .set_cell("code", text(code))
        .set_cell("type", text("bank"))
        .set_cell("company_id", Cell::Id(company))
        .set_cell("default_account_id", Cell::Id(cash));
    if let Some(currency) = currency {
        vals.insert("currency_id".into(), Cell::Id(currency));
    }
    let journal = create(tx, &env, "account.journal", vals).await;
    if let Some(clearing) = clearing {
        tx.execute(
            "UPDATE account_payment_method_line SET payment_account_id = $2 WHERE journal_id = $1",
            &[&journal, &clearing],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
    }
    (journal, cash)
}

fn row(day: Date, label: &str, amount: &str) -> RawVals {
    RawVals::new()
        .set_cell("date", Cell::Date(day))
        .set_cell("payment_ref", accounting::text(label))
        .set_cell("amount", Cell::Decimal(accounting::num(amount)))
}

async fn write(record: &Records, tx: &mut Transaction, vals: RawVals) -> Result<()> {
    let record = record.clone();
    tx.savepoint(async move |tx| record.write(tx, vals).await)
        .await
}

async fn refusal(record: &Records, tx: &mut Transaction, vals: RawVals) -> String {
    let record = record.clone();
    tx.savepoint(async move |tx| record.create(tx, vec![vals]).await)
        .await
        .unwrap_err()
        .message()
        .to_owned()
}

async fn keep_statements_apart() {
    use accounting::*;
    let (db, orm) = install().await;
    let (mut tx, r) = rupiah_books(&orm, &[(d(2024, 1, 1), "16000")]).await;
    let company = r.books.company;
    let (first, _) = bank(&mut tx, company, "BCA", None, None).await;
    let (second, cash) = bank(&mut tx, company, "MDR", None, None).await;
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = erp_testkit::begin_audited_fixture(&orm, erp_orm::SUPERUSER_ID)
        .await
        .unwrap();
    let system = xml_id(&mut tx, "base", "group_system").await;
    user(&mut tx, "statement-admin", company, &[system]).await;
    let accounting = xml_id(&mut tx, "account", "group_account_manager").await;
    let accountant = user(&mut tx, "statement-accountant", company, &[accounting]).await;
    tx.commit().await.unwrap();
    drop(tx);
    let policy = policy_orm(&db, &orm).await;
    let mut tx = policy
        .begin(erp_orm::UserId::new(accountant).unwrap())
        .await
        .unwrap();
    let env = tx.env().with_company(company).unwrap();
    let statements = env.records("account.bank.statement").unwrap();
    let lines = env.records("account.bank.statement.line").unwrap();
    let header = |journal: i64, day: Date, closing: &str| {
        RawVals::new()
            .set_cell("journal_id", Cell::Id(journal))
            .set_cell("date", Cell::Date(day))
            .set_cell("balance_end_real", Cell::Decimal(num(closing)))
    };

    // The rows typed on a statement of the second bank belong to the second bank.
    let february = d(2024, 2, 5);
    let statement = statements
        .create(
            &mut tx,
            vec![
                header(second, february, "100000")
                    .set_cell("name", text("MDR/1"))
                    .set_commands(
                        "line_ids",
                        vec![
                            Command::create(row(february, "Capital", "60000")),
                            Command::create(row(february, "Loan", "50000")),
                        ],
                    ),
            ],
        )
        .await
        .unwrap();
    let own = statement.related(&mut tx, "line_ids").await.unwrap();
    assert_eq!(
        own.cells(&mut tx, "journal_id").await.unwrap(),
        vec![Cell::Id(second); 2]
    );
    let defaults: erp_sdk::ValueMap = lines
        .with_context([("default_statement_id", Value::Int(statement.ids()[0]))])
        .call(
            &mut tx,
            "default_get",
            (vec!["statement_id".to_owned(), "journal_id".to_owned()],),
        )
        .await
        .unwrap();
    assert_eq!(defaults["journal_id"], Value::Int(second));
    let mixed = refusal(
        &lines,
        &mut tx,
        row(february, "Other bank", "1")
            .set_cell("statement_id", Cell::Id(statement.ids()[0]))
            .set_cell("journal_id", Cell::Id(first)),
    )
    .await;
    assert!(mixed.contains("BCA") && mixed.contains("MDR"), "{mixed}");

    // Correcting a row corrects the totals at once.
    assert_eq!(
        decimal(&statement, &mut tx, "balance_end").await,
        num("110000")
    );
    let loan = own.browse([own.ids()[1]]).unwrap();
    write(
        &loan,
        &mut tx,
        RawVals::new().set_cell("amount", Cell::Decimal(num("40000"))),
    )
    .await
    .unwrap();
    assert_eq!(
        decimal(&statement, &mut tx, "balance_end").await,
        num("100000")
    );
    assert_eq!(
        statement.cell(&mut tx, "is_complete").await.unwrap(),
        Cell::Bool(true)
    );
    assert_eq!(
        statement.cell(&mut tx, "unreconciled_count").await.unwrap(),
        Cell::Int(2)
    );

    // Another journal on the header takes its rows along, until one of them is booked.
    for journal in [first, second] {
        let moved = RawVals::new().set_cell("journal_id", Cell::Id(journal));
        write(&statement, &mut tx, moved).await.unwrap();
        assert_eq!(
            own.cells(&mut tx, "journal_id").await.unwrap(),
            vec![Cell::Id(journal); 2]
        );
    }
    let counterpart = RawVals::new().set_cell("counterpart_account_id", Cell::Id(r.books.income));
    write(&own, &mut tx, counterpart).await.unwrap();
    statement
        .call::<_, ()>(&mut tx, "action_reconcile_all", ())
        .await
        .unwrap();
    assert_eq!(string(&statement, &mut tx, "state").await, "posted");
    assert_eq!(account_balance(&mut tx, cash).await, num("100000"));
    let born_posted = refusal(
        &statements.with_context([("default_state", Value::from("posted"))]),
        &mut tx,
        header(second, february, "0"),
    )
    .await;
    assert!(born_posted.contains("Open status"), "{born_posted}");
    let loose = lines
        .create(
            &mut tx,
            vec![row(february, "Loose", "7").set_cell("journal_id", Cell::Id(second))],
        )
        .await
        .unwrap();
    let into_posted = RawVals::new().set_cell("statement_id", Cell::Id(statement.ids()[0]));
    let error = write(&loose, &mut tx, into_posted).await.unwrap_err();
    assert!(
        error.message().contains("posted bank statement"),
        "{}",
        error.message()
    );
    let managed = refusal(
        &lines.with_context([("default_is_reconciled", Value::Bool(true))]),
        &mut tx,
        row(february, "Shortcut", "7").set_cell("journal_id", Cell::Id(second)),
    )
    .await;
    assert!(managed.contains("Reconcile action"), "{managed}");
    for lock in ["action_reopen", "action_post_statement"] {
        statement.call::<_, ()>(&mut tx, lock, ()).await.unwrap();
        let moved = RawVals::new().set_cell("journal_id", Cell::Id(first));
        assert!(write(&statement, &mut tx, moved).await.is_err(), "{lock}");
    }

    // The payment and batch pickers also open on a row whose amount is not typed yet.
    for name in ["inline", "reconcile"] {
        let form = xml_id(
            &mut tx,
            "account",
            &format!("view_bank_statement_line_{name}_form"),
        )
        .await;
        let views = erp_addon_web::metadata_test_support::test_get_views(
            &env,
            &mut tx,
            "account.bank.statement.line",
            vec![Value::list([Value::Int(form), Value::str("form")])],
            32 * 1024 * 1024,
        )
        .await
        .unwrap();
        let views = erp_sdk::serde_json::to_value(views).unwrap();
        let nodes = views["views"][0]["nodes"].as_array().unwrap();
        for (amount, direction, size) in [
            (ExprValue::None, "outbound", 0),
            (ExprValue::Int(5), "inbound", 5),
            (ExprValue::Int(-5), "outbound", 5),
        ] {
            let values = EvalContext::standard()
                .with_var("amount", amount)
                .with_var("journal_id", ExprValue::Int(second));
            for (field, expected) in [
                (
                    "matched_payment_id",
                    format!(
                        "[('state','in',['paid','reconciled']),('is_matched','=',False),\
                         ('batch_payment_id','=',False),('payment_type','=','{direction}'),\
                         ('journal_id','=',{second}),('amount','=',{size})]"
                    ),
                ),
                (
                    "matched_batch_id",
                    format!(
                        "[('state','=','sent'),('batch_type','=','{direction}'),\
                         ('journal_id','=',{second})]"
                    ),
                ),
            ] {
                let node = nodes.iter().find(|n| n["field"]["name"] == field).unwrap();
                let domain = erp_sdk::serde_json::to_vec(&node["options"]["domain"]).unwrap();
                let domain = ValidatedAst::from_json(&domain).unwrap();
                assert_eq!(
                    eval_ast(domain.as_expr(), &values).unwrap(),
                    eval_ast(&parse(&expected).unwrap(), &values).unwrap(),
                    "{name} {field}"
                );
            }
        }
    }

    // The next statement starts where this one closed. With another start it waits for a person.
    let proposed: erp_sdk::ValueMap = statements
        .with_context([("default_journal_id", Value::Int(second))])
        .call(
            &mut tx,
            "default_get",
            (["journal_id", "date", "balance_start"]
                .map(str::to_owned)
                .to_vec(),),
        )
        .await
        .unwrap();
    assert_eq!(proposed["balance_start"], Value::Decimal(num("100000")));
    for (journal, start) in [(second, "100000"), (first, "0")] {
        let changed = statements
            .web_call(
                &mut tx,
                "onchange",
                &erp_orm::ir_default::json_to_value(&erp_sdk::serde_json::json!({
                    "values": {"journal_id": journal, "date": "2024-02-06", "balance_start": 5},
                    "field_names": ["journal_id"],
                    "fields_spec": {"journal_id": {}, "balance_start": {}, "start_warning": {}},
                })),
            )
            .await
            .unwrap();
        let Value::Map(answer) = &changed else {
            panic!("{changed:?}");
        };
        let Value::Map(values) = &answer["value"] else {
            panic!("{changed:?}");
        };
        assert_eq!(
            values["balance_start"],
            Value::Decimal(num(start)),
            "{changed:?}"
        );
    }
    let next = statements
        .create(&mut tx, vec![header(second, d(2024, 2, 6), "80000")])
        .await
        .unwrap();
    assert_eq!(
        decimal(&next, &mut tx, "balance_start").await,
        num("100000")
    );
    assert_eq!(string(&next, &mut tx, "start_warning").await, "");
    for (target, total) in [(Cell::Id(next.ids()[0]), "100007"), (Cell::Null, "100000")] {
        let moved = RawVals::new().set_cell("statement_id", target);
        write(&loose, &mut tx, moved).await.unwrap();
        assert_eq!(decimal(&next, &mut tx, "balance_end").await, num(total));
    }
    let gap = RawVals::new().set_cell("balance_start", Cell::Decimal(num("90000")));
    write(&next, &mut tx, gap).await.unwrap();
    let warning = string(&next, &mut tx, "start_warning").await;
    assert!(warning.contains("MDR/1"), "{warning}");
    let fee = lines
        .create(
            &mut tx,
            vec![
                row(d(2024, 2, 6), "Fee", "-10000")
                    .set_cell("statement_id", Cell::Id(next.ids()[0]))
                    .set_cell("counterpart_account_id", Cell::Id(r.books.expense)),
            ],
        )
        .await
        .unwrap();
    fee.call::<_, ()>(&mut tx, "action_reconcile_line", ())
        .await
        .unwrap();
    assert_eq!(string(&next, &mut tx, "state").await, "open");
    next.call::<_, ()>(&mut tx, "action_post_statement", ())
        .await
        .unwrap();
    assert_eq!(string(&next, &mut tx, "state").await, "posted");

    // One bank export is imported once.
    let csv = "2024-02-07,Transfer,500,T-1\n2024-02-07,Card,20\n2024-02-07,Card,20\n";
    let import = async |tx: &mut Transaction, name: &str| {
        let vals = header(second, d(2024, 2, 7), "80540")
            .set_cell("name", text(name))
            .set_cell("csv_import_data", text(csv));
        let statement = statements.create(tx, vec![vals]).await.unwrap();
        let imported = try_call(&statement, tx, "action_import_csv").await;
        (statement, imported)
    };
    let (exported, imported) = import(&mut tx, "MDR/3").await;
    imported.unwrap();
    assert_eq!(
        decimal(&exported, &mut tx, "balance_end").await,
        num("80540")
    );
    let (again, repeated) = import(&mut tx, "MDR/4").await;
    let repeated = repeated.unwrap_err();
    assert!(
        repeated.message().contains("3 of the 3") && repeated.message().contains("MDR/3"),
        "{}",
        repeated.message()
    );
    let allow = RawVals::new().set_cell("csv_import_repeated", Cell::Bool(true));
    write(&again, &mut tx, allow).await.unwrap();
    try_call(&again, &mut tx, "action_import_csv")
        .await
        .unwrap();
    assert_eq!(again.related(&mut tx, "line_ids").await.unwrap().len(), 3);
    assert_eq!(
        again.cell(&mut tx, "csv_import_repeated").await.unwrap(),
        Cell::Bool(false)
    );

    // The upgrade repairs what earlier versions let through and leaves booked rows alone.
    let own_ids = own.ids();
    let imported = exported.related(&mut tx, "line_ids").await.unwrap().ids();
    for (sql, id) in [
        (
            "UPDATE account_bank_statement_line SET journal_id=$2 WHERE id=$1",
            imported[0],
        ),
        (
            "UPDATE account_bank_statement_line SET journal_id=$2 WHERE id=$1",
            own_ids[0],
        ),
    ] {
        tx.execute(sql, &[&id, &first]).await.unwrap();
    }
    tx.execute(
        "UPDATE account_bank_statement_line SET statement_id=$2 WHERE id=$1",
        &[&loose.ids()[0], &statement.ids()[0]],
    )
    .await
    .unwrap();
    tx.execute(
        "UPDATE account_bank_statement SET balance_end=1, is_complete=true WHERE id=$1",
        &[&exported.ids()[0]],
    )
    .await
    .unwrap();
    erp_addon_account::bank::align_statement_lines(
        &mut tx,
        &erp_sdk::migrations::SemverVersion::new(1, 50, 0),
    )
    .await
    .unwrap();
    tx.invalidate_all().await.unwrap();
    let line = |id: i64| lines.browse([id]).unwrap();
    assert_eq!(
        line(imported[0]).cell(&mut tx, "journal_id").await.unwrap(),
        Cell::Id(second)
    );
    assert_eq!(
        line(own_ids[0]).cell(&mut tx, "journal_id").await.unwrap(),
        Cell::Id(first),
        "its entry is in that journal"
    );
    assert_eq!(
        loose.cell(&mut tx, "statement_id").await.unwrap(),
        Cell::Null
    );
    assert_eq!(
        decimal(&exported, &mut tx, "balance_end").await,
        num("80540")
    );
    tx.rollback().await.unwrap();
    drop(policy);
    drop(orm);
    db.cleanup().await.unwrap();
}

async fn settle_several_documents() {
    use accounting::*;
    let (db, orm) = install().await;
    let (mut tx, r) =
        rupiah_books(&orm, &[(d(2024, 1, 1), "16000"), (d(2024, 1, 31), "15800")]).await;
    let b = &r.books;
    let (rupiah, cash) = bank(&mut tx, b.company, "IDRB", None, None).await;
    let (dollar, dollars) = bank(&mut tx, b.company, "USDB", Some(r.usd), None).await;
    let charges = account(&mut tx, b.company, "620000", "expense").await;
    let withheld = account(&mut tx, b.company, "215000", "liability_current").await;
    let other = partner(&mut tx, "Second customer").await;
    let january = d(2024, 1, 10);
    let day = d(2024, 2, 10);
    let env = tx.env().with_company(b.company).unwrap();
    let transaction = async |tx: &mut Transaction,
                             journal: i64,
                             amount: &str,
                             documents: &[&Records],
                             difference: Option<i64>| {
        let mut vals = row(day, "Transfer", amount)
            .set_cell("journal_id", Cell::Id(journal))
            .set_cell("matched_move_id", Cell::Id(documents[0].ids()[0]))
            .set_commands(
                "more_move_ids",
                vec![Command::set(documents[1..].iter().map(|m| rec(m.ids()[0])))],
            );
        if let Some(account) = difference {
            vals.insert("difference_account_id".into(), Cell::Id(account));
        }
        let id = create(tx, &env, "account.bank.statement.line", vals).await;
        env.records("account.bank.statement.line")
            .unwrap()
            .browse([id])
            .unwrap()
    };
    let states = async |tx: &mut Transaction, documents: &[&Records]| {
        let mut states = Vec::new();
        for document in documents {
            states.push(string(document, tx, "payment_state").await);
        }
        states
    };

    // Two customers pay three invoices through one deposit that is short by the bank charge.
    let mut invoices = Vec::new();
    for (customer, amount) in [
        (b.customer, "600000"),
        (b.customer, "400000"),
        (other, "500000"),
    ] {
        invoices.push(posted_invoice(&mut tx, b, "out_invoice", customer, amount, january).await);
    }
    let all: Vec<&Records> = invoices.iter().collect();
    let deposit = transaction(&mut tx, rupiah, "1490000", &all, None).await;
    let short = try_call(&deposit, &mut tx, "action_reconcile_line")
        .await
        .unwrap_err();
    assert!(
        short.message().contains("Difference Account") && short.message().contains("1500000"),
        "{}",
        short.message()
    );
    assert_eq!(states(&mut tx, &all).await, ["not_paid"; 3]);
    write(
        &deposit,
        &mut tx,
        RawVals::new().set_cell("difference_account_id", Cell::Id(charges)),
    )
    .await
    .unwrap();
    try_call(&deposit, &mut tx, "action_reconcile_line")
        .await
        .unwrap();
    assert_eq!(states(&mut tx, &all).await, ["paid"; 3]);
    assert_eq!(account_balance(&mut tx, cash).await, num("1490000"));
    assert_eq!(account_balance(&mut tx, charges).await, num("10000"));
    assert_eq!(unsettled_items(&mut tx, b.receivable).await, 0);
    let entry = deposit.related(&mut tx, "move_id").await.unwrap();
    let paid_by: Vec<(i64, Decimal)> = tx
        .query(
            "SELECT partner_id::int8, credit FROM account_move_line \
             WHERE move_id = $1 AND account_id = $2 ORDER BY credit",
            &[&entry.ids()[0], &b.receivable],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .collect();
    assert_eq!(
        paid_by,
        [(other, num("500000")), (b.customer, num("1000000"))]
    );
    assert_eq!(
        deposit.cell(&mut tx, "partner_id").await.unwrap(),
        Cell::Null
    );
    assert!(
        try_call(&deposit, &mut tx, "action_reconcile_line")
            .await
            .is_err(),
        "a second click books nothing"
    );

    // One customer pays a part: the invoice that is due first is settled first.
    let early = d(2024, 1, 5);
    let one = posted_invoice(&mut tx, b, "out_invoice", b.customer, "300000", early).await;
    let two = posted_invoice(&mut tx, b, "out_invoice", b.customer, "200000", january).await;
    let part = transaction(&mut tx, rupiah, "400000", &[&one, &two], None).await;
    let paid = transaction(&mut tx, rupiah, "100000", &[&two, &one], None).await;
    try_call(&part, &mut tx, "action_reconcile_line")
        .await
        .unwrap();
    assert_eq!(states(&mut tx, &[&one, &two]).await, ["paid", "partial"]);
    assert_eq!(
        decimal(&two, &mut tx, "amount_residual").await,
        num("100000")
    );
    let settled = try_call(&paid, &mut tx, "action_reconcile_line")
        .await
        .unwrap_err();
    let name = string(&one, &mut tx, "name").await;
    assert!(settled.message().contains(&name), "{}", settled.message());
    let cleared = RawVals::new()
        .set_cell("matched_move_id", Cell::Null)
        .set_cell("counterpart_account_id", Cell::Id(charges));
    write(&paid, &mut tx, cleared).await.unwrap();
    let left_over = try_call(&paid, &mut tx, "action_reconcile_line")
        .await
        .unwrap_err();
    assert!(
        left_over.message().contains("More Invoices/Bills"),
        "{}",
        left_over.message()
    );

    // Later the paid document is still on the transaction, where the user can remove it.
    tx.commit().await.unwrap();
    let mut tx = orm.begin(erp_orm::SUPERUSER_ID).await.unwrap();
    assert_eq!(
        paid.related(&mut tx, "more_move_ids").await.unwrap().ids(),
        one.ids()
    );
    let removed = RawVals::new()
        .set_cell("matched_move_id", Cell::Id(two.ids()[0]))
        .set_cell("counterpart_account_id", Cell::Null)
        .set_commands("more_move_ids", vec![Command::set([])]);
    write(&paid, &mut tx, removed).await.unwrap();
    try_call(&paid, &mut tx, "action_reconcile_line")
        .await
        .unwrap();
    assert_eq!(states(&mut tx, &[&one, &two]).await, ["paid"; 2]);
    assert_eq!(unsettled_items(&mut tx, b.receivable).await, 0);

    // A bill is paid less the tax that the company withholds.
    let bill = posted_invoice(&mut tx, b, "in_invoice", b.vendor, "1000000", january).await;
    let receipt = transaction(&mut tx, rupiah, "980000", &[&bill], Some(withheld)).await;
    let direction = try_call(&receipt, &mut tx, "action_reconcile_line")
        .await
        .unwrap_err();
    assert!(
        direction.message().contains("inflow vs outflow"),
        "{}",
        direction.message()
    );
    let payment = transaction(&mut tx, rupiah, "-980000", &[&bill], Some(withheld)).await;
    try_call(&payment, &mut tx, "action_reconcile_line")
        .await
        .unwrap();
    assert_eq!(states(&mut tx, &[&bill]).await, ["paid"]);
    assert_eq!(account_balance(&mut tx, withheld).await, num("-20000"));
    assert_eq!(unsettled_items(&mut tx, b.payable).await, 0);

    // In dollars the charge and the settled invoices use the rate of the bank transaction.
    let mut foreign = Vec::new();
    for amount in ["100", "50"] {
        foreign
            .push(posted_foreign_invoice(&mut tx, b, "out_invoice", r.usd, amount, january).await);
    }
    let both: Vec<&Records> = foreign.iter().collect();
    let local = posted_invoice(&mut tx, b, "out_invoice", b.customer, "1", january).await;
    let mixed = transaction(&mut tx, rupiah, "1", &[&local, &foreign[0]], Some(charges)).await;
    let currencies = try_call(&mixed, &mut tx, "action_reconcile_line")
        .await
        .unwrap_err();
    assert!(
        currencies
            .message()
            .contains("currency of the bank journal"),
        "{}",
        currencies.message()
    );
    let abroad = transaction(&mut tx, dollar, "148", &both, Some(charges)).await;
    try_call(&abroad, &mut tx, "action_reconcile_line")
        .await
        .unwrap();
    assert_eq!(states(&mut tx, &both).await, ["paid"; 2]);
    assert_eq!(account_balance(&mut tx, dollars).await, num("2338400"));
    assert_eq!(account_balance(&mut tx, charges).await, num("41600"));
    assert_eq!(account_balance(&mut tx, r.loss).await, num("30000"));
    tx.rollback().await.unwrap();
    drop(orm);
    db.cleanup().await.unwrap();
}

async fn cancel_in_a_batch() {
    use accounting::*;
    let (db, orm) = install().await;
    let (mut tx, r) = rupiah_books(&orm, &[(d(2024, 1, 1), "16000")]).await;
    let b = &r.books;
    let clearing = account(&mut tx, b.company, "106000", "asset_current").await;
    let (journal, _) = bank(&mut tx, b.company, "IDRB", None, Some(clearing)).await;
    let env = tx.env().with_company(b.company).unwrap();
    let vals = RawVals::new()
        .set_cell("date", Cell::Date(d(2024, 1, 10)))
        .set_cell("journal_id", Cell::Id(journal));
    let batch = create(&mut tx, &env, "account.batch.payment", vals.clone()).await;
    let mut ids = Vec::new();
    for amount in ["100", "200", "400"] {
        let vals = vals
            .clone()
            .set_cell("partner_id", Cell::Id(b.customer))
            .set_cell("amount", Cell::Decimal(num(amount)))
            .set_cell("batch_payment_id", Cell::Id(batch));
        ids.push(create(&mut tx, &env, "account.payment", vals).await);
    }
    let batch = env
        .records("account.batch.payment")
        .unwrap()
        .browse([batch])
        .unwrap();
    let payments = env.records("account.payment").unwrap();
    let holds = async |tx: &mut Transaction, amount: &str, count: i32| {
        assert_eq!(decimal(&batch, tx, "amount").await, num(amount));
        assert_eq!(
            batch.cell(tx, "payment_count").await.unwrap(),
            Cell::Int(count)
        );
    };
    holds(&mut tx, "700", 3).await;

    let dropped = payments.browse([ids[1]]).unwrap();
    try_call(&dropped, &mut tx, "action_cancel").await.unwrap();
    assert_eq!(string(&dropped, &mut tx, "state").await, "canceled");
    assert_eq!(
        dropped.cell(&mut tx, "batch_payment_id").await.unwrap(),
        Cell::Null
    );
    holds(&mut tx, "500", 2).await;

    // a payment that was cancelled inside its batch before: the refusal names it and the way out
    let earlier = payments.browse([ids[2]]).unwrap();
    tx.execute(
        "UPDATE account_payment SET state = 'canceled' WHERE id = $1",
        &[&ids[2]],
    )
    .await
    .unwrap();
    tx.invalidate_all().await.unwrap();
    let error = try_call(&batch, &mut tx, "validate_batch")
        .await
        .unwrap_err();
    assert!(
        error
            .message()
            .starts_with("The payment of 2024-01-10 with ")
            && error.message().contains("Reset it to draft first."),
        "{}",
        error.message()
    );
    for step in ["action_draft", "action_cancel"] {
        try_call(&earlier, &mut tx, step).await.unwrap();
    }
    holds(&mut tx, "100", 1).await;
    try_call(&batch, &mut tx, "validate_batch").await.unwrap();
    assert_eq!(string(&batch, &mut tx, "state").await, "sent");
    let sent = payments.browse([ids[0]]).unwrap();
    let error = try_call(&sent, &mut tx, "action_cancel").await.unwrap_err();
    assert!(
        error.message().contains("is confirmed: cancelling it"),
        "{}",
        error.message()
    );
    holds(&mut tx, "100", 1).await;
    tx.rollback().await.unwrap();
    drop(tx);
    drop(orm);
    db.cleanup().await.unwrap();
}

async fn match_registered_payments() {
    use accounting::*;
    let (db, orm) = install().await;
    let (mut tx, r) =
        rupiah_books(&orm, &[(d(2024, 1, 1), "16000"), (d(2024, 1, 31), "15800")]).await;
    let b = &r.books;
    let mut clearing = Vec::new();
    for code in ["106000", "107000"] {
        let id = account(&mut tx, b.company, code, "asset_current").await;
        let settled = RawVals::new().set_cell("reconcile", Cell::Bool(true));
        let account = tx.env().records("account.account").unwrap();
        account
            .browse([id])
            .unwrap()
            .write(&mut tx, settled)
            .await
            .unwrap();
        clearing.push(id);
    }
    let (dollar, dollars) = bank(&mut tx, b.company, "USDB", Some(r.usd), Some(clearing[0])).await;
    let (rupiah, cash) = bank(&mut tx, b.company, "IDRB", None, Some(clearing[1])).await;
    let january = d(2024, 1, 10);
    let day = d(2024, 2, 10);
    let env = tx.env().with_company(b.company).unwrap();
    let batch = async |tx: &mut Transaction, journal: i64, direction: &str| {
        let vals = RawVals::new()
            .set_cell("date", Cell::Date(january))
            .set_cell("journal_id", Cell::Id(journal))
            .set_cell("batch_type", text(direction));
        env.records("account.batch.payment")
            .unwrap()
            .create(tx, vec![vals])
            .await
            .unwrap()
    };
    let payment = async |tx: &mut Transaction, vals: RawVals, amount: &str, outbound: bool| {
        let (direction, kind, partner) = if outbound {
            ("outbound", "supplier", b.vendor)
        } else {
            ("inbound", "customer", b.customer)
        };
        let vals = vals
            .set_cell("date", Cell::Date(january))
            .set_cell("partner_id", Cell::Id(partner))
            .set_cell("payment_type", text(direction))
            .set_cell("partner_type", text(kind))
            .set_cell("amount", Cell::Decimal(num(amount)));
        env.records("account.payment")
            .unwrap()
            .create(tx, vec![vals])
            .await
            .unwrap()
    };
    let transaction =
        async |tx: &mut Transaction, journal: i64, amount: &str, field: &'static str, id: i64| {
            let vals = row(day, "Bank", amount)
                .set_cell("journal_id", Cell::Id(journal))
                .set_cell(field, Cell::Id(id));
            let id = create(tx, &env, "account.bank.statement.line", vals).await;
            env.records("account.bank.statement.line")
                .unwrap()
                .browse([id])
                .unwrap()
        };
    let refused = async |tx: &mut Transaction, line: &Records, part: &str| {
        let error = try_call(line, tx, "action_reconcile_line")
            .await
            .unwrap_err();
        assert!(error.message().contains(part), "{}", error.message());
        assert_eq!(line.cell(tx, "move_id").await.unwrap(), Cell::Null);
    };

    // The bank debits a vendor batch in dollars after the rate changed.
    let vendors = batch(&mut tx, dollar, "outbound").await;
    for amount in ["100", "50"] {
        let vals = RawVals::new()
            .set_cell("journal_id", Cell::Id(dollar))
            .set_cell("currency_id", Cell::Id(r.usd))
            .set_cell("batch_payment_id", Cell::Id(vendors.ids()[0]));
        payment(&mut tx, vals, amount, true).await;
    }
    vendors
        .call::<_, ()>(&mut tx, "validate_batch", ())
        .await
        .unwrap();
    let group = vendors.ids()[0];
    let inward = transaction(&mut tx, dollar, "150", "matched_batch_id", group).await;
    refused(&mut tx, &inward, "sent inbound batch").await;
    let partial = transaction(&mut tx, dollar, "-149", "matched_batch_id", group).await;
    refused(&mut tx, &partial, "exactly the sum").await;
    let debit = transaction(&mut tx, dollar, "-150", "matched_batch_id", group).await;
    try_call(&debit, &mut tx, "action_reconcile_line")
        .await
        .unwrap();
    assert_eq!(string(&vendors, &mut tx, "state").await, "reconciled");
    assert_eq!(account_balance(&mut tx, dollars).await, num("-2370000"));
    assert_eq!(account_balance(&mut tx, clearing[0]).await, Decimal::ZERO);
    assert_eq!(unsettled_items(&mut tx, clearing[0]).await, 0);
    assert_eq!(account_balance(&mut tx, r.gain).await, num("-30000"));

    // Undoing the match and matching again books the exchange difference once.
    let entry = debit.related(&mut tx, "move_id").await.unwrap();
    let items = items_on(&mut tx, &[&entry], clearing[0]).await;
    try_call(&items, &mut tx, "remove_move_reconcile")
        .await
        .unwrap();
    assert_eq!(string(&vendors, &mut tx, "state").await, "sent");
    assert_eq!(
        debit.cell(&mut tx, "is_reconciled").await.unwrap(),
        Cell::Bool(false)
    );
    assert_eq!(account_balance(&mut tx, r.gain).await, Decimal::ZERO);
    try_call(&debit, &mut tx, "action_reconcile_line")
        .await
        .unwrap();
    assert_eq!(string(&vendors, &mut tx, "state").await, "reconciled");
    assert_eq!(account_balance(&mut tx, r.gain).await, num("-30000"));
    assert_eq!(
        debit.related(&mut tx, "move_id").await.unwrap().ids(),
        entry.ids()
    );

    // One confirmed payment meets its own bank transaction, in either direction.
    for (amount, bank_amount, outbound) in
        [("750000", "750000", false), ("120000", "-120000", true)]
    {
        let vals = RawVals::new().set_cell("journal_id", Cell::Id(rupiah));
        let single = payment(&mut tx, vals, amount, outbound).await;
        let id = single.ids()[0];
        let early = transaction(&mut tx, rupiah, bank_amount, "matched_payment_id", id).await;
        refused(&mut tx, &early, "confirmed payment").await;
        try_call(&single, &mut tx, "action_post").await.unwrap();
        let wrong = transaction(&mut tx, rupiah, "1", "matched_payment_id", id).await;
        refused(&mut tx, &wrong, "exactly the amount").await;
        let unrelated = transaction(&mut tx, rupiah, bank_amount, "matched_payment_id", id).await;
        let partner = if outbound { b.customer } else { b.vendor };
        let vals = RawVals::new().set_cell("partner_id", Cell::Id(partner));
        write(&unrelated, &mut tx, vals).await.unwrap();
        refused(&mut tx, &unrelated, "payment partner").await;
        try_call(&early, &mut tx, "action_reconcile_line")
            .await
            .unwrap();
        assert_eq!(
            single.cell(&mut tx, "is_matched").await.unwrap(),
            Cell::Bool(true)
        );
        assert_eq!(unsettled_items(&mut tx, clearing[1]).await, 0);
        let twice = transaction(&mut tx, rupiah, bank_amount, "matched_payment_id", id).await;
        refused(&mut tx, &twice, "still open").await;

        let entry = early.related(&mut tx, "move_id").await.unwrap();
        let items = items_on(&mut tx, &[&entry], clearing[1]).await;
        try_call(&items, &mut tx, "remove_move_reconcile")
            .await
            .unwrap();
        assert_eq!(
            early.cell(&mut tx, "is_reconciled").await.unwrap(),
            Cell::Bool(false)
        );
        let direction = if outbound { "outbound" } else { "inbound" };
        let late = batch(&mut tx, rupiah, direction).await;
        let join = RawVals::new().set_cell("batch_payment_id", Cell::Id(late.ids()[0]));
        let error = write(&single, &mut tx, join).await.unwrap_err();
        assert!(
            error.message().contains("own bank transaction"),
            "{}",
            error.message()
        );
        try_call(&early, &mut tx, "action_reconcile_line")
            .await
            .unwrap();
        assert_eq!(unsettled_items(&mut tx, clearing[1]).await, 0);
    }
    assert_eq!(account_balance(&mut tx, cash).await, num("630000"));

    // Payments registered on their invoices are Reconciled and still go to the bank in a batch.
    let deposit = batch(&mut tx, rupiah, "inbound").await;
    let mut registered = Vec::new();
    for amount in ["300000", "200000"] {
        let invoice = posted_invoice(&mut tx, b, "out_invoice", b.customer, amount, january).await;
        let wizard = env
            .records("account.payment.register")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_commands("invoice_ids", vec![Command::set([rec(invoice.ids()[0])])])
                        .set_cell("journal_id", Cell::Id(rupiah))
                        .set_cell("payment_date", Cell::Date(january)),
                ],
            )
            .await
            .unwrap();
        wizard
            .call::<_, Value>(&mut tx, "action_create_payments", ())
            .await
            .unwrap();
        assert_eq!(string(&invoice, &mut tx, "payment_state").await, "paid");
        let id: i64 = tx
            .query("SELECT max(id)::int8 FROM account_payment", &[])
            .await
            .unwrap()[0]
            .get(0);
        let paid = env
            .records("account.payment")
            .unwrap()
            .browse([id])
            .unwrap();
        assert_eq!(string(&paid, &mut tx, "state").await, "reconciled");
        let join = RawVals::new().set_cell("batch_payment_id", Cell::Id(deposit.ids()[0]));
        write(&paid, &mut tx, join).await.unwrap();
        registered.push(paid);
    }
    deposit
        .call::<_, ()>(&mut tx, "validate_batch", ())
        .await
        .unwrap();
    let member = registered[0].ids()[0];
    let alone = transaction(&mut tx, rupiah, "300000", "matched_payment_id", member).await;
    refused(&mut tx, &alone, "Match the batch instead").await;
    let slip = transaction(
        &mut tx,
        rupiah,
        "500000",
        "matched_batch_id",
        deposit.ids()[0],
    )
    .await;
    try_call(&slip, &mut tx, "action_reconcile_line")
        .await
        .unwrap();
    assert_eq!(string(&deposit, &mut tx, "state").await, "reconciled");
    assert_eq!(unsettled_items(&mut tx, clearing[1]).await, 0);
    assert_eq!(account_balance(&mut tx, cash).await, num("1130000"));
    let leave = RawVals::new().set_cell("batch_payment_id", Cell::Null);
    let error = write(&registered[1], &mut tx, leave).await.unwrap_err();
    assert!(
        error.message().contains("matched with the bank already"),
        "{}",
        error.message()
    );
    tx.rollback().await.unwrap();
    drop(orm);
    db.cleanup().await.unwrap();
}

async fn pay_refunds_by_bank() {
    use accounting::*;
    let (db, orm) = install().await;
    let mut tx = orm.begin(erp_orm::SUPERUSER_ID).await.unwrap();
    let company = main_company(&mut tx).await;
    tx.commit().await.unwrap();
    periods(&orm, company).await;
    let mut tx = orm.begin(erp_orm::SUPERUSER_ID).await.unwrap();
    let b = books(&mut tx, company).await;
    let (journal, cash) = bank(&mut tx, company, "RFND", None, None).await;
    let january = d(2024, 1, 10);
    let env = tx.env().with_company(company).unwrap();
    let pay = async |tx: &mut Transaction, document: &Records, amount: &str| -> Records {
        let vals = row(d(2024, 2, 10), "Refund", amount)
            .set_cell("journal_id", Cell::Id(journal))
            .set_cell("matched_move_id", Cell::Id(document.ids()[0]));
        let line = env
            .records("account.bank.statement.line")
            .unwrap()
            .create(tx, vec![vals])
            .await
            .unwrap();
        try_call(&line, tx, "action_reconcile_line").await.unwrap();
        line
    };
    let customer = posted_invoice(&mut tx, &b, "out_refund", b.customer, "100", january).await;
    let paid_out = pay(&mut tx, &customer, "-100").await;
    let vendor = posted_invoice(&mut tx, &b, "in_refund", b.vendor, "80", january).await;
    pay(&mut tx, &vendor, "80").await;
    // an invoice settled by a credit note and the bank together
    let invoice = posted_invoice(&mut tx, &b, "out_invoice", b.customer, "100", january).await;
    let credit = posted_invoice(&mut tx, &b, "out_refund", b.customer, "40", january).await;
    let items = items_on(&mut tx, &[&invoice, &credit], b.receivable).await;
    try_call(&items, &mut tx, "reconcile").await.unwrap();
    assert_eq!(
        decimal(&invoice, &mut tx, "amount_residual").await,
        num("60")
    );
    pay(&mut tx, &invoice, "60").await;
    // a plain entry moves no money
    let cancelled = posted_invoice(&mut tx, &b, "out_refund", b.customer, "7", january).await;
    let entry = posted_entry(
        &mut tx,
        &b,
        b.receivable,
        b.income,
        Some(b.customer),
        "7",
        january,
    )
    .await;
    let items = items_on(&mut tx, &[&cancelled, &entry], b.receivable).await;
    try_call(&items, &mut tx, "reconcile").await.unwrap();
    assert_eq!(account_balance(&mut tx, cash).await, num("40"));
    assert_eq!(unsettled_items(&mut tx, b.receivable).await, 0);

    // the upgrade repairs what earlier versions stored
    for stored in [false, true] {
        if stored {
            tx.execute(
                "UPDATE account_move SET payment_state = 'reversed' WHERE payment_state = 'paid'",
                &[],
            )
            .await
            .unwrap();
            erp_addon_account::reconcile::pay_bank_settled_documents(
                &mut tx,
                &erp_sdk::migrations::SemverVersion::new(1, 50, 0),
            )
            .await
            .unwrap();
            tx.invalidate_all().await.unwrap();
        }
        for paid in [&customer, &vendor, &invoice] {
            assert_eq!(string(paid, &mut tx, "payment_state").await, "paid");
        }
        assert_eq!(
            string(&cancelled, &mut tx, "payment_state").await,
            "reversed"
        );
    }
    try_call(&paid_out, &mut tx, "action_unreconcile_line")
        .await
        .unwrap();
    assert_eq!(
        string(&customer, &mut tx, "payment_state").await,
        "not_paid"
    );
    tx.rollback().await.unwrap();
    drop(orm);
    db.cleanup().await.unwrap();
}

/// An accountant takes back the match of a bank transaction with the wrong invoice, a counterpart
/// account, a payment and a batch; the ledger keeps what is matched again.
async fn undo_a_bank_match() {
    use accounting::*;
    let (db, orm) = install().await;
    let mut tx = orm.begin(erp_orm::SUPERUSER_ID).await.unwrap();
    let company = main_company(&mut tx).await;
    tx.commit().await.unwrap();
    periods(&orm, company).await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, erp_orm::SUPERUSER_ID)
        .await
        .unwrap();
    let b = books(&mut tx, company).await;
    let clearing = account(&mut tx, company, "108000", "asset_current").await;
    tx.env()
        .records("account.account")
        .unwrap()
        .browse([clearing])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("reconcile", Cell::Bool(true)),
        )
        .await
        .unwrap();
    let (journal, cash) = bank(&mut tx, company, "UNDO", None, Some(clearing)).await;
    let january = d(2024, 1, 10);
    let day = d(2024, 2, 10);
    let other = partner(&mut tx, "Another customer").await;
    let wrong = posted_invoice(&mut tx, &b, "out_invoice", b.customer, "100", january).await;
    let right = posted_invoice(&mut tx, &b, "out_invoice", other, "100", january).await;
    let system = xml_id(&mut tx, "base", "group_system").await;
    user(&mut tx, "bank-undo-admin", company, &[system]).await;
    let accounting = xml_id(&mut tx, "account", "group_account_user").await;
    let readonly = xml_id(&mut tx, "account", "group_account_readonly").await;
    let accountant = user(&mut tx, "bank-undo-accountant", company, &[accounting]).await;
    let reader = user(&mut tx, "bank-undo-reader", company, &[readonly]).await;
    tx.commit().await.unwrap();
    let policy = policy_orm(&db, &orm).await;
    let mut tx = policy
        .begin(erp_orm::UserId::new(accountant).unwrap())
        .await
        .unwrap();
    let env = tx.env().with_company(company).unwrap();
    let documents = env.records("account.move").unwrap();
    let wrong = documents.browse(wrong.ids()).unwrap();
    let right = documents.browse(right.ids()).unwrap();
    let statement = env
        .records("account.bank.statement")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("UNDO/1"))
                    .set_cell("date", Cell::Date(day))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("balance_end_real", Cell::Decimal(num("100"))),
            ],
        )
        .await
        .unwrap();
    let transaction =
        async |tx: &mut Transaction, amount: &str, field: &'static str, id: i64| -> Records {
            let vals = row(day, "Transfer", amount)
                .set_cell("journal_id", Cell::Id(journal))
                .set_cell(field, Cell::Id(id));
            env.records("account.bank.statement.line")
                .unwrap()
                .create(tx, vec![vals])
                .await
                .unwrap()
        };
    let refused = async |record: &Records, tx: &mut Transaction, method, part: &str| {
        let error = try_call(record, tx, method).await.unwrap_err();
        assert!(error.message().contains(part), "{}", error.message());
    };

    // The money of another customer was matched with the wrong invoice.
    let line = transaction(&mut tx, "100", "matched_move_id", wrong.ids()[0]).await;
    refused(
        &line,
        &mut tx,
        "action_unreconcile_line",
        "is not reconciled",
    )
    .await;
    let place = RawVals::new().set_cell("statement_id", Cell::Id(statement.ids()[0]));
    write(&line, &mut tx, place).await.unwrap();
    try_call(&line, &mut tx, "action_reconcile_line")
        .await
        .unwrap();
    assert_eq!(string(&wrong, &mut tx, "payment_state").await, "paid");
    let first = line.related(&mut tx, "move_id").await.unwrap();
    let error = first
        .call::<_, Value>(&mut tx, "action_reverse", ())
        .await
        .unwrap_err();
    assert!(
        error.message().contains("Undo Reconciliation"),
        "{}",
        error.message()
    );
    assert_eq!(string(&statement, &mut tx, "state").await, "posted");
    refused(
        &line,
        &mut tx,
        "action_unreconcile_line",
        "Reopen the statement",
    )
    .await;
    tx.execute(
        "UPDATE account_bank_statement SET state = 'open' WHERE id = $1",
        &[&statement.ids()[0]],
    )
    .await
    .unwrap();
    tx.invalidate_all().await.unwrap();
    try_call(&line, &mut tx, "action_unreconcile_line")
        .await
        .unwrap();
    assert_eq!(string(&wrong, &mut tx, "payment_state").await, "not_paid");
    assert_eq!(
        decimal(&wrong, &mut tx, "amount_residual").await,
        num("100")
    );
    assert_eq!(account_balance(&mut tx, cash).await, num("0"));
    for field in [
        "move_id",
        "matched_move_id",
        "partner_id",
        "counterpart_account_id",
    ] {
        assert_eq!(
            line.cell(&mut tx, field).await.unwrap(),
            Cell::Null,
            "{field}"
        );
    }
    assert_eq!(
        line.cell(&mut tx, "is_reconciled").await.unwrap(),
        Cell::Bool(false)
    );
    assert_eq!(
        statement.cell(&mut tx, "unreconciled_count").await.unwrap(),
        Cell::Int(1)
    );
    let reversal: Date = tx
        .query(
            "SELECT date FROM account_move WHERE full_reversal_of_id = $1 AND state = 'posted'",
            &[&first.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(reversal, day, "the bank account is right on every day");
    let choose = RawVals::new().set_cell("matched_move_id", Cell::Id(right.ids()[0]));
    write(&line, &mut tx, choose).await.unwrap();
    try_call(&line, &mut tx, "action_reconcile_line")
        .await
        .unwrap();
    assert_eq!(string(&right, &mut tx, "payment_state").await, "paid");
    assert_eq!(string(&wrong, &mut tx, "payment_state").await, "not_paid");
    assert_eq!(account_balance(&mut tx, cash).await, num("100"));
    assert_eq!(unsettled_items(&mut tx, b.receivable).await, 1);

    // A charge booked to an account keeps the account, so a wrong one is just replaced.
    let fee = transaction(&mut tx, "-5", "counterpart_account_id", b.income).await;
    try_call(&fee, &mut tx, "action_reconcile_line")
        .await
        .unwrap();
    let revenue = account_balance(&mut tx, b.income).await;
    try_call(&fee, &mut tx, "action_unreconcile_line")
        .await
        .unwrap();
    assert_eq!(account_balance(&mut tx, b.income).await, revenue - num("5"));
    assert_eq!(
        fee.cell(&mut tx, "counterpart_account_id").await.unwrap(),
        Cell::Id(b.income)
    );

    // A payment is free again after its bank transaction, and only then can it be undone.
    let payment = async |tx: &mut Transaction, amount: &str| -> Records {
        let payment = env
            .records("account.payment")
            .unwrap()
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("date", Cell::Date(january))
                        .set_cell("journal_id", Cell::Id(journal))
                        .set_cell("partner_id", Cell::Id(b.customer))
                        .set_cell("amount", Cell::Decimal(num(amount))),
                ],
            )
            .await
            .unwrap();
        try_call(&payment, tx, "action_post").await.unwrap();
        payment
    };
    let single = payment(&mut tx, "70").await;
    let receipt = transaction(&mut tx, "70", "matched_payment_id", single.ids()[0]).await;
    try_call(&receipt, &mut tx, "action_reconcile_line")
        .await
        .unwrap();
    refused(&single, &mut tx, "action_undo", "Undo Reconciliation").await;
    try_call(&receipt, &mut tx, "action_unreconcile_line")
        .await
        .unwrap();
    assert_eq!(
        single.cell(&mut tx, "is_matched").await.unwrap(),
        Cell::Bool(false)
    );
    assert_eq!(account_balance(&mut tx, clearing).await, num("70"));
    try_call(&single, &mut tx, "action_undo").await.unwrap();
    assert_eq!(string(&single, &mut tx, "state").await, "canceled");
    assert_eq!(account_balance(&mut tx, clearing).await, num("0"));
    assert_eq!(unsettled_items(&mut tx, clearing).await, 0);

    // A batch is sent again and can meet another transaction.
    let batch = env
        .records("account.batch.payment")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("date", Cell::Date(january))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("batch_type", text("inbound")),
            ],
        )
        .await
        .unwrap();
    for amount in ["20", "30"] {
        let member = payment(&mut tx, amount).await;
        let join = RawVals::new().set_cell("batch_payment_id", Cell::Id(batch.ids()[0]));
        write(&member, &mut tx, join).await.unwrap();
    }
    try_call(&batch, &mut tx, "validate_batch").await.unwrap();
    for _ in 0..2 {
        let deposit = transaction(&mut tx, "50", "matched_batch_id", batch.ids()[0]).await;
        try_call(&deposit, &mut tx, "action_reconcile_line")
            .await
            .unwrap();
        assert_eq!(string(&batch, &mut tx, "state").await, "reconciled");
        assert_eq!(account_balance(&mut tx, clearing).await, num("0"));
        try_call(&deposit, &mut tx, "action_unreconcile_line")
            .await
            .unwrap();
        assert_eq!(string(&batch, &mut tx, "state").await, "sent");
        assert_eq!(account_balance(&mut tx, clearing).await, num("50"));
        deposit.unlink(&mut tx).await.unwrap();
    }
    let served = erp_addon_web::metadata_test_support::test_get_views(
        &env,
        &mut tx,
        "account.bank.statement.line",
        vec![Value::list([Value::False, Value::str("form")])],
        32 * 1024 * 1024,
    )
    .await
    .unwrap();
    assert!(
        erp_sdk::serde_json::to_string(&served)
            .unwrap()
            .contains("action_unreconcile_line")
    );
    let ids = line.ids();
    tx.commit().await.unwrap();
    let mut tx = policy
        .begin(erp_orm::UserId::new(reader).unwrap())
        .await
        .unwrap();
    let theirs = tx
        .env()
        .records("account.bank.statement.line")
        .unwrap()
        .browse(ids)
        .unwrap();
    let error = try_call(&theirs, &mut tx, "action_unreconcile_line")
        .await
        .unwrap_err();
    assert_eq!(
        error.kind(),
        erp_sdk::ErrorKind::Access,
        "{}",
        error.message()
    );
    tx.rollback().await.unwrap();
    drop(policy);
    drop(orm);
    db.cleanup().await.unwrap();
}

async fn match_dollar_invoices() {
    use accounting::*;
    let (db, orm) = install().await;
    let (mut tx, r) = rupiah_books(
        &orm,
        &[
            (d(2024, 1, 1), "16000"),
            (d(2024, 1, 31), "15800"),
            (d(2024, 2, 29), "16200"),
            (d(2024, 4, 10), "15625"),
        ],
    )
    .await;
    let b = &r.books;
    let mut banks = Vec::new();
    for (code, currency) in [("USDB", Some(r.usd)), ("IDRB", None)] {
        let cash = account(&mut tx, b.company, &format!("10{code}"), "asset_cash").await;
        let mut vals = RawVals::new()
            .set_cell("name", text(code))
            .set_cell("code", text(code))
            .set_cell("type", text("bank"))
            .set_cell("company_id", Cell::Id(b.company))
            .set_cell("default_account_id", Cell::Id(cash));
        if let Some(currency) = currency {
            vals.insert("currency_id".into(), Cell::Id(currency));
        }
        let env = tx.env().with_company(b.company).unwrap();
        banks.push(create(&mut tx, &env, "account.journal", vals).await);
    }
    let statement_line = async |tx: &mut Transaction, bank: i64, day, amount: &str, invoice| {
        let env = tx.env().with_company(b.company).unwrap();
        let id = create(
            tx,
            &env,
            "account.bank.statement.line",
            RawVals::new()
                .set_cell("journal_id", Cell::Id(bank))
                .set_cell("date", Cell::Date(day))
                .set_cell("payment_ref", text("Transfer"))
                .set_cell("amount", Cell::Decimal(num(amount)))
                .set_cell("matched_move_id", Cell::Id(invoice)),
        )
        .await;
        env.records("account.bank.statement.line")
            .unwrap()
            .browse([id])
            .unwrap()
    };
    let (mut loss, mut gain) = (Decimal::ZERO, Decimal::ZERO);
    for (bank, invoiced, day, amount, change) in [
        (0, d(2024, 1, 10), d(2024, 2, 10), "1000", "200000"),
        (0, d(2024, 1, 10), d(2024, 3, 10), "1000", "-200000"),
        // on the day of a new rate the invoice and the bank line both use the one before
        (0, d(2024, 4, 10), d(2024, 4, 10), "1000", "0"),
        (1, d(2024, 1, 10), d(2024, 2, 10), "15800000", "200000"),
    ] {
        let invoice =
            posted_foreign_invoice(&mut tx, b, "out_invoice", r.usd, "1000", invoiced).await;
        let line = statement_line(&mut tx, banks[bank], day, amount, invoice.ids()[0]).await;
        line.call::<_, ()>(&mut tx, "action_reconcile_line", ())
            .await
            .unwrap();
        assert_eq!(string(&invoice, &mut tx, "payment_state").await, "paid");
        assert_eq!(
            decimal(&invoice, &mut tx, "amount_residual").await,
            Decimal::ZERO
        );
        assert_eq!(
            line.cell(&mut tx, "is_reconciled").await.unwrap(),
            Cell::Bool(true)
        );
        let change = num(change);
        if change > Decimal::ZERO {
            loss += change;
        } else {
            gain += change;
        }
        assert_eq!(account_balance(&mut tx, r.loss).await, loss, "{day}");
        assert_eq!(account_balance(&mut tx, r.gain).await, gain, "{day}");
        assert_eq!(
            unsettled_items(&mut tx, b.receivable).await,
            0,
            "neither the invoice nor the bank entry keeps an open item"
        );
        assert_eq!(
            exchange_entries(&mut tx, &invoice).await.len(),
            usize::from(!change.is_zero())
        );
    }

    let env = tx.env().with_company(b.company).unwrap();
    env.records("res.company")
        .unwrap()
        .browse([b.company])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("income_currency_exchange_account_id", Cell::Null),
        )
        .await
        .unwrap();
    let january = d(2024, 1, 10);
    let invoice = posted_foreign_invoice(&mut tx, b, "out_invoice", r.usd, "1000", january).await;
    let line = statement_line(&mut tx, banks[0], d(2024, 3, 10), "1000", invoice.ids()[0]).await;
    let error = try_call(&line, &mut tx, "action_reconcile_line")
        .await
        .unwrap_err();
    assert!(
        error.message().contains("Exchange gain account"),
        "{}",
        error.message()
    );
    assert_eq!(line.cell(&mut tx, "move_id").await.unwrap(), Cell::Null);
    assert_eq!(string(&invoice, &mut tx, "payment_state").await, "not_paid");
    tx.rollback().await.unwrap();
    drop(orm);
    db.cleanup().await.unwrap();
}

async fn reopen_a_branch_statement() {
    let (_h, mut tx, env, currency, company) = history_fixture::ledger().await;
    let date = d(2026, 6, 30);
    let bank = create(
        &mut tx,
        &env,
        "account.account",
        RawVals::new()
            .set_cell("name", Cell::Str("Bank".into()))
            .set_cell("code", Cell::Str("101".into()))
            .set_cell("account_type", Cell::Str("asset_cash".into())),
    )
    .await;
    let branch = create(
        &mut tx,
        &env,
        "res.company",
        RawVals::new()
            .set_cell("name", Cell::Str("Branch".into()))
            .set_cell("parent_id", Cell::Id(company))
            .set_cell("currency_id", Cell::Id(currency)),
    )
    .await;
    let env = env.with_company(branch).unwrap();
    let journal = create(
        &mut tx,
        &env,
        "account.journal",
        RawVals::new()
            .set_cell("name", Cell::Str("Branch bank".into()))
            .set_cell("code", Cell::Str("BNK".into()))
            .set_cell("type", Cell::Str("bank".into()))
            .set_cell("default_account_id", Cell::Id(bank)),
    )
    .await;
    let statement = env
        .records("account.bank.statement")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("June".into()))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("date", Cell::Date(date)),
            ],
        )
        .await
        .unwrap();
    for lock in ["fiscalyear_lock_date", "hard_lock_date"] {
        statement
            .call::<_, ()>(&mut tx, "action_post_statement", ())
            .await
            .unwrap();
        tx.execute(
            &format!("UPDATE res_company SET {lock}=$2 WHERE id=$1"),
            &[&company, &date],
        )
        .await
        .unwrap();
        let error = tx
            .savepoint(async |tx| statement.call::<_, ()>(tx, "action_reopen", ()).await)
            .await
            .unwrap_err();
        assert_eq!(
            error.message(),
            "Cannot reopen bank statement dated 2026-06-30: period is locked.",
            "{lock}"
        );
        tx.execute(
            &format!("UPDATE res_company SET {lock}=NULL WHERE id=$1"),
            &[&company],
        )
        .await
        .unwrap();
        statement
            .call::<_, ()>(&mut tx, "action_reopen", ())
            .await
            .unwrap();
    }
    tx.rollback().await.unwrap();
}

async fn match_combined_deposit(foreign: bool) {
    let (_h, mut tx, env, base_currency, company) = history_fixture::ledger().await;
    let date = d(2026, 6, 15);
    let currency = if foreign {
        create(
            &mut tx,
            &env,
            "res.currency.rate.type",
            RawVals::new()
                .set_cell("name", Cell::Str("Spot".into()))
                .set_cell("code", Cell::Str("spot".into()))
                .set_cell("date_rule", Cell::Str("strictly_before".into()))
                .set_cell("later_fallback", Cell::Bool(true)),
        )
        .await;
        let currency = create(
            &mut tx,
            &env,
            "res.currency",
            RawVals::new()
                .set_cell("name", Cell::Str("EUR".into()))
                .set_cell("symbol", Cell::Str("EUR".into()))
                .set_cell("rounding", Cell::Decimal(dec("0.01"))),
        )
        .await;
        for (on, value) in [(d(2026, 6, 1), "0.5"), (d(2026, 6, 16), "0.3")] {
            create(
                &mut tx,
                &env,
                "res.currency.rate",
                RawVals::new()
                    .set_cell("name", Cell::Date(on))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("currency_id", Cell::Id(currency))
                    .set_cell("rate", Cell::Decimal(dec(value))),
            )
            .await;
        }
        currency
    } else {
        base_currency
    };
    let mut accounts = Vec::new();
    for (code, kind, reconcile) in [
        ("101", "asset_cash", false),
        ("105", "asset_current", true),
        ("110", "asset_receivable", true),
        ("106", "asset_current", true),
    ] {
        accounts.push(
            create(
                &mut tx,
                &env,
                "account.account",
                RawVals::new()
                    .set_cell("name", Cell::Str(code.into()))
                    .set_cell("code", Cell::Str(code.into()))
                    .set_cell("account_type", Cell::Str(kind.into()))
                    .set_cell("reconcile", Cell::Bool(reconcile)),
            )
            .await,
        );
    }
    let journal = create(
        &mut tx,
        &env,
        "account.journal",
        RawVals::new()
            .set_cell("name", Cell::Str("Deposits".into()))
            .set_cell("code", Cell::Str("DEP".into()))
            .set_cell("currency_id", Cell::Id(currency))
            .set_cell("type", Cell::Str("bank".into()))
            .set_cell("default_account_id", Cell::Id(accounts[0])),
    )
    .await;
    let mut methods = Vec::new();
    for (name, clearing) in [("Transfer", accounts[1]), ("Check", accounts[3])] {
        let method = create(
            &mut tx,
            &env,
            "account.payment.method",
            RawVals::new()
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("code", Cell::Str(name.to_lowercase().into()))
                .set_cell("payment_type", Cell::Str("inbound".into())),
        )
        .await;
        methods.push(
            create(
                &mut tx,
                &env,
                "account.payment.method.line",
                RawVals::new()
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("payment_method_id", Cell::Id(method))
                    .set_cell("payment_account_id", Cell::Id(clearing)),
            )
            .await,
        );
    }
    let batch = env
        .records("account.batch.payment")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("date", Cell::Date(date))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("batch_type", Cell::Str("inbound".into())),
            ],
        )
        .await
        .unwrap();
    let payments = if foreign {
        [("First", "50", methods[0]), ("Second", "50", methods[1])]
    } else {
        [("First", "70", methods[0]), ("Second", "30", methods[0])]
    };
    for (name, amount, method) in payments {
        let partner = create(
            &mut tx,
            &env,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str(name.into())),
        )
        .await;
        create(
            &mut tx,
            &env,
            "account.payment",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("partner_id", Cell::Id(partner))
                .set_cell("amount", Cell::Decimal(dec(amount)))
                .set_cell("journal_id", Cell::Id(journal))
                .set_cell("currency_id", Cell::Id(currency))
                .set_cell("date", Cell::Date(date))
                .set_cell("payment_type", Cell::Str("inbound".into()))
                .set_cell("partner_type", Cell::Str("customer".into()))
                .set_cell("payment_method_line_id", Cell::Id(method))
                .set_cell("destination_account_id", Cell::Id(accounts[2]))
                .set_cell("batch_payment_id", Cell::Id(batch.int().unwrap())),
        )
        .await;
    }
    batch
        .call::<_, ()>(&mut tx, "validate_batch", ())
        .await
        .unwrap();
    assert_eq!(
        batch.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("sent".into())
    );
    let statement = env
        .records("account.bank.statement")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("June deposit".into()))
                    .set_cell("date", Cell::Date(date))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("balance_start", Cell::Decimal(Decimal::ZERO))
                    .set_cell("balance_end_real", Cell::Decimal(dec("100"))),
            ],
        )
        .await
        .unwrap();
    let deposit = env
        .records("account.bank.statement.line")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("statement_id", Cell::Id(statement.int().unwrap()))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("date", Cell::Date(date))
                    .set_cell("payment_ref", Cell::Str("Combined deposit".into()))
                    .set_cell("amount", Cell::Decimal(dec("100"))),
            ],
        )
        .await
        .unwrap();
    deposit
        .write(
            &mut tx,
            RawVals::new().set_cell("matched_batch_id", Cell::Id(batch.int().unwrap())),
        )
        .await
        .unwrap();
    let since_sent = tx
        .query("SELECT count(*) FROM account_move", &[])
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    let actions = "action_reconcile_line";
    let ordinary = deposit.with_user(90211);
    assert!(ordinary.call::<_, ()>(&mut tx, actions, ()).await.is_err());
    for invalid in [dec("99.99"), dec("-100")] {
        deposit
            .write(
                &mut tx,
                RawVals::new().set_cell("amount", Cell::Decimal(invalid)),
            )
            .await
            .unwrap();
        assert!(deposit.call::<_, ()>(&mut tx, actions, ()).await.is_err());
    }
    deposit
        .write(
            &mut tx,
            RawVals::new().set_cell("amount", Cell::Decimal(dec("100"))),
        )
        .await
        .unwrap();
    let mut gain = 0;
    if foreign {
        // the payments are worth 100 each, and the bank books their 100 at 333.33 two days later
        deposit
            .write(
                &mut tx,
                RawVals::new().set_cell("date", Cell::Date(d(2026, 6, 17))),
            )
            .await
            .unwrap();
        let unset = deposit
            .call::<_, ()>(&mut tx, actions, ())
            .await
            .unwrap_err();
        assert!(
            unset.message().contains("Exchange difference journal"),
            "{unset}"
        );
        let exchange = create(
            &mut tx,
            &env,
            "account.journal",
            RawVals::new()
                .set_cell("name", Cell::Str("Exchange difference".into()))
                .set_cell("code", Cell::Str("EXCH".into()))
                .set_cell("type", Cell::Str("general".into())),
        )
        .await;
        gain = create(
            &mut tx,
            &env,
            "account.account",
            RawVals::new()
                .set_cell("name", Cell::Str("Exchange gain".into()))
                .set_cell("code", Cell::Str("491".into()))
                .set_cell("account_type", Cell::Str("income_other".into())),
        )
        .await;
        env.records("res.company")
            .unwrap()
            .browse([company])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("currency_exchange_journal_id", Cell::Id(exchange))
                    .set_cell("income_currency_exchange_account_id", Cell::Id(gain)),
            )
            .await
            .unwrap();
    }
    let booked = async |tx: &mut Transaction| -> Decimal {
        tx.query(
            "SELECT -COALESCE(sum(balance),0) FROM account_move_line WHERE account_id=$1 AND parent_state='posted'",
            &[&gain],
        )
        .await
        .unwrap()[0]
            .get(0)
    };
    let difference = |amount: &str| if foreign { dec(amount) } else { Decimal::ZERO };
    let matched = async |tx: &mut Transaction| -> i64 {
        tx.query(
            "SELECT count(*) FROM account_partial_reconcile p JOIN account_bank_batch_item b
             ON b.payment_item_id=p.debit_move_id AND b.deposit_item_id=p.credit_move_id",
            &[],
        )
        .await
        .unwrap()[0]
            .get(0)
    };
    let other = create(
        &mut tx,
        &env,
        "account.journal",
        RawVals::new()
            .set_cell("name", Cell::Str("Other bank".into()))
            .set_cell("code", Cell::Str("OTH".into()))
            .set_cell("type", Cell::Str("bank".into()))
            .set_cell("default_account_id", Cell::Id(accounts[0])),
    )
    .await;
    let elsewhere = env
        .records("account.bank.statement.line")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("journal_id", Cell::Id(other))
                    .set_cell("date", Cell::Date(date))
                    .set_cell("payment_ref", Cell::Str("Other bank".into()))
                    .set_cell("amount", Cell::Decimal(dec("100")))
                    .set_cell("matched_batch_id", Cell::Id(batch.int().unwrap())),
            ],
        )
        .await
        .unwrap();
    assert!(elsewhere.call::<_, ()>(&mut tx, actions, ()).await.is_err());
    assert_eq!(
        since_sent,
        tx.query("SELECT count(*) FROM account_move", &[])
            .await
            .unwrap()[0]
            .get::<_, i64>(0)
    );
    let payments = env.records("account.payment").unwrap();
    let batch_id = batch.int().unwrap();
    let rejected = tx
        .savepoint(async move |tx| {
            payments
                .create(
                    tx,
                    vec![RawVals::new().set_cell("batch_payment_id", Cell::Id(batch_id))],
                )
                .await
        })
        .await
        .unwrap_err();
    assert!(rejected.message().contains("draft batch"), "{rejected}");
    statement
        .call::<_, ()>(&mut tx, "action_reconcile_all", ())
        .await
        .unwrap();
    assert_eq!(
        deposit.cell(&mut tx, "is_reconciled").await.unwrap(),
        Cell::Bool(true)
    );
    assert_eq!(
        batch.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("reconciled".into())
    );
    assert!(deposit.call::<_, ()>(&mut tx, actions, ()).await.is_err());
    assert_eq!(
        deposit
            .cell(&mut tx, "counterpart_account_id")
            .await
            .unwrap(),
        if foreign {
            Cell::Null
        } else {
            Cell::Id(accounts[1])
        }
    );
    let paid = batch.related(&mut tx, "payment_ids").await.unwrap();
    assert_eq!(
        paid.cells(&mut tx, "is_matched").await.unwrap(),
        vec![Cell::Bool(true); 2]
    );
    let mid = deposit
        .related(&mut tx, "move_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    assert_eq!(matched(&mut tx).await, 2);
    assert_eq!(booked(&mut tx).await, difference("133.33"));
    assert_eq!(
        tx.query(
            "SELECT count(*) FROM account_move_line WHERE account_id=ANY($1) AND parent_state='posted' AND full_reconcile_id IS NULL",
            &[&vec![accounts[1], accounts[3]]],
        )
        .await
        .unwrap()[0]
            .get::<_, i64>(0),
        0,
        "nothing stays open between the payments and the bank"
    );
    let move_count = tx
        .query("SELECT count(*) FROM account_move", &[])
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    let offsets = tx
        .query(
            "SELECT id FROM account_move_line WHERE move_id=$1 AND account_id=$2 ORDER BY id",
            &[&mid, &accounts[1]],
        )
        .await
        .unwrap();
    let first: i64 = offsets[0].get(0);
    let offset = env
        .records("account.move.line")
        .unwrap()
        .browse([first])
        .unwrap();
    assert_eq!(
        statement.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("posted".into())
    );
    let blocked = offset
        .call::<_, ()>(&mut tx, "remove_move_reconcile", ())
        .await
        .unwrap_err();
    assert!(
        blocked.message().contains("Reopen the bank statement"),
        "{blocked}"
    );
    assert_eq!(
        batch.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("reconciled".into())
    );
    statement
        .call::<_, ()>(&mut tx, "action_reopen", ())
        .await
        .unwrap();
    offset
        .call::<_, ()>(&mut tx, "remove_move_reconcile", ())
        .await
        .unwrap();
    assert_eq!(
        deposit.cell(&mut tx, "is_reconciled").await.unwrap(),
        Cell::Bool(false)
    );
    assert_eq!(
        batch.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("sent".into())
    );
    assert_eq!(
        paid.cells(&mut tx, "is_matched")
            .await
            .unwrap()
            .iter()
            .filter(|v| **v == Cell::Bool(false))
            .count(),
        1
    );
    // 166.67 went to the first payment and the exact rest to the second
    assert_eq!(booked(&mut tx).await, difference("66.66"));
    // Even after one pair reopens, another deposit cannot take the original clearing items.
    let second = env
        .records("account.bank.statement.line")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("date", Cell::Date(date))
                    .set_cell("payment_ref", Cell::Str("Second deposit".into()))
                    .set_cell("amount", Cell::Decimal(dec("100")))
                    .set_cell("matched_batch_id", Cell::Id(batch_id)),
            ],
        )
        .await
        .unwrap();
    assert!(second.call::<_, ()>(&mut tx, actions, ()).await.is_err());
    assert_eq!(second.cell(&mut tx, "move_id").await.unwrap(), Cell::Null);
    assert!(
        batch
            .call::<_, ()>(&mut tx, "action_reconcile_batch", ())
            .await
            .is_err()
    );
    assert!(
        batch
            .call::<_, ()>(&mut tx, "action_reset_draft", ())
            .await
            .is_err()
    );
    deposit
        .call::<_, ()>(&mut tx, "action_reconcile_line", ())
        .await
        .unwrap();
    assert_eq!(
        deposit
            .related(&mut tx, "move_id")
            .await
            .unwrap()
            .int()
            .unwrap(),
        mid
    );
    assert_eq!(
        tx.query("SELECT count(*) FROM account_move", &[])
            .await
            .unwrap()[0]
            .get::<_, i64>(0),
        // the reversal of the first exchange entry and the new entry
        move_count + if foreign { 2 } else { 0 }
    );
    assert_eq!(matched(&mut tx).await, 2);
    assert_eq!(booked(&mut tx).await, difference("133.33"));
    // A bank transaction keeps the date of the bank. Matched after that day was hard locked, its
    // entry takes a later date, because nobody can give the transaction another one.
    let late = env
        .records("account.bank.statement.line")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("date", Cell::Date(date))
                    .set_cell("payment_ref", Cell::Str("Late deposit".into()))
                    .set_cell("amount", Cell::Decimal(dec("25")))
                    .set_cell("counterpart_account_id", Cell::Id(accounts[1])),
            ],
        )
        .await
        .unwrap();
    tx.execute(
        "UPDATE res_company SET hard_lock_date=$2 WHERE id=$1",
        &[&company, &date],
    )
    .await
    .unwrap();
    tx.invalidate_all().await.unwrap();
    late.call::<_, ()>(&mut tx, actions, ()).await.unwrap();
    let entry = late.related(&mut tx, "move_id").await.unwrap();
    assert_eq!(
        entry.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("posted".into())
    );
    assert!(
        matches!(entry.cell(&mut tx, "date").await.unwrap(), Cell::Date(posted) if posted > date)
    );
    assert_eq!(
        late.cell(&mut tx, "date").await.unwrap(),
        Cell::Date(date),
        "the transaction itself keeps its date"
    );
    tx.rollback().await.unwrap();
}
