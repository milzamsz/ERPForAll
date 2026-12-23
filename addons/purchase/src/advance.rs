// SPDX-License-Identifier: MIT OR Apache-2.0
//! Down payments to vendors. A down payment bill belongs to the order as a whole, not to a line of
//! it, so the approved total, the budget commitment and the billing status of the order do not
//! change. Its amount is a quantity at the price of one: any part of it can be deducted exactly.
//! The next bill of the order deducts what is left, at the value the down payment was booked at
//! (`erp_addon_account::invoice::advances`).

use erp_addon_account::invoice::advances;
use erp_addon_account::moves::AccountMove;
use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RoundingTable};
use erp_sdk::money::Increment;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{Command, Context, Operation};

use crate::order::PurchaseOrder;

/// `order_id`, `bill_id` of every vendor document of an order: the bills of its lines, its down
/// payments, and the documents that deduct or pay back a down payment.
pub const ORDER_DOCUMENTS: &str = "(\
    SELECT order_id, bill_id FROM purchase_direct_bill_line \
    UNION SELECT order_id, bill_id FROM purchase_advance \
    UNION SELECT a.order_id, l.move_id FROM purchase_advance a \
          JOIN account_move_line l ON l.advance_item_id = a.bill_line_id)";

/// What a new bill may still deduct of a down payment item `s`. A draft that takes from it counts; a
/// draft that would give something back does not.
const LEFT: &str = "s.quantity + COALESCE((SELECT SUM(CASE d.move_type WHEN 'in_refund' \
        THEN -l.quantity ELSE l.quantity END) \
    FROM account_move_line l JOIN account_move d ON d.id = l.move_id \
    WHERE l.advance_item_id = s.id AND d.state <> 'cancel' \
      AND (d.move_type <> 'in_refund' OR d.state = 'posted' OR l.quantity > 0)), 0)";

/// The part before tax of each order `o` that is paid in advance and not deducted, and the part
/// that is billed. A credit note counts once it is posted: a draft of it frees nothing.
const USED: &str = "\
    LEFT JOIN LATERAL (SELECT SUM(l.amount_currency) AS amount FROM purchase_direct_bill_line k \
        JOIN account_move_line l ON l.id = k.bill_line_id \
        JOIN account_move m ON m.id = l.move_id \
        WHERE k.order_id = o.id AND (m.move_type = 'in_invoice' AND m.state <> 'cancel' \
            OR m.move_type = 'in_refund' AND m.state = 'posted')) billed ON true \
    LEFT JOIN LATERAL (SELECT SUM(s.amount_currency + COALESCE(( \
            SELECT SUM(l.amount_currency) FROM account_move_line l \
            JOIN account_move d ON d.id = l.move_id WHERE l.advance_item_id = s.id \
              AND (d.move_type = 'in_invoice' AND d.state <> 'cancel' \
                OR d.move_type = 'in_refund' AND d.state = 'posted')), 0)) AS amount \
        FROM purchase_advance a JOIN account_move_line s ON s.id = a.bill_line_id \
        JOIN account_move m ON m.id = s.move_id \
        WHERE a.order_id = o.id AND m.state <> 'cancel') held ON true";

/// `purchase.advance`: the down payment bill of an order.
#[model(
    name = "purchase.advance",
    description = "Vendor Down Payment",
    rec_name = "bill_id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [("_item", "UNIQUE (bill_line_id)", "A down payment belongs to one order.")],
)]
struct PurchaseAdvance {
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict"
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "purchase.order",
        required = true,
        index = true,
        ondelete = "restrict"
    )]
    order_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move",
        required = true,
        index = true,
        ondelete = "cascade"
    )]
    bill_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move.line",
        required = true,
        ondelete = "cascade"
    )]
    bill_line_id: Option<RecId>,
}

