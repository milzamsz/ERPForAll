// SPDX-License-Identifier: MIT OR Apache-2.0
//! The payment status of one purchase order from its posted vendor documents. Pure: the reads
//! happen in [`crate::order`], so every rule here is checked without a database.
//!
//! Precedence, first match wins: no document; over paid (the vendor owes us); reversed (nothing
//! due and every bill was cancelled by a credit note); blocked (a document is blocked for
//! payment); settled (nothing due; "in payment" when a bill is waiting for its payment to post);
//! partially paid (something paid, something due); not paid.
//!
//! A document in the paid, in-payment or reversed state counts as settled whatever its residual.

use erp_sdk::prelude::*;

/// Payment states that settle a document whatever its residual.
const SETTLED: [&str; 3] = ["paid", "in_payment", "reversed"];

/// Whether a posted vendor document is a bill or a credit note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `in_invoice`.
    Bill,
    /// `in_refund`.
    Refund,
}

/// One posted vendor document of an order, in the order's currency.
#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    /// Bill or credit note.
    pub kind: Kind,
    /// The accounting payment state of the document (`not_paid`, `partial`, `paid`, ...).
    pub payment_state: String,
    /// The document total, positive for both kinds.
    pub amount_total: Decimal,
    /// The amount still open, positive for both kinds.
    pub residual: Decimal,
    /// The due date of a bill.
    pub due: Option<Date>,
}

/// The payment status of an order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// No posted vendor document.
    NoBill,
    /// Nothing paid, something due.
    NotPaid,
    /// Something paid, something due.
    Partial,
    /// Nothing due, and a bill is waiting for its payment to post.
    InPayment,
    /// Nothing due.
    Paid,
    /// The vendor owes us.
    OverPaid,
    /// Nothing due and every bill was cancelled by a credit note.
    Reversed,
    /// A document is blocked for payment in accounting.
    Blocked,
}

impl Status {
    /// The stored key of the status.
    pub fn key(self) -> &'static str {
        match self {
            Status::NoBill => "no_invoice",
            Status::NotPaid => "not_paid",
            Status::Partial => "partial",
            Status::InPayment => "in_payment",
            Status::Paid => "paid",
            Status::OverPaid => "over_paid",
            Status::Reversed => "reversed",
            Status::Blocked => "blocked",
        }
    }
}

/// The figures of one order, with its status.
#[derive(Clone, Debug, PartialEq)]
pub struct Summary {
    /// The status, by the precedence above.
    pub status: Status,
    /// Posted bills minus posted credit notes.
    pub billed: Decimal,
    /// What we paid: billed minus due.
    pub paid: Decimal,
    /// Open bills minus open credit notes; negative when the vendor owes us.
    pub due: Decimal,
    /// Whether an open bill is past its due date.
    pub has_overdue: bool,
    /// The earliest due date among overdue open bills.
    pub oldest_due: Option<Date>,
    /// Days from the oldest overdue due date to `today`; zero when nothing is overdue.
    pub days_overdue: i32,
}

/// Summarise the documents of one order as of the business date `today`.
pub fn summarize(documents: &[Document], today: Date) -> Summary {
    let mut billed = Decimal::ZERO;
    let mut due = Decimal::ZERO;
    let mut oldest_due: Option<Date> = None;
    for document in documents {
        let sign = match document.kind {
            Kind::Bill => Decimal::ONE,
            Kind::Refund => -Decimal::ONE,
        };
        billed += sign * document.amount_total;
        let residual = if SETTLED.contains(&document.payment_state.as_str()) {
            Decimal::ZERO
        } else {
            document.residual
        };
        due += sign * residual;
        if document.kind == Kind::Bill
            && residual > Decimal::ZERO
            && let Some(date) = document.due.filter(|date| date.days() < today.days())
        {
            oldest_due = Some(oldest_due.map_or(date, |known| known.min(date)));
        }
    }
    let paid = billed - due;
    let has_overdue = oldest_due.is_some();
    let days_overdue = oldest_due.map_or(0, |date| today.days() - date.days());
    let status = classify(documents, due, paid);
    Summary {
        status,
        billed,
        paid,
        due,
        has_overdue,
        oldest_due,
        days_overdue,
    }
}

