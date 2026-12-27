// SPDX-License-Identifier: MIT OR Apache-2.0
//! Goods paid in advance keep the exchange rate of the advance.

use super::advances::*;
use super::*;
use erp_fields::Date;

/// A foreign order currency whose company value changes every day.
struct Rates {
    currency: i64,
    pricelist: i64,
    today: Date,
}

impl Rates {
    /// `values[n]` is the company value of one foreign unit for entries dated `n` days from now.
    async fn new(f: &Fixture, tx: &mut Transaction, values: &[&str]) -> Self {
        let home = tx
            .query(
                "SELECT currency_id FROM res_company WHERE id=$1",
                &[&f.company],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        let mut currency = xmlid(tx, "base", "EUR").await;
        if currency == home {
            currency = xmlid(tx, "base", "USD").await;
        }
        env_of(tx, f.company)
            .records("res.currency")
            .unwrap()
            .browse([currency])
            .unwrap()
            .write(tx, RawVals::new().set_cell("active", Cell::Bool(true)))
            .await
            .unwrap();
        let today = erp_addon_base::company_calendar::business_date(tx, f.company)
            .await
            .unwrap();
        // an entry uses the last rate strictly before its date
        let rates = std::iter::once((currency, 0, "1"))
            .chain((0..).zip(values).map(|(day, value)| (home, day, *value)));
        for (of, day, rate) in rates {
            create(
                tx,
                f.company,
                "res.currency.rate",
                RawVals::new()
                    .set_cell("name", Cell::Date(Date::from_days(today.days() + day - 1)))
                    .set_cell("rate", Cell::Decimal(dec(rate)))
                    .set_cell("currency_id", Cell::Id(of))
                    .set_cell("company_id", Cell::Id(f.company)),
            )
            .await;
        }
        let pricelist = create(
            tx,
            f.company,
            "product.pricelist",
            RawVals::new()
                .set_cell("name", text("Foreign prices"))
                .set_cell("currency_id", Cell::Id(currency))
                .set_cell("company_id", Cell::Id(f.company)),
        )
        .await;
        Self {
            currency,
            pricelist,
            today,
        }
    }

    /// The rates that are published for taxes: one foreign unit is worth `values[n]` from `n` days
    /// from now on.
    async fn taxes(&self, f: &Fixture, tx: &mut Transaction, values: &[&str]) {
        let kind = xmlid(tx, "base", "rate_type_tax").await;
        for (day, value) in (0..).zip(values) {
            create(
                tx,
                f.company,
                "res.currency.rate",
                RawVals::new()
                    .set_cell("name", Cell::Date(Date::from_days(self.today.days() + day)))
                    .set_cell("inverse_rate", Cell::Decimal(dec(value)))
                    .set_cell("currency_id", Cell::Id(self.currency))
                    .set_cell("company_id", Cell::Id(f.company))
                    .set_cell("rate_type_id", Cell::Id(kind)),
            )
            .await;
        }
    }

    async fn order(
        &self,
        f: &Fixture,
        tx: &mut Transaction,
        sale: bool,
        lines: &[(i64, i64, i64, Option<i64>)],
    ) -> Records {
        let details = if sale {
            RawVals::new().set_cell("pricelist_id", Cell::Id(self.pricelist))
        } else {
            RawVals::new().set_cell("currency_id", Cell::Id(self.currency))
        };
        let order = order_of(f, tx, sale, details, lines).await;
        assert_eq!(
            order.cell(tx, "currency_id").await.unwrap(),
            Cell::Id(self.currency)
        );
        order
    }

    async fn date(&self, tx: &mut Transaction, document: &Records, day: i32) {
        let date = Cell::Date(Date::from_days(self.today.days() + day));
        document
            .write(
                tx,
                RawVals::new()
                    .set_cell("date", date.clone())
                    .set_cell("invoice_date", date),
            )
            .await
            .unwrap();
    }

    async fn post(&self, tx: &mut Transaction, document: &Records, day: i32) {
        self.date(tx, document, day).await;
        document
            .call::<(), ()>(tx, "action_post", ())
            .await
            .unwrap();
    }

    /// An advance of a fixed amount, posted `day` days from now.
    async fn advance(
        &self,
        f: &Fixture,
        tx: &mut Transaction,
        order: &Records,
        sale: bool,
        value: i64,
        day: i32,
    ) -> Records {
        let document = draft_advance(f, tx, order, sale, "fixed", value).await;
        self.post(tx, &document, day).await;
        document
    }
}

/// The company value of the goods, the deductions, the tax and the amount due of a document, with
/// the signs of a vendor bill.
async fn booked(tx: &mut Transaction, document: &Records, sale: bool) -> [Decimal; 4] {
    tx.flush().await.unwrap();
    let rows = tx
        .query(
            "SELECT COALESCE(SUM(balance) FILTER (WHERE COALESCE(price_total,0)>=0
                        AND display_type IN ('product','dimension_expense')),0),
                    COALESCE(SUM(balance) FILTER (WHERE display_type='product' AND price_total<0),0),
                    COALESCE(SUM(balance) FILTER (WHERE display_type='tax'),0),
                    COALESCE(SUM(balance) FILTER (WHERE display_type='payment_term'),0),
                    COALESCE(SUM(balance),0)
             FROM account_move_line WHERE move_id=$1",
            &[&document.ids()[0]],
        )
        .await
        .unwrap();
    assert_eq!(rows[0].get::<_, Decimal>(4), Decimal::ZERO, "balanced");
    [0, 1, 2, 3].map(|column| signed(rows[0].get(column), sale))
}

