// SPDX-License-Identifier: MIT OR Apache-2.0
//! Partial credits and corrections of advances and of the documents that deduct them, and the
//! rounding that is left when an advance is used up. Each case runs for sales and purchases.

use super::advance_rates::tax_account;
use super::advances::*;
use super::credit_limits::wizard;
use super::*;

async fn post(tx: &mut Transaction, document: &Records) -> erp_fields::Result<()> {
    let document = document.clone();
    tx.savepoint(async move |tx| document.call::<(), ()>(tx, "action_post", ()).await)
        .await
}

async fn credit(f: &Fixture, tx: &mut Transaction, document: &Records, method: &str) -> Records {
    let action = wizard(tx, document, method).await.unwrap();
    opened(&env_of(tx, f.company), action, "account.move")
}

/// (id, gross) of the goods and deposit items, or of the deductions.
async fn parts(tx: &mut Transaction, document: &Records, deduction: bool) -> Vec<(i64, Decimal)> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT id, price_total FROM account_move_line
         WHERE move_id=$1 AND display_type='product' AND $2=(quantity<0) ORDER BY id",
        &[&document.ids()[0], &deduction],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get::<_, Decimal>(1).normalize()))
    .collect()
}

async fn set(tx: &mut Transaction, document: &Records, item: i64, field: &'static str, to: &str) {
    let vals = RawVals::new().set_cell(field, Cell::Decimal(dec(to)));
    change(tx, document, [Command::update(id(item), vals)]).await;
}

async fn shows(tx: &mut Transaction, record: &Records, field: &str, expected: &str) {
    let Cell::Decimal(value) = record.cell(tx, field).await.unwrap() else {
        panic!("{field} is no amount")
    };
    assert_eq!(value.normalize(), dec(expected), "{field}");
}

async fn posted_balance(f: &Fixture, tx: &mut Transaction, account: i64) -> Decimal {
    tx.query(
        "SELECT COALESCE(SUM(balance),0) FROM account_move_line
         WHERE account_id=$1 AND company_id=$2 AND parent_state='posted'",
        &[&account, &f.company],
    )
    .await
    .unwrap()[0]
        .get::<_, Decimal>(0)
        .normalize()
}

