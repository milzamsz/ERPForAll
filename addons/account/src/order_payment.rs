// SPDX-License-Identifier: MIT OR Apache-2.0
//! Shared order payment summary for posted customer or vendor documents.
//! The order addons read documents as the caller; this module owns the arithmetic.
//!
//! Precedence, first match wins: no document; over paid (the customer has a credit); reversed
//! (nothing due and every invoice was cancelled by a credit note); blocked (an invoice is blocked
//! for payment); settled (nothing due; "in payment" when an invoice is waiting for its payment to
//! post); partially paid (something paid, something due); not paid.
//!
//! An invoice in the paid, in-payment or reversed state counts as settled whatever its residual.

use std::collections::{BTreeMap, BTreeSet};

use erp_sdk::prelude::*;

/// Payment states that settle an invoice whatever its residual.
const SETTLED: [&str; 3] = ["paid", "in_payment", "reversed"];

/// Whether a posted customer document is an invoice or a credit note.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// `out_invoice`.
    Invoice,
    /// `out_refund`.
    Refund,
}

/// One posted customer document of an order, in the order's currency.
#[derive(Clone, Debug, PartialEq)]
pub struct Document {
    /// Invoice or credit note.
    pub kind: Kind,
    /// The accounting payment state of the document (`not_paid`, `partial`, `paid`, ...).
    pub payment_state: String,
    /// The document total, positive for both kinds.
    pub amount_total: Decimal,
    /// The amount still open, positive for both kinds.
    pub residual: Decimal,
    /// The due date of an invoice.
    pub due: Option<Date>,
}

/// The payment status of an order.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    /// Order-level amounts cannot be attributed without an allocation policy.
    Unavailable,
    /// No posted customer document.
    NoInvoice,
    /// Nothing paid, something due.
    NotPaid,
    /// Something paid, something due.
    Partial,
    /// Nothing due, and an invoice is waiting for its payment to post.
    InPayment,
    /// Nothing due.
    Paid,
    /// The customer has a credit.
    OverPaid,
    /// Nothing due and every invoice was cancelled by a credit note.
    Reversed,
    /// An invoice is blocked for payment in accounting.
    Blocked,
}