fn signed(value: Decimal, sale: bool) -> Decimal {
    if sale { -value } else { value }.normalize()
}

/// What the advance account still holds, and the exchange losses booked so far.
async fn ledger(f: &Fixture, tx: &mut Transaction, sale: bool) -> [Decimal; 2] {
    tx.flush().await.unwrap();
    let account = advance_account(tx, f.company, sale).await;
    let rows = tx
        .query(
            "SELECT COALESCE(SUM(balance) FILTER (WHERE account_id=$1),0),
                    COALESCE(SUM(balance) FILTER (WHERE account_id<>$1
                        AND display_type='advance_exchange'),0)
             FROM account_move_line WHERE company_id=$2 AND parent_state='posted'",
            &[&account, &f.company],
        )
        .await
        .unwrap();
    [0, 1].map(|column| signed(rows[0].get(column), sale))
}

async fn reversal(f: &Fixture, tx: &mut Transaction, document: &Records) -> Records {
    let action: Value = document.call(tx, "action_reverse", ()).await.unwrap();
    opened(&env_of(tx, f.company), action, "account.move")
}

/// The deductions of a draft, oldest advance first.
async fn deductions(tx: &mut Transaction, document: &Records) -> Vec<i64> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT id FROM account_move_line
         WHERE move_id=$1 AND display_type='product' AND price_total<0 ORDER BY id",
        &[&document.ids()[0]],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| row.get(0))
    .collect()
}

fn values<const N: usize>(values: [&str; N]) -> [Decimal; N] {
    values.map(dec)
}