/// `purchase.advance.payment.bill`: asks for the amount of a down payment and makes its bill.
#[model(
    name = "purchase.advance.payment.bill",
    description = "Vendor Down Payment Bill",
    kind = "transient",
    transient_max_age_seconds = 3600,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct PurchaseAdvancePaymentBill {
    /// Confirmed purchase order that is paid in advance.
    #[field(
        many2one,
        comodel = "purchase.order",
        required = true,
        ondelete = "cascade",
        string = "Purchase Order"
    )]
    pub purchase_order_id: Option<RecId>,
    /// Company from the order.
    #[field(
        many2one,
        comodel = "res.company",
        related = "purchase_order_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Vendor from the order.
    #[field(
        many2one,
        comodel = "res.partner",
        related = "purchase_order_id.partner_id",
        store = true,
        string = "Vendor"
    )]
    pub partner_id: Option<RecId>,
    /// Currency from the order.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "purchase_order_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Share of the order or a fixed amount, both before tax.
    #[field(
        selection,
        selection = [("percentage", "Percentage"), ("fixed", "Fixed Amount")],
        required = true,
        default = "percentage",
        string = "Down Payment"
    )]
    pub method: Option<Arc<str>>,
    /// Percentage of the order before tax.
    #[field(float, digits = (16, 2), default = 0, string = "Down Payment (%)")]
    pub percentage: Decimal,
    /// Amount before tax.
    #[field(
        monetary,
        currency_field = "currency_id",
        default = 0,
        string = "Amount Before Tax"
    )]
    pub fixed_amount: Decimal,
    /// An open payment that was made before the vendor sent the document. The down payment takes
    /// its value and posting matches the two.
    #[field(
        many2one,
        comodel = "account.move.line",
        ondelete = "cascade",
        string = "Already Paid With",
        help = "Choose the open payment if you paid the vendor before this document. The down payment then takes the exchange rate of the payment."
    )]
    pub payment_item_id: Option<RecId>,
}

fn decode(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading the down payments of a purchase order failed.").with_source(error)
}

/// Refuses an order with stocked products: how their value takes an advance is not built yet.
async fn refuse_stocked(tx: &mut Transaction, order: i64) -> Result<()> {
    let stocked = tx
        .query(
            "SELECT 1 FROM purchase_order_line l JOIN product_product p ON p.id = l.product_id \
             JOIN product_template t ON t.id = p.product_tmpl_id \
             WHERE l.order_id = $1 AND t.is_storable LIMIT 1",
            &[&order],
        )
        .await?;
    if stocked.is_empty() {
        Ok(())
    } else {
        Err(Error::user(
            "Down payments are for orders of services and goods that are not stocked. This order \
             has a stocked product.",
        ))
    }
}

/// The part of the order before tax that is neither billed nor paid in advance.
async fn unbilled(tx: &mut Transaction, order: i64) -> Result<Decimal> {
    let rows = tx
        .query(
            &format!(
                "SELECT COALESCE(o.amount_untaxed, 0) - COALESCE(billed.amount, 0) \
                     - COALESCE(held.amount, 0) \
                 FROM purchase_order o {USED} WHERE o.id = $1"
            ),
            &[&order],
        )
        .await?;
    rows.first()
        .ok_or_else(|| Error::missing("The purchase order no longer exists."))?
        .try_get(0)
        .map_err(decode)
}

/// Refuses `orders` whose open down payments are above what is not billed yet, after a down
/// payment, a bill or the order changed.
pub(crate) async fn check_room(tx: &mut Transaction, orders: &[i64]) -> Result<()> {
    let above = tx
        .query(
            &format!(
                "SELECT o.name FROM purchase_order o {USED} \
                 WHERE o.id = ANY($1::int8[]) AND held.amount > 0 \
                   AND COALESCE(o.amount_untaxed, 0) - COALESCE(billed.amount, 0) < held.amount \
                 ORDER BY o.id LIMIT 1"
            ),
            &[&orders],
        )
        .await?;
    match above.first() {
        None => Ok(()),
        Some(row) => Err(Error::user(format!(
            "The down payments of {} would be above the part of the order that is not billed yet. \
             Credit the down payment first, or lower its draft.",
            row.try_get::<_, String>(0).map_err(decode)?
        ))),
    }
}

/// Whether the caller may read every vendor document of `order`.
async fn readable(tx: &mut Transaction, env: &Env, order: i64) -> Result<bool> {
    let ids = tx
        .query(
            &format!(
                "SELECT DISTINCT k.bill_id::int8 FROM {ORDER_DOCUMENTS} k WHERE k.order_id = $1"
            ),
            &[&order],
        )
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(decode))
        .collect::<Result<Vec<i64>>>()?;
    let bills = env.records("account.move")?.browse(ids.iter().copied())?;
    let seen = bills.filtered_access(tx, Operation::Read).await?;
    Ok(seen.len() == ids.len())
}

