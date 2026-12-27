// SPDX-License-Identifier: MIT OR Apache-2.0
//! Exercise the same Sale, Stock and Accounting methods used by the three forms.
use super::*;

#[test]
fn a_billed_lot_clears_interim_once_in_both_document_orders() {
    run(|| async {
        let (db, initial) = installed(&["valuation", "purchase_stock", "sale_stock"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, company).await;
        let system = xid(&mut tx, "base", "group_system").await;
        let operator = staff(&mut tx, company, system, "interim-operator").await;
        tx.execute(
            "UPDATE res_company SET allow_posted_reset=true WHERE id=$1",
            &[&company],
        )
        .await
        .unwrap();
        let lots = xid(&mut tx, "stock", "group_production_lot").await;
        let internal = xid(&mut tx, "base", "group_user").await;
        tx.env()
            .records("res.groups")
            .unwrap()
            .browse([internal])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "implied_ids",
                    [Command::link(RecId::from_real(lots).unwrap())],
                ),
            )
            .await
            .unwrap();
        let today = erp_addon_base::company_calendar::business_date(&mut tx, company)
            .await
            .unwrap();
        let asset = account(&mut tx, company, "SI120", "asset_current").await;
        let interim = account(&mut tx, company, "SI125", "asset_current").await;
        let grni = account(&mut tx, company, "SI210", "liability_current").await;
        let cogs = account(&mut tx, company, "SI610", "expense_direct_cost").await;
        let adjustment = account(&mut tx, company, "SI620", "expense").await;
        let variance = account(&mut tx, company, "SI630", "expense").await;
        let income = account(&mut tx, company, "SI410", "income").await;
        account(&mut tx, company, "SI121", "asset_receivable").await;
        let deposits = account(&mut tx, company, "SI220", "liability_current").await;
        tx.execute(
            "UPDATE res_company SET customer_deposit_account_id=$2 WHERE id=$1",
            &[&company, &deposits],
        )
        .await
        .unwrap();
        let journal = create(
            &mut tx,
            "account.journal",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("name", text("Stock journals"))
                .set_cell("type", text("general"))
                .set_cell("code", text("SINV"))
                .set_cell("default_account_id", Cell::Id(asset)),
        )
        .await;
        create(
            &mut tx,
            "account.journal",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("name", text("Customer invoices"))
                .set_cell("type", text("sale"))
                .set_cell("code", text("SALE"))
                .set_cell("default_account_id", Cell::Id(income)),
        )
        .await;
        let start = Date::from_days(today.days() - 40);
        let ledger = create(
            &mut tx,
            "stock.posting.book",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("name", text("Invoice-date COGS"))
                .set_cell("effective_from", Cell::Date(start))
                .set_cell("method", text("specific"))
                .set_cell("journal_id", Cell::Id(journal.int().unwrap()))
                .set_cell("asset_id", Cell::Id(asset))
                .set_cell("grni_id", Cell::Id(grni))
                .set_cell("cogs_id", Cell::Id(cogs))
                .set_cell("adjustment_id", Cell::Id(adjustment))
                .set_cell("variance_id", Cell::Id(variance))
                .set_cell("delivered_interim_from", Cell::Date(start))
                .set_cell("delivered_interim_id", Cell::Id(interim)),
        )
        .await;
        ledger
            .call::<_, ()>(&mut tx, "action_publish", ())
            .await
            .unwrap();
        let product = create(
            &mut tx,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Tracked component"))
                .set_cell("type", text("consu"))
                .set_cell("is_storable", Cell::Bool(true))
                .set_cell("invoice_policy", text("order")),
        )
        .await;
        product
            .write(&mut tx, RawVals::new().set_cell("tracking", text("lot")))
            .await
            .unwrap();
        let customer = create(
            &mut tx,
            "res.partner",
            RawVals::new().set_cell("name", text("Sales clearing customer")),
        )
        .await;
        let setup = Config {
            company,
            item: product.int().unwrap(),
            book: ledger.int().unwrap(),
            today,
        };
        let customer_id = customer.int().unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let orm = policy_orm(&db, &initial).await;
        let mut tx = orm
            .begin_with(
                UserId::new(operator).unwrap(),
                Context::new().with_company_id(company),
            )
            .await
            .unwrap();
        let (_, incoming) = setup.purchase(&mut tx, RawVals::new()).await;
        let line = incoming.related(&mut tx, "move_line_ids").await.unwrap();
        line.write(&mut tx, RawVals::new().set_cell("lot_name", text("LOT-SI")))
            .await
            .unwrap();
        incoming
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let lot = line
            .related(&mut tx, "lot_id")
            .await
            .unwrap()
            .int()
            .unwrap();

        // The same-day sale, both sides of month-end and a credit before dispatch.
        for (offset, running_expense, credit_first) in [
            (0, 30, false),
            (-32, 60, false),
            (32, 90, false),
            (-1, 120, true),
        ] {
            let invoice_first = offset < 0;
            let day = Date::from_days(today.days() + offset);
            let order = create(
                &mut tx,
                "sale.order",
                RawVals::new()
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("partner_id", Cell::Id(customer_id))
                    .set_commands(
                        "order_line",
                        [Command::Create(
                            RawVals::new()
                                .set_cell("product_id", Cell::Id(setup.item))
                                .set_cell("product_uom_qty", Cell::Decimal(Decimal::TWO))
                                .set_cell("price_unit", Cell::Decimal(Decimal::from(50))),
                        )],
                    ),
            )
            .await;
            order
                .call::<_, ()>(&mut tx, "action_confirm", ())
                .await
                .unwrap();
            let delivery = order.related(&mut tx, "direct_delivery_id").await.unwrap();
            delivery
                .call::<_, ()>(&mut tx, "action_assign", ())
                .await
                .unwrap();
            if !invoice_first {
                delivery
                    .call::<_, ()>(&mut tx, "button_validate", ())
                    .await
                    .unwrap();
                assert_eq!(posted_balance(&mut tx, interim).await, Decimal::from(30));
            }
            let invoice = document(&mut tx, &order, "action_create_draft_invoice").await;
            let item = invoice.related(&mut tx, "invoice_line_ids").await.unwrap();
            if offset == 0 {
                let before_start = Date::from_days(start.days() - 1);
                let backdated = tx
                    .savepoint(async |tx| {
                        invoice
                            .write(
                                tx,
                                RawVals::new()
                                    .set_cell("date", Cell::Date(before_start))
                                    .set_cell("invoice_date", Cell::Date(before_start)),
                            )
                            .await?;
                        invoice.call::<_, ()>(tx, "action_post", ()).await
                    })
                    .await;
                assert!(
                    backdated
                        .unwrap_err()
                        .to_string()
                        .contains("interim posting policy")
                );
                assert_eq!(posted_balance(&mut tx, interim).await, Decimal::from(30));
                assert_eq!(invoice.cell(&mut tx, "state").await.unwrap(), text("draft"));
                for choice in ["LOT-SI=1", "UNAVAILABLE=2"] {
                    item.write(
                        &mut tx,
                        RawVals::new().set_cell("delivery_lot_choice", text(choice)),
                    )
                    .await
                    .unwrap();
                    // A bad draft must stay readable and editable, but must never post.
                    item.cell(&mut tx, "delivery_lot_details").await.unwrap();
                    let denied = tx
                        .savepoint(async |tx| invoice.call::<_, ()>(tx, "action_post", ()).await)
                        .await;
                    assert!(denied.is_err());
                    assert_eq!(posted_balance(&mut tx, interim).await, Decimal::from(30));
                }
                item.write(
                    &mut tx,
                    RawVals::new().set_cell("delivery_lot_choice", text("LOT-SI=2")),
                )
                .await
                .unwrap();
            } else {
                invoice.write(&mut tx, dated(day)).await.unwrap();
                if offset > 0 {
                    item.write(
                        &mut tx,
                        RawVals::new()
                            .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                            .set_cell("hide_delivery_lots", Cell::Bool(true)),
                    )
                    .await
                    .unwrap();
                }
            }
            invoice
                .call::<_, ()>(&mut tx, "action_post", ())
                .await
                .unwrap();
            if offset > 0 {
                assert_eq!(posted_balance(&mut tx, interim).await, Decimal::from(15));
                let rest = document(&mut tx, &order, "action_create_draft_invoice").await;
                rest.write(&mut tx, dated(day)).await.unwrap();
                let remaining = rest.related(&mut tx, "invoice_line_ids").await.unwrap();
                assert_eq!(
                    remaining.cell(&mut tx, "quantity").await.unwrap(),
                    Cell::Decimal(Decimal::ONE)
                );
                // Claiming the whole dispatch again must leave the second draft untouched.
                let denied = tx
                    .savepoint(async |tx| {
                        remaining
                            .write(
                                tx,
                                RawVals::new()
                                    .set_cell("quantity", Cell::Decimal(Decimal::TWO))
                                    .set_cell("delivery_lot_choice", text("LOT-SI=2")),
                            )
                            .await?;
                        rest.call::<_, ()>(tx, "action_post", ()).await
                    })
                    .await;
                assert!(denied.is_err());
                assert_eq!(posted_balance(&mut tx, interim).await, Decimal::from(15));
                rest.call::<_, ()>(&mut tx, "action_post", ())
                    .await
                    .unwrap();
            }
            let balances = tx
                .query(
                    "SELECT sum(balance) FILTER (WHERE account_id=$1),
                        sum(balance) FILTER (WHERE account_id=$2)
                   FROM account_move_line WHERE parent_state='posted' AND date=$3",
                    &[&income, &cogs, &day],
                )
                .await
                .unwrap();
            assert_eq!(balances[0].get::<_, Decimal>(0), Decimal::from(-100));
            assert_eq!(balances[0].get::<_, Decimal>(1), Decimal::from(30));
            if invoice_first {
                assert_eq!(posted_balance(&mut tx, interim).await, Decimal::from(-30));
                if credit_first {
                    let credit = document(&mut tx, &invoice, "action_reverse").await;
                    credit
                        .call::<_, ()>(&mut tx, "action_post", ())
                        .await
                        .unwrap();
                    assert_eq!(posted_balance(&mut tx, interim).await, Decimal::ZERO);
                    assert_eq!(posted_balance(&mut tx, cogs).await, Decimal::from(90));
                    assert_eq!(posted_balance(&mut tx, income).await, Decimal::from(-300));
                    continue;
                }
                delivery
                    .call::<_, ()>(&mut tx, "button_validate", ())
                    .await
                    .unwrap();
            }
            assert_eq!(posted_balance(&mut tx, interim).await, Decimal::ZERO);
            assert_eq!(
                posted_balance(&mut tx, cogs).await,
                Decimal::from(running_expense)
            );
            let retry = tx
                .savepoint(async |tx| invoice.call::<_, ()>(tx, "action_post", ()).await)
                .await;
            assert!(retry.is_err());
            if offset == 0 {
                invoice
                    .call::<_, ()>(&mut tx, "button_draft", ())
                    .await
                    .unwrap();
                assert_eq!(posted_balance(&mut tx, interim).await, Decimal::from(30));
                assert_eq!(posted_balance(&mut tx, cogs).await, Decimal::ZERO);
                invoice
                    .call::<_, ()>(&mut tx, "action_post", ())
                    .await
                    .unwrap();
                assert_eq!(posted_balance(&mut tx, interim).await, Decimal::ZERO);
            }
            let details = item.cell(&mut tx, "delivery_lot_details").await.unwrap();
            assert!(
                matches!(details, Cell::Str(v) if v.contains("LOT-SI") && v.contains("delivery #"))
            );
            let report = erp_addon_base::report_print::find(&mut tx, "account.report_invoice")
                .await
                .unwrap();
            let document = erp_addon_base::report_print::prepare(&mut tx, &report, &invoice.ids())
                .await
                .unwrap();
            let html = erp_sdk::report::render_html(&document, &[]).unwrap();
            assert_eq!(html.contains("LOT-SI"), offset <= 0);
            let linked = tx
                .query(
                    "SELECT sum(quantity),sum(value) FROM stock_cost_sale_clearing
                 WHERE invoice_id=$1 AND lot_id=$2 AND distribution_id IS NOT NULL AND NOT retired",
                    &[&invoice.int().unwrap(), &lot],
                )
                .await
                .unwrap();
            let units = if offset > 0 {
                Decimal::ONE
            } else {
                Decimal::TWO
            };
            assert_eq!(linked[0].get::<_, Decimal>(0), units);
            assert_eq!(linked[0].get::<_, Decimal>(1), units * Decimal::from(15));
            assert_eq!(
                posted_balance(&mut tx, cogs).await,
                Decimal::from(running_expense)
            );
            let credit = tx
                .savepoint(async |tx| invoice.call::<_, Value>(tx, "action_reverse", ()).await)
                .await;
            assert!(
                credit
                    .unwrap_err()
                    .to_string()
                    .contains("Validate the return")
            );
            if offset == 0 {
                // The replacement follows the original order's dispatch, just like a
                // backorder. It clears the interim credit without a second sale or bill.
                let delivered = delivery.related(&mut tx, "move_line_ids").await.unwrap();
                let returned = return_one(&mut tx, &delivery, &delivered).await;
                assert_eq!(posted_balance(&mut tx, interim).await, Decimal::from(-15));
                let Value::Map(action) = action(&returned, &mut tx, "action_exchange").await else {
                    unreachable!("Exchange transfer expected")
                };
                let Some(Value::Int(id)) = action.get("res_id") else {
                    unreachable!("Exchange transfer expected")
                };
                let replacement = delivery.browse([*id]).unwrap();
                action_done(&replacement, &mut tx, "button_validate").await;
                assert_eq!(posted_balance(&mut tx, interim).await, Decimal::ZERO);
                assert_eq!(posted_balance(&mut tx, cogs).await, Decimal::from(30));
            }
        }

        // A returned unit gives back its part of the advance that paid for it. The part that the
        // first credit leaves out stays used, and the last one never exceeds its goods.
        let (_, incoming) = setup.purchase(&mut tx, RawVals::new()).await;
        let line = incoming.related(&mut tx, "move_line_ids").await.unwrap();
        line.write(
            &mut tx,
            RawVals::new().set_cell("lot_name", text("LOT-ADVANCE")),
        )
        .await
        .unwrap();
        action_done(&incoming, &mut tx, "button_validate").await;
        let order = create(
            &mut tx,
            "sale.order",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("partner_id", Cell::Id(customer_id))
                .set_commands(
                    "order_line",
                    [Command::Create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(setup.item))
                            .set_cell("product_uom_qty", Cell::Decimal(Decimal::from(3)))
                            .set_cell("price_unit", Cell::Decimal(Decimal::from(50))),
                    )],
                ),
        )
        .await;
        action_done(&order, &mut tx, "action_confirm").await;
        let wizard = create(
            &mut tx,
            "sale.advance.payment.inv",
            RawVals::new()
                .set_cell("sale_order_id", Cell::Id(order.int().unwrap()))
                .set_cell("advance_payment_method", text("fixed"))
                .set_cell("fixed_amount", Cell::Decimal(Decimal::from(90))),
        )
        .await;
        let advance = document(&mut tx, &wizard, "action_create_invoices").await;
        action_done(&advance, &mut tx, "action_post").await;
        let delivery = order.related(&mut tx, "direct_delivery_id").await.unwrap();
        action_done(&delivery, &mut tx, "action_assign").await;
        action_done(&delivery, &mut tx, "button_validate").await;
        let invoice = document(&mut tx, &order, "action_create_draft_invoice").await;
        action_done(&invoice, &mut tx, "action_post").await;
        for (record, field, value) in [(&invoice, "amount_total", 60), (&order, "advance_open", 0)]
        {
            assert_eq!(
                record.cell(&mut tx, field).await.unwrap(),
                Cell::Decimal(Decimal::from(value))
            );
        }
        let direct = tx
            .savepoint(async |tx| invoice.call::<_, Value>(tx, "action_reverse", ()).await)
            .await
            .unwrap_err();
        assert!(
            direct.to_string().contains("Validate the return"),
            "{direct}"
        );
        let delivered = delivery.related(&mut tx, "move_line_ids").await.unwrap();
        for (proposed, total, open) in [(20, 50, 0), (20, 20, 30), (0, 0, 80)] {
            let returned = return_one(&mut tx, &delivery, &delivered).await;
            let credit = document(&mut tx, &returned, "action_credit_return").await;
            assert_eq!(
                credit.cell(&mut tx, "amount_total").await.unwrap(),
                Cell::Decimal(Decimal::from(proposed))
            );
            if proposed != total {
                tx.flush().await.unwrap();
                let rows = tx
                    .query(
                        "SELECT id FROM account_move_line
                         WHERE move_id=$1 AND display_type='product' AND quantity<0",
                        &[&credit.int().unwrap()],
                    )
                    .await
                    .unwrap();
                let deduction = RecId::from_real(rows[0].get(0)).unwrap();
                credit
                    .write(
                        &mut tx,
                        RawVals::new()
                            .set_commands("invoice_line_ids", [Command::delete(deduction)]),
                    )
                    .await
                    .unwrap();
            }
            action_done(&credit, &mut tx, "action_post").await;
            for (record, field, value) in [
                (&credit, "amount_total", total),
                (&order, "advance_open", open),
            ] {
                assert_eq!(
                    record.cell(&mut tx, field).await.unwrap(),
                    Cell::Decimal(Decimal::from(value)),
                    "{field}"
                );
            }
        }
        assert_eq!(posted_balance(&mut tx, deposits).await, Decimal::from(-80));

        // The return transfer credits its share of the discount. With three pieces it must
        // leave exactly the last third for the last credit, even with rounded quantities.
        let item = tx
            .env()
            .records("product.product")
            .unwrap()
            .browse([setup.item])
            .unwrap();
        item.write(
            &mut tx,
            RawVals::new().set_cell("invoice_policy", text("delivery")),
        )
        .await
        .unwrap();
        let unit = item.cell(&mut tx, "uom_id").await.unwrap();
        let order = create(
            &mut tx,
            "sale.order",
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("partner_id", Cell::Id(customer_id))
                .set_commands(
                    "order_line",
                    [
                        Command::Create(
                            RawVals::new()
                                .set_cell("product_id", Cell::Id(setup.item))
                                .set_cell("product_uom_qty", Cell::Decimal(Decimal::from(3)))
                                .set_cell("price_unit", Cell::Decimal(Decimal::from(100))),
                        ),
                        Command::Create(
                            RawVals::new()
                                .set_cell("name", text("Order discount"))
                                .set_cell("product_uom_id", unit)
                                .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE))
                                .set_cell("price_unit", Cell::Decimal(Decimal::from(-30))),
                        ),
                    ],
                ),
        )
        .await;
        action_done(&order, &mut tx, "action_confirm").await;
        let delivery = order.related(&mut tx, "direct_delivery_id").await.unwrap();
        action_done(&delivery, &mut tx, "action_assign").await;
        action_done(&delivery, &mut tx, "button_validate").await;
        let delivered = delivery.related(&mut tx, "move_line_ids").await.unwrap();
        let invoice = document(&mut tx, &order, "action_create_draft_invoice").await;
        action_done(&invoice, &mut tx, "action_post").await;
        assert_eq!(
            invoice.cell(&mut tx, "amount_total").await.unwrap(),
            Cell::Decimal(Decimal::from(270))
        );
        let mut credited = Decimal::ZERO;
        for _ in 0..3 {
            let returned = return_one(&mut tx, &delivery, &delivered).await;
            let credit = document(&mut tx, &returned, "action_credit_return").await;
            let Cell::Decimal(total) = credit.cell(&mut tx, "amount_total").await.unwrap() else {
                panic!("a credit note has a total")
            };
            assert!(total > Decimal::ZERO && total < Decimal::from(100));
            credited += total;
            action_done(&credit, &mut tx, "action_post").await;
            let retry = returned
                .call::<_, Value>(&mut tx, "action_credit_return", ())
                .await
                .unwrap_err();
            assert!(
                retry.message().contains("awaiting a credit note"),
                "{retry}"
            );
            let again = order
                .call::<_, Value>(&mut tx, "action_create_draft_invoice", ())
                .await
                .unwrap_err();
            assert!(
                again.message().contains("no remaining quantities"),
                "{again}"
            );
        }
        assert_eq!(credited, Decimal::from(270));
    });
}