#[test]
fn goods_paid_in_advance_keep_the_rate_of_the_advance() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "16500", "15500"]).await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            for (day, goods, due) in [(1, "1635000", "-1155000"), (2, "1565000", "-1085000")] {
                let order = rates
                    .order(&f, &mut tx, sale, &[(item, 1, 100, None)])
                    .await;
                rates.advance(&f, &mut tx, &order, sale, 30, 0).await;
                let document = regular(&f, &mut tx, &order, sale, None).await.unwrap();
                rates.post(&mut tx, &document, day).await;
                assert_eq!(
                    booked(&mut tx, &document, sale).await,
                    values([goods, "-480000", "0", due])
                );
                amount(&mut tx, &document, "amount_total", 70).await;
                assert_eq!(ledger(&f, &mut tx, sale).await, values(["0", "0"]));
            }
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn deductions_use_the_oldest_advance_first_at_its_own_rate() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "17000", "16500"]).await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let lines = [(item, 1, 50, None), (item, 1, 50, None)];
            let order = rates.order(&f, &mut tx, sale, &lines).await;
            // the second one by date is the first one by number
            let later = draft_advance(&f, &mut tx, &order, sale, "fixed", 30).await;
            rates.advance(&f, &mut tx, &order, sale, 30, 0).await;
            rates.post(&mut tx, &later, 1).await;
            for expected in [
                ["810000", "-480000", "0", "-330000"],
                ["840000", "-510000", "0", "-330000"],
            ] {
                let document = regular(&f, &mut tx, &order, sale, Some(dec("30")))
                    .await
                    .unwrap();
                let items = goods(&mut tx, &document, false).await.ids();
                if let [_, second] = items[..] {
                    change(&mut tx, &document, [Command::delete(id(second))]).await;
                }
                rates.post(&mut tx, &document, 2).await;
                assert_eq!(booked(&mut tx, &document, sale).await, values(expected));
            }
            assert_eq!(ledger(&f, &mut tx, sale).await, values(["0", "0"]));

            let order = rates.order(&f, &mut tx, sale, &lines).await;
            rates.advance(&f, &mut tx, &order, sale, 30, 0).await;
            rates.advance(&f, &mut tx, &order, sale, 30, 1).await;
            let document = regular(&f, &mut tx, &order, sale, Some(dec("45")))
                .await
                .unwrap();
            assert_eq!(deductions(&mut tx, &document).await.len(), 2);
            rates.post(&mut tx, &document, 2).await;
            assert_eq!(
                booked(&mut tx, &document, sale).await,
                values(["1642500", "-735000", "0", "-907500"])
            );
            assert_eq!(ledger(&f, &mut tx, sale).await, values(["255000", "0"]));

            // an advance that is still a draft comes last, whatever its date
            let order = rates.order(&f, &mut tx, sale, &lines).await;
            draft_advance(&f, &mut tx, &order, sale, "fixed", 30).await;
            rates.advance(&f, &mut tx, &order, sale, 30, 1).await;
            let document = regular(&f, &mut tx, &order, sale, Some(dec("30")))
                .await
                .unwrap();
            rates.post(&mut tx, &document, 2).await;
            assert_eq!(
                booked(&mut tx, &document, sale).await[1],
                dec("-510000"),
                "the posted advance"
            );
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn the_last_deduction_takes_the_rounding_rest_of_the_advance() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["0.333333", "0.5"]).await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let order = rates
                .order(&f, &mut tx, sale, &[(item, 1, 10, None); 3])
                .await;
            rates.advance(&f, &mut tx, &order, sale, 10, 0).await;
            assert_eq!(ledger(&f, &mut tx, sale).await, values(["3.33", "0"]));
            for (part, expected) in [
                ("3", ["4.5", "-1", "0", "-3.5"]),
                ("3", ["4.5", "-1", "0", "-3.5"]),
                ("4", ["4.33", "-1.33", "0", "-3"]),
            ] {
                let document = regular(&f, &mut tx, &order, sale, Some(dec(part)))
                    .await
                    .unwrap();
                let items = goods(&mut tx, &document, false).await.ids();
                let others = items[1..].iter().map(|item| Command::delete(id(*item)));
                if items.len() > 1 {
                    change(&mut tx, &document, others).await;
                }
                rates.post(&mut tx, &document, 1).await;
                assert_eq!(booked(&mut tx, &document, sale).await, values(expected));
            }
            assert_eq!(ledger(&f, &mut tx, sale).await, values(["0", "0"]));
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_credit_note_returns_the_deduction_at_the_value_it_was_released_at() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "16500", "17000"]).await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let order = rates.order(&f, &mut tx, sale, &[(item, 2, 50, None)]).await;
            rates.advance(&f, &mut tx, &order, sale, 30, 0).await;
            let document = regular(&f, &mut tx, &order, sale, None).await.unwrap();
            rates.post(&mut tx, &document, 1).await;
            let credit = reversal(&f, &mut tx, &document).await;
            rates.post(&mut tx, &credit, 2).await;
            assert_eq!(
                booked(&mut tx, &credit, sale).await,
                values(["-1670000", "480000", "0", "1190000"])
            );
            assert_eq!(ledger(&f, &mut tx, sale).await, values(["480000", "0"]));

            // billed again, then credited for one of two units and a third of the deduction
            let document = regular(&f, &mut tx, &order, sale, None).await.unwrap();
            rates.post(&mut tx, &document, 1).await;
            assert_eq!(
                booked(&mut tx, &document, sale).await,
                values(["1635000", "-480000", "0", "-1155000"])
            );
            let credit = reversal(&f, &mut tx, &document).await;
            let unit = goods(&mut tx, &credit, false).await.ids()[0];
            let part = deductions(&mut tx, &credit).await[0];
            let one = RawVals::new().set_cell("quantity", Cell::Decimal(Decimal::ONE));
            let ten = RawVals::new().set_cell("price_unit", Cell::Decimal(Decimal::TEN));
            let edits = [
                Command::update(id(unit), one),
                Command::update(id(part), ten),
            ];
            change(&mut tx, &credit, edits).await;
            rates.post(&mut tx, &credit, 2).await;
            assert_eq!(
                booked(&mut tx, &credit, sale).await,
                values(["-840000", "160000", "0", "680000"])
            );
            let document = regular(&f, &mut tx, &order, sale, None).await.unwrap();
            rates.post(&mut tx, &document, 1).await;
            assert_eq!(
                booked(&mut tx, &document, sale).await,
                values(["820000", "-160000", "0", "-660000"])
            );
            assert_eq!(ledger(&f, &mut tx, sale).await, values(["0", "0"]));
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn an_advance_given_back_has_an_exchange_result_on_its_own_value() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "17000", "16500"]).await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let order = rates
                .order(&f, &mut tx, sale, &[(item, 1, 100, None)])
                .await;
            rates.advance(&f, &mut tx, &order, sale, 30, 0).await;
            let second = rates.advance(&f, &mut tx, &order, sale, 30, 1).await;
            let credit = reversal(&f, &mut tx, &second).await;
            rates.post(&mut tx, &credit, 2).await;
            // 510,000 booked, 495,000 on the credit note
            assert_eq!(ledger(&f, &mut tx, sale).await, values(["480000", "15000"]));

            let cancel = if sale {
                "action_cancel"
            } else {
                "button_cancel"
            };
            order
                .with_context([("advance_disposition", Value::str("refund"))])
                .call::<(), ()>(&mut tx, cancel, ())
                .await
                .unwrap();
            tx.flush().await.unwrap();
            let kind = if sale { "out_refund" } else { "in_refund" };
            let rows = tx
                .query(
                    "SELECT id FROM account_move WHERE state='draft' AND move_type=$1
                     AND company_id=$2",
                    &[&kind, &f.company],
                )
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            let refund = env_of(&tx, f.company)
                .records("account.move")
                .unwrap()
                .browse([rows[0].get::<_, i64>(0)])
                .unwrap();
            rates.post(&mut tx, &refund, 2).await;
            assert_eq!(ledger(&f, &mut tx, sale).await, values(["0", "0"]));
        }
        tx.rollback().await.unwrap();
    });
}

