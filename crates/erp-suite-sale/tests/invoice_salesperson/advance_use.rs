// SPDX-License-Identifier: MIT OR Apache-2.0
//! Which advance a deduction uses: one with the taxes of the goods, the oldest first, and each at
//! its own rate.

use super::advance_rates::{
    ADVANCE_DAY, FINAL_DAY, Trade, balance, credit, day, dec, holder, invoice, order, post,
    realised, settlement, taxed_order, trade, traded, vat,
};
use super::*;

type Day = (i32, u32, u32);

const SECOND_DAY: Day = (2024, 2, 6);
const DELIVERY_DAY: Day = (2024, 3, 5);

/// The oldest of two posted advances of 30 dollars, at 16,000 and at 17,000, and the other one.
async fn two_advances(tx: &mut Transaction, t: &Trade, order: &Records) -> [Records; 2] {
    let spot = xmlid(tx, "base", "rate_type_spot").await;
    tx.execute(
        "INSERT INTO res_currency_rate (name, currency_id, company_id, rate, rate_type_id) \
         SELECT $2, currency_id, id, 17000, $3 FROM res_company WHERE id = $1",
        &[&t.f.company, &day((2024, 2, 5)), &spot],
    )
    .await
    .unwrap();
    // the draft of the newer one comes first: the accounting date counts, not the number of the row
    let newer = invoice(tx, t, order, "fixed", "30").await.unwrap();
    let older = invoice(tx, t, order, "fixed", "30").await.unwrap();
    post(tx, &newer, SECOND_DAY).await.unwrap();
    post(tx, &older, ADVANCE_DAY).await.unwrap();
    let account = holder(tx, t, "customer_deposit_account_id").await;
    assert_eq!(balance(tx, account).await, dec("-990000"));
    [older, newer]
}

/// A draft invoice of all goods left that deducts `amount`.
pub(super) async fn deducting(
    tx: &mut Transaction,
    t: &Trade,
    order: &Records,
    amount: &str,
) -> Records {
    let env = env_of(tx, t.f.company);
    let wizard = env
        .records("sale.advance.payment.inv")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("sale_order_id", Cell::Id(order.ids()[0]))
                    .set_cell("advance_payment_method", text("delivered"))
                    .set_cell("override_deduction", Cell::Bool(true))
                    .set_cell("deduction", Cell::Decimal(dec(amount))),
            ],
        )
        .await
        .unwrap();
    let action: Value = wizard.call(tx, "action_create_invoices", ()).await.unwrap();
    opened(&env, action, "account.move")
}

/// The deductions of `document`: item, advance and amount including tax.
async fn used(tx: &mut Transaction, document: &Records) -> Vec<(i64, Option<i64>, Decimal)> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT id::int8, advance_move_id::int8, price_total FROM account_move_line \
         WHERE move_id = $1 AND display_type = 'product' AND price_total < 0 ORDER BY id",
        &[&document.ids()[0]],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1), row.get::<_, Decimal>(2).normalize()))
    .collect()
}

/// Deletes the goods with the untaxed amount `price`.
pub(super) async fn without(tx: &mut Transaction, document: &Records, price: &str) {
    tx.flush().await.unwrap();
    let item: i64 = tx
        .query(
            "SELECT id::int8 FROM account_move_line \
             WHERE move_id = $1 AND display_type = 'product' AND price_subtotal = $2 \
             ORDER BY id LIMIT 1",
            &[&document.ids()[0], &dec(price)],
        )
        .await
        .unwrap()[0]
        .get(0);
    document
        .write(
            tx,
            RawVals::new().set_commands("invoice_line_ids", [Command::delete(id(item))]),
        )
        .await
        .unwrap();
}

async fn choose(
    tx: &mut Transaction,
    document: &Records,
    item: i64,
    advance: &Records,
) -> erp_fields::Result<()> {
    let line = document
        .env()
        .records("account.move.line")?
        .browse([item])?;
    let advance = advance.ids()[0];
    tx.savepoint(async |tx| {
        line.write(
            tx,
            RawVals::new().set_cell("advance_move_id", Cell::Id(advance)),
        )
        .await
    })
    .await
}

