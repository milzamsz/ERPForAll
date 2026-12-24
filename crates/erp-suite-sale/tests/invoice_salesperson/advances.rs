// SPDX-License-Identifier: MIT OR Apache-2.0
//! Order-level advances go through native drafts, posting, refunds and cancellation.

use super::*;

async fn request(
    tx: &mut Transaction,
    company: i64,
    order: &Records,
    sale: bool,
    method: &str,
    amount: i64,
) -> Records {
    let (model, link, choice) = if sale {
        (
            "sale.advance.payment.inv",
            "sale_order_id",
            "advance_payment_method",
        )
    } else {
        ("purchase.deposit", "order_id", "method")
    };
    let field = if method == "percentage" {
        "amount"
    } else {
        "fixed_amount"
    };
    let id = create(
        tx,
        company,
        model,
        RawVals::new()
            .set_cell(link, Cell::Id(order.ids()[0]))
            .set_cell(choice, text(method))
            .set_cell(field, Cell::Decimal(Decimal::from(amount))),
    )
    .await;
    env_of(tx, company)
        .records(model)
        .unwrap()
        .browse([id])
        .unwrap()
}

async fn amount(tx: &mut Transaction, rec: &Records, field: &str, expected: i64) {
    assert_eq!(
        rec.cell(tx, field).await.unwrap(),
        Cell::Decimal(Decimal::from(expected)),
        "{field}"
    );
}

#[test]
fn cancelled_advance_cannot_be_restored_after_its_limit_is_reused() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        for sale in [true, false] {
            let (order, method, total) = if sale {
                (
                    confirmed_sale(&mut tx, f.company, f.customer, f.seller, f.desk).await,
                    "action_create_invoices",
                    200,
                )
            } else {
                (
                    confirmed_purchase(&f, &mut tx, RawVals::new()).await,
                    "action_create_bill",
                    120,
                )
            };
            let first = request(&mut tx, f.company, &order, sale, "percentage", 100).await;
            let old = opened(
                &env,
                first.call(&mut tx, method, ()).await.unwrap(),
                "account.move",
            );
            // Simulate a saved draft edit without changing the order's authorization.
            let edited = tx
                .savepoint(async |tx| {
                    tx.execute(
                        "UPDATE account_move_line SET price_total=1 WHERE move_id=$1 AND display_type='product'",
                        &[&old.ids()[0]],
                    ).await?;
                    let extra = request(tx, f.company, &order, sale, "fixed", 10).await;
                    extra.call::<(), Value>(tx, method, ()).await
                })
                .await
                .unwrap_err();
            assert!(edited.message().contains("edited advance"), "{edited}");
            old.call::<(), ()>(&mut tx, "button_cancel", ())
                .await
                .unwrap();
            let next = request(&mut tx, f.company, &order, sale, "percentage", 100).await;
            let current = opened(
                &env,
                next.call(&mut tx, method, ()).await.unwrap(),
                "account.move",
            );
            let error = old
                .call::<(), ()>(&mut tx, "button_draft", ())
                .await
                .unwrap_err();
            assert!(error.message().contains("released its order limit"));
            current
                .call::<(), ()>(&mut tx, "action_post", ())
                .await
                .unwrap();
            amount(&mut tx, &order, "advance_invoiced", total).await;
            assert_eq!(old.cell(&mut tx, "state").await.unwrap(), text("cancel"));
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn foreign_vendor_advance_clears_at_its_original_value_when_the_rate_changes() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let company = env
            .records("res.company")
            .unwrap()
            .browse([f.company])
            .unwrap();
        let home = company
            .related(&mut tx, "currency_id")
            .await
            .unwrap()
            .int()
            .unwrap();
        let eur = xmlid(&mut tx, "base", "EUR").await;
        let foreign = if home == eur {
            xmlid(&mut tx, "base", "USD").await
        } else {
            eur
        };
        let today = erp_addon_base::company_calendar::business_date(&mut tx, f.company)
            .await
            .unwrap();
        // Ledger conversion uses the last spot rate strictly before each entry date.
        let yesterday = erp_fields::Date::from_days(today.days() - 1);
        let tomorrow = erp_fields::Date::from_days(today.days() + 1);
        env.records("res.currency")
            .unwrap()
            .browse([foreign])
            .unwrap()
            .write(&mut tx, RawVals::new().set_cell("active", Cell::Bool(true)))
            .await
            .unwrap();
        for (currency, day, rate) in [
            (home, yesterday, 1),
            (foreign, yesterday, 2),
            (foreign, today, 3),
        ] {
            create(
                &mut tx,
                f.company,
                "res.currency.rate",
                RawVals::new()
                    .set_cell("name", Cell::Date(day))
                    .set_cell("rate", Cell::Decimal(Decimal::from(rate)))
                    .set_cell("currency_id", Cell::Id(currency))
                    .set_cell("company_id", Cell::Id(f.company)),
            )
            .await;
        }
        let order = confirmed_purchase(
            &f,
            &mut tx,
            RawVals::new().set_cell("currency_id", Cell::Id(foreign)),
        )
        .await;
        let wizard = request(&mut tx, f.company, &order, false, "fixed", 30).await;
        let advance = opened(
            &env,
            wizard
                .call(&mut tx, "action_create_bill", ())
                .await
                .unwrap(),
            "account.move",
        );
        advance
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let bill = opened(
            &env,
            order
                .call(&mut tx, "action_create_vendor_bill", ())
                .await
                .unwrap(),
            "account.move",
        );
        bill.write(
            &mut tx,
            RawVals::new()
                .set_cell("date", Cell::Date(tomorrow))
                .set_cell("invoice_date", Cell::Date(tomorrow)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(
            bill.cell(&mut tx, "currency_id").await.unwrap(),
            Cell::Id(foreign)
        );
        amount(&mut tx, &bill, "amount_total", 90).await;
        let amounts = tx
            .query(
                "SELECT sum(l.balance) FILTER (WHERE l.account_id=c.vendor_advance_account_id),
                count(*) FILTER (WHERE l.display_type='advance_exchange'),
                sum(l.balance) FILTER (WHERE l.display_type='advance_exchange')
                FROM account_move_line l JOIN res_company c ON c.id=l.company_id
                WHERE l.move_id IN ($1,$2)",
                &[&advance.ids()[0], &bill.ids()[0]],
            )
            .await
            .unwrap();
        assert_eq!(amounts[0].get::<_, Decimal>(0), Decimal::ZERO);
        assert_eq!(amounts[0].get::<_, i64>(1), 2);
        assert_eq!(amounts[0].get::<_, Decimal>(2), Decimal::ZERO);
        tx.rollback().await.unwrap();
    });
}