/// Book a posted document as before: all items at the `rate` of the document, and the difference
/// with the `average` rate of the advances in an extra pair.
async fn old_rule(tx: &mut Transaction, document: &Records, rate: i64, average: i64) {
    let document = document.ids()[0];
    let [rate, average] = [rate, average].map(Decimal::from);
    tx.execute(
        "UPDATE account_move_line SET balance=amount_currency*$2
         WHERE move_id=$1 AND display_type='product'",
        &[&document, &rate],
    )
    .await
    .unwrap();
    tx.execute(
        "INSERT INTO account_move_line (move_id,company_id,journal_id,date,parent_state,
            account_id,name,sequence,display_type,currency_id,amount_currency,balance,
            is_storno,quantity,advance_exchange_source_id)
         SELECT l.move_id,l.company_id,l.journal_id,l.date,l.parent_state,x.account,
            'Advance exchange difference',l.sequence,'advance_exchange',l.currency_id,0,
            x.part*l.amount_currency*($2::numeric-$3),false,0,l.id
         FROM account_move_line l JOIN res_company c ON c.id=l.company_id
         CROSS JOIN LATERAL (VALUES (l.account_id,1),
            (c.expense_currency_exchange_account_id,-1)) x(account,part)
         WHERE l.move_id=$1 AND l.display_type='product' AND l.price_total<0",
        &[&document, &average, &rate],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.move.line", None)
        .await
        .unwrap();
}

/// Bill one of the lines left on an order of equal lines, and deduct `part`.
async fn bill_one(
    f: &Fixture,
    tx: &mut Transaction,
    order: &Records,
    sale: bool,
    part: &str,
) -> Records {
    let document = regular(f, tx, order, sale, Some(dec(part))).await.unwrap();
    let items = goods(tx, &document, false).await.ids();
    if items.len() > 1 {
        let others = items[1..].iter().map(|item| Command::delete(id(*item)));
        change(tx, &document, others).await;
    }
    document
}

#[test]
fn a_document_of_the_old_rule_is_credited_at_the_rate_of_the_credit_note() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "16500", "17000"]).await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let order = rates
                .order(&f, &mut tx, sale, &[(item, 1, 100, None)])
                .await;
            rates.advance(&f, &mut tx, &order, sale, 30, 0).await;
            let document = regular(&f, &mut tx, &order, sale, None).await.unwrap();
            rates.post(&mut tx, &document, 1).await;
            old_rule(&mut tx, &document, 16_500, 16_000).await;
            assert_eq!(ledger(&f, &mut tx, sale).await[0], Decimal::ZERO);
            let credit = reversal(&f, &mut tx, &document).await;
            rates.post(&mut tx, &credit, 2).await;
            assert_eq!(
                booked(&mut tx, &credit, sale).await,
                values(["-1700000", "510000", "0", "1190000"])
            );
            // what came back has its new value from here on
            let document = regular(&f, &mut tx, &order, sale, None).await.unwrap();
            rates.post(&mut tx, &document, 1).await;
            assert_eq!(booked(&mut tx, &document, sale).await[1], dec("-510000"));
            assert_eq!(ledger(&f, &mut tx, sale).await[0], Decimal::ZERO);
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn an_order_with_a_deduction_of_the_old_rule_keeps_its_average() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "17000", "16600"]).await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let lines = [(item, 1, 50, None); 3];
            let order = rates.order(&f, &mut tx, sale, &lines).await;
            rates.advance(&f, &mut tx, &order, sale, 30, 0).await;
            rates.advance(&f, &mut tx, &order, sale, 30, 1).await;
            // the old rule took 15 from both advances, at 16,500
            let old = bill_one(&f, &mut tx, &order, sale, "45").await;
            let first = deductions(&mut tx, &old).await[0];
            let half = RawVals::new().set_cell("price_unit", Cell::Decimal(dec("15")));
            change(&mut tx, &old, [Command::update(id(first), half)]).await;
            rates.post(&mut tx, &old, 2).await;
            old_rule(&mut tx, &old, 16_600, 16_500).await;
            assert_eq!(ledger(&f, &mut tx, sale).await[0], dec("495000"));
            for _ in 0..2 {
                let document = bill_one(&f, &mut tx, &order, sale, "15").await;
                rates.post(&mut tx, &document, 2).await;
                assert_eq!(booked(&mut tx, &document, sale).await[1], dec("-247500"));
            }
            assert_eq!(ledger(&f, &mut tx, sale).await[0], Decimal::ZERO);
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn the_last_deduction_clears_what_an_advance_credited_at_the_average_left() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "17000", "16500"]).await;
        let lines = [(f.desk, 1, 50, None); 2];
        let order = rates.order(&f, &mut tx, true, &lines).await;
        rates.advance(&f, &mut tx, &order, true, 30, 0).await;
        let second = rates.advance(&f, &mut tx, &order, true, 30, 1).await;
        let credit = reversal(&f, &mut tx, &second).await;
        rates.post(&mut tx, &credit, 2).await;
        // the old rule gave it back at the average, here the rate of the credit note
        tx.execute(
            "DELETE FROM account_move_line WHERE move_id=$1 AND display_type='advance_exchange'",
            &[&credit.ids()[0]],
        )
        .await
        .unwrap();
        tx.invalidate_model("account.move.line", None)
            .await
            .unwrap();
        assert_eq!(ledger(&f, &mut tx, true).await, values(["495000", "0"]));
        for expected in ["-240000", "-255000"] {
            let document = bill_one(&f, &mut tx, &order, true, "15").await;
            rates.post(&mut tx, &document, 2).await;
            assert_eq!(booked(&mut tx, &document, true).await[1], dec(expected));
        }
        assert_eq!(ledger(&f, &mut tx, true).await, values(["0", "0"]));
        tx.rollback().await.unwrap();
    });
}