/// The table of the RFC: 480,000 and then 510,000, not the average of 495,000 twice.
#[test]
fn deductions_use_the_oldest_advance_first() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let order = order(tx, t, true, &["50", "50"]).await;
        let [older, newer] = two_advances(tx, t, &order).await;
        let first = deducting(tx, t, &order, "30").await;
        without(tx, &first, "50").await;
        let row = used(tx, &first).await;
        assert_eq!((row.len(), row[0].1), (1, Some(older.ids()[0])));
        post(tx, &first, DELIVERY_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-510000"));
        // 30 at 16,000 and 20 at 16,300
        assert_eq!(balance(tx, t.revenue).await, dec("-806000"));
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        assert_eq!(used(tx, &last).await[0].1, Some(newer.ids()[0]));
        post(tx, &last, DELIVERY_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(realised(tx, t).await, Decimal::ZERO);
    });
}

/// Sets quantity and unit price of items of a draft credit note, found by their untaxed amount.
async fn credited(tx: &mut Transaction, note: &Records, changes: &[(&str, &str, &str)]) {
    let mut items = Vec::new();
    for (amount, quantity, price) in changes {
        let item: i64 = tx
            .query(
                "SELECT id::int8 FROM account_move_line WHERE move_id = $1 \
                 AND display_type = 'product' AND price_subtotal = $2",
                &[&note.ids()[0], &dec(amount)],
            )
            .await
            .unwrap()[0]
            .get(0);
        items.push((item, dec(quantity), dec(price)));
    }
    let lines = note.env().records("account.move.line").unwrap();
    for (item, quantity, price) in items {
        lines
            .browse([item])
            .unwrap()
            .write(
                tx,
                RawVals::new()
                    .set_cell("quantity", Cell::Decimal(quantity))
                    .set_cell("price_unit", Cell::Decimal(price)),
            )
            .await
            .unwrap();
    }
    tx.flush().await.unwrap();
}

/// A draft credit note of what is left of `document`.
async fn returned(tx: &mut Transaction, t: &Trade, document: &Records) -> Records {
    let env = env_of(tx, t.f.company);
    let wizard = env
        .records("account.move.reversal")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_id", Cell::Id(document.ids()[0]))
                    .set_cell("refund_method", text("refund"))
                    .set_cell("date", Cell::Date(day(DELIVERY_DAY))),
            ],
        )
        .await
        .unwrap();
    let action: Value = wizard.call(tx, "reverse_moves", ()).await.unwrap();
    let note = opened(&env, action, "account.move");
    tx.flush().await.unwrap();
    note
}

