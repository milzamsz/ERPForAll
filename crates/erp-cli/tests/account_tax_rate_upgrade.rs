// SPDX-License-Identifier: MIT OR Apache-2.0
//! Upgrading `account` from the release before taxes had an exchange rate of their own (1.48.2)
//! leaves the documents and the taxes of the database as they were. The earlier release is presented
//! the way `account_payments_upgrade.rs` does it.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

#[path = "support/accounting.rs"]
mod accounting;

use accounting::*;
use erp_modules::ModuleName;
use erp_sdk::prelude::*;
use erp_sdk::{Context, Orm, SUPERUSER_ID};

const EARLIER_ACCOUNT: &str =
    "addon-v1:0000000000000000000000000000000000000000000000000000000000000149";

async fn create(tx: &mut Transaction, company: i64, model: &str, vals: RawVals) -> i64 {
    let env = tx.env().with_company(company).unwrap();
    let records = env.records(model).unwrap().create(tx, vec![vals]).await;
    records.unwrap().ids()[0]
}

/// 1,000 with `tax` in the currency `foreign`.
async fn invoice(tx: &mut Transaction, b: &Books, foreign: i64, tax: i64) -> i64 {
    let line = Command::create(
        RawVals::new()
            .set_cell("name", text("Service"))
            .set_cell("quantity", Cell::Decimal(num("1")))
            .set_cell("price_unit", Cell::Decimal(num("1000")))
            .set_commands("tax_ids", [Command::set([rec(tax)])]),
    );
    let vals = RawVals::new()
        .set_cell("move_type", text("out_invoice"))
        .set_cell("partner_id", Cell::Id(b.customer))
        .set_cell("currency_id", Cell::Id(foreign))
        .set_cell("invoice_date", Cell::Date(d(2024, 3, 5)))
        .set_commands("invoice_line_ids", [line]);
    create(tx, b.company, "account.move", vals).await
}

/// Every item of `entry`: kind, amount in the document currency, balance.
async fn items(tx: &mut Transaction, entry: i64) -> Vec<(String, Decimal, Decimal)> {
    tx.flush().await.unwrap();
    let rows = tx
        .query(
            "SELECT display_type::text, amount_currency, balance FROM account_move_line \
             WHERE move_id = $1 ORDER BY 1",
            &[&entry],
        )
        .await
        .unwrap();
    rows.iter()
        .map(|r| (r.get(0), r.get(1), r.get(2)))
        .collect()
}

async fn post(tx: &mut Transaction, company: i64, entry: i64) {
    let entry = moves(tx, company).browse([entry]).unwrap();
    entry.call::<(), ()>(tx, "action_post", ()).await.unwrap();
}

async fn upgrade(db: &erp_testkit::TestDb, earlier: bool) -> Orm {
    let account = ModuleName::new("account").unwrap();
    let previous = earlier.then(|| {
        let mut all = identities();
        all.insert(account.clone(), EARLIER_ACCOUNT.to_owned());
        all
    });
    let system = system(db, previous.clone());
    let env = system.system_env(Context::new());
    let outcome = Box::pin(system.button_immediate_upgrade(&env, &[account]))
        .await
        .unwrap();
    assert!(outcome.post_commit.is_clean(), "{:?}", outcome.post_commit);
    if let Some(previous) = previous {
        system
            .identity_activate(&previous, "upgrade-test", "Activate the account upgrade")
            .await
            .unwrap();
    }
    outcome.orm
}

#[test]
fn an_upgrade_leaves_taxes_and_documents_at_the_rate_of_the_document() {
    big_stack(upgrade_body);
}

async fn upgrade_body() {
    let (db, orm) = install().await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let company = main_company(&mut tx).await;
    tx.commit().await.unwrap();
    periods(&orm, company).await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let b = books(&mut tx, company).await;
    let foreign = RawVals::new()
        .set_cell("name", text("XEU"))
        .set_cell("symbol", text("XEU"))
        .set_cell("rounding", Cell::Decimal(num("0.01")))
        .set_cell("active", Cell::Bool(true));
    let foreign = create(&mut tx, company, "res.currency", foreign).await;
    let rate = RawVals::new()
        .set_cell("currency_id", Cell::Id(foreign))
        .set_cell("company_id", Cell::Id(company))
        .set_cell("name", Cell::Date(d(2024, 1, 1)))
        .set_cell("inverse_rate", Cell::Decimal(num("16500")));
    create(&mut tx, company, "res.currency.rate", rate).await;
    let country = tx
        .query("SELECT id::int8 FROM res_country ORDER BY id LIMIT 1", &[])
        .await
        .unwrap()[0]
        .get(0);
    let group = RawVals::new()
        .set_cell("name", text("VAT"))
        .set_cell("country_id", Cell::Id(country));
    let group = create(&mut tx, company, "account.tax.group", group).await;
    let tax = RawVals::new()
        .set_cell("name", text("VAT 11"))
        .set_cell("amount", Cell::Decimal(num("11")))
        .set_cell("type_tax_use", text("sale"))
        .set_cell("country_id", Cell::Id(country))
        .set_cell("tax_group_id", Cell::Id(group));
    let tax = create(&mut tx, company, "account.tax", tax).await;
    let posted = invoice(&mut tx, &b, foreign, tax).await;
    post(&mut tx, company, posted).await;
    let draft = invoice(&mut tx, &b, foreign, tax).await;
    let at_spot = [
        ("payment_term", "1110", "18315000"),
        ("product", "-1000", "-16500000"),
        ("tax", "-110", "-1815000"),
    ]
    .map(|(kind, foreign, balance)| (kind.to_owned(), num(foreign), num(balance)))
    .to_vec();
    assert_eq!(items(&mut tx, posted).await, at_spot);
    tx.commit().await.unwrap();
    drop(tx);
    drop(orm);

    let client = db.client().await.unwrap();
    client
        .batch_execute(
            "ALTER TABLE account_tax DROP COLUMN exchange_rate; \
             ALTER TABLE account_move DROP COLUMN tax_date, DROP COLUMN own_tax_rate, \
               DROP COLUMN tax_rate_note; \
             ALTER TABLE account_move_line DROP COLUMN tax_rate, DROP COLUMN tax_rate_date, \
               DROP COLUMN tax_rate_base; \
             UPDATE ir_module_module SET latest_version = '1.48.2' WHERE name = 'account'",
        )
        .await
        .unwrap();
    let changed = client
        .execute(
            "UPDATE installed_addon_identity SET content_hash = $1 WHERE name = 'account'",
            &[&EARLIER_ACCOUNT],
        )
        .await
        .unwrap();
    assert_eq!(changed, 1);

    // the second upgrade changes nothing
    for earlier in [true, false] {
        let orm = upgrade(&db, earlier).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        for entry in [posted, draft] {
            assert_eq!(items(&mut tx, entry).await, at_spot);
        }
        let own: i64 = tx
            .query(
                "SELECT (SELECT count(*) FROM account_tax WHERE exchange_rate = 'tax') \
                 + (SELECT count(*) FROM account_move WHERE own_tax_rate OR tax_date IS NOT NULL) \
                 + (SELECT count(*) FROM account_move_line WHERE tax_rate <> 0)",
                &[],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(own, 0);
        // the draft posts and a new document is booked as before
        post(&mut tx, company, draft).await;
        assert_eq!(items(&mut tx, draft).await, at_spot);
        let next = invoice(&mut tx, &b, foreign, tax).await;
        post(&mut tx, company, next).await;
        assert_eq!(items(&mut tx, next).await, at_spot);
        tx.rollback().await.unwrap();
    }
}