#[test]
fn documents_posted_together_use_the_oldest_advance_first() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "17000", "16500"]).await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let lines = [(item, 1, 50, None); 2];
            let order = rates.order(&f, &mut tx, sale, &lines).await;
            let mut documents = Vec::new();
            for day in [1, 0] {
                let advance = draft_advance(&f, &mut tx, &order, sale, "fixed", 30).await;
                rates.date(&mut tx, &advance, day).await;
                documents.push(advance);
            }
            for part in ["45", "15"] {
                let document = bill_one(&f, &mut tx, &order, sale, part).await;
                rates.date(&mut tx, &document, 2).await;
                documents.push(document);
            }
            documents[0]
                .browse(documents.iter().map(|document| document.ids()[0]))
                .unwrap()
                .call::<(), ()>(&mut tx, "action_post", ())
                .await
                .unwrap();
            for (document, expected) in documents[2..].iter().zip(["-735000", "-255000"]) {
                assert_eq!(booked(&mut tx, document, sale).await[1], dec(expected));
            }
            assert_eq!(ledger(&f, &mut tx, sale).await, values(["0", "0"]));
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_deduction_that_lost_its_advance_cannot_be_posted() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "17000", "16500"]).await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            for foreign in [true, false] {
                let lines = [(item, 1, 100, None)];
                let order = if foreign {
                    rates.order(&f, &mut tx, sale, &lines).await
                } else {
                    order_of(&f, &mut tx, sale, RawVals::new(), &lines).await
                };
                let first = draft_advance(&f, &mut tx, &order, sale, "fixed", 30).await;
                let second = draft_advance(&f, &mut tx, &order, sale, "fixed", 30).await;
                let document = regular(&f, &mut tx, &order, sale, Some(dec("45")))
                    .await
                    .unwrap();
                second.unlink(&mut tx).await.unwrap();
                rates.post(&mut tx, &first, 0).await;
                rates.advance(&f, &mut tx, &order, sale, 30, 1).await;
                rates.date(&mut tx, &document, 2).await;
                let refused = tx
                    .savepoint(async |tx| document.call::<(), ()>(tx, "action_post", ()).await)
                    .await
                    .unwrap_err();
                assert!(
                    refused.message().contains("create it again from the order"),
                    "{refused}"
                );
                document
                    .call::<(), ()>(&mut tx, "button_cancel", ())
                    .await
                    .unwrap();
                let document = regular(&f, &mut tx, &order, sale, None).await.unwrap();
                rates.post(&mut tx, &document, 2).await;
                assert_eq!(ledger(&f, &mut tx, sale).await, values(["0", "0"]));
            }
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_purchase_order_without_known_sources_stays_one_pool() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "17000", "16500", "15000"]).await;
        let lines = [(f.service, 1, 50, None), (f.service, 1, 50, None)];
        let order = rates.order(&f, &mut tx, false, &lines).await;
        rates.advance(&f, &mut tx, &order, false, 30, 0).await;
        rates.advance(&f, &mut tx, &order, false, 30, 1).await;
        tx.execute(
            "UPDATE purchase_deposit_item SET source_item_id=NULL
             WHERE id=(SELECT MIN(id) FROM purchase_deposit_item WHERE order_id=$1)",
            &[&order.ids()[0]],
        )
        .await
        .unwrap();
        tx.invalidate_model("purchase.deposit.item", None)
            .await
            .unwrap();
        let first = regular(&f, &mut tx, &order, false, Some(dec("30")))
            .await
            .unwrap();
        let second = goods(&mut tx, &first, false).await.ids()[1];
        change(&mut tx, &first, [Command::delete(id(second))]).await;
        rates.post(&mut tx, &first, 3).await;
        assert_eq!(booked(&mut tx, &first, false).await[1], dec("-495000"));
        rates.advance(&f, &mut tx, &order, false, 10, 2).await;
        let last = regular(&f, &mut tx, &order, false, None).await.unwrap();
        rates.post(&mut tx, &last, 3).await;
        assert_eq!(
            booked(&mut tx, &last, false).await,
            values(["810000", "-660000", "0", "-150000"])
        );
        assert_eq!(ledger(&f, &mut tx, false).await, values(["0", "0"]));
        tx.rollback().await.unwrap();
    });
}

