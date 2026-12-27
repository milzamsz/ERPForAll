// SPDX-License-Identifier: MIT OR Apache-2.0
//! Unit tests of the pairing and the payment status (`reconcile::plan`).
#![allow(clippy::unwrap_used, reason = "tests")]
use super::*;

fn d(v: &str) -> Decimal {
    v.parse().unwrap()
}

fn open(id: i64, residual: &str, day: u32, partner: Option<i64>) -> Open {
    Open {
        id,
        residual: d(residual),
        foreign: None,
        date: Date::from_ymd(2024, 1, day).unwrap(),
        due: Date::from_ymd(2024, 1, day).unwrap(),
        amount_currency: d(residual),
        balance: d(residual),
        partner,
    }
}

/// An item in a foreign currency: `foreign` is worth `residual` in the books.
fn abroad(id: i64, foreign: &str, residual: &str, day: u32) -> Open {
    Open {
        foreign: Some(d(foreign)),
        amount_currency: d(foreign),
        ..open(id, residual, day, None)
    }
}

fn p(debit: i64, credit: i64, amount: &str) -> Pair {
    exchanged(debit, credit, amount, amount, amount, "0")
}

fn exchanged(
    debit: i64,
    credit: i64,
    amount: &str,
    debit_currency: &str,
    credit_currency: &str,
    exchange: &str,
) -> Pair {
    Pair {
        debit,
        credit,
        amount: d(amount),
        debit_currency: d(debit_currency),
        credit_currency: d(credit_currency),
        exchange: d(exchange),
    }
}

fn pair(items: Vec<Open>) -> Vec<Pair> {
    super::pair(items, &Rates::default()).unwrap()
}

/// Whole company units, foreign cents, and the value of item 1 on day 9.
fn pair_abroad(items: Vec<Open>, worth: Option<&str>) -> Vec<Pair> {
    let rates = Rates {
        company: Increment::unit(),
        foreign: Increment::new(d("0.01")).unwrap(),
        values: worth
            .map(|worth| ((1, Date::from_ymd(2024, 1, 9).unwrap()), d(worth)))
            .into_iter()
            .collect(),
    };
    super::pair(items, &rates).unwrap()
}

#[test]
fn a_smaller_credit_settles_part_of_the_debit() {
    let pairs = pair(vec![open(1, "1000", 1, None), open(2, "-300", 2, None)]);
    assert_eq!(pairs, vec![p(1, 2, "300")]);
}

#[test]
fn a_batch_is_matched_in_date_order_until_it_offsets() {
    let pairs = pair(vec![
        open(1, "1000", 1, None),
        open(2, "-300", 1, None),
        open(3, "-400", 1, None),
        open(4, "-500", 1, None),
        open(5, "200", 1, None),
    ]);
    // same date: amount order puts the credits -500, -400, -300 and the debits 200, 1000
    assert_eq!(
        pairs,
        vec![
            p(5, 4, "200"),
            p(1, 4, "300"),
            p(1, 3, "400"),
            p(1, 2, "300")
        ]
    );
    let total: Decimal = pairs.iter().map(|p| p.amount).sum();
    assert_eq!(total, d("1200"));
}

#[test]
fn several_partners_are_matched_partner_by_partner() {
    let pairs = pair(vec![
        open(1, "100", 1, Some(7)),
        open(2, "100", 2, Some(3)),
        open(3, "-100", 3, Some(7)),
        open(4, "-100", 4, Some(3)),
    ]);
    assert_eq!(pairs, vec![p(2, 4, "100"), p(1, 3, "100")]);
}

#[test]
fn settled_items_are_left_out() {
    assert!(pair(vec![open(1, "0", 1, None), open(2, "-5", 1, None)]).is_empty());
}

#[test]
fn foreign_items_offset_in_their_currency_and_leave_the_rate_difference() {
    let invoice = || abroad(1, "1000", "15625000", 1);
    assert_eq!(
        pair_abroad(vec![invoice(), abroad(2, "-1000", "-16000000", 2)], None),
        vec![exchanged(1, 2, "15625000", "1000", "1000", "-375000")]
    );
    // each of two payments takes its share of the invoice, the last one what is left of it
    assert_eq!(
        pair_abroad(
            vec![
                invoice(),
                abroad(2, "-333.33", "-5333280", 2),
                abroad(3, "-666.67", "-10000050", 3),
            ],
            None
        ),
        vec![
            exchanged(1, 2, "5208281", "333.33", "333.33", "-124999"),
            exchanged(1, 3, "10000050", "666.67", "666.67", "416669"),
        ]
    );
}