/// Refuses taxes that are part of the price: the amount before tax would then not be the quantity,
/// and a part of it could not be deducted exactly.
async fn refuse_included(tx: &mut Transaction, env: &Env, taxes: &[i64]) -> Result<()> {
    let taxes = env.records("account.tax")?.browse(taxes.iter().copied())?;
    if taxes
        .cells(tx, "price_include")
        .await?
        .contains(&Cell::Bool(true))
    {
        return Err(Error::user(
            "A down payment cannot use a tax that is included in the price. Choose a tax that is \
             added to it.",
        ));
    }
    Ok(())
}

/// Holds the orders of `bills` for their posting. When one of them has a down payment, all are held
/// for a change and get a new version, in one order: two postings cannot use the same room, and
/// neither raises a lock it shares with the other.
pub(crate) async fn hold_orders(tx: &mut Transaction, bills: &[i64]) -> Result<()> {
    tx.execute(
        &format!(
            "WITH own AS (SELECT DISTINCT k.order_id FROM {ORDER_DOCUMENTS} k \
                          WHERE k.bill_id = ANY($1::int8[])), \
             held AS (SELECT o.id FROM purchase_order o WHERE o.id IN (SELECT order_id FROM own) \
                        AND EXISTS (SELECT 1 FROM purchase_advance a \
                            WHERE a.order_id IN (SELECT order_id FROM own)) \
                      ORDER BY o.id FOR NO KEY UPDATE) \
             UPDATE purchase_order o SET write_date = o.write_date FROM held WHERE o.id = held.id"
        ),
        &[&bills],
    )
    .await?;
    Ok(())
}

#[extend(AccountMove, addon = "purchase")]
struct AdvanceBill {}

#[methods(AccountMove, addon = "purchase")]
impl AdvanceBill {
    /// The user may edit a draft down payment, and its order can change meanwhile, so what the
    /// form checked is checked again when the bill is posted. Posting holds the orders first
    /// ([`hold_orders`]); a preview of the posting only reads.
    #[method(override)]
    async fn _prepare_vendor_posting(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        date: Date,
        sup: Super,
    ) -> Result<()> {
        let bills = this.as_records();
        let (): () = sup.call(tx, bills, (date,)).await?;
        tx.flush().await?;
        // also for a final bill: its deduction may have been lowered
        let rows = tx
            .query(
                &format!(
                    "SELECT DISTINCT k.order_id::int8 FROM {ORDER_DOCUMENTS} k \
                     JOIN purchase_advance a ON a.order_id = k.order_id \
                     WHERE k.bill_id = ANY($1::int8[]) ORDER BY 1"
                ),
                &[&bills.ids()],
            )
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let orders = rows
            .iter()
            .map(|row| row.try_get(0).map_err(decode))
            .collect::<Result<Vec<i64>>>()?;
        let edited = tx
            .query(
                "SELECT 1 FROM purchase_advance a \
                 JOIN account_move m ON m.id = a.bill_id \
                 JOIN account_move_line l ON l.move_id = m.id AND l.display_type = 'product' \
                 WHERE a.bill_id = ANY($1::int8[]) AND (l.id <> a.bill_line_id \
                    OR l.is_advance IS NOT TRUE OR l.product_id IS NOT NULL \
                    OR l.price_unit <> 1 OR COALESCE(l.discount, 0) <> 0 OR l.quantity <= 0) \
                 LIMIT 1",
                &[&bills.ids()],
            )
            .await?;
        if !edited.is_empty() {
            return Err(Error::user(
                "A down payment bill has one line: its amount before tax as the quantity, at a \
                 price of 1 and without a discount. Change the quantity to change the amount.",
            ));
        }
        let taxes = tx
            .query(
                "SELECT DISTINCT r.account_tax_id::int8 FROM purchase_advance a \
                 JOIN account_move_line_account_tax_rel r ON r.account_move_line_id = a.bill_line_id \
                 WHERE a.bill_id = ANY($1::int8[])",
                &[&bills.ids()],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0).map_err(decode))
            .collect::<Result<Vec<i64>>>()?;
        refuse_included(tx, bills.env(), &taxes).await?;
        let accounts = tx
            .query(
                "SELECT l.company_id::int8, l.account_id::int8 FROM purchase_advance a \
                 JOIN account_move_line l ON l.id = a.bill_line_id \
                 WHERE a.bill_id = ANY($1::int8[])",
                &[&bills.ids()],
            )
            .await?;
        for row in &accounts {
            let company: i64 = row.try_get(0).map_err(decode)?;
            let expected = advances::vendor_account(tx, company).await?;
            if row.try_get::<_, Option<i64>>(1).map_err(decode)? != Some(expected) {
                return Err(Error::user(
                    "A down payment to a vendor must use the vendor advance account of the company.",
                ));
            }
        }
        for order in &orders {
            refuse_stocked(tx, *order).await?;
        }
        check_room(tx, &orders).await
    }
}