/// An account for the tax alone.
pub(super) async fn tax_account(f: &Fixture, tx: &mut Transaction, code: &str) -> i64 {
    create(
        tx,
        f.company,
        "account.account",
        RawVals::new()
            .set_cell("code", text(code))
            .set_cell("name", text(code))
            .set_cell("account_type", text("liability_current")),
    )
    .await
}

#[test]
fn goods_take_the_rate_of_the_advance_with_their_own_taxes() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "16500"]).await;
        let account = tax_account(&f, &mut tx, "ISP231").await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let tax = vat(&mut tx, f.company, sale, account).await;
            let lines = [(item, 1, 100, Some(tax)), (item, 1, 90, None)];
            let order = rates.order(&f, &mut tx, sale, &lines).await;
            // 50 and its tax of 5, and 45 without tax
            rates.advance(&f, &mut tx, &order, sale, 100, 0).await;
            let document = regular(&f, &mut tx, &order, sale, None).await.unwrap();
            rates.post(&mut tx, &document, 1).await;
            for (taxed, expected) in [(true, "1625000"), (false, "1462500")] {
                let items = goods(&mut tx, &document, taxed).await;
                let Cell::Decimal(balance) = items.cell(&mut tx, "balance").await.unwrap() else {
                    panic!("a journal item has a balance");
                };
                assert_eq!(signed(balance, sale), dec(expected));
            }
            assert_eq!(
                booked(&mut tx, &document, sale).await,
                values(["3087500", "-1520000", "82500", "-1650000"])
            );
            assert_eq!(ledger(&f, &mut tx, sale).await, values(["0", "0"]));
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_tax_at_its_own_rate_leaves_the_goods_at_the_rate_of_the_advance() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "16500"]).await;
        rates.taxes(&f, &mut tx, &["16100", "16300"]).await;
        let account = tax_account(&f, &mut tx, "ISP251").await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let tax = vat(&mut tx, f.company, sale, account).await;
            env_of(&tx, f.company)
                .records("account.tax")
                .unwrap()
                .browse([tax])
                .unwrap()
                .write(
                    &mut tx,
                    RawVals::new().set_cell("exchange_rate", text("tax")),
                )
                .await
                .unwrap();
            let lines = [(item, 1, 1000, Some(tax))];
            let order = rates.order(&f, &mut tx, sale, &lines).await;
            // 300 and its tax of 30; the entries balance with the exchange result of the tax
            let advance = rates.advance(&f, &mut tx, &order, sale, 330, 0).await;
            assert_eq!(
                booked(&mut tx, &advance, sale).await,
                values(["4800000", "0", "483000", "-5280000"])
            );
            // 300 at 16,000 and 700 at 16,500, with the tax of the 700 at 16,300
            let document = regular(&f, &mut tx, &order, sale, None).await.unwrap();
            rates.post(&mut tx, &document, 1).await;
            assert_eq!(
                booked(&mut tx, &document, sale).await,
                values(["16350000", "-4800000", "1141000", "-12705000"])
            );
            assert_eq!(ledger(&f, &mut tx, sale).await, values(["0", "0"]));
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn goods_of_another_order_on_the_same_invoice_keep_its_rate() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "16500"]).await;
        let order = rates
            .order(&f, &mut tx, true, &[(f.desk, 1, 100, None)])
            .await;
        rates.advance(&f, &mut tx, &order, true, 30, 0).await;
        let other = rates
            .order(&f, &mut tx, true, &[(f.desk, 1, 100, None)])
            .await;
        let line = other.related(&mut tx, "order_line").await.unwrap();
        let unit = line.cell(&mut tx, "product_uom_id").await.unwrap();
        let document = regular(&f, &mut tx, &order, true, None).await.unwrap();
        change(
            &mut tx,
            &document,
            [Command::create(
                RawVals::new()
                    .set_cell("product_id", Cell::Id(f.desk))
                    .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                    .set_cell("price_unit", Cell::Decimal(Decimal::from(100)))
                    .set_cell("product_uom_id", unit)
                    .set_cell("sale_line_id", Cell::Id(line.ids()[0])),
            )],
        )
        .await;
        rates.post(&mut tx, &document, 1).await;
        let mut balances = Vec::new();
        let items = goods(&mut tx, &document, false).await;
        for item in items.ids() {
            let item = items.browse([item]).unwrap();
            balances.push(item.cell(&mut tx, "balance").await.unwrap());
        }
        assert_eq!(
            balances,
            [-1_635_000, -1_650_000].map(|value| Cell::Decimal(Decimal::from(value)))
        );
        tx.rollback().await.unwrap();
    });
}