#[test]
fn customer_deposits_are_liabilities_and_credit_notes_reduce_available_amounts() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let order = confirmed_sale(&mut tx, f.company, f.customer, f.seller, f.desk).await;
        let method = "action_create_invoices";
        let first = request(&mut tx, f.company, &order, true, "percentage", 30).await;
        let invoice = opened(
            &env,
            first.call(&mut tx, method, ()).await.unwrap(),
            "account.move",
        );
        assert!(first.call::<(), Value>(&mut tx, method, ()).await.is_err());
        amount(&mut tx, &invoice, "amount_total", 60).await;
        invoice
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let rows = tx
            .query(
                "SELECT i.balance FROM account_move_line i JOIN res_company c ON c.id=i.company_id
             WHERE i.move_id=$1 AND i.account_id=c.customer_deposit_account_id
               AND i.product_id IS NULL AND i.display_type='product'",
                &[&invoice.ids()[0]],
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(
            rows[0].try_get::<_, Decimal>(0).unwrap(),
            Decimal::from(-60)
        );
        let second = request(&mut tx, f.company, &order, true, "fixed", 50).await;
        let second = opened(
            &env,
            second.call(&mut tx, method, ()).await.unwrap(),
            "account.move",
        );
        second
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        amount(&mut tx, &order, "advance_open", 110).await;
        let excess = request(&mut tx, f.company, &order, true, "fixed", 91).await;
        assert!(excess.call::<(), Value>(&mut tx, method, ()).await.is_err());
        let reverse: Value = second.call(&mut tx, "action_reverse", ()).await.unwrap();
        let credit = opened(&env, reverse, "account.move");
        credit
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        amount(&mut tx, &order, "advance_open", 60).await;
        let regular: Value = order
            .call(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap();
        let final_invoice = opened(&env, regular, "account.move");
        amount(&mut tx, &final_invoice, "amount_total", 140).await;
        final_invoice
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        amount(&mut tx, &order, "advance_deducted", 60).await;
        amount(&mut tx, &order, "advance_open", 0).await;
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn deposits_do_not_bill_goods_and_the_final_bill_applies_only_the_open_total() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let order = confirmed_purchase(&f, &mut tx, RawVals::new()).await;
        for (method, input, gross) in [("percentage", 30, 36), ("fixed", 10, 10)] {
            let wizard = request(&mut tx, f.company, &order, false, method, input).await;
            let action: Value = wizard
                .call(&mut tx, "action_create_bill", ())
                .await
                .unwrap();
            let bill = opened(&env, action, "account.move");
            assert!(
                wizard
                    .call::<(), Value>(&mut tx, "action_create_bill", ())
                    .await
                    .is_err()
            );
            amount(&mut tx, &bill, "amount_total", gross).await;
            bill.call::<(), ()>(&mut tx, "action_post", ())
                .await
                .unwrap();
            let rows = tx.query(
                "SELECT i.balance FROM account_move_line i JOIN res_company c ON c.id=i.company_id
                 WHERE i.move_id=$1 AND i.account_id=c.vendor_advance_account_id
                   AND i.product_id IS NULL AND i.display_type='product'
                   AND NOT EXISTS (SELECT 1 FROM purchase_direct_bill_line k WHERE k.bill_line_id=i.id)",
                &[&bill.ids()[0]],
            ).await.unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(
                rows[0].try_get::<_, Decimal>(0).unwrap(),
                Decimal::from(gross)
            );
        }
        amount(&mut tx, &order, "advance_invoiced", 46).await;
        let lines = order.related(&mut tx, "order_line").await.unwrap();
        amount(&mut tx, &lines, "qty_to_invoice", 3).await;
        let excess = request(&mut tx, f.company, &order, false, "fixed", 75).await;
        assert!(
            excess
                .call::<(), Value>(&mut tx, "action_create_bill", ())
                .await
                .is_err()
        );
        let action: Value = order
            .call(&mut tx, "action_create_vendor_bill", ())
            .await
            .unwrap();
        let bill = opened(&env, action, "account.move");
        amount(&mut tx, &bill, "amount_total", 74).await;
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        amount(&mut tx, &lines, "qty_to_invoice", 0).await;
        amount(&mut tx, &order, "advance_deducted", 46).await;
        amount(&mut tx, &order, "advance_open", 0).await;
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn cancellation_needs_a_disposition_and_creates_a_linked_vendor_credit() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let order = confirmed_purchase(&f, &mut tx, RawVals::new()).await;
        let wizard = request(&mut tx, f.company, &order, false, "fixed", 50).await;
        let action: Value = wizard
            .call(&mut tx, "action_create_bill", ())
            .await
            .unwrap();
        let advance = opened(&env, action, "account.move");
        advance
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert!(
            order
                .call::<(), ()>(&mut tx, "button_cancel", ())
                .await
                .is_err()
        );
        order
            .with_context([("advance_disposition", Value::str("refund"))])
            .call::<(), ()>(&mut tx, "button_cancel", ())
            .await
            .unwrap();
        let rows = tx
            .query(
                "SELECT m.id FROM purchase_deposit_item k JOIN account_move m ON m.id=k.bill_id
             WHERE k.order_id=$1 AND m.move_type='in_refund' AND m.state='draft'",
                &[&order.ids()[0]],
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        let credit = env
            .records("account.move")
            .unwrap()
            .browse([rows[0].try_get::<_, i64>(0).unwrap()])
            .unwrap();
        amount(&mut tx, &credit, "amount_total", 50).await;
        credit
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        amount(&mut tx, &order, "advance_open", 0).await;
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}