/// 45 dollars use the first advance and half of the second. Credit notes give back both by the
/// same share, and the last one the rest.
#[test]
fn a_credit_note_gives_back_every_advance_in_proportion() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let order = order(tx, t, true, &["100"]).await;
        let [older, newer] = two_advances(tx, t, &order).await;
        let last = deducting(tx, t, &order, "45").await;
        let rows: Vec<_> = used(tx, &last)
            .await
            .iter()
            .map(|(_, advance, amount)| (*advance, *amount))
            .collect();
        assert_eq!(
            rows,
            [
                (Some(older.ids()[0]), dec("-30")),
                (Some(newer.ids()[0]), dec("-15"))
            ]
        );
        post(tx, &last, DELIVERY_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-255000"));

        let uneven = returned(tx, t, &last).await;
        let changes = [
            ("-30", "-0.5", "30"),
            ("-15", "-0.2", "15"),
            ("100", "0.5", "100"),
        ];
        credited(tx, &uneven, &changes).await;
        let refused = post(tx, &uneven, DELIVERY_DAY).await.unwrap_err();
        assert!(refused.message().contains("same share"), "{refused}");
        uneven
            .call::<(), ()>(tx, "button_cancel", ())
            .await
            .unwrap();

        let cheaper = returned(tx, t, &last).await;
        let changes = [
            ("-30", "-1", "10"),
            ("-15", "-1", "5"),
            ("100", "0.5", "100"),
        ];
        credited(tx, &cheaper, &changes).await;
        let refused = post(tx, &cheaper, DELIVERY_DAY).await.unwrap_err();
        assert!(
            refused.message().contains("reduce the quantity"),
            "{refused}"
        );
        cheaper
            .call::<(), ()>(tx, "button_cancel", ())
            .await
            .unwrap();

        let part = returned(tx, t, &last).await;
        let row = used(tx, &part).await;
        assert_eq!(row[0].1, Some(older.ids()[0]), "the draft shows it");
        let refused = choose(tx, &part, row[0].0, &newer).await.unwrap_err();
        assert!(refused.message().contains("it credits"), "{refused}");
        let line = part.env().records("account.move.line").unwrap();
        let line = line.browse([row[0].0]).unwrap();
        let refused = tx
            .savepoint(async |tx| {
                line.write(tx, RawVals::new().set_cell("advance_move_id", Cell::Null))
                    .await
            })
            .await
            .unwrap_err();
        assert!(refused.message().contains("it credits"), "{refused}");
        let changes = [
            ("-30", "-0.5", "20"),
            ("-15", "-0.5", "10"),
            ("100", "0.5", "100"),
        ];
        credited(tx, &part, &changes).await;
        post(tx, &part, DELIVERY_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-500000"), "245,000 back");
        let rest = returned(tx, t, &last).await;
        let changes = [
            ("-15", "-0.5", "40"),
            ("-7.5", "-0.5", "20"),
            ("50", "0.5", "100"),
        ];
        credited(tx, &rest, &changes).await;
        post(tx, &rest, DELIVERY_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-990000"), "490,000 back");
    });
}

/// A contract can tie an advance to certain goods.
#[test]
fn a_draft_can_name_another_advance() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let elsewhere = self::order(tx, t, true, &["100"]).await;
        let foreign = invoice(tx, t, &elsewhere, "fixed", "10").await.unwrap();
        post(tx, &foreign, ADVANCE_DAY).await.unwrap();
        credit(tx, t, &foreign, DELIVERY_DAY).await;
        let order = order(tx, t, true, &["100"]).await;
        let [older, newer] = two_advances(tx, t, &order).await;
        let draft = deducting(tx, t, &order, "30").await;
        let item = used(tx, &draft).await[0].0;
        let refused = choose(tx, &draft, item, &foreign).await.unwrap_err();
        assert!(refused.message().contains("same taxes"), "{refused}");
        choose(tx, &draft, item, &newer).await.unwrap();
        post(tx, &draft, DELIVERY_DAY).await.unwrap();
        assert_eq!(used(tx, &draft).await[0].1, Some(newer.ids()[0]));
        assert_eq!(balance(tx, account).await, dec("-480000"));
        // the order line of that advance is the one that is used up
        let open: Vec<(i64, Decimal)> = tx
            .query(
                "SELECT a.move_id::int8, SUM(l.price_total) FROM sale_invoice_item k \
                 JOIN account_move_line l ON l.id = k.invoice_item_id \
                 JOIN sale_order_line s ON s.id = k.sale_line_id AND s.is_downpayment \
                 JOIN sale_invoice_item k2 ON k2.sale_line_id = s.id \
                 JOIN account_move_line a ON a.id = k2.invoice_item_id AND a.price_total > 0 \
                 WHERE s.order_id = $1 GROUP BY 1 ORDER BY 2",
                &[&order.ids()[0]],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| (row.get(0), row.get::<_, Decimal>(1).normalize()))
            .collect();
        assert_eq!(
            open,
            [(newer.ids()[0], Decimal::ZERO), (older.ids()[0], dec("30"))]
        );
    });
}