#[test]
fn posting_again_after_a_failure_books_the_same_entry_once() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "16500"]).await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let order = rates
                .order(&f, &mut tx, sale, &[(item, 1, 100, None)])
                .await;
            rates.advance(&f, &mut tx, &order, sale, 30, 0).await;
            let document = regular(&f, &mut tx, &order, sale, None).await.unwrap();
            rates.date(&mut tx, &document, 1).await;
            let before = booked(&mut tx, &document, sale).await;
            let stopped: erp_sdk::Result<()> = tx
                .savepoint(async |tx| {
                    document.call::<(), ()>(tx, "action_post", ()).await?;
                    Err(erp_sdk::Error::user("The connection was lost."))
                })
                .await;
            assert_eq!(stopped.unwrap_err().message(), "The connection was lost.");
            assert_eq!(booked(&mut tx, &document, sale).await, before);
            rates.post(&mut tx, &document, 1).await;
            assert_eq!(
                booked(&mut tx, &document, sale).await,
                values(["1635000", "-480000", "0", "-1155000"])
            );
            assert!(
                document
                    .call::<(), ()>(&mut tx, "action_post", ())
                    .await
                    .is_err()
            );
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_foreign_advance_needs_taxes_with_their_own_account() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "16500"]).await;
        let own = tax_account(&f, &mut tx, "ISP232").await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let account = advance_account(&mut tx, f.company, sale).await;
            let tax = vat(&mut tx, f.company, sale, own).await;
            let mut drafted = None;
            for (used, accepted) in [(Some(own), true), (Some(account), false), (None, false)] {
                tx.execute(
                    "UPDATE account_tax_repartition_line SET account_id=$1
                     WHERE tax_id=$2 AND repartition_type='tax' AND document_type='refund'",
                    &[&used, &tax],
                )
                .await
                .unwrap();
                tx.invalidate_model("account.tax.repartition.line", None)
                    .await
                    .unwrap();
                let lines = [(item, 1, 100, Some(tax))];
                let order = rates.order(&f, &mut tx, sale, &lines).await;
                let wizard = request(&mut tx, f.company, &order, sale, "fixed", 11).await;
                let result: erp_sdk::Result<Value> = tx
                    .savepoint(async |tx| wizard.call(tx, create_method(sale), ()).await)
                    .await;
                match result {
                    Ok(action) => {
                        assert!(accepted);
                        drafted = Some(opened(&env_of(&tx, f.company), action, "account.move"));
                    }
                    Err(error) => {
                        assert!(!accepted, "{error}");
                        assert!(error.message().contains("Advance tax 10%"), "{error}");
                    }
                }
                // in the company currency nothing changes
                let order = order_of(&f, &mut tx, sale, RawVals::new(), &lines).await;
                draft_advance(&f, &mut tx, &order, sale, "fixed", 11).await;
            }
            // the tax has no account of its own any more
            let error = drafted
                .unwrap()
                .call::<(), ()>(&mut tx, "action_post", ())
                .await
                .unwrap_err();
            assert!(error.message().contains("Advance tax 10%"), "{error}");
        }
        tx.rollback().await.unwrap();
    });
}

async fn set_company(f: &Fixture, tx: &mut Transaction, vals: RawVals) {
    env_of(tx, f.company)
        .records("res.company")
        .unwrap()
        .browse([f.company])
        .unwrap()
        .write(tx, vals)
        .await
        .unwrap();
}

#[test]
fn an_unedited_credit_note_of_an_allocated_bill_keeps_the_original_values() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "16500", "17000"]).await;
        let native = RawVals::new().set_cell("native_bill_dimensions", Cell::Bool(true));
        set_company(&f, &mut tx, native).await;
        let plan = create(
            &mut tx,
            f.company,
            "account.analytic.plan",
            RawVals::new().set_cell("name", text("Departments")),
        )
        .await;
        let center = create(
            &mut tx,
            f.company,
            "account.analytic.account",
            RawVals::new()
                .set_cell("name", text("Workshop"))
                .set_cell("plan_id", Cell::Id(plan))
                .set_cell("company_id", Cell::Id(f.company)),
        )
        .await;
        // with an advance for a part, and for everything so that nothing is due
        for (paid, booking, given_back) in [
            (
                30,
                ["1635000", "-480000", "0", "-1155000"],
                ["-1635000", "480000", "0", "1155000"],
            ),
            (
                100,
                ["1600000", "-1600000", "0", "0"],
                ["-1600000", "1600000", "0", "0"],
            ),
        ] {
            let lines = [(f.service, 1, 100, None)];
            let order = rates.order(&f, &mut tx, false, &lines).await;
            rates.advance(&f, &mut tx, &order, false, paid, 0).await;
            let bill = regular(&f, &mut tx, &order, false, None).await.unwrap();
            let item = goods(&mut tx, &bill, false).await.ids()[0];
            let allocated = RawVals::new().set_cell("analytic_account_id", Cell::Id(center));
            change(&mut tx, &bill, [Command::update(id(item), allocated)]).await;
            let before = ledger(&f, &mut tx, false).await;
            rates.post(&mut tx, &bill, 1).await;
            assert_eq!(booked(&mut tx, &bill, false).await, values(booking));
            let credit = reversal(&f, &mut tx, &bill).await;
            rates.post(&mut tx, &credit, 2).await;
            assert_eq!(booked(&mut tx, &credit, false).await, values(given_back));
            assert_eq!(ledger(&f, &mut tx, false).await, before);
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_deferred_service_is_spread_at_the_value_with_the_advance() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let rates = Rates::new(&f, &mut tx, &["16000", "16500"]).await;
        let journal = create(
            &mut tx,
            f.company,
            "account.journal",
            RawVals::new()
                .set_cell("name", text("Deferrals"))
                .set_cell("code", text("ISPD"))
                .set_cell("type", text("general"))
                .set_cell("company_id", Cell::Id(f.company)),
        )
        .await;
        let deferred = tax_account(&f, &mut tx, "ISP241").await;
        set_company(
            &f,
            &mut tx,
            RawVals::new()
                .set_cell("deferral_from_lines", Cell::Bool(true))
                .set_cell("deferral_start", text("automatic"))
                .set_cell("deferral_method", text("daily"))
                .set_cell("revenue_accrual_account_id", Cell::Id(deferred))
                .set_cell("expense_accrual_account_id", Cell::Id(deferred))
                .set_cell("automatic_entry_default_journal_id", Cell::Id(journal)),
        )
        .await;
        for (sale, item) in [(true, f.desk), (false, f.service)] {
            let order = rates
                .order(&f, &mut tx, sale, &[(item, 1, 100, None)])
                .await;
            rates.advance(&f, &mut tx, &order, sale, 30, 0).await;
            let document = regular(&f, &mut tx, &order, sale, None).await.unwrap();
            let item = goods(&mut tx, &document, false).await.ids()[0];
            let day = |offset| Cell::Date(Date::from_days(rates.today.days() + offset));
            let period = RawVals::new()
                .set_cell("service_start_date", day(1))
                .set_cell("service_end_date", day(100));
            change(&mut tx, &document, [Command::update(id(item), period)]).await;
            rates.post(&mut tx, &document, 1).await;
            tx.flush().await.unwrap();
            let rows = tx
                .query(
                    "SELECT total_amount FROM account_recurring_entry WHERE origin_move_id=$1",
                    &[&document.ids()[0]],
                )
                .await
                .unwrap();
            assert_eq!(rows.len(), 1);
            assert_eq!(rows[0].get::<_, Decimal>(0), dec("1635000"));
        }
        tx.rollback().await.unwrap();
    });
}