/// The taxes the lines of the order share; none when they differ, so the user chooses.
async fn shared_taxes(tx: &mut Transaction, order: i64) -> Result<Vec<i64>> {
    let rows = tx
        .query(
            "SELECT DISTINCT ARRAY(SELECT r.account_tax_id::int8 \
                 FROM account_tax_purchase_order_line_rel r \
                 WHERE r.purchase_order_line_id = l.id ORDER BY 1) \
             FROM purchase_order_line l WHERE l.order_id = $1 AND l.display_type IS NULL LIMIT 2",
            &[&order],
        )
        .await?;
    match rows.as_slice() {
        [row] => row.try_get(0).map_err(decode),
        _ => Ok(Vec::new()),
    }
}

#[methods(PurchaseAdvancePaymentBill, addon = "purchase")]
impl PurchaseAdvancePaymentBill {
    /// Makes the draft down payment bill of the order and opens it.
    ///
    /// # Errors
    ///
    /// Refuses an order that is not confirmed or has stocked products, an amount above what is
    /// not billed yet, a missing vendor advance account and a payment that does not fit.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_create_bill(
        this: &RecordSet<PurchaseAdvancePaymentBill>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wizard = this.ensure_one()?;
        wizard
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let order = wizard
            .get(tx, PurchaseAdvancePaymentBill::PURCHASE_ORDER_ID)
            .await?
            .ok_or_else(|| Error::validation("Choose a purchase order."))?
            .get();
        let method = wizard.get(tx, PurchaseAdvancePaymentBill::METHOD).await?;
        let percentage = wizard
            .get(tx, PurchaseAdvancePaymentBill::PERCENTAGE)
            .await?;
        let fixed = wizard
            .get(tx, PurchaseAdvancePaymentBill::FIXED_AMOUNT)
            .await?;
        let payment = wizard
            .get(tx, PurchaseAdvancePaymentBill::PAYMENT_ITEM_ID)
            .await?
            .map(|id| id.get());
        let env = crate::order::strip_default_context(wizard.env());
        let order = env.records("purchase.order")?.browse([order])?;
        let share = match method.as_deref() {
            Some("percentage") => {
                if percentage <= Decimal::ZERO || percentage > Decimal::from(100) {
                    return Err(Error::user(
                        "The down payment percentage must be above 0 and at most 100.",
                    ));
                }
                Some(percentage)
            }
            Some("fixed") => None,
            other => {
                return Err(Error::validation(format!(
                    "Unsupported down payment method: {other:?}"
                )));
            }
        };
        let bill = tx
            .savepoint(async |tx| create(tx, &order, share, fixed, payment).await)
            .await?;
        wizard.as_records().unlink(tx).await?;
        crate::direct_bill::document_action(tx, bill).await
    }
}