fn classify(documents: &[Document], due: Decimal, paid: Decimal) -> Status {
    if documents.is_empty() {
        return Status::NoBill;
    }
    if due < Decimal::ZERO {
        return Status::OverPaid;
    }
    let bills = || {
        documents
            .iter()
            .filter(|document| document.kind == Kind::Bill)
    };
    if due.is_zero() && bills().next().is_some() && bills().all(|d| d.payment_state == "reversed") {
        return Status::Reversed;
    }
    if documents.iter().any(|d| d.payment_state == "blocked") {
        return Status::Blocked;
    }
    if due.is_zero() {
        return if bills().any(|d| d.payment_state == "in_payment") {
            Status::InPayment
        } else {
            Status::Paid
        };
    }
    if paid > Decimal::ZERO {
        Status::Partial
    } else {
        Status::NotPaid
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, reason = "tests")]
    use super::*;

    fn d(value: i64) -> Decimal {
        Decimal::new(value, 0)
    }

    fn today() -> Date {
        Date::from_ymd(2026, 6, 15).unwrap()
    }

    fn day(year: i32, month: u32, date: u32) -> Option<Date> {
        Date::from_ymd(year, month, date)
    }

    fn bill(total: i64, residual: i64, state: &str, due: Option<Date>) -> Document {
        Document {
            kind: Kind::Bill,
            payment_state: state.into(),
            amount_total: d(total),
            residual: d(residual),
            due,
        }
    }

    fn refund(total: i64, residual: i64, state: &str) -> Document {
        Document {
            kind: Kind::Refund,
            payment_state: state.into(),
            amount_total: d(total),
            residual: d(residual),
            due: None,
        }
    }

    #[test]
    fn no_posted_document_is_no_bill() {
        let summary = summarize(&[], today());
        assert_eq!(summary.status, Status::NoBill);
        assert_eq!(summary.billed, Decimal::ZERO);
        assert_eq!(summary.paid, Decimal::ZERO);
        assert_eq!(summary.due, Decimal::ZERO);
        assert!(!summary.has_overdue);
    }

    #[test]
    fn unpaid_bill_is_not_paid_and_overdue_when_past_due() {
        let summary = summarize(&[bill(100, 100, "not_paid", day(2026, 5, 1))], today());
        assert_eq!(summary.status, Status::NotPaid);
        assert_eq!(summary.billed, d(100));
        assert_eq!(summary.due, d(100));
        assert_eq!(summary.paid, Decimal::ZERO);
        assert!(summary.has_overdue);
        assert_eq!(summary.oldest_due, day(2026, 5, 1));
        assert_eq!(summary.days_overdue, 45);
    }

    #[test]
    fn partly_paid_bill_is_partial() {
        let summary = summarize(&[bill(100, 60, "partial", day(2026, 7, 1))], today());
        assert_eq!(summary.status, Status::Partial);
        assert_eq!(summary.paid, d(40));
        assert_eq!(summary.due, d(60));
        assert!(!summary.has_overdue);
        assert_eq!(summary.days_overdue, 0);
    }

    #[test]
    fn fully_paid_bill_is_paid() {
        let summary = summarize(&[bill(100, 0, "paid", None)], today());
        assert_eq!(summary.status, Status::Paid);
        assert_eq!(summary.paid, d(100));
        assert_eq!(summary.due, Decimal::ZERO);
    }

    #[test]
    fn bill_waiting_for_its_payment_to_post_is_in_payment() {
        let summary = summarize(&[bill(100, 0, "in_payment", None)], today());
        assert_eq!(summary.status, Status::InPayment);
        assert_eq!(summary.paid, d(100));
    }

    #[test]
    fn credit_beyond_the_bill_is_over_paid() {
        let summary = summarize(
            &[bill(100, 0, "paid", None), refund(30, 30, "not_paid")],
            today(),
        );
        assert_eq!(summary.billed, d(70));
        assert_eq!(summary.due, d(-30));
        assert_eq!(summary.paid, d(100));
        assert_eq!(summary.status, Status::OverPaid);
    }

    #[test]
    fn bill_cancelled_by_credit_note_is_reversed() {
        let summary = summarize(
            &[bill(100, 0, "reversed", None), refund(100, 0, "reversed")],
            today(),
        );
        assert_eq!(summary.status, Status::Reversed);
        assert_eq!(summary.billed, Decimal::ZERO);
        assert_eq!(summary.paid, Decimal::ZERO);
    }

    #[test]
    fn blocked_bill_wins_over_not_paid() {
        let summary = summarize(&[bill(100, 100, "blocked", None)], today());
        assert_eq!(summary.status, Status::Blocked);
        assert_eq!(summary.due, d(100));
    }

    #[test]
    fn over_paid_wins_over_blocked() {
        let summary = summarize(
            &[
                bill(100, 0, "paid", None),
                bill(10, 10, "blocked", None),
                refund(30, 30, "not_paid"),
            ],
            today(),
        );
        assert_eq!(summary.due, d(-20));
        assert_eq!(summary.status, Status::OverPaid);
    }

    #[test]
    fn reversed_wins_over_a_blocked_credit_note() {
        let summary = summarize(
            &[bill(100, 0, "reversed", None), refund(100, 0, "blocked")],
            today(),
        );
        assert_eq!(summary.status, Status::Reversed);
    }

    #[test]
    fn several_bills_are_summed_and_the_oldest_overdue_date_is_kept() {
        let summary = summarize(
            &[
                bill(100, 100, "not_paid", day(2026, 5, 10)),
                bill(50, 50, "not_paid", day(2026, 4, 1)),
                bill(200, 0, "paid", day(2026, 4, 1)),
            ],
            today(),
        );
        assert_eq!(summary.billed, d(350));
        assert_eq!(summary.due, d(150));
        // 200 of the 350 is settled, so something was paid and something is due: partial.
        assert_eq!(summary.paid, d(200));
        assert_eq!(summary.status, Status::Partial);
        assert_eq!(summary.oldest_due, day(2026, 4, 1));
        assert_eq!(summary.days_overdue, 75);
    }

    #[test]
    fn open_bills_with_nothing_paid_are_not_paid() {
        let summary = summarize(
            &[
                bill(100, 100, "not_paid", day(2026, 4, 1)),
                bill(50, 50, "not_paid", None),
            ],
            today(),
        );
        assert_eq!(summary.paid, Decimal::ZERO);
        assert_eq!(summary.status, Status::NotPaid);
    }

    #[test]
    fn settled_bill_is_not_overdue_whatever_its_residual() {
        let summary = summarize(&[bill(100, 100, "paid", day(2026, 1, 1))], today());
        assert_eq!(summary.status, Status::Paid);
        assert_eq!(summary.due, Decimal::ZERO);
        assert!(!summary.has_overdue);
    }

    #[test]
    fn a_bill_due_today_is_not_overdue() {
        let summary = summarize(&[bill(100, 100, "not_paid", day(2026, 6, 15))], today());
        assert!(!summary.has_overdue);
        assert_eq!(summary.days_overdue, 0);
    }

    #[test]
    fn status_keys_are_the_stored_selection_keys() {
        assert_eq!(Status::NoBill.key(), "no_invoice");
        assert_eq!(Status::Partial.key(), "partial");
        assert_eq!(Status::OverPaid.key(), "over_paid");
    }
}