#[test]
fn a_company_currency_item_pays_what_it_is_worth_on_its_day() {
    let invoice = || abroad(1, "1000", "16000000", 1);
    let worth = Some("15500000");
    assert_eq!(
        pair_abroad(vec![invoice(), open(2, "-15500000", 9, None)], worth),
        vec![exchanged(1, 2, "15500000", "1000", "15500000", "500000")]
    );
    assert_eq!(
        pair_abroad(vec![invoice(), open(2, "-7750000", 9, None)], worth),
        vec![exchanged(1, 2, "7750000", "500", "7750000", "250000")]
    );
    // more than the invoice is worth: the rest stays with the payer
    assert_eq!(
        pair_abroad(vec![invoice(), open(2, "-15600000", 9, None)], worth),
        vec![exchanged(1, 2, "15500000", "1000", "15500000", "500000")]
    );
    // the booked amount closes the invoice, and an earlier item knows no later rate
    for day in [1, 9] {
        assert_eq!(
            pair_abroad(vec![invoice(), open(2, "-16000000", day, None)], worth),
            vec![exchanged(1, 2, "16000000", "1000", "16000000", "0")]
        );
    }
    assert_eq!(
        pair_abroad(vec![invoice(), open(2, "-8000000", 1, None)], worth),
        vec![exchanged(1, 2, "8000000", "500", "8000000", "0")]
    );
    // so does the booked amount of an invoice in two instalments
    assert_eq!(
        pair_abroad(
            vec![
                abroad(1, "500", "8000000", 1),
                abroad(3, "500", "8000000", 2),
                open(2, "-16000000", 9, None),
            ],
            Some("7750000")
        ),
        vec![
            exchanged(1, 2, "8000000", "500", "8000000", "0"),
            exchanged(3, 2, "8000000", "500", "8000000", "0"),
        ]
    );
}

#[test]
fn an_item_without_a_foreign_amount_settles_what_the_books_still_hold() {
    let rest = || abroad(1, "31.25", "500000", 1);
    assert_eq!(
        pair_abroad(vec![rest(), abroad(2, "0", "-500000", 2)], None),
        vec![exchanged(1, 2, "500000", "31.25", "0", "0")]
    );
    // open in the foreign currency only: it never takes a company amount for nothing
    assert!(
        pair_abroad(
            vec![abroad(1, "0.01", "0", 1), open(2, "-5", 1, None)],
            None
        )
        .is_empty()
    );
    // an item in that currency settles it, though the books have nothing left of it
    assert_eq!(
        pair_abroad(
            vec![abroad(1, "0.01", "0", 1), abroad(2, "-0.01", "0", 2)],
            None
        ),
        vec![exchanged(1, 2, "0", "0.01", "0.01", "0")]
    );
}

fn matched(types: &[&str], has_payment: bool) -> Settlement {
    Settlement {
        counterpart_types: types.iter().map(|t| (*t).to_owned()).collect(),
        has_payment,
    }
}

#[test]
fn the_status_follows_the_residual_and_the_counterparts() {
    assert_eq!(
        payment_state("out_invoice", false, &matched(&[], false)),
        "not_paid"
    );
    assert_eq!(
        payment_state("out_invoice", false, &matched(&["entry"], true)),
        "partial"
    );
    assert_eq!(
        payment_state("out_invoice", true, &matched(&["entry"], true)),
        "paid"
    );
    assert_eq!(
        payment_state("out_invoice", true, &matched(&["out_refund"], false)),
        "reversed"
    );
    assert_eq!(
        payment_state(
            "out_invoice",
            true,
            &matched(&["out_refund", "entry"], false)
        ),
        "reversed"
    );
    assert_eq!(
        payment_state("out_invoice", true, &matched(&["entry"], false)),
        "paid"
    );
    assert_eq!(
        payment_state("in_invoice", true, &matched(&["in_refund"], false)),
        "reversed"
    );
    assert_eq!(
        payment_state("in_refund", true, &matched(&["entry"], false)),
        "reversed"
    );
    assert_eq!(
        payment_state("out_invoice", true, &matched(&[], false)),
        "paid"
    );
}