/// The advance named by each item of the purchase orders, by order.
async fn sources(tx: &mut Transaction) -> std::collections::BTreeMap<i64, Vec<Option<i64>>> {
    let mut found = std::collections::BTreeMap::<_, Vec<_>>::new();
    for row in tx
        .query(
            "SELECT order_id, source_item_id FROM purchase_deposit_item ORDER BY id",
            &[],
        )
        .await
        .unwrap()
    {
        found.entry(row.get(0)).or_default().push(row.get(1));
    }
    found
}

#[test]
fn an_upgrade_names_the_advance_only_where_it_is_certain() {
    run(async {
        let f = setup().await;
        let mut tx = erp_testkit::begin_audited_fixture(&f.installed, SUPERUSER_ID)
            .await
            .unwrap();
        let lines = [(f.service, 1, 100, None)];
        let mut orders = Vec::new();
        for advances in [1, 1, 2, 2] {
            let order = order_of(&f, &mut tx, false, RawVals::new(), &lines).await;
            let mut paid = Vec::new();
            for _ in 0..advances {
                let advance = draft_advance(&f, &mut tx, &order, false, "fixed", 30).await;
                advance
                    .call::<(), ()>(&mut tx, "action_post", ())
                    .await
                    .unwrap();
                paid.push(advance);
            }
            orders.push((order, paid));
        }
        // one advance used, one given back, two not used yet, two used
        for used in [0, 3] {
            regular(&f, &mut tx, &orders[used].0, false, Some(dec("30")))
                .await
                .unwrap();
        }
        reversal(&f, &mut tx, &orders[1].1[0]).await;
        tx.flush().await.unwrap();
        let mut expected = sources(&mut tx).await;
        assert_eq!(expected.len(), 4);
        assert!(expected.values().flatten().all(Option::is_some));
        for used in [0, 1] {
            let items = &expected[&orders[used].0.ids()[0]];
            assert_eq!(items.len(), 2);
            assert_eq!(items[0], items[1]);
        }
        expected.insert(orders[3].0.ids()[0], vec![None; 3]);
        tx.execute("UPDATE purchase_deposit_item SET source_item_id=NULL", &[])
            .await
            .unwrap();
        drop(orders);
        tx.commit().await.unwrap();
        drop(tx);
        let Fixture { db, installed, .. } = f;
        drop(installed);
        for _ in 0..2 {
            let client = db.pool().get().await.unwrap();
            client
                .execute(
                    "UPDATE ir_module_module SET latest_version='1.21.1' WHERE name='purchase'",
                    &[],
                )
                .await
                .unwrap();
            drop(client);
            let system = system_for_pool(db.pool().clone());
            let upgraded = Box::pin(system.button_immediate_upgrade(
                &system.system_env(Context::new()),
                &[ModuleName::new("purchase").unwrap()],
            ))
            .await
            .unwrap();
            assert!(upgraded.post_commit.is_clean());
            let mut tx = upgraded.orm.begin(SUPERUSER_ID).await.unwrap();
            assert_eq!(sources(&mut tx).await, expected);
        }
    });
}