/// Whoever keeps the invoices chooses the advance, without any right on sales orders.
#[test]
fn an_accountant_without_sales_rights_can_choose_the_advance() {
    run(async {
        let f = setup().await;
        let mut seed = erp_testkit::begin_audited_fixture(&f.installed, SUPERUSER_ID)
            .await
            .unwrap();
        let t = trade(&mut seed, f).await;
        let order = order(&mut seed, &t, true, &["100"]).await;
        let [_, newer] = two_advances(&mut seed, &t, &order).await;
        let draft = deducting(&mut seed, &t, &order, "30").await;
        let item = used(&mut seed, &draft).await[0].0;
        seed.commit().await.unwrap();
        drop(seed);
        let orm = policy_orm(&t.f.db, &t.f.installed).await;
        let mut tx = orm.begin(UserId::new(t.f.clerk).unwrap()).await.unwrap();
        let draft = draft.with_env(env_of(&tx, t.f.company));
        choose(&mut tx, &draft, item, &newer).await.unwrap();
        assert_eq!(used(&mut tx, &draft).await[0].1, Some(newer.ids()[0]));
        tx.rollback().await.unwrap();
        drop(tx);
        drop(orm);
        t.f.db.cleanup().await.unwrap();
    });
}

/// Each of two drafts reserves another advance. When both name the same one, the second stops.
#[test]
fn two_drafts_cannot_use_one_advance() {
    traded(async |tx, t| {
        let order = order(tx, t, true, &["50", "50"]).await;
        let [older, newer] = two_advances(tx, t, &order).await;
        let first = deducting(tx, t, &order, "30").await;
        without(tx, &first, "50").await;
        let second = deducting(tx, t, &order, "30").await;
        let item = used(tx, &second).await[0];
        assert_eq!(item.1, Some(newer.ids()[0]));
        choose(tx, &second, item.0, &older).await.unwrap();
        post(tx, &first, DELIVERY_DAY).await.unwrap();
        let refused = post(tx, &second, DELIVERY_DAY).await.unwrap_err();
        assert!(refused.message().contains("posted balance"), "{refused}");
        choose(tx, &second, item.0, &newer).await.unwrap();
        post(tx, &second, DELIVERY_DAY).await.unwrap();
    });
}

#[test]
fn a_refund_takes_the_advance_it_names() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let order = order(tx, t, true, &["100"]).await;
        let [_, newer] = two_advances(tx, t, &order).await;
        credit(tx, t, &newer, DELIVERY_DAY).await;
        assert_eq!(balance(tx, account).await, dec("-480000"));
        let refund: i64 = tx
            .query(
                "SELECT move_id::int8 FROM account_move_line WHERE advance_move_id = $1 LIMIT 1",
                &[&newer.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get(0);
        let refund = newer.browse([refund]).unwrap();
        let again = returned(tx, t, &refund).await;
        let refused = post(tx, &again, DELIVERY_DAY).await.unwrap_err();
        assert!(
            refused.message().contains("cannot be reversed"),
            "{refused}"
        );
        again.call::<(), ()>(tx, "button_cancel", ()).await.unwrap();
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &last, DELIVERY_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        // 30 at 16,000 and 70 at 16,300
        assert_eq!(balance(tx, t.revenue).await, dec("-1621000"));
    });
}

/// Goods without tax take nothing of an advance with tax: 30 and no tax, not 15.71 and 14.29.
#[test]
fn an_advance_covers_only_goods_with_its_taxes() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let (tax, owed) = vat(tx, t).await;
        let order = taxed_order(tx, t, true, &["30"], &[tax]).await;
        order
            .write(
                tx,
                RawVals::new().set_commands(
                    "order_line",
                    [Command::create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(t.f.desk))
                            .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE))
                            .set_cell("price_unit", Cell::Decimal(dec("30")))
                            .set_commands("tax_ids", [Command::set([])]),
                    )],
                ),
            )
            .await
            .unwrap();
        let advance = invoice(tx, t, &order, "percentage", "100").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-960000"));
        assert_eq!(balance(tx, owed).await, dec("-48000"));

        // the taxed goods wait on a draft that deducts nothing
        let taxed = deducting(tx, t, &order, "0").await;
        let exempt: i64 = tx
            .query(
                "SELECT l.id::int8 FROM account_move_line l WHERE l.move_id = $1 \
                 AND l.display_type = 'product' AND l.price_total = 30",
                &[&taxed.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get(0);
        taxed
            .write(
                tx,
                RawVals::new().set_commands("invoice_line_ids", [Command::delete(id(exempt))]),
            )
            .await
            .unwrap();
        let goods = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        let rows: Vec<Decimal> = used(tx, &goods).await.iter().map(|row| row.2).collect();
        assert_eq!(rows, [dec("-30")]);
        post(tx, &goods, FINAL_DAY).await.unwrap();
        assert_eq!(
            goods.cell(tx, "amount_total").await.unwrap(),
            Cell::Decimal(Decimal::ZERO)
        );
        assert_eq!(balance(tx, account).await, dec("-480000"));
        assert_eq!(balance(tx, owed).await, dec("-48000"), "no tax moved");

        taxed.call::<(), ()>(tx, "button_cancel", ()).await.unwrap();
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        let rows: Vec<Decimal> = used(tx, &last).await.iter().map(|row| row.2).collect();
        assert_eq!(rows, [dec("-33")]);
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
    });
}

