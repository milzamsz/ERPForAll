// SPDX-License-Identifier: MIT OR Apache-2.0
//! The payment fields of a purchase order. Each order's posted vendor documents come from the
//! same links the order uses for its Vendor Bills button, and only the documents the caller may
//! read are counted, so a user never sees amounts from a bill they cannot open.

use std::collections::BTreeMap;

use erp_addon_base::company_calendar::business_date;
use erp_addon_purchase::order::PurchaseOrder;
use erp_addon_purchase::readable_links;
use erp_sdk::prelude::*;

use crate::status::{
    Document, Kind, earliest_open_maturities, overdue_due, shared_documents, summarize_attributable,
};

/// Purchase order id, posted vendor document id: the bills and credit notes an order is billed
/// through.
const ORDER_POSTED: &str = "SELECT DISTINCT k.order_id::int8, m.id::int8 FROM (SELECT order_id,bill_id FROM purchase_direct_bill_line
          UNION SELECT order_id,bill_id FROM purchase_deposit_item) k \
    JOIN account_move m ON m.id = k.bill_id \
    WHERE k.order_id = ANY($1) AND m.move_type IN ('in_invoice', 'in_refund') AND m.state = 'posted'";

// Check only lineage of documents readable by the caller; never return other orders.
// A document with any unlinked commercial item also needs an allocation policy.
const SHARED_DOCUMENTS: &str =
    "SELECT k.bill_id::int8 FROM (SELECT order_id,bill_id FROM purchase_direct_bill_line
          UNION SELECT order_id,bill_id FROM purchase_deposit_item) k
    WHERE k.bill_id = ANY($1) GROUP BY k.bill_id HAVING COUNT(DISTINCT k.order_id) > 1
    UNION
    SELECT DISTINCT item.move_id::int8 FROM account_move_line item
    WHERE item.move_id = ANY($1) AND item.display_type = 'product'
      AND NOT EXISTS (SELECT 1 FROM purchase_direct_bill_line k WHERE k.bill_line_id = item.id)
      AND NOT EXISTS (SELECT 1 FROM purchase_deposit_item k WHERE k.bill_line_id = item.id)";

/// The payment status and amounts of a purchase order, computed from its readable posted
/// documents.
#[extend(PurchaseOrder, addon = "purchase_payment_status")]
pub struct OrderPaymentStatus {
    /// Paid, unpaid, partial and so on; see [`crate::status::Status`].
    #[field(
        selection,
        selection = [
            ("no_invoice", "No Readable Posted Bill"),
            ("unavailable", "Amounts Unavailable"),
            ("not_paid", "Not Paid"),
            ("partial", "Partially Paid"),
            ("in_payment", "In Payment"),
            ("paid", "Paid"),
            ("over_paid", "Over Paid"),
            ("reversed", "Reversed"),
            ("blocked", "Blocked"),
        ],
        compute = "_compute_payment_status",
        string = "Visible Payment Status"
    )]
    pub payment_status: Option<Arc<str>>,

    /// Posted bills minus posted credit notes, in the order currency.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_payment_status",
        readonly = true,
        string = "Net Billed"
    )]
    pub amount_billed: Decimal,

    /// What we have paid of the billed amount.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_payment_status",
        readonly = true,
        string = "Amount Paid"
    )]
    pub amount_paid: Decimal,

    /// Open bills minus open credit notes; negative when the vendor owes us.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_payment_status",
        readonly = true,
        string = "Amount Due"
    )]
    pub amount_due: Decimal,

    /// True when an open bill is past its due date.
    #[field(
        boolean,
        compute = "_compute_payment_status",
        readonly = true,
        string = "Payment Overdue"
    )]
    pub has_overdue: bool,

    /// The earliest due date among the overdue bills.
    #[field(
        date,
        compute = "_compute_payment_status",
        readonly = true,
        string = "Oldest Due Date"
    )]
    pub oldest_due_date: Option<Date>,

    /// Days from the oldest overdue due date to today; zero when nothing is overdue.
    #[field(
        integer,
        compute = "_compute_payment_status",
        readonly = true,
        string = "Days Overdue"
    )]
    pub days_overdue: i32,
}

/// The fields of one document the status needs, read for every linked document at once.
struct Facts {
    kind: Kind,
    payment_state: String,
    amount_total: Decimal,
    residual: Decimal,
    due: Option<Date>,
    currency: Option<i64>,
}

fn text(cell: &Cell) -> Result<String> {
    match cell {
        Cell::Str(value) => Ok(value.to_string()),
        Cell::Null => Ok(String::new()),
        _ => Err(Error::invariant(
            "a payment status field holds an unexpected value",
        )),
    }
}

fn amount(cell: &Cell) -> Result<Decimal> {
    match cell {
        Cell::Decimal(value) => Ok(*value),
        Cell::Null => Ok(Decimal::ZERO),
        _ => Err(Error::invariant(
            "a payment amount holds an unexpected value",
        )),
    }
}

fn optional_date(cell: &Cell) -> Result<Option<Date>> {
    match cell {
        Cell::Date(value) => Ok(Some(*value)),
        Cell::Null => Ok(None),
        _ => Err(Error::invariant("a due date holds an unexpected value")),
    }
}

fn optional_id(cell: &Cell) -> Result<Option<i64>> {
    match cell {
        Cell::Id(value) => Ok(Some(*value)),
        Cell::Null => Ok(None),
        _ => Err(Error::invariant("a many2one holds an unexpected value")),
    }
}