impl Status {
    /// The stored key of the status.
    pub fn key(self) -> &'static str {
        match self {
            Status::Unavailable => "unavailable",
            Status::NoInvoice => "no_invoice",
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
    /// Posted invoices minus posted credit notes.
    pub invoiced: Decimal,
    /// What the customer paid: invoiced minus due.
    pub paid: Decimal,
    /// Open invoices minus open credit notes; negative when the customer has a credit.
    pub due: Decimal,
    /// Whether an open invoice is past its due date.
    pub has_overdue: bool,
    /// The earliest due date among overdue invoices.
    pub oldest_due: Option<Date>,
    /// Days from the oldest overdue due date to `today`; zero when nothing is overdue.
    pub days_overdue: i32,
}

/// Summarise the documents of one order as of the business date `today`.
pub fn summarize(documents: &[Document], today: Date) -> Summary {
    let mut invoiced = Decimal::ZERO;
    let mut due = Decimal::ZERO;
    let mut oldest_due: Option<Date> = None;
    for document in documents {
        let sign = match document.kind {
            Kind::Invoice => Decimal::ONE,
            Kind::Refund => -Decimal::ONE,
        };
        invoiced += sign * document.amount_total;
        let residual = if SETTLED.contains(&document.payment_state.as_str()) {
            Decimal::ZERO
        } else {
            document.residual
        };
        due += sign * residual;
        if document.kind == Kind::Invoice
            && residual > Decimal::ZERO
            && let Some(date) = document.due.filter(|date| date.days() < today.days())
        {
            oldest_due = Some(oldest_due.map_or(date, |known| known.min(date)));
        }
    }
    let paid = invoiced - due;
    let has_overdue = oldest_due.is_some();
    let days_overdue = oldest_due.map_or(0, |date| today.days() - date.days());
    let status = classify(documents, due, paid);
    Summary {
        status,
        invoiced,
        paid,
        due,
        has_overdue,
        oldest_due,
        days_overdue,
    }
}

/// The earliest maturity of the still-open payment-term lines of each document, for the readers
/// that feed [`Document::due`].
///
/// A line is open when it is unreconciled and either unmatched with a non-zero booked balance or
/// partially allocated with a non-zero residual, as the journal dashboard and follow-up count it.
/// A line with no maturity falls back to the header due date, which the readers read alongside.
/// If both dates are missing, the line cannot establish that the order is overdue.
/// The query is joined to the caller's readable documents by the readers, so it never widens access.
pub const EARLIEST_OPEN_MATURITY: &str = "SELECT l.move_id::int8, MIN(COALESCE(l.date_maturity, m.invoice_date_due)) \
    FROM account_move_line l \
    JOIN account_move m ON m.id = l.move_id \
    WHERE l.move_id = ANY($1) AND l.display_type = 'payment_term' AND l.full_reconcile_id IS NULL \
      AND (l.date_maturity IS NOT NULL OR m.invoice_date_due IS NOT NULL) \
      AND ((NOT EXISTS (SELECT 1 FROM account_open_item o WHERE o.line_id = l.id) \
            AND (l.balance <> 0 OR l.amount_currency <> 0)) \
           OR EXISTS (SELECT 1 FROM account_open_item o WHERE o.line_id = l.id \
                      AND (o.amount_residual <> 0 OR o.amount_residual_currency <> 0))) \
    GROUP BY l.move_id";

/// Check lineage of documents already filtered by the caller's ORM access.
/// The supplied query returns only readable document ids whose full amount
/// cannot be attributed to one order. It must not return other order ids or amounts.
pub async fn shared_documents(
    tx: &mut Transaction,
    sql: &str,
    readable_ids: &[i64],
) -> Result<BTreeSet<i64>> {
    if readable_ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let ids = readable_ids.to_vec();
    tx.query(sql, &[&ids])
        .await?
        .iter()
        .map(|row| {
            row.try_get::<_, i64>(0).map_err(|error| {
                Error::db("Cannot verify order payment attribution.").with_source(error)
            })
        })
        .collect()
}

/// The due date of an invoice for overdue purposes: the earliest open instalment, or the header
/// date when no open instalment carries a maturity.
pub fn overdue_due(earliest_open: Option<Date>, header_due: Option<Date>) -> Option<Date> {
    earliest_open.or(header_due)
}

/// The earliest open maturity of each readable document, keyed by document id.
pub async fn earliest_open_maturities(
    tx: &mut Transaction,
    readable_ids: &[i64],
) -> Result<BTreeMap<i64, Date>> {
    if readable_ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    // ORM writes invalidate the order immediately but can still be pending when SQL reads it.
    for (model, name) in [
        ("account.move.line", "date_maturity"),
        ("account.move", "invoice_date_due"),
    ] {
        let records = tx.env().records(model)?;
        let field = records.spec().field_id(name).ok_or_else(|| {
            Error::programming(format!("Order payment status requires {model}.{name}."))
        })?;
        tx.flush_fields(records.model_id(), &[field]).await?;
    }
    let ids = readable_ids.to_vec();
    tx.query(EARLIEST_OPEN_MATURITY, &[&ids])
        .await?
        .iter()
        .map(|row| {
            let id = row.try_get::<_, i64>(0).map_err(|error| {
                Error::db("Cannot read the open instalments of an order.").with_source(error)
            })?;
            let date = row.try_get::<_, Date>(1).map_err(|error| {
                Error::db("Cannot read the open instalments of an order.").with_source(error)
            })?;
            Ok((id, date))
        })
        .collect()
}

/// When attribution cannot be proven, the typed monetary fields are zero
/// placeholders, not amounts. The views hide them and API consumers must check status.
pub fn summarize_attributable(documents: &[Document], today: Date, attributable: bool) -> Summary {
    if attributable {
        return summarize(documents, today);
    }
    Summary {
        status: Status::Unavailable,
        invoiced: Decimal::ZERO,
        paid: Decimal::ZERO,
        due: Decimal::ZERO,
        has_overdue: false,
        oldest_due: None,
        days_overdue: 0,
    }
}

fn classify(documents: &[Document], due: Decimal, paid: Decimal) -> Status {
    if documents.is_empty() {
        return Status::NoInvoice;
    }
    if due < Decimal::ZERO {
        return Status::OverPaid;
    }
    let invoices = || {
        documents
            .iter()
            .filter(|document| document.kind == Kind::Invoice)
    };
    if due.is_zero()
        && invoices().next().is_some()
        && invoices().all(|d| d.payment_state == "reversed")
    {
        return Status::Reversed;
    }
    if documents.iter().any(|d| d.payment_state == "blocked") {
        return Status::Blocked;
    }
    if due.is_zero() {
        return if invoices().any(|d| d.payment_state == "in_payment") {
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

    fn invoice(total: i64, residual: i64, state: &str, due: Option<Date>) -> Document {
        Document {
            kind: Kind::Invoice,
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
    fn overdue_uses_the_earliest_open_instalment_over_the_header_date() {
        let earliest = Date::from_ymd(2026, 11, 20);
        let header = Date::from_ymd(2027, 1, 20);
        assert_eq!(overdue_due(earliest, header), earliest);
    }

    #[test]
    fn overdue_falls_back_to_the_header_date_without_an_open_instalment() {
        let header = Date::from_ymd(2026, 5, 1);
        assert_eq!(overdue_due(None, header), header);
        assert_eq!(overdue_due(None, None), None);
    }

    #[test]
    fn unattributable_documents_do_not_produce_financial_amounts() {
        let summary =
            summarize_attributable(&[invoice(100, 100, "not_paid", None)], today(), false);
        assert_eq!(summary.status.key(), "unavailable");
        assert_eq!(summary.invoiced, Decimal::ZERO);
        assert_eq!(summary.due, Decimal::ZERO);
        assert!(!summary.has_overdue);
    }

    #[test]
    fn no_posted_document_is_no_invoice() {
        let summary = summarize(&[], today());
        assert_eq!(summary.status, Status::NoInvoice);
        assert_eq!(summary.invoiced, Decimal::ZERO);
        assert!(!summary.has_overdue);
    }

    #[test]
    fn unpaid_invoice_is_not_paid_and_overdue_when_past_due() {
        let past = Date::from_ymd(2026, 5, 1);
        let summary = summarize(&[invoice(100, 100, "not_paid", past)], today());
        assert_eq!(summary.status, Status::NotPaid);
        assert_eq!(summary.due, d(100));
        assert_eq!(summary.paid, Decimal::ZERO);
        assert!(summary.has_overdue);
        assert_eq!(summary.days_overdue, 45);
    }

    #[test]
    fn partly_paid_invoice_is_partial() {
        let future = Date::from_ymd(2026, 7, 1);
        let summary = summarize(&[invoice(100, 60, "partial", future)], today());
        assert_eq!(summary.status, Status::Partial);
        assert_eq!(summary.paid, d(40));
        assert!(!summary.has_overdue);
        assert_eq!(summary.days_overdue, 0);
    }

    #[test]
    fn fully_paid_invoice_is_paid_and_in_payment_when_waiting_for_posting() {
        let paid = summarize(&[invoice(100, 0, "paid", None)], today());
        assert_eq!(paid.status, Status::Paid);
        let waiting = summarize(&[invoice(100, 0, "in_payment", None)], today());
        assert_eq!(waiting.status, Status::InPayment);
    }

    #[test]
    fn credit_beyond_the_invoice_is_over_paid() {
        let summary = summarize(
            &[invoice(100, 0, "paid", None), refund(30, 30, "not_paid")],
            today(),
        );
        assert_eq!(summary.invoiced, d(70));
        assert_eq!(summary.due, d(-30));
        assert_eq!(summary.status, Status::OverPaid);
    }

    #[test]
    fn invoice_cancelled_by_credit_note_is_reversed() {
        let summary = summarize(
            &[
                invoice(100, 0, "reversed", None),
                refund(100, 0, "reversed"),
            ],
            today(),
        );
        assert_eq!(summary.status, Status::Reversed);
        assert_eq!(summary.invoiced, Decimal::ZERO);
    }

    #[test]
    fn blocked_invoice_wins_over_not_paid() {
        let summary = summarize(&[invoice(100, 100, "blocked", None)], today());
        assert_eq!(summary.status, Status::Blocked);
    }

    #[test]
    fn several_invoices_are_summed_and_the_oldest_overdue_date_is_kept() {
        let older = Date::from_ymd(2026, 4, 1);
        let newer = Date::from_ymd(2026, 5, 10);
        let summary = summarize(
            &[
                invoice(100, 100, "not_paid", newer),
                invoice(50, 50, "not_paid", older),
                invoice(200, 0, "paid", older),
            ],
            today(),
        );
        assert_eq!(summary.invoiced, d(350));
        assert_eq!(summary.due, d(150));
        // 200 of the 350 is settled, so something was paid and something is due: partial.
        assert_eq!(summary.paid, d(200));
        assert_eq!(summary.status, Status::Partial);
        assert_eq!(summary.oldest_due, older);
        assert_eq!(summary.days_overdue, 75);
    }

    #[test]
    fn open_invoices_with_nothing_paid_are_not_paid() {
        let older = Date::from_ymd(2026, 4, 1);
        let summary = summarize(
            &[
                invoice(100, 100, "not_paid", older),
                invoice(50, 50, "not_paid", None),
            ],
            today(),
        );
        assert_eq!(summary.paid, Decimal::ZERO);
        assert_eq!(summary.status, Status::NotPaid);
    }

    #[test]
    fn settled_invoice_is_not_overdue_whatever_its_residual() {
        let past = Date::from_ymd(2026, 1, 1);
        let summary = summarize(&[invoice(100, 100, "paid", past)], today());
        assert_eq!(summary.status, Status::Paid);
        assert!(!summary.has_overdue);
    }
}
