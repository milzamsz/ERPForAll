// SPDX-License-Identifier: MIT OR Apache-2.0
//! The period-end revaluation as an accountant and a reader use it, on an installed database.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]
#[path = "../../erp-cli/tests/support/accounting.rs"]
mod accounting;

use accounting::*;
use erp_sdk::prelude::*;
use erp_sdk::{Command, ErrorKind, SUPERUSER_ID, UserId};

#[test]
fn an_accountant_runs_the_revaluation_and_a_reader_only_reads_it() {
    big_stack(access);
}

async fn access() {
    let (db, orm) = install().await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let company = main_company(&mut tx).await;
    let other = other_company(&mut tx, company).await;
    tx.commit().await.unwrap();
    periods(&orm, company).await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let b = books(&mut tx, company).await;
    let gain = account(&mut tx, company, "710000", "income_other").await;
    let loss = account(&mut tx, company, "720000", "expense").await;
    let control = account(&mut tx, company, "121900", "asset_current").await;
    let cash = account(&mut tx, company, "101900", "asset_cash").await;
    let exchange = journal(&mut tx, company, "EXC", "general", None).await;
    let settings = RawVals::new()
        .set_cell("currency_exchange_journal_id", Cell::Id(exchange))
        .set_cell("unrealised_exchange_gain_account_id", Cell::Id(gain))
        .set_cell("unrealised_exchange_loss_account_id", Cell::Id(loss))
        .set_cell("receivable_revaluation_account_id", Cell::Id(control));
    tx.env()
        .records("res.company")
        .unwrap()
        .browse([company])
        .unwrap()
        .write(&mut tx, settings)
        .await
        .unwrap();
    let home: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM res_company WHERE id = $1",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get(0);
    let foreign: i64 = tx
        .query(
            "SELECT id::int8 FROM res_currency WHERE id <> $1 AND rounding = 0.01 \
             ORDER BY active DESC, id LIMIT 1",
            &[&home],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.execute(
        "UPDATE res_currency SET active = true WHERE id = $1",
        &[&foreign],
    )
    .await
    .unwrap();
    // two of the company currency for one foreign unit
    let closing = xml_id(&mut tx, "base", "rate_type_closing").await;
    for (currency, rate) in [(home, num("2")), (foreign, num("1"))] {
        tx.execute(
            "INSERT INTO res_currency_rate (name, currency_id, company_id, rate, rate_type_id) \
             VALUES ($1, $2, $3, $4, $5)",
            &[&d(2024, 1, 31), &currency, &company, &rate, &closing],
        )
        .await
        .unwrap();
    }
    let line = |account: i64, currency: i64, balance: &str, amount: &str| {
        Command::create(
            RawVals::new()
                .set_cell("account_id", Cell::Id(account))
                .set_cell("partner_id", Cell::Id(b.customer))
                .set_cell("currency_id", Cell::Id(currency))
                .set_cell("balance", Cell::Decimal(num(balance)))
                .set_cell("amount_currency", Cell::Decimal(num(amount))),
        )
    };
    for (balance, foreign_amount, other) in [("150", "100", b.income), ("-15", "-10", cash)] {
        let opposite = (-num(balance)).to_string();
        let entry = moves(&tx, company)
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("move_type", text("entry"))
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("journal_id", Cell::Id(exchange))
                        .set_cell("currency_id", Cell::Id(home))
                        .set_cell("date", Cell::Date(d(2024, 1, 10)))
                        .set_commands(
                            "line_ids",
                            vec![
                                line(b.receivable, foreign, balance, foreign_amount),
                                line(other, home, &opposite, &opposite),
                            ],
                        ),
                ],
            )
            .await
            .unwrap();
        entry
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
    }
    let admin = xml_id(&mut tx, "base", "group_system").await;
    user(&mut tx, "reval.admin", company, &[admin]).await;
    let user_group = xml_id(&mut tx, "account", "group_account_user").await;
    let read_group = xml_id(&mut tx, "account", "group_account_readonly").await;
    let accountant = user(&mut tx, "reval.accountant", company, &[user_group]).await;
    let reader = user(&mut tx, "reval.reader", company, &[read_group]).await;
    let stranger = user(&mut tx, "reval.stranger", other, &[user_group]).await;
    let [accountant, reader, stranger] =
        [accountant, reader, stranger].map(|id| UserId::new(id).unwrap());
    tx.commit().await.unwrap();
    let secured = policy_orm(&db, &orm).await;

    let mut tx = erp_testkit::begin_audited_fixture(&secured, accountant)
        .await
        .unwrap();
    let model = tx.env().records("account.currency.revaluation").unwrap();
    let vals = || {
        RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("date", Cell::Date(d(2024, 1, 31)))
    };
    let refused = tx
        .savepoint(async |tx| {
            model
                .create(tx, vec![vals().set_cell("state", text("posted"))])
                .await
        })
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Validation, "{refused}");
    let run = model.create(&mut tx, vec![vals()]).await.unwrap();
    assert_eq!(
        string(&run, &mut tx, "name").await,
        "Currency Revaluation 2024-01-31"
    );
    try_call(&run, &mut tx, "action_compute").await.unwrap();
    assert_eq!(
        decimal(&run, &mut tx, "total_difference").await,
        num("50"),
        "the unmatched payment is left out"
    );
    let mut payment = None;
    for line in run.related(&mut tx, "line_ids").await.unwrap().iter() {
        if matches!(
            line.cell(&mut tx, "payment_item_id").await.unwrap(),
            Cell::Id(_)
        ) {
            payment = Some(line);
        }
    }
    // the form saves the choice through the run
    let choice = Command::update(
        payment.unwrap().rec_ids()[0],
        RawVals::new().set_cell("included", Cell::Bool(true)),
    );
    run.write(
        &mut tx,
        RawVals::new().set_commands("line_ids", vec![choice]),
    )
    .await
    .unwrap();
    assert_eq!(decimal(&run, &mut tx, "total_difference").await, num("45"));
    let forged = Command::create(
        RawVals::new()
            .set_cell("account_id", Cell::Id(b.receivable))
            .set_cell("currency_id", Cell::Id(foreign))
            .set_cell("included", Cell::Bool(true))
            .set_cell("difference", Cell::Decimal(num("999"))),
    );
    let forging = run.clone();
    let refused = tx
        .savepoint(async |tx| {
            forging
                .write(tx, RawVals::new().set_commands("line_ids", vec![forged]))
                .await
        })
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
    try_call(&run, &mut tx, "action_post").await.unwrap();
    assert_eq!(string(&run, &mut tx, "state").await, "posted");
    assert_eq!(
        run.cell(&mut tx, "outdated").await.unwrap(),
        Cell::Bool(false)
    );
    let deleting = run.clone();
    tx.savepoint(async |tx| deleting.unlink(tx).await)
        .await
        .unwrap_err();
    let id = run.ids()[0];
    tx.commit().await.unwrap();

    let mut tx = secured.begin(reader).await.unwrap();
    let run = |tx: &Transaction| {
        tx.env()
            .records("account.currency.revaluation")
            .unwrap()
            .browse([id])
            .unwrap()
    };
    let seen = run(&tx);
    assert_eq!(string(&seen, &mut tx, "state").await, "posted");
    assert_eq!(
        seen.cell(&mut tx, "outdated").await.unwrap(),
        Cell::Bool(false)
    );
    let refused = try_call(&seen, &mut tx, "action_cancel").await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
    tx.rollback().await.unwrap();

    let mut tx = secured.begin(stranger).await.unwrap();
    let hidden = run(&tx);
    let refused = try_call(&hidden, &mut tx, "action_cancel")
        .await
        .unwrap_err();
    assert_eq!(
        refused.kind(),
        ErrorKind::Access,
        "an accountant of another company: {refused}"
    );
    tx.rollback().await.unwrap();

    let mut tx = erp_testkit::begin_audited_fixture(&secured, accountant)
        .await
        .unwrap();
    let mine = run(&tx);
    try_call(&mine, &mut tx, "action_cancel").await.unwrap();
    assert_eq!(string(&mine, &mut tx, "state").await, "cancel");
    tx.commit().await.unwrap();

    // An accountant whom a record rule keeps from one open item cannot run it: the balances
    // would show the item or leave it out.
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let hidden: i64 = tx
        .query(
            "SELECT id::int8 FROM account_move_line WHERE account_id = $1 AND balance > 0",
            &[&b.receivable],
        )
        .await
        .unwrap()[0]
        .get(0);
    let model = xml_id(&mut tx, "account", "model_account_move_line").await;
    tx.env()
        .records("ir.access")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Restricted journal item"))
                    .set_cell("model_id", Cell::Id(model))
                    .set_cell("operation", text("r"))
                    .set_cell("domain", text(&format!("[('id', '!=', {hidden})]"))),
            ],
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let restricted = policy_orm(&db, &orm).await;
    let mut tx = erp_testkit::begin_audited_fixture(&restricted, accountant)
        .await
        .unwrap();
    let model = tx.env().records("account.currency.revaluation").unwrap();
    let run = model.create(&mut tx, vec![vals()]).await.unwrap();
    let refused = try_call(&run, &mut tx, "action_compute").await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
    tx.rollback().await.unwrap();
}