#[methods(PurchaseOrder, addon = "purchase_payment_status")]
impl OrderPaymentStatus {
    /// Summarise the readable posted documents of each order. Every value of an order comes from
    /// the same documents, and the status is never taken from one bill of several.
    #[compute(
        depends = [
            "deposit_item_ids",
            "deposit_item_ids.bill_id.state",
            "deposit_item_ids.bill_id.payment_state",
            "deposit_item_ids.bill_id.amount_residual",
            "deposit_item_ids.bill_id.invoice_date_due",
            "deposit_item_ids.bill_id.line_ids.date_maturity",
            "order_line.direct_bill_line_ids",
            "order_line.direct_bill_line_ids.bill_id.state",
            "order_line.direct_bill_line_ids.bill_id.payment_state",
            "order_line.direct_bill_line_ids.bill_id.amount_residual",
            "order_line.direct_bill_line_ids.bill_id.invoice_date_due",
            "order_line.direct_bill_line_ids.bill_id.line_ids.date_maturity",
            "currency_id",
            "company_id"
        ],
        depends_context = ["uid", "allowed_company_ids"]
    )]
    async fn _compute_payment_status(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PurchaseOrder>,
    ) -> Result<()> {
        let records = this.as_records();
        let order_currency = records.cells(tx, "currency_id").await?;
        let order_company = records.cells(tx, "company_id").await?;
        let found = readable_links(tx, records, ORDER_POSTED, "account.move").await?;

        let linked: Vec<i64> = found.values().flatten().copied().collect();
        let shared = shared_documents(tx, SHARED_DOCUMENTS, &linked).await?;
        let open_maturities = earliest_open_maturities(tx, &linked).await?;
        let moves = records.env().records("account.move")?.browse(linked)?;
        let ids = moves.ids();
        let kinds = moves.cells(tx, "move_type").await?;
        let states = moves.cells(tx, "payment_state").await?;
        let totals = moves.cells(tx, "amount_total").await?;
        let residuals = moves.cells(tx, "amount_residual").await?;
        let dues = moves.cells(tx, "invoice_date_due").await?;
        let currencies = moves.cells(tx, "currency_id").await?;
        let facts: BTreeMap<i64, Facts> = ids
            .iter()
            .enumerate()
            .map(|(index, id)| {
                let kind = match text(&kinds[index])?.as_str() {
                    "in_invoice" => Kind::Invoice,
                    "in_refund" => Kind::Refund,
                    other => {
                        return Err(Error::invariant(format!(
                            "a purchase document has the unexpected type {other}"
                        )));
                    }
                };
                Ok((
                    *id,
                    Facts {
                        kind,
                        payment_state: text(&states[index])?,
                        amount_total: amount(&totals[index])?,
                        residual: amount(&residuals[index])?,
                        due: optional_date(&dues[index])?,
                        currency: optional_id(&currencies[index])?,
                    },
                ))
            })
            .collect::<Result<_>>()?;

        let mut today_by_company: BTreeMap<i64, Date> = BTreeMap::new();
        // One pass per record of the set, in its order: `ids()` would skip a new record without an
        // origin (a blank form) and shift the positions of the cells read above.
        for (index, record) in records.rec_ids().iter().enumerate() {
            let mut documents = Vec::new();
            let mut attributable = true;
            // The date matters only to an overdue document; a blank form has none.
            let mut today = Date::from_days(0);
            if let Some(order_id) = record.as_real().or(record.origin()).map(|id| id.get()) {
                let company = optional_id(&order_company[index])?
                    .ok_or_else(|| Error::invariant("a purchase order has no company"))?;
                let currency = optional_id(&order_currency[index])?;
                for linked in found.get(&order_id).map(Vec::as_slice).unwrap_or_default() {
                    let fact = facts
                        .get(linked)
                        .ok_or_else(|| Error::invariant("a linked document was not read"))?;
                    if fact.currency != currency || shared.contains(linked) {
                        attributable = false;
                    }
                    documents.push(Document {
                        kind: fact.kind,
                        payment_state: fact.payment_state.clone(),
                        amount_total: fact.amount_total,
                        residual: fact.residual,
                        due: overdue_due(open_maturities.get(linked).copied(), fact.due),
                    });
                }
                today = match today_by_company.get(&company) {
                    Some(day) => *day,
                    None => {
                        let day = business_date(tx, company).await?;
                        today_by_company.insert(company, day);
                        day
                    }
                };
            }
            let summary = summarize_attributable(&documents, today, attributable);
            out.set(
                index,
                OrderPaymentStatus::PAYMENT_STATUS,
                Some(Arc::<str>::from(summary.status.key())),
            )?;
            out.set(index, OrderPaymentStatus::AMOUNT_BILLED, summary.invoiced)?;
            out.set(index, OrderPaymentStatus::AMOUNT_PAID, summary.paid)?;
            out.set(index, OrderPaymentStatus::AMOUNT_DUE, summary.due)?;
            out.set(index, OrderPaymentStatus::HAS_OVERDUE, summary.has_overdue)?;
            out.set(
                index,
                OrderPaymentStatus::OLDEST_DUE_DATE,
                summary.oldest_due,
            )?;
            out.set(
                index,
                OrderPaymentStatus::DAYS_OVERDUE,
                summary.days_overdue,
            )?;
        }
        Ok(())
    }
}