async fn create(
    tx: &mut Transaction,
    order: &Records,
    share: Option<Decimal>,
    fixed: Decimal,
    payment: Option<i64>,
) -> Result<i64> {
    order.check_access(tx, Operation::Write).await?;
    crate::direct_bill::authorize_fields(
        tx,
        order,
        &[
            "state",
            "name",
            "company_id",
            "partner_id",
            "currency_id",
            "amount_untaxed",
        ],
    )
    .await?;
    tx.flush().await?;
    order.lock_for_update(tx, true).await?;
    let id = order.ids()[0];
    if order.cell(tx, "state").await? != Cell::Str("purchase".into()) {
        return Err(Error::user(
            "Confirm and approve the purchase order before a down payment.",
        ));
    }
    let Cell::Id(company) = order.cell(tx, "company_id").await? else {
        return Err(Error::invariant("The purchase order has no company."));
    };
    refuse_stocked(tx, id).await?;
    advances::vendor_account(tx, company).await?;
    let mut context = Context::new();
    context.set("allowed_company_ids", Value::list([Value::Int(company)]));
    let env = order.env().with_context_replaced(context);
    let bills = env.records("account.move")?;
    bills.check_access(tx, Operation::Create).await?;

    let Cell::Id(currency) = order.cell(tx, "currency_id").await? else {
        return Err(Error::invariant("The purchase order has no currency."));
    };
    let increment = increment(tx, &env, currency).await?;
    let Cell::Decimal(total) = order.cell(tx, "amount_untaxed").await? else {
        return Err(Error::invariant("The purchase order has no total."));
    };
    let amount = match share {
        Some(percentage) => total
            .checked_mul(percentage)
            .and_then(|amount| amount.checked_div(Decimal::from(100)))
            .ok_or_else(|| Error::validation("The down payment is out of range."))?,
        None => fixed,
    };
    let amount = increment.quantize(amount, CURRENCY_ROUNDING_MODE)?;
    if amount <= Decimal::ZERO {
        return Err(Error::user("The down payment must be above zero."));
    }
    let open = unbilled(tx, id).await?;
    if amount > open {
        // the amount follows from the bills, so it is named only to those who may read them
        let open = if readable(tx, &env, id).await? {
            format!(
                ": {}",
                increment.quantize(open.max(Decimal::ZERO), CURRENCY_ROUNDING_MODE)?
            )
        } else {
            String::new()
        };
        return Err(Error::user(format!(
            "The down payment is above what is not billed or paid in advance yet{open}."
        )));
    }
    let taxes = shared_taxes(tx, id).await?;
    env.records("account.tax")?
        .browse(taxes.iter().copied())?
        .check_access(tx, Operation::Read)
        .await?;
    refuse_included(tx, &env, &taxes).await?;
    let name = order.cell(tx, "name").await?;
    let label = match &name {
        Cell::Str(name) => format!("Down payment ({name})"),
        _ => "Down payment".to_owned(),
    };
    let date = erp_addon_base::company_calendar::business_date(tx, company).await?;
    let item = RawVals::new()
        .set_cell("name", Cell::Str(label.into()))
        .set_cell("quantity", Cell::Decimal(amount))
        .set_cell("price_unit", Cell::Decimal(Decimal::ONE))
        .set_commands(
            "tax_ids",
            [Command::set(taxes.into_iter().filter_map(RecId::from_real))],
        );
    let header = RawVals::new()
        .set_cell("move_type", Cell::Str("in_invoice".into()))
        .set_cell("company_id", Cell::Id(company))
        .set_cell("partner_id", order.cell(tx, "partner_id").await?)
        .set_cell("currency_id", Cell::Id(currency))
        .set_cell("invoice_date", Cell::Date(date))
        .set_cell("ref", name.clone())
        .set_cell("invoice_origin", name)
        .set_commands("invoice_line_ids", [Command::create(item)]);
    // a transaction whose snapshot predates this bill must not count the order again
    tx.execute(
        "UPDATE purchase_order SET write_date = write_date WHERE id = $1",
        &[&id],
    )
    .await?;
    let bill = bills.create(tx, vec![header]).await?.ensure_one()?.ids()[0];
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT id::int8 FROM account_move_line WHERE move_id = $1 AND display_type = 'product'",
            &[&bill],
        )
        .await?;
    let [row] = rows.as_slice() else {
        return Err(Error::invariant("A down payment bill has one item."));
    };
    let line: i64 = row.try_get(0).map_err(decode)?;
    // the private association only: the bill was made as the caller
    tx.env()
        .sudo(true)
        .records("purchase.advance")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("order_id", Cell::Id(id))
                    .set_cell("bill_id", Cell::Id(bill))
                    .set_cell("bill_line_id", Cell::Id(line)),
            ],
        )
        .await?;
    advances::hold(tx, &env, &[line]).await?;
    tx.invalidate_records(order, Some(&["invoice_count"]))
        .await?;
    tx.invalidate_records(&bills.browse([bill])?, Some(&["purchase_order_count"]))
        .await?;
    if let Some(payment) = payment {
        env.records("account.move.line")?
            .browse([payment])?
            .check_access(tx, Operation::Read)
            .await?;
        advances::paid_by(tx, &env, line, payment).await?;
    }
    Ok(bill)
}

async fn increment(tx: &mut Transaction, env: &Env, currency: i64) -> Result<Increment> {
    let currency =
        RecId::from_real(currency).ok_or_else(|| Error::invariant("Invalid order currency."))?;
    let table = RoundingTable::load(env, tx, &[currency]).await?;
    Ok(table.get(currency)?.increment().clone())
}