async fn return_one(tx: &mut Transaction, delivery: &Records, delivered: &Records) -> Records {
    let Value::Map(result) = action(delivery, tx, "action_return").await else {
        unreachable!("Return form expected")
    };
    let Some(Value::Int(id)) = result.get("res_id") else {
        unreachable!("Return transfer expected")
    };
    let returned = delivery.browse([*id]).unwrap();
    returned
        .related(tx, "move_ids")
        .await
        .unwrap()
        .write(
            tx,
            RawVals::new().set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE)),
        )
        .await
        .unwrap();
    action_done(&returned, tx, "action_assign").await;
    let lot = delivered.cell(tx, "lot_id").await.unwrap();
    returned
        .related(tx, "move_line_ids")
        .await
        .unwrap()
        .write(tx, RawVals::new().set_cell("lot_id", lot))
        .await
        .unwrap();
    action_done(&returned, tx, "button_validate").await;
    returned
}

async fn action_done(record: &Records, tx: &mut Transaction, method: &'static str) {
    record.call::<_, ()>(tx, method, ()).await.unwrap();
}

fn dated(day: Date) -> RawVals {
    RawVals::new()
        .set_cell("date", Cell::Date(day))
        .set_cell("invoice_date", Cell::Date(day))
}

async fn document(tx: &mut Transaction, source: &Records, method: &'static str) -> Records {
    let Value::Map(action) = action(source, tx, method).await else {
        unreachable!("Expected a document action")
    };
    let Some(Value::Int(id)) = action.get("res_id") else {
        unreachable!("Missing document")
    };
    tx.env()
        .records("account.move")
        .unwrap()
        .browse([*id])
        .unwrap()
}

async fn posted_balance(tx: &mut Transaction, account: i64) -> Decimal {
    tx.query(
        "SELECT COALESCE(sum(balance),0) FROM account_move_line
         WHERE account_id=$1 AND parent_state='posted'",
        &[&account],
    )
    .await
    .unwrap()[0]
        .get(0)
}