#[test]
fn an_advance_is_given_back_in_several_credit_notes() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let account = tax_account(&f, &mut tx, "ADVCR").await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let tax = vat(&mut tx, f.company, sale, account).await;
            let lines = [(item, 1, 100, Some(tax))];
            let order = order_of(&f, &mut tx, sale, RawVals::new(), &lines).await;
            // 45.45 and 4.55 of tax
            let deposit = draft_advance(&f, &mut tx, &order, sale, "fixed", 50).await;
            post(&mut tx, &deposit).await.unwrap();
            let denied = wizard(&mut tx, &deposit, "price").await.unwrap_err();
            assert!(denied.message().contains("partial refund"), "{denied}");

            let first = credit(&f, &mut tx, &deposit, "refund").await;
            shows(&mut tx, &first, "amount_total", "50").await;
            let line = parts(&mut tx, &first, false).await[0].0;
            set(&mut tx, &first, line, "price_unit", "15.14").await;
            shows(&mut tx, &first, "amount_total", "16.65").await;
            post(&mut tx, &first).await.unwrap();
            shows(&mut tx, &order, "advance_open", "33.35").await;

            // the tax of the rest alone is 3.03, a cent less than what is left
            let last = credit(&f, &mut tx, &deposit, "refund").await;
            shows(&mut tx, &last, "amount_total", "33.35").await;
            post(&mut tx, &last).await.unwrap();
            shows(&mut tx, &order, "advance_open", "0").await;
            let advances = advance_account(&mut tx, f.company, sale).await;
            assert_eq!(posted_balance(&f, &mut tx, advances).await, Decimal::ZERO);
            assert_eq!(posted_balance(&f, &mut tx, account).await, Decimal::ZERO);
            let more = wizard(&mut tx, &deposit, "refund").await.unwrap_err();
            assert!(more.message().contains("No eligible lines"), "{more}");
        }
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn goods_paid_in_advance_are_credited_unit_by_unit() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let account = tax_account(&f, &mut tx, "ADVGD").await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let tax = vat(&mut tx, f.company, sale, account).await;
            let lines = [(item, 10, 100, Some(tax))];
            let order = order_of(&f, &mut tx, sale, RawVals::new(), &lines).await;
            let deposit = draft_advance(&f, &mut tx, &order, sale, "percentage", 100).await;
            post(&mut tx, &deposit).await.unwrap();
            let document = regular(&f, &mut tx, &order, sale, None).await.unwrap();
            shows(&mut tx, &document, "amount_total", "0").await;
            post(&mut tx, &document).await.unwrap();
            assert_eq!(
                document.cell(&mut tx, "payment_state").await.unwrap(),
                text("paid")
            );
            shows(&mut tx, &order, "advance_open", "0").await;

            for (left, open) in [("-1100", "110"), ("-990", "220")] {
                let note = credit(&f, &mut tx, &document, "refund").await;
                shows(&mut tx, &note, "amount_total", "0").await;
                let unit = parts(&mut tx, &note, false).await[0].0;
                let (deduction, gross) = parts(&mut tx, &note, true).await[0];
                assert_eq!(gross, dec(left));
                set(&mut tx, &note, unit, "quantity", "1").await;
                let denied = post(&mut tx, &note).await.unwrap_err();
                assert!(denied.message().contains("Advance applied"), "{denied}");
                set(&mut tx, &note, deduction, "price_unit", "100").await;
                post(&mut tx, &note).await.unwrap();
                shows(&mut tx, &note, "amount_total", "0").await;
                shows(&mut tx, &order, "advance_open", open).await;
            }

            // without the deduction the partner gets the money, and the advance stays used
            let note = credit(&f, &mut tx, &document, "refund").await;
            let deduction = parts(&mut tx, &note, true).await[0].0;
            change(&mut tx, &note, [Command::delete(id(deduction))]).await;
            shows(&mut tx, &note, "amount_total", "880").await;
            let unit = parts(&mut tx, &note, false).await[0].0;
            let over = tx
                .savepoint(async |tx| {
                    note.write(
                        tx,
                        RawVals::new().set_commands(
                            "invoice_line_ids",
                            [Command::update(
                                id(unit),
                                RawVals::new().set_cell("quantity", Cell::Decimal(dec("9"))),
                            )],
                        ),
                    )
                    .await?;
                    note.call::<(), ()>(tx, "action_post", ()).await
                })
                .await
                .unwrap_err();
            assert!(over.message().contains("exceeds the original"), "{over}");
            post(&mut tx, &note).await.unwrap();
            shows(&mut tx, &order, "advance_open", "220").await;
            let more = wizard(&mut tx, &document, "refund").await.unwrap_err();
            assert!(more.message().contains("No eligible lines"), "{more}");
        }
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn a_price_correction_leaves_the_deducted_advance_alone() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let order = order_of(&f, &mut tx, sale, RawVals::new(), &[(item, 3, 50, None)]).await;
            let deposit = draft_advance(&f, &mut tx, &order, sale, "percentage", 20).await;
            post(&mut tx, &deposit).await.unwrap();
            let document = regular(&f, &mut tx, &order, sale, None).await.unwrap();
            shows(&mut tx, &document, "amount_total", "120").await;
            post(&mut tx, &document).await.unwrap();
            let note = credit(&f, &mut tx, &document, "price").await;
            let items = note.related(&mut tx, "invoice_line_ids").await.unwrap();
            assert_eq!(items.len(), 1);
            set(&mut tx, &note, items.ids()[0], "price_unit", "5").await;
            post(&mut tx, &note).await.unwrap();
            shows(&mut tx, &note, "amount_total", "5").await;
            shows(&mut tx, &order, "advance_deducted", "30").await;
            shows(&mut tx, &order, "advance_open", "0").await;
            tx.flush().await.unwrap();
            let lines = order.related(&mut tx, "order_line").await.unwrap();
            let line = lines.browse([lines.ids()[0]]).unwrap();
            shows(&mut tx, &line, "qty_invoiced", "3").await;

            // 145 is left for three units, which no price in cents gives
            let rest = credit(&f, &mut tx, &document, "refund").await;
            shows(&mut tx, &rest, "amount_total", "115").await;
            post(&mut tx, &rest).await.unwrap();
            shows(&mut tx, &order, "advance_open", "30").await;
        }
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