/// The product items of `document` with an untaxed amount.
async fn goods(tx: &mut Transaction, document: &Records) -> Vec<(i64, Decimal, Decimal)> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT id::int8, price_subtotal, balance FROM account_move_line \
         WHERE move_id = $1 AND display_type = 'product' ORDER BY price_subtotal, id",
        &[&document.ids()[0]],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| {
        (
            row.get(0),
            row.get::<_, Decimal>(1).normalize(),
            row.get::<_, Decimal>(2).normalize(),
        )
    })
    .collect()
}

async fn delete(tx: &mut Transaction, document: &Records, items: &[i64]) {
    let commands = items.iter().map(|item| Command::delete(id(*item)));
    let commands = commands.collect::<Vec<_>>();
    document
        .write(
            tx,
            RawVals::new().set_commands("invoice_line_ids", commands),
        )
        .await
        .unwrap();
}

/// 30 dollars without tax and 100 with tax, 30% paid in advance. Only the advance without tax is
/// deducted: the goods with tax keep the rate of the invoice. A credit note cannot give back the
/// advance with tax for goods without.
#[test]
fn the_rate_of_an_advance_reaches_only_goods_with_its_taxes() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let (tax, _) = vat(tx, t).await;
        let order = taxed_order(tx, t, true, &["100"], &[tax]).await;
        order
            .write(
                tx,
                RawVals::new().set_commands(
                    "order_line",
                    [Command::create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(t.f.desk))
                            .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE))
                            .set_cell("price_unit", Cell::Decimal(dec("30")))
                            .set_commands("tax_ids", [Command::set([])]),
                    )],
                ),
            )
            .await
            .unwrap();
        let advance = invoice(tx, t, &order, "percentage", "30").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-624000"));
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        let rows = goods(tx, &last).await;
        let amounts: Vec<Decimal> = rows.iter().map(|row| row.1).collect();
        assert_eq!(amounts, ["-30", "-9", "30", "100"].map(dec));
        delete(tx, &last, &[rows[0].0]).await;
        post(tx, &last, FINAL_DAY).await.unwrap();
        let values: Vec<Decimal> = goods(tx, &last).await.iter().map(|row| row.2).collect();
        // 9 at 16,000 and 21 at 16,500, and 100 at 16,500
        assert_eq!(values, ["144000", "-490500", "-1650000"].map(dec));

        let note = returned(tx, t, &last).await;
        let rows = goods(tx, &note).await;
        let exempt = rows.iter().find(|row| row.1 == dec("30")).unwrap().0;
        delete(tx, &note, &[exempt]).await;
        let refused = post(tx, &note, FINAL_DAY).await.unwrap_err();
        assert!(refused.message().contains("same taxes"), "{refused}");
    });
}