/// Deducts what is left of the order's down payments on its new draft `bill`, as far as the bill
/// goes. The caller holds the order.
pub(crate) async fn deduct(tx: &mut Transaction, env: &Env, order: i64, bill: i64) -> Result<()> {
    tx.flush().await?;
    let rows = tx
        .query(
            &format!(
                "SELECT s.id::int8, m.state::text, COALESCE(m.name, m.id::text), s.name, \
                        {LEFT}, \
                        ARRAY(SELECT r.account_tax_id::int8 \
                              FROM account_move_line_account_tax_rel r \
                              WHERE r.account_move_line_id = s.id ORDER BY 1), \
                        s.currency_id::int8, m.id::int8 \
                 FROM purchase_advance a JOIN account_move_line s ON s.id = a.bill_line_id \
                 JOIN account_move m ON m.id = s.move_id \
                 WHERE a.order_id = $1 AND m.state <> 'cancel' ORDER BY s.id"
            ),
            &[&order],
        )
        .await?;
    if rows.is_empty() {
        return Ok(());
    }
    refuse_stocked(tx, order).await?;
    let bills = env.records("account.move")?.browse([bill])?;
    let Cell::Decimal(mut room) = bills.cell(tx, "amount_untaxed").await? else {
        return Err(Error::invariant("A vendor bill has no total."));
    };
    let mut items = Vec::new();
    let mut sources = Vec::new();
    for row in &rows {
        if row.try_get::<_, String>(1).map_err(decode)? != "posted" {
            let draft = env
                .records("account.move")?
                .browse([row.try_get::<_, i64>(7).map_err(decode)?])?;
            let name = if draft.filtered_access(tx, Operation::Read).await?.is_empty() {
                String::new()
            } else {
                format!(" {}", row.try_get::<_, String>(2).map_err(decode)?)
            };
            return Err(Error::user(format!(
                "Post or cancel the draft down payment bill{name} of this order first, so this bill \
                 can deduct it."
            )));
        }
        let left: Decimal = row.try_get(4).map_err(decode)?;
        let currency: i64 = row.try_get(6).map_err(decode)?;
        let part = increment(tx, env, currency)
            .await?
            .quantize(left.min(room), CURRENCY_ROUNDING_MODE)?;
        if part <= Decimal::ZERO {
            continue;
        }
        room -= part;
        let taxes: Vec<i64> = row.try_get(5).map_err(decode)?;
        let name: Option<String> = row.try_get(3).map_err(decode)?;
        items.push(Command::create(
            RawVals::new()
                .set_cell("sequence", Cell::Int(10_000))
                .set_cell("name", Cell::Str(name.unwrap_or_default().into()))
                .set_cell("quantity", Cell::Decimal(-part))
                .set_cell("price_unit", Cell::Decimal(Decimal::ONE))
                .set_commands(
                    "tax_ids",
                    [Command::set(taxes.into_iter().filter_map(RecId::from_real))],
                ),
        ));
        sources.push(row.try_get::<_, i64>(0).map_err(decode)?);
    }
    if items.is_empty() {
        return Ok(());
    }
    bills
        .write(tx, RawVals::new().set_commands("invoice_line_ids", items))
        .await?;
    tx.flush().await?;
    let created = tx
        .query(
            "SELECT id::int8 FROM account_move_line l WHERE l.move_id = $1 \
               AND l.display_type = 'product' AND NOT EXISTS (SELECT 1 \
                   FROM purchase_direct_bill_line k WHERE k.bill_line_id = l.id) ORDER BY id",
            &[&bill],
        )
        .await?;
    if created.len() != sources.len() {
        return Err(Error::invariant(
            "The vendor bill did not keep the deductions of its down payments.",
        ));
    }
    let links = created
        .iter()
        .zip(sources)
        .map(|(row, source)| Ok((row.try_get(0).map_err(decode)?, source)))
        .collect::<Result<Vec<(i64, i64)>>>()?;
    advances::release(tx, env, &links).await
}

#[methods(PurchaseOrder, addon = "purchase")]
impl PurchaseOrder {
    /// Opens the form for a down payment to the vendor.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_open_down_payment(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let order = this.as_records().ensure_one()?;
        order.check_access(tx, Operation::Write).await?;
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Down Payment",
            "res_model": "purchase.advance.payment.bill",
            "target": "new",
            "views": [[false, "form"]],
            "context": {"default_purchase_order_id": order.ids()[0]},
        }))))
    }
}
