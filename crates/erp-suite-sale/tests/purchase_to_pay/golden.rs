// SPDX-License-Identifier: MIT OR Apache-2.0
//! The procure-to-pay golden paths, asserted to the unit: what each step posts, what it leaves
//! open in goods received not invoiced and in payables, and how the budget envelope moves.
use super::*;

/// A requisition reserves, the order commits, the receipt capitalises, a partial bill clears only
/// what it bills, the remainder clears the rest, and the payment closes the payable. The budget
/// envelope keeps its invariant after every step.
#[test]
fn purchase_request_to_payment_keeps_grni_and_the_budget_envelope_to_the_unit() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let (center, line) = budget_room(&mut tx, &world).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let manager = env_for(&tx, team.manager, world.company);
        let clerk = env_for(&tx, team.clerk, world.company);
        let su = tx.env().with_company(world.company).unwrap();
        let currency = company_currency(&mut tx, world.company).await;
        assert_envelope(&mut tx, line, (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO)).await;

        // The requester records the demand against a cost centre; nothing is reserved before the
        // approval, and a buyer may not approve a request.
        let request = create(
            &mut tx,
            &buyer,
            "purchase.request",
            RawVals::new().set_cell("vendor_id", Cell::Id(world.vendor)),
        )
        .await;
        create(
            &mut tx,
            &buyer,
            "purchase.request.line",
            RawVals::new()
                .set_cell("request_id", Cell::Id(request.ids()[0]))
                .set_cell("product_id", Cell::Id(world.goods))
                .set_cell("analytic_account_id", Cell::Id(center))
                .set_cell("price_unit", Cell::Decimal(dec("100")))
                .set_cell("product_qty", Cell::Decimal(dec("10"))),
        )
        .await;
        request
            .call::<(), ()>(&mut tx, "action_submit", ())
            .await
            .unwrap();
        assert_envelope(&mut tx, line, (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO)).await;
        let denied = tx
            .savepoint(async |tx| request.call::<(), Value>(tx, "action_approve", ()).await)
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access, "{denied}");
        let _: Value = request
            .with_env(manager.clone())
            .call(&mut tx, "action_approve", ())
            .await
            .unwrap();
        assert_envelope(&mut tx, line, (dec("1000"), Decimal::ZERO, Decimal::ZERO)).await;

        // The approved demand becomes one quotation line and the confirmation commits its value.
        let order = document(
            &mut tx,
            &request.with_env(buyer.clone()),
            "action_create_rfq",
            "purchase.order",
        )
        .await;
        // The quotation copies the demand; the reservation stays held until confirmation.
        assert_envelope(&mut tx, line, (dec("1000"), Decimal::ZERO, Decimal::ZERO)).await;
        let order_line = po_line_of(&mut tx, order.ids()[0], world.goods).await;
        let on_order: Records = rec(&su, "purchase.order.line", order_line);
        assert_eq!(
            decimal_of(&mut tx, &on_order, "product_qty").await,
            dec("10")
        );
        assert_eq!(
            decimal_of(&mut tx, &on_order, "price_unit").await,
            dec("100")
        );
        assert_eq!(
            scalar::<Option<i64>>(
                &mut tx,
                "SELECT analytic_account_id FROM purchase_order_line WHERE id=$1",
                &[&order_line],
            )
            .await,
            Some(center)
        );
        let order = order.with_env(buyer.clone());
        order
            .call::<(), ()>(&mut tx, "button_confirm", ())
            .await
            .unwrap();
        // Confirmation converts the reservation into a commitment: the reservation is released
        // here, before any billing, and the commitment waits for the bill.
        assert_envelope(&mut tx, line, (Decimal::ZERO, dec("1000"), Decimal::ZERO)).await;
        assert_open_payable(&mut tx, world.company, world.books.payable, "0").await;

        // The receipt capitalises the stock against goods received not invoiced. It releases
        // nothing: the commitment is liquidated by the bill, not by the receipt.
        let receipt = order.related(&mut tx, "direct_receipt_id").await.unwrap();
        let movements = receipt.related(&mut tx, "move_ids").await.unwrap();
        assert_eq!(movements.len(), 1);
        let stocker = env_for(&tx, team.stocker, world.company);
        receive(&mut tx, &stocker, movements.ids()[0], "10").await;
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "stock.picking", receipt.ids()[0]),
                "state"
            )
            .await,
            "done"
        );
        let ordered = rec(&su, "purchase.order.line", order_line);
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_received").await,
            dec("10")
        );
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_to_invoice").await,
            dec("10")
        );
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "purchase.order", order.ids()[0]),
                "invoice_status"
            )
            .await,
            "to invoice"
        );
        assert_envelope(&mut tx, line, (Decimal::ZERO, dec("1000"), Decimal::ZERO)).await;
        assert_eq!(
            balance(&mut tx, world.company, world.books.inventory).await,
            dec("1000")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            dec("-1000")
        );
        assert_eq!(
            on_hand(&mut tx, world.company, world.goods).await,
            dec("10")
        );
        assert_eq!(
            book_value(&mut tx, world.company, world.books.book, world.goods).await,
            dec("1000")
        );
        let entry = picking_entry(&mut tx, receipt.ids()[0]).await;
        assert_entry(
            &mut tx,
            entry,
            vec![
                posted(world.books.inventory, "1000", "0", currency),
                posted(world.books.grni, "0", "1000", currency),
            ],
        )
        .await;
        entries_balance(&mut tx, world.company).await;

        // Eight of ten arrive on a bill: it clears 800 of goods received not invoiced and leaves
        // 200 open. The comparison stays advisory and reports a match.
        let bill = document(
            &mut tx,
            &order.with_env(clerk.clone()),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        let item = bill_item(&mut tx, order_line, bill.ids()[0]).await;
        rec(&clerk, "account.move.line", item)
            .write(
                &mut tx,
                RawVals::new().set_cell("quantity", Cell::Decimal(dec("8"))),
            )
            .await
            .unwrap();
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(decimal_of(&mut tx, &bill, "amount_total").await, dec("800"));
        assert_eq!(
            scalar::<i64>(
                &mut tx,
                "SELECT account_id FROM account_move_line WHERE id=$1",
                &[&item],
            )
            .await,
            world.books.grni,
            "the bill item clears goods received not invoiced"
        );
        let ordered = rec(&su, "purchase.order.line", order_line);
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_invoiced").await,
            dec("8")
        );
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_to_invoice").await,
            dec("2")
        );
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "purchase.order", order.ids()[0]),
                "invoice_status"
            )
            .await,
            "to invoice"
        );
        let source = rec(&su, "account.move.line", item);
        assert_eq!(
            decimal_of(&mut tx, &source, "purchase_received_qty").await,
            dec("10"),
            "the bill item shows what the order received"
        );
        assert_eq!(
            decimal_of(&mut tx, &source, "purchase_agreed_price").await,
            dec("100"),
            "and the price the order agreed"
        );
        // The advisory comparison reports a match on the bill and on its item.
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "account.move", bill.ids()[0]),
                "purchase_match_status"
            )
            .await,
            "Matched",
            "the comparison reports a match and never blocks the bill"
        );
        assert_eq!(
            text_of(&mut tx, &source, "purchase_match_status").await,
            "Matched"
        );
        // The bill releases its share of the commitment. Its actual stays off this envelope: the
        // item posts to goods received not invoiced, and a line that keys no account matches the
        // order but not that account, so the ledger below carries the spend.
        assert_envelope(&mut tx, line, (Decimal::ZERO, dec("200"), Decimal::ZERO)).await;
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            dec("-200")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            dec("-800")
        );
        assert_entry(
            &mut tx,
            bill.ids()[0],
            vec![
                posted(world.books.grni, "800", "0", currency),
                posted(world.books.payable, "0", "800", currency),
            ],
        )
        .await;
        assert_eq!(
            balance(&mut tx, world.company, world.books.expense).await,
            Decimal::ZERO,
            "a stocked receipt expense leaves no expense behind"
        );
        assert_open_payable(&mut tx, world.company, world.books.payable, "-800").await;
        entries_balance(&mut tx, world.company).await;

        // The clearing record knows the receipt and the bill; a manager may not settle the
        // difference while the quantities still differ.
        let clearing: i64 = scalar(
            &mut tx,
            "SELECT id FROM stock_cost_bill_clearing WHERE bill_line_id=$1",
            &[&item],
        )
        .await;
        let finance = user(
            &mut tx,
            world.company,
            "p2p-finance",
            &[("account", "group_account_manager")],
        )
        .await;
        let finance = env_for(&tx, finance, world.company);
        let refused = rec(&finance, "stock.cost.bill.clearing", clearing)
            .call::<(), Value>(&mut tx, "action_review_difference", ())
            .await
            .unwrap_err();
        assert!(refused.message().contains("still differ"), "{refused}");
        assert_eq!(
            scalar::<i64>(&mut tx, "SELECT count(*) FROM stock_cost_adjustment", &[]).await,
            0,
            "no correction is prepared before the quantities agree"
        );

        // The remaining two arrive on a second bill: the account is fully cleared and the order
        // is fully billed.
        let rest = document(
            &mut tx,
            &order.with_env(clerk.clone()),
            "action_bill_remaining",
            "account.move",
        )
        .await;
        let item = bill_item(&mut tx, order_line, rest.ids()[0]).await;
        assert_eq!(
            decimal_of(&mut tx, &rec(&clerk, "account.move.line", item), "quantity").await,
            dec("2")
        );
        rest.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
        )
        .await
        .unwrap();
        rest.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let ordered = rec(&su, "purchase.order.line", order_line);
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_invoiced").await,
            dec("10")
        );
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_to_invoice").await,
            Decimal::ZERO
        );
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "purchase.order", order.ids()[0]),
                "invoice_status"
            )
            .await,
            "invoiced"
        );
        assert_envelope(&mut tx, line, (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO)).await;
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            Decimal::ZERO,
            "goods received not invoiced clears once everything is billed"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            dec("-1000")
        );
        assert_entry(
            &mut tx,
            rest.ids()[0],
            vec![
                posted(world.books.grni, "200", "0", currency),
                posted(world.books.payable, "0", "200", currency),
            ],
        )
        .await;
        assert_open_payable(&mut tx, world.company, world.books.payable, "-1000").await;
        let settled = rec(&finance, "stock.cost.bill.clearing", clearing)
            .call::<(), Value>(&mut tx, "action_review_difference", ())
            .await
            .unwrap_err();
        assert!(
            settled.message().contains("no unsettled price difference"),
            "{settled}"
        );
        entries_balance(&mut tx, world.company).await;

        // Registering both bills pays each in full; the money waits on the outstanding payments
        // account until the bank statement is reconciled.
        let payment = register_payment(
            &mut tx,
            &clerk,
            &[bill.ids()[0], rest.ids()[0]],
            Some("1000"),
        )
        .await;
        for bill in [bill.ids()[0], rest.ids()[0]] {
            assert_eq!(
                text_of(&mut tx, &rec(&su, "account.move", bill), "payment_state").await,
                "paid"
            );
            assert_eq!(
                decimal_of(&mut tx, &rec(&su, "account.move", bill), "amount_residual").await,
                Decimal::ZERO
            );
        }
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            Decimal::ZERO,
            "the payable is closed"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.outstanding).await,
            dec("-1000")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.bank).await,
            Decimal::ZERO
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.inventory).await,
            dec("1000")
        );
        let entry = payment_entry(&mut tx, payment).await;
        assert_entry(
            &mut tx,
            entry,
            vec![
                posted(world.books.payable, "1000", "0", currency),
                posted(world.books.outstanding, "0", "1000", currency),
            ],
        )
        .await;
        assert_open_payable(&mut tx, world.company, world.books.payable, "0").await;
        assert_envelope(&mut tx, line, (Decimal::ZERO, Decimal::ZERO, Decimal::ZERO)).await;
        entries_balance(&mut tx, world.company).await;

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Six of ten arrive, the backorder is closed short, and only the six are billed: the order is
/// fully billed while four units never arrived, because nothing else is expected any more.
#[test]
fn a_short_receipt_with_a_closed_backorder_bills_only_what_arrived() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let clerk = env_for(&tx, team.clerk, world.company);
        let su = tx.env().with_company(world.company).unwrap();
        let currency = company_currency(&mut tx, world.company).await;
        let (order, line) =
            confirmed_order(&mut tx, &buyer, &world, world.goods, "10", "100").await;
        let (receipt, movement) = receipt_of(&mut tx, line).await;
        let kind: i64 = scalar(
            &mut tx,
            "SELECT picking_type_id FROM stock_picking WHERE id=$1",
            &[&receipt],
        )
        .await;
        rec(&su, "stock.picking.type", kind)
            .write(
                &mut tx,
                RawVals::new().set_cell("create_backorder", text("always")),
            )
            .await
            .unwrap();

        let stocker = env_for(&tx, team.stocker, world.company);
        receive(&mut tx, &stocker, movement, "6").await;
        assert_eq!(
            text_of(&mut tx, &rec(&su, "stock.picking", receipt), "state").await,
            "done"
        );
        let backorder: i64 = scalar(
            &mut tx,
            "SELECT id FROM stock_picking WHERE backorder_id=$1",
            &[&receipt],
        )
        .await;
        assert_eq!(
            scalar::<i64>(
                &mut tx,
                "SELECT count(*) FROM stock_picking WHERE backorder_id=$1",
                &[&receipt],
            )
            .await,
            1,
            "one backorder carries the rest of the demand"
        );
        assert_ne!(
            text_of(&mut tx, &rec(&su, "stock.picking", backorder), "state").await,
            "done"
        );
        let remaining: Decimal = scalar(
            &mut tx,
            "SELECT coalesce(sum(m.product_uom_qty),0)::numeric FROM stock_move m \
             JOIN stock_picking p ON p.id=m.picking_id WHERE p.id=$1 AND m.state<>'cancel'",
            &[&backorder],
        )
        .await;
        assert_eq!(
            remaining,
            dec("4"),
            "the backorder carries the four missing units"
        );
        let ordered = rec(&su, "purchase.order.line", line);
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_received").await,
            dec("6")
        );
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_to_invoice").await,
            dec("6")
        );
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "purchase.order", order.ids()[0]),
                "invoice_status"
            )
            .await,
            "to invoice"
        );

        // The rest is not coming: cancelling the backorder closes the order short.
        rec(&stocker, "stock.picking", backorder)
            .call::<(), ()>(&mut tx, "action_cancel", ())
            .await
            .unwrap();
        assert_eq!(
            text_of(&mut tx, &rec(&su, "stock.picking", backorder), "state").await,
            "cancel"
        );
        let ordered = rec(&su, "purchase.order.line", line);
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_received").await,
            dec("6")
        );

        // Bill what arrived; the order becomes fully billed although four units never came.
        let bill = document(
            &mut tx,
            &order.with_env(clerk.clone()),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        let item = bill_item(&mut tx, line, bill.ids()[0]).await;
        assert_eq!(
            decimal_of(&mut tx, &rec(&clerk, "account.move.line", item), "quantity").await,
            dec("6")
        );
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let ordered = rec(&su, "purchase.order.line", line);
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_invoiced").await,
            dec("6")
        );
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_to_invoice").await,
            Decimal::ZERO
        );
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "purchase.order", order.ids()[0]),
                "invoice_status"
            )
            .await,
            "invoiced"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.inventory).await,
            dec("600")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            Decimal::ZERO
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            dec("-600")
        );
        let entry = picking_entry(&mut tx, receipt).await;
        assert_entry(
            &mut tx,
            entry,
            vec![
                posted(world.books.inventory, "600", "0", currency),
                posted(world.books.grni, "0", "600", currency),
            ],
        )
        .await;
        assert_entry(
            &mut tx,
            bill.ids()[0],
            vec![
                posted(world.books.grni, "600", "0", currency),
                posted(world.books.payable, "0", "600", currency),
            ],
        )
        .await;
        assert_open_payable(&mut tx, world.company, world.books.payable, "-600").await;
        entries_balance(&mut tx, world.company).await;

        // Nothing is left to bill: the button opens the one document again.
        let reopened = document(
            &mut tx,
            &order.with_env(clerk.clone()),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        assert_eq!(reopened.ids(), bill.ids(), "the posted bill is reopened");
        assert_eq!(
            scalar::<i64>(
                &mut tx,
                "SELECT count(DISTINCT bill_id) FROM purchase_direct_bill_line \
                 WHERE purchase_line_id=$1",
                &[&line],
            )
            .await,
            1
        );

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// Eleven units against an order of ten are accepted: the extra unit is billable and the order
/// stays open until it is billed too.
#[test]
fn an_over_receipt_is_accepted_and_the_extra_unit_stays_billable() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let clerk = env_for(&tx, team.clerk, world.company);
        let su = tx.env().with_company(world.company).unwrap();
        let currency = company_currency(&mut tx, world.company).await;
        let (order, line) =
            confirmed_order(&mut tx, &buyer, &world, world.goods, "10", "100").await;
        let (receipt, movement) = receipt_of(&mut tx, line).await;
        // Nothing is short, so the backorder choice never applies; record it as no-backorder.
        let kind: i64 = scalar(
            &mut tx,
            "SELECT picking_type_id FROM stock_picking WHERE id=$1",
            &[&receipt],
        )
        .await;
        rec(&su, "stock.picking.type", kind)
            .write(
                &mut tx,
                RawVals::new().set_cell("create_backorder", text("never")),
            )
            .await
            .unwrap();
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "stock.picking.type", kind),
                "create_backorder"
            )
            .await,
            "never",
            "the operation type records the no-backorder policy"
        );
        let stocker = env_for(&tx, team.stocker, world.company);
        receive(&mut tx, &stocker, movement, "11").await;
        assert_eq!(
            text_of(&mut tx, &rec(&su, "stock.picking", receipt), "state").await,
            "done"
        );
        assert_eq!(
            on_hand(&mut tx, world.company, world.goods).await,
            dec("11")
        );
        assert_eq!(
            scalar::<i64>(
                &mut tx,
                "SELECT count(*) FROM stock_picking WHERE backorder_id=$1",
                &[&receipt],
            )
            .await,
            0,
            "nothing is short, so the over-receipt creates no backorder"
        );
        let entry = picking_entry(&mut tx, receipt).await;
        assert_entry(
            &mut tx,
            entry,
            vec![
                posted(world.books.inventory, "1100", "0", currency),
                posted(world.books.grni, "0", "1100", currency),
            ],
        )
        .await;
        let ordered = rec(&su, "purchase.order.line", line);
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_received").await,
            dec("11")
        );
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_to_invoice").await,
            dec("11")
        );

        // Bill the ordered ten; the eleventh unit remains to bill and stays in the clearing.
        let bill = document(
            &mut tx,
            &order.with_env(clerk.clone()),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        let item = bill_item(&mut tx, line, bill.ids()[0]).await;
        rec(&clerk, "account.move.line", item)
            .write(
                &mut tx,
                RawVals::new().set_cell("quantity", Cell::Decimal(dec("10"))),
            )
            .await
            .unwrap();
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let ordered = rec(&su, "purchase.order.line", line);
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_invoiced").await,
            dec("10")
        );
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_to_invoice").await,
            dec("1")
        );
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "purchase.order", order.ids()[0]),
                "invoice_status"
            )
            .await,
            "to invoice"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.inventory).await,
            dec("1100")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            dec("-100")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            dec("-1000")
        );
        assert_entry(
            &mut tx,
            bill.ids()[0],
            vec![
                posted(world.books.grni, "1000", "0", currency),
                posted(world.books.payable, "0", "1000", currency),
            ],
        )
        .await;
        assert_open_payable(&mut tx, world.company, world.books.payable, "-1000").await;

        let rest = document(
            &mut tx,
            &order.with_env(clerk.clone()),
            "action_bill_remaining",
            "account.move",
        )
        .await;
        let item = bill_item(&mut tx, line, rest.ids()[0]).await;
        assert_eq!(
            decimal_of(&mut tx, &rec(&clerk, "account.move.line", item), "quantity").await,
            dec("1")
        );
        rest.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
        )
        .await
        .unwrap();
        rest.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let ordered = rec(&su, "purchase.order.line", line);
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_invoiced").await,
            dec("11")
        );
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "purchase.order", order.ids()[0]),
                "invoice_status"
            )
            .await,
            "invoiced"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            Decimal::ZERO
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            dec("-1100")
        );
        assert_entry(
            &mut tx,
            rest.ids()[0],
            vec![
                posted(world.books.grni, "100", "0", currency),
                posted(world.books.payable, "0", "100", currency),
            ],
        )
        .await;
        assert_open_payable(&mut tx, world.company, world.books.payable, "-1100").await;
        entries_balance(&mut tx, world.company).await;

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// A bill above the ordered price posts (the comparison is advisory) and leaves the difference in
/// goods received not invoiced until two managers approve the receipt-cost correction, which moves
/// it into inventory and clears the account.
#[test]
fn a_bill_price_above_the_order_settles_through_a_manager_review() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let clerk = env_for(&tx, team.clerk, world.company);
        let su = tx.env().with_company(world.company).unwrap();
        let currency = company_currency(&mut tx, world.company).await;
        let (order, line) =
            confirmed_order(&mut tx, &buyer, &world, world.goods, "10", "100").await;
        let (receipt, movement) = receipt_of(&mut tx, line).await;
        let stocker = env_for(&tx, team.stocker, world.company);
        receive(&mut tx, &stocker, movement, "10").await;
        let entry = picking_entry(&mut tx, receipt).await;
        assert_entry(
            &mut tx,
            entry,
            vec![
                posted(world.books.inventory, "1000", "0", currency),
                posted(world.books.grni, "0", "1000", currency),
            ],
        )
        .await;

        let bill = document(
            &mut tx,
            &order.with_env(clerk.clone()),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        let item = bill_item(&mut tx, line, bill.ids()[0]).await;
        rec(&clerk, "account.move.line", item)
            .write(
                &mut tx,
                RawVals::new().set_cell("price_unit", Cell::Decimal(dec("120"))),
            )
            .await
            .unwrap();
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let source = rec(&su, "account.move.line", item);
        assert_eq!(
            decimal_of(&mut tx, &source, "purchase_agreed_price").await,
            dec("100"),
            "the order price stays on record for the reviewer"
        );
        assert_eq!(
            decimal_of(&mut tx, &source, "purchase_received_qty").await,
            dec("10"),
            "the received quantity agrees; only the price differs"
        );
        assert_eq!(
            decimal_of(&mut tx, &bill, "amount_total").await,
            dec("1200"),
            "the difference is advised, never refused"
        );
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "account.move", bill.ids()[0]),
                "purchase_match_status"
            )
            .await,
            "Review purchase items",
            "the bill the match would warn about is posted, not refused"
        );
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "account.move.line", item),
                "purchase_match_status"
            )
            .await,
            "Review price or discount"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.inventory).await,
            dec("1000")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            dec("200"),
            "the difference waits in goods received not invoiced"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            dec("-1200")
        );
        assert_entry(
            &mut tx,
            bill.ids()[0],
            vec![
                posted(world.books.grni, "1200", "0", currency),
                posted(world.books.payable, "0", "1200", currency),
            ],
        )
        .await;
        assert_open_payable(&mut tx, world.company, world.books.payable, "-1200").await;
        entries_balance(&mut tx, world.company).await;

        let clearing: i64 = scalar(
            &mut tx,
            "SELECT id FROM stock_cost_bill_clearing WHERE bill_line_id=$1",
            &[&item],
        )
        .await;
        assert_eq!(
            scalar::<Decimal>(
                &mut tx,
                "SELECT value FROM stock_cost_bill_clearing WHERE id=$1",
                &[&clearing],
            )
            .await,
            dec("1200")
        );
        let first = user(
            &mut tx,
            world.company,
            "p2p-cost-one",
            &[("account", "group_account_manager")],
        )
        .await;
        let second = user(
            &mut tx,
            world.company,
            "p2p-cost-two",
            &[("account", "group_account_manager")],
        )
        .await;
        let first = env_for(&tx, first, world.company);
        let second = env_for(&tx, second, world.company);
        rec(&first, "stock.cost.bill.clearing", clearing)
            .call::<(), Value>(&mut tx, "action_review_difference", ())
            .await
            .unwrap();
        let adjustment: i64 = scalar(
            &mut tx,
            "SELECT id FROM stock_cost_adjustment WHERE kind='landed_cost' ORDER BY id DESC",
            &[],
        )
        .await;
        assert_eq!(
            scalar::<Decimal>(
                &mut tx,
                "SELECT amount FROM stock_cost_adjustment WHERE id=$1",
                &[&adjustment],
            )
            .await,
            dec("200")
        );
        rec(&first, "stock.cost.adjustment", adjustment)
            .call::<(), ()>(&mut tx, "action_submit", ())
            .await
            .unwrap();
        let approved = rec(&first, "stock.cost.adjustment", adjustment)
            .call::<(), ()>(&mut tx, "action_approve", ())
            .await
            .unwrap_err();
        assert_eq!(approved.kind(), ErrorKind::Access, "{approved}");
        rec(&second, "stock.cost.adjustment", adjustment)
            .call::<(), ()>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "stock.cost.adjustment", adjustment),
                "state"
            )
            .await,
            "posted"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            Decimal::ZERO,
            "the approved correction clears goods received not invoiced"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.inventory).await,
            dec("1200")
        );
        let entry = adjustment_entry(&mut tx, adjustment).await;
        assert_entry(
            &mut tx,
            entry,
            vec![
                posted(world.books.inventory, "200", "0", currency),
                posted(world.books.grni, "0", "200", currency),
            ],
        )
        .await;
        assert_open_payable(&mut tx, world.company, world.books.payable, "-1200").await;
        assert_eq!(
            book_value(&mut tx, world.company, world.books.book, world.goods).await,
            dec("1200")
        );
        entries_balance(&mut tx, world.company).await;

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// A partly paid bill, a credit note for two returned units, and the vendor's cash refund: the
/// credit settles and the bill keeps only the part nobody paid.
#[test]
fn a_vendor_credit_against_a_partly_paid_bill_leaves_only_the_unpaid_remainder() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let clerk = env_for(&tx, team.clerk, world.company);
        let su = tx.env().with_company(world.company).unwrap();
        let currency = company_currency(&mut tx, world.company).await;
        let (order, line) =
            confirmed_order(&mut tx, &buyer, &world, world.service, "10", "100").await;

        let bill = document(
            &mut tx,
            &order.with_env(clerk.clone()),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(
            decimal_of(&mut tx, &bill, "amount_total").await,
            dec("1000")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            dec("-1000")
        );
        assert_entry(
            &mut tx,
            bill.ids()[0],
            vec![
                posted(world.books.expense, "1000", "0", currency),
                posted(world.books.payable, "0", "1000", currency),
            ],
        )
        .await;
        assert_open_payable(&mut tx, world.company, world.books.payable, "-1000").await;
        let payment = register_payment(&mut tx, &clerk, &[bill.ids()[0]], Some("400")).await;
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "account.move", bill.ids()[0]),
                "payment_state"
            )
            .await,
            "partial"
        );
        assert_eq!(
            decimal_of(
                &mut tx,
                &rec(&su, "account.move", bill.ids()[0]),
                "amount_residual"
            )
            .await,
            dec("600")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            dec("-600")
        );
        let entry = payment_entry(&mut tx, payment).await;
        assert_entry(
            &mut tx,
            entry,
            vec![
                posted(world.books.payable, "400", "0", currency),
                posted(world.books.outstanding, "0", "400", currency),
            ],
        )
        .await;
        assert_open_payable(&mut tx, world.company, world.books.payable, "-600").await;

        // The vendor takes back two units: a credit note on the same purchase line.
        let credit = document(&mut tx, &bill, "action_reverse", "account.move").await;
        assert_eq!(text_of(&mut tx, &credit, "move_type").await, "in_refund");
        let credit_item: i64 = scalar(
            &mut tx,
            "SELECT id FROM account_move_line WHERE move_id=$1 AND display_type='product'",
            &[&credit.ids()[0]],
        )
        .await;
        rec(&clerk, "account.move.line", credit_item)
            .write(
                &mut tx,
                RawVals::new().set_cell("quantity", Cell::Decimal(dec("2"))),
            )
            .await
            .unwrap();
        credit
            .write(
                &mut tx,
                RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
            )
            .await
            .unwrap();
        credit
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(
            decimal_of(&mut tx, &credit, "amount_total").await,
            dec("200")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            dec("-400")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.expense).await,
            dec("800")
        );
        assert_entry(
            &mut tx,
            credit.ids()[0],
            vec![
                posted(world.books.payable, "200", "0", currency),
                posted(world.books.expense, "0", "200", currency),
            ],
        )
        .await;
        assert_open_payable(&mut tx, world.company, world.books.payable, "-400").await;
        let ordered = rec(&su, "purchase.order.line", line);
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_invoiced").await,
            dec("8")
        );
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_to_invoice").await,
            dec("2")
        );
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "purchase.order", order.ids()[0]),
                "invoice_status"
            )
            .await,
            "to invoice",
            "the credited units are billable again"
        );

        // The vendor pays the credited units back in cash: a refund against the partly paid bill.
        let refund = register_payment(&mut tx, &clerk, &[credit.ids()[0]], None).await;
        let refunded = tx
            .query(
                "SELECT payment_type, partner_type, amount FROM account_payment WHERE id=$1",
                &[&refund],
            )
            .await
            .unwrap();
        assert_eq!(refunded[0].get::<_, String>(0), "inbound");
        assert_eq!(refunded[0].get::<_, String>(1), "supplier");
        assert_eq!(refunded[0].get::<_, Decimal>(2), dec("200"));
        assert_eq!(
            decimal_of(
                &mut tx,
                &rec(&su, "account.move", credit.ids()[0]),
                "amount_residual"
            )
            .await,
            Decimal::ZERO,
            "the refund settles the credit"
        );
        assert_eq!(
            decimal_of(
                &mut tx,
                &rec(&su, "account.move", bill.ids()[0]),
                "amount_residual"
            )
            .await,
            dec("600"),
            "the bill keeps the part nobody paid"
        );
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "account.move", bill.ids()[0]),
                "payment_state"
            )
            .await,
            "partial"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            dec("-600")
        );
        let entry = payment_entry(&mut tx, refund).await;
        assert_entry(
            &mut tx,
            entry,
            vec![
                posted(world.books.outstanding, "200", "0", currency),
                posted(world.books.payable, "0", "200", currency),
            ],
        )
        .await;
        assert_open_payable(&mut tx, world.company, world.books.payable, "-600").await;
        assert_eq!(
            balance(&mut tx, world.company, world.books.outstanding).await,
            dec("-200"),
            "400 paid out less the 200 refunded"
        );
        assert_eq!(
            scalar::<i64>(
                &mut tx,
                "SELECT count(*) FROM account_payment WHERE company_id=$1",
                &[&world.company],
            )
            .await,
            2
        );
        assert_eq!(
            scalar::<Decimal>(
                &mut tx,
                "SELECT sum(amount)::numeric FROM account_payment WHERE company_id=$1",
                &[&world.company],
            )
            .await,
            dec("600")
        );
        entries_balance(&mut tx, world.company).await;

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// A dollar order in a rupiah company: the receipt capitalises at the rate frozen on the order, the
/// bill clears at the rate of its own date, and the difference waits in goods received not invoiced
/// until a reviewed correction moves it into inventory.
#[test]
fn a_usd_order_receipts_at_its_frozen_rate_and_bills_at_the_bill_rate() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let su = tx.env().with_company(world.company).unwrap();
        let idr = xmlid(&mut tx, "base", "IDR").await;
        let usd = xmlid(&mut tx, "base", "USD").await;
        rec(&su, "res.currency", idr)
            .write(&mut tx, RawVals::new().set_cell("active", Cell::Bool(true)))
            .await
            .unwrap();
        rec(&su, "res.company", world.company)
            .write(
                &mut tx,
                RawVals::new().set_cell("currency_id", Cell::Id(idr)),
            )
            .await
            .unwrap();
        let today = world.today;
        let spot = xmlid(&mut tx, "base", "rate_type_spot").await;
        // The rate is units of the foreign currency per unit of the company currency: one dollar
        // costs 16,000 rupiah at the old rate and 20,000 at the recent one.
        for (days, rate) in [(60, "0.0000625"), (10, "0.00005")] {
            create(
                &mut tx,
                &su,
                "res.currency.rate",
                RawVals::new()
                    .set_cell("name", Cell::Date(Date::from_days(today.days() - days)))
                    .set_cell("rate", Cell::Decimal(dec(rate)))
                    .set_cell("currency_id", Cell::Id(usd))
                    .set_cell("rate_type_id", Cell::Id(spot))
                    .set_cell("company_id", Cell::Id(world.company)),
            )
            .await;
        }
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let clerk = env_for(&tx, team.clerk, world.company);
        let order = create(
            &mut tx,
            &buyer,
            "purchase.order",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(world.vendor))
                .set_cell("company_id", Cell::Id(world.company))
                .set_cell("currency_id", Cell::Id(usd))
                .set_cell(
                    "date_order",
                    Cell::DateTime(Date::from_days(today.days() - 30).at_midnight()),
                )
                .set_commands(
                    "order_line",
                    [Command::create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(world.goods))
                            .set_cell("product_qty", Cell::Decimal(dec("10")))
                            .set_cell("price_unit", Cell::Decimal(dec("10"))),
                    )],
                ),
        )
        .await;
        let line = po_line_of(&mut tx, order.ids()[0], world.goods).await;
        assert_eq!(
            decimal_of(&mut tx, &order, "amount_total").await,
            dec("100"),
            "ten units at ten dollars each"
        );
        assert_eq!(
            decimal_of(
                &mut tx,
                &rec(&su, "purchase.order", order.ids()[0]),
                "currency_rate"
            )
            .await,
            dec("0.0000625"),
            "the order freezes the rate of its deadline"
        );
        assert_eq!(
            decimal_of(
                &mut tx,
                &rec(&su, "purchase.order", order.ids()[0]),
                "amount_total_cc"
            )
            .await,
            dec("1600000")
        );
        order
            .call::<(), ()>(&mut tx, "button_confirm", ())
            .await
            .unwrap();
        let (receipt, movement) = receipt_of(&mut tx, line).await;
        let stocker = env_for(&tx, team.stocker, world.company);
        receive(&mut tx, &stocker, movement, "10").await;
        assert_eq!(
            balance(&mut tx, world.company, world.books.inventory).await,
            dec("1600000"),
            "the receipt capitalises at the frozen order rate"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            dec("-1600000")
        );
        let entry = picking_entry(&mut tx, receipt).await;
        assert_entry(
            &mut tx,
            entry,
            vec![
                posted(world.books.inventory, "1600000", "0", idr),
                posted(world.books.grni, "0", "1600000", idr),
            ],
        )
        .await;

        let bill = document(
            &mut tx,
            &order.with_env(clerk.clone()),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        let item = bill_item(&mut tx, line, bill.ids()[0]).await;
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(today)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(
            scalar::<Decimal>(
                &mut tx,
                "SELECT balance FROM account_move_line WHERE id=$1",
                &[&item],
            )
            .await,
            dec("2000000"),
            "the bill clears at the rate of its own date"
        );
        assert_eq!(
            scalar::<Decimal>(
                &mut tx,
                "SELECT amount_currency FROM account_move_line WHERE id=$1",
                &[&item],
            )
            .await,
            dec("100"),
            "the bill line keeps its dollar amount"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            dec("400000"),
            "the exchange difference waits in goods received not invoiced"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            dec("-2000000")
        );
        assert_entry(
            &mut tx,
            bill.ids()[0],
            vec![
                posted_in(world.books.grni, "2000000", "0", "100", usd),
                posted_in(world.books.payable, "0", "2000000", "-100", usd),
            ],
        )
        .await;
        assert_open_payable(&mut tx, world.company, world.books.payable, "-2000000").await;
        let source = rec(&su, "account.move.line", item);
        assert_eq!(
            decimal_of(&mut tx, &source, "purchase_agreed_price").await,
            dec("10"),
            "the dollar price agrees; only the rate moved"
        );
        assert_eq!(
            decimal_of(&mut tx, &source, "purchase_received_qty").await,
            dec("10")
        );
        entries_balance(&mut tx, world.company).await;

        let clearing: i64 = scalar(
            &mut tx,
            "SELECT id FROM stock_cost_bill_clearing WHERE bill_line_id=$1",
            &[&item],
        )
        .await;
        let first = user(
            &mut tx,
            world.company,
            "p2p-fx-one",
            &[("account", "group_account_manager")],
        )
        .await;
        let second = user(
            &mut tx,
            world.company,
            "p2p-fx-two",
            &[("account", "group_account_manager")],
        )
        .await;
        let first = env_for(&tx, first, world.company);
        let second = env_for(&tx, second, world.company);
        rec(&first, "stock.cost.bill.clearing", clearing)
            .call::<(), Value>(&mut tx, "action_review_difference", ())
            .await
            .unwrap();
        let adjustment: i64 = scalar(
            &mut tx,
            "SELECT id FROM stock_cost_adjustment WHERE kind='landed_cost' ORDER BY id DESC",
            &[],
        )
        .await;
        assert_eq!(
            scalar::<Decimal>(
                &mut tx,
                "SELECT amount FROM stock_cost_adjustment WHERE id=$1",
                &[&adjustment],
            )
            .await,
            dec("400000"),
            "the correction carries the whole exchange difference"
        );
        rec(&first, "stock.cost.adjustment", adjustment)
            .call::<(), ()>(&mut tx, "action_submit", ())
            .await
            .unwrap();
        rec(&second, "stock.cost.adjustment", adjustment)
            .call::<(), ()>(&mut tx, "action_approve", ())
            .await
            .unwrap();
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            Decimal::ZERO
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.inventory).await,
            dec("2000000")
        );
        assert_eq!(
            book_value(&mut tx, world.company, world.books.book, world.goods).await,
            dec("2000000")
        );
        let entry = adjustment_entry(&mut tx, adjustment).await;
        assert_entry(
            &mut tx,
            entry,
            vec![
                posted(world.books.inventory, "400000", "0", idr),
                posted(world.books.grni, "0", "400000", idr),
            ],
        )
        .await;
        assert_open_payable(&mut tx, world.company, world.books.payable, "-2000000").await;
        entries_balance(&mut tx, world.company).await;
        // Paying the bill and realising the exchange difference on settlement is a separate
        // change; this chain stops at the reviewed correction.

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// A physical return of received stock takes the units out of the warehouse; the purchase line
/// must then stop counting them as received and billable, so the vendor is never billed for goods
/// that went back. The generated bill carries only the units that stayed.
// Known defect: expected to fail until the product behaviour is fixed.
#[test]
#[ignore = "BUG: a physical return leaves the purchase line's received and billable quantity unchanged"]
fn a_physical_return_before_billing_takes_the_returned_units_out_of_the_bill() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let clerk = env_for(&tx, team.clerk, world.company);
        let stocker = env_for(&tx, team.stocker, world.company);
        let su = tx.env().with_company(world.company).unwrap();
        let currency = company_currency(&mut tx, world.company).await;
        let (order, line) =
            confirmed_order(&mut tx, &buyer, &world, world.goods, "10", "100").await;
        let (receipt, movement) = receipt_of(&mut tx, line).await;
        receive(&mut tx, &stocker, movement, "10").await;
        assert_eq!(
            on_hand(&mut tx, world.company, world.goods).await,
            dec("10")
        );

        // Two units go back to the vendor: a completed return transfer of its own, valued out of
        // stock against the receipt accrual.
        let returned = return_received(&mut tx, &stocker, receipt, "2").await;
        assert_eq!(
            text_of(&mut tx, &rec(&su, "stock.picking", returned), "state").await,
            "done"
        );
        assert_eq!(
            on_hand(&mut tx, world.company, world.goods).await,
            dec("8"),
            "the two units left the warehouse"
        );
        assert_eq!(
            book_value(&mut tx, world.company, world.books.book, world.goods).await,
            dec("800")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.inventory).await,
            dec("800")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            dec("-800")
        );
        let entry = picking_entry(&mut tx, returned).await;
        assert_entry(
            &mut tx,
            entry,
            vec![
                posted(world.books.inventory, "0", "200", currency),
                posted(world.books.grni, "200", "0", currency),
            ],
        )
        .await;
        entries_balance(&mut tx, world.company).await;

        // The line projects the eight units that stayed: eight received, eight billable.
        let ordered = rec(&su, "purchase.order.line", line);
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_received").await,
            dec("8"),
            "the return reduces the received quantity"
        );
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_to_invoice").await,
            dec("8"),
            "the returned units are not billable"
        );

        // The generated bill carries the eight kept units and the clearing closes.
        let bill = document(
            &mut tx,
            &order.with_env(clerk.clone()),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        let item = bill_item(&mut tx, line, bill.ids()[0]).await;
        assert_eq!(
            decimal_of(&mut tx, &rec(&clerk, "account.move.line", item), "quantity").await,
            dec("8"),
            "only the kept units are billed"
        );
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            Decimal::ZERO,
            "the bill settles the accrual of the units that stayed"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            dec("-800")
        );
        assert_open_payable(&mut tx, world.company, world.books.payable, "-800").await;
        entries_balance(&mut tx, world.company).await;

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}