/// An advance of 11.06 has 10.05 before 10% of tax. A deduction of 11.04 and 0.01 would leave a cent
/// of tax without a base, which no invoice can deduct. The proposal avoids it, and posting refuses
/// a draft that was changed to it.
#[test]
fn a_deduction_leaves_no_cent_that_cannot_be_used() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let (tax, _) = vat(tx, t).await;
        let order = taxed_order(tx, t, true, &["100", "100"], &[tax]).await;
        let advance = invoice(tx, t, &order, "fixed", "11.06").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        let first = deducting(tx, t, &order, "11.05").await;
        let sold = goods(tx, &first).await.last().unwrap().0;
        delete(tx, &first, &[sold]).await;
        let mut rows = used(tx, &first).await;
        rows.sort_by_key(|row| row.2);
        let env = env_of(tx, t.f.company);
        let price = async |tx: &mut Transaction, item: i64, price: &str| {
            env.records("account.move.line")
                .unwrap()
                .browse([item])
                .unwrap()
                .write(
                    tx,
                    RawVals::new().set_cell("price_unit", Cell::Decimal(dec(price))),
                )
                .await
                .unwrap();
        };
        let known: Vec<Decimal> = goods(tx, &first).await.iter().map(|row| -row.1).collect();
        assert_eq!(rows.len(), 2, "{known:?}");
        price(tx, rows[0].0, "10.04").await;
        price(tx, rows[1].0, "0.01").await;
        let refused = post(tx, &first, FINAL_DAY).await.unwrap_err();
        assert!(refused.message().contains("leaves a rest"), "{refused}");
        price(tx, rows[0].0, &known[0].to_string()).await;
        price(tx, rows[1].0, &known[1].to_string()).await;
        post(tx, &first, FINAL_DAY).await.unwrap();
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &last, FINAL_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
    });
}

/// Goods that were added by hand belong to no order, so they make no room for its advance.
#[test]
fn an_advance_covers_only_goods_of_its_order() {
    traded(async |tx, t| {
        let order = order(tx, t, true, &["100"]).await;
        let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        let sold = goods(tx, &last).await.last().unwrap().0;
        let part = RawVals::new().set_cell("quantity", Cell::Decimal(dec("0.2")));
        let freight = RawVals::new()
            .set_cell("name", text("Freight"))
            .set_cell("account_id", Cell::Id(t.revenue))
            .set_cell("quantity", Cell::Decimal(Decimal::ONE))
            .set_cell("price_unit", Cell::Decimal(dec("100")));
        last.write(
            tx,
            RawVals::new().set_commands(
                "invoice_line_ids",
                [Command::update(id(sold), part), Command::create(freight)],
            ),
        )
        .await
        .unwrap();
        let refused = post(tx, &last, FINAL_DAY).await.unwrap_err();
        assert!(
            refused.message().contains("goods of its order"),
            "{refused}"
        );
    });
}

/// A deduction whose goods left the draft has nothing to cover.
#[test]
fn a_deduction_without_goods_of_its_taxes_is_refused() {
    traded(async |tx, t| {
        let (tax, _) = vat(tx, t).await;
        let order = taxed_order(tx, t, true, &["100"], &[tax]).await;
        let advance = invoice(tx, t, &order, "fixed", "33").await.unwrap();
        post(tx, &advance, ADVANCE_DAY).await.unwrap();
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        let goods: i64 = tx
            .query(
                "SELECT id::int8 FROM account_move_line WHERE move_id = $1 \
                 AND display_type = 'product' AND price_subtotal = 100",
                &[&last.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get(0);
        let line = last
            .env()
            .records("account.move.line")
            .unwrap()
            .browse([goods])
            .unwrap();
        line.write(
            tx,
            RawVals::new().set_commands("tax_ids", [Command::set([])]),
        )
        .await
        .unwrap();
        let refused = post(tx, &last, FINAL_DAY).await.unwrap_err();
        assert!(
            refused.message().contains("goods of its order"),
            "{refused}"
        );
    });
}

/// In the company currency there is one rate, and the amounts are those of one balance.
#[test]
fn two_advances_in_the_company_currency_change_no_value() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let order = order(tx, t, false, &["100"]).await;
        for date in [ADVANCE_DAY, SECOND_DAY] {
            let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
            post(tx, &advance, date).await.unwrap();
        }
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &last, DELIVERY_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(balance(tx, t.revenue).await, dec("-100"));
        assert_eq!(settlement(tx, &last).await, dec("40"));
    });
}