/// Refunds take what the posted deductions left, to the cent, and a wrong refund is reversed.
#[test]
fn a_partly_used_advance_gives_back_only_its_rest() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let account = tax_account(&f, &mut tx, "ADVRF").await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let advances = advance_account(&mut tx, f.company, sale).await;
            let eleven = vat(&mut tx, f.company, sale, account).await;
            let rate = RawVals::new()
                .set_cell("name", text("Advance tax 11%"))
                .set_cell("amount", Cell::Decimal(dec("11")));
            env_of(&tx, f.company)
                .records("account.tax")
                .unwrap()
                .browse([eleven])
                .unwrap()
                .write(&mut tx, rate)
                .await
                .unwrap();
            let tax = vat(&mut tx, f.company, sale, account).await;
            let lines = [(item, 1, 1000, Some(tax))];
            let order = order_of(&f, &mut tx, sale, RawVals::new(), &lines).await;
            let deposit = draft_advance(&f, &mut tx, &order, sale, "percentage", 100).await;
            post(&mut tx, &deposit).await.unwrap();
            let document = regular(&f, &mut tx, &order, sale, Some(dec("440")))
                .await
                .unwrap();
            post(&mut tx, &document).await.unwrap();
            let denied = wizard(&mut tx, &deposit, "cancel").await.unwrap_err();
            assert!(denied.message().contains("partial refund"), "{denied}");
            for (proposed, price, total, open) in
                [("660", "200", "220", "440"), ("440", "400", "440", "0")]
            {
                let note = credit(&f, &mut tx, &deposit, "refund").await;
                shows(&mut tx, &note, "amount_total", proposed).await;
                let line = parts(&mut tx, &note, false).await[0].0;
                set(&mut tx, &note, line, "price_unit", price).await;
                shows(&mut tx, &note, "amount_total", total).await;
                post(&mut tx, &note).await.unwrap();
                shows(&mut tx, &order, "advance_open", open).await;
            }
            assert_eq!(posted_balance(&f, &mut tx, advances).await, Decimal::ZERO);
            let more = wizard(&mut tx, &deposit, "refund").await.unwrap_err();
            assert!(more.message().contains("No eligible lines"), "{more}");

            // the open net 2,380,608.75 alone gives a gross amount that is a cent short
            let lines = [(item, 6, 1_904_487, Some(eleven))];
            let order = order_of(&f, &mut tx, sale, RawVals::new(), &lines).await;
            let deposit = draft_advance(&f, &mut tx, &order, sale, "percentage", 25).await;
            shows(&mut tx, &deposit, "amount_total", "3170970.86").await;
            post(&mut tx, &deposit).await.unwrap();
            let document = regular(&f, &mut tx, &order, sale, Some(dec("528495.14")))
                .await
                .unwrap();
            post(&mut tx, &document).await.unwrap();
            let refund = credit(&f, &mut tx, &deposit, "refund").await;
            // the reversal books the same amounts, and the advance can be given back once more
            let mut source = refund.clone();
            for (step, open) in ["0", "2642475.72", "0"].into_iter().enumerate() {
                let note = if step == 0 {
                    refund.clone()
                } else {
                    credit(&f, &mut tx, &source, "refund").await
                };
                shows(&mut tx, &note, "amount_untaxed", "2380608.75").await;
                shows(&mut tx, &note, "amount_total", "2642475.72").await;
                post(&mut tx, &note).await.unwrap();
                shows(&mut tx, &order, "advance_open", open).await;
                source = note;
            }
            assert_eq!(posted_balance(&f, &mut tx, advances).await, Decimal::ZERO);
        }
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

/// The untaxed parts of two deductions add up to a cent more than the advance has.
#[test]
fn the_last_deduction_leaves_nothing_on_the_advance_account() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let account = tax_account(&f, &mut tx, "ADVRD").await;
        let tax = vat(&mut tx, f.company, true, account).await;
        env_of(&tx, f.company)
            .records("account.tax")
            .unwrap()
            .browse([tax])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("amount", Cell::Decimal(dec("11"))),
            )
            .await
            .unwrap();
        let unit = xmlid(&mut tx, "uom", "product_uom_unit").await;
        let item = create(
            &mut tx,
            f.company,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Delivered work"))
                .set_cell("type", text("service"))
                .set_cell("invoice_policy", text("delivery"))
                .set_cell("uom_id", Cell::Id(unit)),
        )
        .await;
        let lines = [(item, 6, 1_904_487, Some(tax))];
        let order = order_of(&f, &mut tx, true, RawVals::new(), &lines).await;
        let deposit = draft_advance(&f, &mut tx, &order, true, "percentage", 25).await;
        shows(&mut tx, &deposit, "amount_total", "3170970.86").await;
        post(&mut tx, &deposit).await.unwrap();
        let lines = order.related(&mut tx, "order_line").await.unwrap();
        let line = lines.browse([lines.ids()[0]]).unwrap();
        let mut documents = Vec::new();
        for (delivered, due) in [("1", "1585485.43"), ("6", "7927427.13")] {
            let units = RawVals::new().set_cell("qty_delivered", Cell::Decimal(dec(delivered)));
            line.write(&mut tx, units).await.unwrap();
            let document = regular(&f, &mut tx, &order, true, None).await.unwrap();
            shows(&mut tx, &document, "amount_total", due).await;
            post(&mut tx, &document).await.unwrap();
            documents.push(document);
        }
        shows(&mut tx, &order, "advance_open", "0").await;
        let advances = advance_account(&mut tx, f.company, true).await;
        assert_eq!(posted_balance(&f, &mut tx, advances).await, Decimal::ZERO);

        // both invoices credited in full put the whole advance back
        for document in &documents {
            let note = credit(&f, &mut tx, document, "refund").await;
            post(&mut tx, &note).await.unwrap();
        }
        shows(&mut tx, &order, "advance_open", "3170970.86").await;
        assert_eq!(
            posted_balance(&f, &mut tx, advances).await,
            dec("-2856730.5")
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}