/// A physical return after the bill takes the stock out and the receipt accrual follows; the
/// vendor's credit note reverses the billed units. The returned units must not become billable
/// again afterwards. The signed quantity to bill is received minus invoiced, so a return of two
/// units from a ten-unit bill leaves minus two until the credit settles it.
// Known defect: expected to fail until the product behaviour is fixed.
#[test]
#[ignore = "BUG: units credited after a physical return are offered for billing again"]
fn a_physical_return_after_billing_does_not_make_the_returned_units_billable_again() {
    run(async {
        let (db, orm) = installed().await;
        let mut tx = begin(&orm).await;
        let world = world(&mut tx).await;
        let team = team(&mut tx, world.company).await;
        let buyer = env_for(&tx, team.buyer, world.company);
        let clerk = env_for(&tx, team.clerk, world.company);
        let stocker = env_for(&tx, team.stocker, world.company);
        let su = tx.env().with_company(world.company).unwrap();
        let currency = company_currency(&mut tx, world.company).await;
        let (order, line) =
            confirmed_order(&mut tx, &buyer, &world, world.goods, "10", "100").await;
        let (receipt, movement) = receipt_of(&mut tx, line).await;
        receive(&mut tx, &stocker, movement, "10").await;

        let bill = document(
            &mut tx,
            &order.with_env(clerk.clone()),
            "action_create_vendor_bill",
            "account.move",
        )
        .await;
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            Decimal::ZERO
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            dec("-1000")
        );
        assert_open_payable(&mut tx, world.company, world.books.payable, "-1000").await;

        // Two of the billed units go back physically.
        let returned = return_received(&mut tx, &stocker, receipt, "2").await;
        assert_eq!(
            text_of(&mut tx, &rec(&su, "stock.picking", returned), "state").await,
            "done"
        );
        assert_eq!(on_hand(&mut tx, world.company, world.goods).await, dec("8"));
        assert_eq!(
            balance(&mut tx, world.company, world.books.inventory).await,
            dec("800")
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            dec("200"),
            "the return settles the receipt accrual the bill already cleared"
        );
        let entry = picking_entry(&mut tx, returned).await;
        assert_entry(
            &mut tx,
            entry,
            vec![
                posted(world.books.inventory, "0", "200", currency),
                posted(world.books.grni, "200", "0", currency),
            ],
        )
        .await;
        let ordered = rec(&su, "purchase.order.line", line);
        // Collected here and asserted after the credit: the stale received quantity is the defect,
        // and an assertion at this point would stop before the credit shows the second symptom.
        let returned_state = (
            decimal_of(&mut tx, &ordered, "qty_received").await,
            decimal_of(&mut tx, &ordered, "qty_invoiced").await,
            decimal_of(&mut tx, &ordered, "qty_to_invoice").await,
        );

        // The vendor credits the returned units against the bill.
        let credit = document(&mut tx, &bill, "action_reverse", "account.move").await;
        let credit_item: i64 = scalar(
            &mut tx,
            "SELECT id FROM account_move_line WHERE move_id=$1 AND display_type='product'",
            &[&credit.ids()[0]],
        )
        .await;
        rec(&clerk, "account.move.line", credit_item)
            .write(
                &mut tx,
                RawVals::new().set_cell("quantity", Cell::Decimal(dec("2"))),
            )
            .await
            .unwrap();
        credit
            .write(
                &mut tx,
                RawVals::new().set_cell("invoice_date", Cell::Date(world.today)),
            )
            .await
            .unwrap();
        credit
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(
            balance(&mut tx, world.company, world.books.grni).await,
            Decimal::ZERO,
            "the credit note reverses the billed units"
        );
        assert_eq!(
            balance(&mut tx, world.company, world.books.payable).await,
            dec("-800")
        );
        assert_open_payable(&mut tx, world.company, world.books.payable, "-800").await;
        let ordered = rec(&su, "purchase.order.line", line);
        let credited_state = (
            decimal_of(&mut tx, &ordered, "qty_received").await,
            decimal_of(&mut tx, &ordered, "qty_invoiced").await,
            decimal_of(&mut tx, &ordered, "qty_to_invoice").await,
        );
        // Both snapshots are asserted together so a failure shows the whole defect: the return
        // must reduce the received quantity to the eight kept units, which leaves the bill two
        // units over (eight received against ten billed, so minus two to bill); the credit must
        // then bring the invoiced quantity down to eight and leave nothing billable. As found, the
        // return keeps ten received and the credit re-opens two units for billing.
        assert_eq!(
            (returned_state, credited_state),
            (
                (dec("8"), dec("10"), dec("-2")),
                (dec("8"), dec("8"), dec("0"))
            ),
            "a return takes the returned units out of the received quantity, leaving the bill two \
             units over until the credit, and a credit offers no unit for a new bill"
        );
        // These units were returned physically, so a credit must not offer them for a new bill.
        assert_eq!(
            decimal_of(&mut tx, &ordered, "qty_to_invoice").await,
            Decimal::ZERO,
            "returned units are not billable again"
        );
        assert_eq!(
            text_of(
                &mut tx,
                &rec(&su, "purchase.order", order.ids()[0]),
                "invoice_status"
            )
            .await,
            "invoiced"
        );
        entries_balance(&mut tx, world.company).await;

        drop(tx);
        drop(orm);
        db.cleanup().await.unwrap();
    });
}