/// An order with a posted deduction from before this rule names no advance: it keeps one balance.
#[test]
fn an_order_from_before_keeps_its_average() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let order = order(tx, t, true, &["50", "50"]).await;
        two_advances(tx, t, &order).await;
        let first = deducting(tx, t, &order, "30").await;
        without(tx, &first, "50").await;
        post(tx, &first, DELIVERY_DAY).await.unwrap();
        // what the earlier version left behind
        tx.execute(
            "UPDATE account_move_line SET advance_move_id = NULL, \
                 balance = balance + CASE WHEN order_advance THEN 15000 ELSE -15000 END \
             WHERE move_id = $1 AND display_type = 'product'",
            &[&first.ids()[0]],
        )
        .await
        .unwrap();
        tx.invalidate_model("account.move.line", None)
            .await
            .unwrap();
        assert_eq!(balance(tx, account).await, dec("-495000"));
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        assert!(used(tx, &last).await.iter().all(|row| row.1.is_none()));
        post(tx, &last, DELIVERY_DAY).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        credit(tx, t, &last, DELIVERY_DAY).await;
        assert_eq!(balance(tx, account).await, dec("-495000"));
    });
}

/// A bank journal that can pay.
pub(super) async fn bank(tx: &mut Transaction, company: i64) -> i64 {
    let mut accounts = Vec::new();
    for (code, kind) in [("ISP101", "asset_cash"), ("ISP111", "asset_current")] {
        let vals = RawVals::new()
            .set_cell("code", text(code))
            .set_cell("name", text(code))
            .set_cell("account_type", text(kind));
        accounts.push(create(tx, company, "account.account", vals).await);
    }
    let vals = RawVals::new()
        .set_cell("name", text("Bank"))
        .set_cell("code", text("ISPB"))
        .set_cell("type", text("bank"))
        .set_cell("company_id", Cell::Id(company))
        .set_cell("default_account_id", Cell::Id(accounts[0]));
    let journal = create(tx, company, "account.journal", vals).await;
    let methods = env_of(tx, company)
        .records("account.journal")
        .unwrap()
        .browse([journal])
        .unwrap()
        .related(tx, "payment_method_line_ids")
        .await
        .unwrap();
    methods
        .write(
            tx,
            RawVals::new().set_cell("payment_account_id", Cell::Id(accounts[1])),
        )
        .await
        .unwrap();
    journal
}

/// The standard asks for the day of the payment, and the document gives the rate: the list shows
/// the advances where the two differ, also those from before the upgrade.
#[test]
fn an_advance_paid_on_another_day_is_listed() {
    const UPGRADE: &str = include_str!(
        "../../../../addons/account/migrations/1.54/post-note_advance_payment_dates.sql"
    );
    traded(async |tx, t| {
        let order = order(tx, t, true, &["100"]).await;
        let company = t.f.company;
        let bank = bank(tx, company).await;
        for (paid, listed) in [(ADVANCE_DAY, None), ((2024, 2, 5), Some((2024, 2, 5)))] {
            let advance = invoice(tx, t, &order, "fixed", "30").await.unwrap();
            post(tx, &advance, ADVANCE_DAY).await.unwrap();
            let wizard = create(
                tx,
                company,
                "account.payment.register",
                RawVals::new()
                    .set_cell("payment_date", Cell::Date(day(paid)))
                    .set_cell("journal_id", Cell::Id(bank))
                    .set_commands("invoice_ids", [Command::set([id(advance.ids()[0])])]),
            )
            .await;
            let _: Value = env_of(tx, company)
                .records("account.payment.register")
                .unwrap()
                .browse([wizard])
                .unwrap()
                .call(tx, "action_create_payments", ())
                .await
                .unwrap();
            let listed = listed.map_or(Cell::Null, |date| Cell::Date(day(date)));
            assert_eq!(advance.cell(tx, "advance_paid_date").await.unwrap(), listed);
            tx.execute("UPDATE account_move SET advance_paid_date = NULL", &[])
                .await
                .unwrap();
            tx.execute(UPGRADE, &[]).await.unwrap();
            tx.invalidate_model("account.move", None).await.unwrap();
            assert_eq!(advance.cell(tx, "advance_paid_date").await.unwrap(), listed);
        }
    });
}
