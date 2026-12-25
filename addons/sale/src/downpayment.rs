// SPDX-License-Identifier: MIT OR Apache-2.0
//! Down-payment and invoicing wizard (`sale.advance.payment.inv`) for confirmed sales orders.

use erp_addon_account::invoice::advance;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{Command, Operation, ValueMap};

use crate::discount::default_unit_uom_id;
use crate::order::{SaleOrder, strip_default_context};

pub(super) const POLICY: advance::Policy = advance::Policy {
    customer: true,
    lines: "SELECT l.id, l.price_total::text,
                   ARRAY(SELECT r.account_tax_id::bigint FROM account_tax_sale_order_line_rel r
                         WHERE r.sale_order_line_id=l.id ORDER BY 1)
            FROM sale_order_line l
            WHERE l.order_id=$1 AND l.display_type IS NULL AND NOT COALESCE(l.is_downpayment,false)
            ORDER BY l.id",
    links: "SELECT s.order_id, k.invoice_item_id AS item_id, s.id AS source_id,
                   s.product_uom_id AS unit_id
            FROM sale_invoice_item k JOIN sale_order_line s ON s.id=k.sale_line_id
            WHERE s.is_downpayment",
    goods: "SELECT s.order_id, k.invoice_item_id AS item_id
            FROM sale_invoice_item k JOIN sale_order_line s ON s.id=k.sale_line_id
            WHERE NOT COALESCE(s.is_downpayment,false)",
    billed: "SELECT ARRAY(SELECT r.account_tax_id::bigint FROM account_move_line_account_tax_rel r
                          WHERE r.account_move_line_id=i.id ORDER BY 1),
                    (CASE WHEN m.move_type='out_refund' THEN -i.price_total
                          ELSE i.price_total END)::text
             FROM sale_invoice_item k JOIN sale_order_line s ON s.id=k.sale_line_id
             JOIN account_move_line i ON i.id=k.invoice_item_id
             JOIN account_move m ON m.id=i.move_id
             WHERE s.order_id=$1 AND NOT COALESCE(s.is_downpayment,false)
             AND m.id<>$2 AND m.state IN ('draft','posted') AND i.display_type='product'
             AND i.price_total IS NOT NULL",
};

/// A deduction that names another advance of its order moves to the order line of that advance: to
/// the smallest one that covers it, when a cent of tax gave the advance a second line.
/// Whoever may edit the invoice may choose, without access to the order.
///
/// # Errors
///
/// `UserError` for an advance of another order or with other taxes.
pub(super) async fn follow_advance(tx: &mut Transaction, items: &Records) -> Result<()> {
    POLICY.check_chosen(tx, &items.ids()).await?;
    // one after the other: the next one sees what this one took
    for item in items.ids() {
        follow_one(tx, items, item).await?;
    }
    Ok(())
}

async fn follow_one(tx: &mut Transaction, items: &Records, item: i64) -> Result<()> {
    let rows = tx
        .query(
            "SELECT DISTINCT ON (l.id) l.id, s2.id
             FROM account_move_line l
             JOIN sale_invoice_item k ON k.invoice_item_id=l.id
             JOIN sale_order_line s ON s.id=k.sale_line_id AND s.is_downpayment
             JOIN account_move_line a ON a.move_id=l.advance_move_id AND a.price_total>0
             JOIN sale_invoice_item k2 ON k2.invoice_item_id=a.id
             JOIN sale_order_line s2 ON s2.id=k2.sale_line_id AND s2.is_downpayment
                  AND s2.order_id=s.order_id
             CROSS JOIN LATERAL (
                 SELECT SUM(CASE WHEN m.move_type='out_refund' THEN -u.price_total
                                 ELSE u.price_total END) AS open
                 FROM sale_invoice_item ku JOIN account_move_line u ON u.id=ku.invoice_item_id
                 JOIN account_move m ON m.id=u.move_id
                 WHERE ku.sale_line_id=s2.id AND u.id<>l.id AND m.state IN ('draft','posted')) left_
             WHERE l.id=ANY($1) AND l.parent_state='draft' AND a.account_id=l.account_id
               AND ARRAY(SELECT r.account_tax_id FROM account_move_line_account_tax_rel r
                         WHERE r.account_move_line_id=l.id ORDER BY 1)
                 = ARRAY(SELECT r.account_tax_id FROM account_move_line_account_tax_rel r
                         WHERE r.account_move_line_id=a.id ORDER BY 1)
             ORDER BY l.id, left_.open+l.price_total>=0 DESC, s2.id=s.id DESC, left_.open, a.id",
            &[&vec![item]],
        )
        .await?;
    let mut ids = Vec::new();
    let mut sources = Vec::new();
    for row in rows {
        ids.push(row.try_get::<_, i64>(0).map_err(decode)?);
        sources.push((RecId::from_real(row.try_get(1).map_err(decode)?), None));
    }
    if ids.is_empty() {
        return Ok(());
    }
    // the line stays with its order, so only the association is elevated
    let items = items
        .env()
        .sudo(true)
        .records("account.move.line")?
        .browse(ids)?;
    crate::invoice_lineage::assign_sources(tx, &items, sources).await?;
    tx.invalidate_records(&items, Some(&["sale_line_id", "sale_bundle_slot"]))
        .await
}

fn decode(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading the advances of a sales order failed.").with_source(error)
}

#[methods(SaleOrder, addon = "sale")]
impl SaleOrder {
    #[compute(
        depends = [
            "order_line.invoice_item_link_ids",
            "order_line.invoice_item_link_ids.invoice_item_id.price_total",
            "order_line.invoice_item_link_ids.invoice_item_id.move_id.state",
            "order_line.invoice_item_link_ids.invoice_item_id.move_id.amount_residual",
            "state"
        ],
        depends_context = ["uid", "allowed_company_ids"]
    )]
    async fn _compute_advance_amounts(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        out: &mut Assign<'_, SaleOrder>,
    ) -> Result<()> {
        for (index, id) in this.as_records().rec_ids().iter().enumerate() {
            let balance = match id.as_real().or(id.origin()) {
                Some(order) => POLICY.balance(tx, this.env(), order.get(), false).await?,
                None => advance::Balance::default(),
            };
            out.set(index, SaleOrder::ADVANCE_INVOICED, balance.invoiced)?;
            out.set(index, SaleOrder::ADVANCE_PAID, balance.paid)?;
            out.set(index, SaleOrder::ADVANCE_DEDUCTED, balance.deducted)?;
            out.set(index, SaleOrder::ADVANCE_OPEN, balance.open())?;
        }
        Ok(())
    }
}

/// Pure exact-decimal helper computing a down-payment amount from the order total.
pub fn compute_down_payment_amount(
    order_total: Decimal,
    method: &str,
    percentage: Decimal,
    fixed_amount: Decimal,
) -> Result<Decimal> {
    match method {
        "percentage" => {
            if percentage <= Decimal::ZERO || percentage > Decimal::from(100) {
                return Err(Error::user(
                    "Down payment percentage must be greater than 0 and at most 100.",
                ));
            }
            if order_total <= Decimal::ZERO {
                return Err(Error::user(
                    "Cannot compute a percentage down payment on a zero-total order.",
                ));
            }
            let raw = order_total
                .checked_mul(percentage)
                .and_then(|v| v.checked_div(Decimal::from(100)))
                .ok_or_else(|| Error::validation("Down payment calculation overflowed."))?;
            Ok(raw.round_dp(2))
        }
        "fixed" => {
            if fixed_amount <= Decimal::ZERO {
                return Err(Error::user(
                    "Down payment fixed amount must be greater than zero.",
                ));
            }
            Ok(fixed_amount.round_dp(2))
        }
        other => Err(Error::validation(format!(
            "Unsupported down payment method: {other}"
        ))),
    }
}

/// `sale.advance.payment.inv`: transient wizard to create a regular invoice or a down-payment
/// invoice (percentage or fixed amount) from a confirmed sales order.
#[model(
    name = "sale.advance.payment.inv",
    description = "Sales Advance Payment Invoice",
    kind = "transient",
    transient_max_age_seconds = 3600,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct SaleAdvancePaymentInv {
    /// Confirmed sales order to invoice.
    #[field(
        many2one,
        comodel = "sale.order",
        required = true,
        ondelete = "cascade",
        string = "Sales Order"
    )]
    pub sale_order_id: Option<RecId>,
    /// Company from the order.
    #[field(
        many2one,
        comodel = "res.company",
        related = "sale_order_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Currency from the order.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "sale_order_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Regular invoice vs down payment.
    #[field(
        selection,
        selection = [
            ("delivered", "Regular Invoice"),
            ("percentage", "Down Payment (percentage)"),
            ("fixed", "Down Payment (fixed amount)"),
        ],
        required = true,
        default = "delivered",
        string = "Create Invoice"
    )]
    pub advance_payment_method: Option<Arc<str>>,
    /// Percentage of the order total when `advance_payment_method == 'percentage'`.
    #[field(float, digits = (16, 2), default = 0, string = "Down Payment (%)")]
    pub amount: Decimal,
    /// Fixed amount when `advance_payment_method == 'fixed'`.
    #[field(
        monetary,
        currency_field = "currency_id",
        default = 0,
        string = "Down Payment (including tax)"
    )]
    pub fixed_amount: Decimal,
    /// Explicit confirmation applies only to this request.
    #[field(
        boolean,
        default = false,
        string = "Allow total advances above the order total"
    )]
    pub confirm_excess: bool,
    /// Optional, including an explicit zero to leave the whole advance open.
    #[field(boolean, default = false, string = "Change proportional deduction")]
    pub override_deduction: bool,
    /// Gross amount to use on the regular document.
    #[field(
        monetary,
        currency_field = "currency_id",
        default = 0,
        string = "Deduct (including tax)"
    )]
    pub deduction: Decimal,
}

#[methods(SaleAdvancePaymentInv, addon = "sale")]
impl SaleAdvancePaymentInv {
    /// Executes the chosen invoicing method and opens the created draft customer invoice.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_create_invoices(
        this: &RecordSet<SaleAdvancePaymentInv>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wizard = this.ensure_one()?;
        wizard
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        tx.flush().await?;
        wizard.as_records().lock_for_update(tx, true).await?;
        if wizard.as_records().exists(tx).await?.is_empty() {
            return Err(Error::user(
                "This down payment request has already been used.",
            ));
        }
        let order_id = wizard
            .get(tx, SaleAdvancePaymentInv::SALE_ORDER_ID)
            .await?
            .ok_or_else(|| Error::validation("Choose a sales order to invoice."))?
            .get();
        let method = wizard
            .get(tx, SaleAdvancePaymentInv::ADVANCE_PAYMENT_METHOD)
            .await?
            .unwrap_or_else(|| Arc::from("delivered"));
        let pct = wizard.get(tx, SaleAdvancePaymentInv::AMOUNT).await?;
        let fixed = wizard.get(tx, SaleAdvancePaymentInv::FIXED_AMOUNT).await?;

        let confirmed = wizard
            .get(tx, SaleAdvancePaymentInv::CONFIRM_EXCESS)
            .await?;
        let clean_env = strip_default_context(wizard.env());
        let order_raw = clean_env.records("sale.order")?.browse([order_id])?;
        order_raw.check_access(tx, Operation::Write).await?;

        if method.as_ref() == "delivered" {
            let requested = if wizard
                .get(tx, SaleAdvancePaymentInv::OVERRIDE_DEDUCTION)
                .await?
            {
                Some(wizard.get(tx, SaleAdvancePaymentInv::DEDUCTION).await?)
            } else {
                None
            };
            return tx
                .savepoint(async |tx| {
                    wizard.as_records().unlink(tx).await?;
                    if requested.is_some() {
                        crate::create_invoice::create_draft(tx, &order_raw, order_id, requested)
                            .await
                    } else {
                        order_raw.call(tx, "action_create_draft_invoice", ()).await
                    }
                })
                .await;
        }

        let inv_id = tx
            .savepoint(async |tx| {
                tx.flush().await?;
                order_raw.lock_for_update(tx, true).await?;

                if order_raw.cell(tx, "state").await? != Cell::Str("sale".into()) {
                    return Err(Error::user(
                        "Confirm the sales order before creating a down payment invoice.",
                    ));
                }
                if order_raw.cell(tx, "invoicing_closed").await? == Cell::Bool(true) {
                    return Err(Error::user("Reopen invoicing on the sales order first."));
                }
                let company = order_raw.cell(tx, "company_id").await?;
                let Cell::Id(company_id) = company else {
                    return Err(Error::invariant("The sales order requires a company."));
                };
                if !clean_env.su()
                    && !tx
                        .companies(&clean_env)
                        .await?
                        .iter()
                        .any(|c| c.get() == company_id)
                {
                    return Err(Error::access(
                        "Select the sales order's company before creating its down payment invoice.",
                    ));
                }
                for field in ["partner_invoice_id", "currency_id"] {
                    order_raw
                        .related(tx, field)
                        .await?
                        .check_access(tx, Operation::Read)
                        .await?;
                }
                let order_name = match order_raw.cell(tx, "name").await? {
                    Cell::Str(s) => s.to_string(),
                    other => {
                        return Err(Error::invariant(format!(
                            "sale.order.name returned {other:?}"
                        )));
                    }
                };
                let order_total = match order_raw.cell(tx, "amount_total").await? {
                    Cell::Decimal(d) => d,
                    Cell::Null => Decimal::ZERO,
                    other => {
                        return Err(Error::invariant(format!(
                            "sale.order.amount_total returned {other:?}"
                        )));
                    }
                };
                let currency_cell = order_raw.cell(tx, "currency_id").await?;
                let Cell::Id(_) = currency_cell else {
                    return Err(Error::invariant("The sales order requires a currency."));
                };
                let was_locked = match order_raw.cell(tx, "locked").await? {
                    Cell::Bool(b) => b,
                    other => {
                        return Err(Error::invariant(format!(
                            "sale.order.locked returned {other:?}"
                        )));
                    }
                };

                let env = clean_env.with_company(company_id)?;
                let invoices = env.records("account.move")?;
                invoices.check_access(tx, Operation::Create).await?;
                // Make an overlapping request retry against the new advance balance.
                tx.execute(
                    "UPDATE sale_order SET write_date=write_date WHERE id=$1",
                    &[&order_id],
                )
                .await?;
                let account = POLICY.account(tx, &env, company_id).await?;
                let inc = advance::rounding(tx, &order_raw).await?;
                let balance = POLICY.balance(tx, &env, order_id, false).await?;
                let dp_amount = balance.request(
                    &inc,
                    order_total,
                    (method.as_ref() == "percentage").then_some(pct),
                    fixed,
                    confirmed,
                )?;
                let portions = POLICY.deposit(tx, &env, order_id, account, &inc, dp_amount).await?;
                let uom_id = default_unit_uom_id(tx).await?;
                let desc = if method.as_ref() == "percentage" {
                    format!("Down payment of {pct}% ({order_name})")
                } else {
                    format!("Down payment ({order_name})")
                };

                // Record a 0-qty down-payment tracking line on the sales order (including on locked
                // confirmed orders, atomically inside this savepoint under FOR UPDATE).
                if was_locked {
                    order_raw
                        .write_base(tx, RawVals::new().set_cell("locked", Cell::Bool(false)))
                        .await?;
                }
                let mut items = Vec::new();
                for portion in portions {
                    let vals = portion.priced(
                        RawVals::new()
                            .set_cell("order_id", Cell::Id(order_id))
                            .set_cell("name", Cell::Str(desc.clone().into()))
                            .set_cell("product_uom_qty", Cell::Decimal(Decimal::ZERO))
                            .set_cell("product_uom_id", Cell::Id(uom_id)),
                    );
                    let line = env.records("sale.order.line")?.create(tx, vec![vals]).await?;
                    line.write_base(
                        tx,
                        RawVals::new().set_cell("is_downpayment", Cell::Bool(true)),
                    )
                    .await?;
                    let item = portion.item(&desc, false)
                        .set_cell("sale_line_id", Cell::Id(line.ensure_one()?.int()?))
                        .set_cell("product_uom_id", Cell::Id(uom_id));
                    items.push(Command::create(item));
                }
                if was_locked {
                    order_raw
                        .write_base(tx, RawVals::new().set_cell("locked", Cell::Bool(true)))
                        .await?;
                }

                let mut inv_vals = RawVals::new()
                    .set_cell("move_type", Cell::Str("out_invoice".into()))
                    .set_cell("company_id", company)
                    .set_cell("ref", Cell::Str(order_name.as_str().into()))
                    .set_cell("invoice_origin", Cell::Str(order_name.into()))
                    .set_cell(
                        "partner_id",
                        order_raw.cell(tx, "partner_invoice_id").await?,
                    )
                    .set_cell("currency_id", currency_cell)
                    .set_commands("invoice_line_ids", items);
                if let term @ Cell::Id(_) = order_raw.cell(tx, "payment_term_id").await? {
                    inv_vals.insert("invoice_payment_term_id".into(), term);
                }
                // without an order salesperson the invoice takes Accounting's default
                if let salesperson @ Cell::Id(_) = order_raw.cell(tx, "user_id").await? {
                    inv_vals.insert("invoice_user_id".into(), salesperson);
                }

                let invoice = invoices.create(tx, vec![inv_vals]).await?;
                invoice.check_access(tx, Operation::Read).await?;
                advance::check_total(tx, &invoice, dp_amount).await?;
                let inv_id = invoice.ensure_one()?.int()?;
                POLICY.reserve(tx, &order_raw, inv_id, dp_amount).await?;
                wizard.as_records().unlink(tx).await?;
                Ok(inv_id)
            })
            .await?;

        let views = tx
            .query(
                "SELECT res_id::int8 FROM ir_model_data \
                 WHERE module='account' AND name='view_invoice_form' AND model='ir.ui.view'",
                &[],
            )
            .await?;
        let [view] = views.as_slice() else {
            return Err(Error::invariant("The customer invoice form is missing."));
        };
        let view_id: i64 = view
            .try_get(0)
            .map_err(|e| Error::db(format!("invoice form view lookup: {e}")))?;

        Ok(Value::Map(
            ValueMap::from([
                ("type".into(), Value::str("ir.actions.act_window")),
                ("name".into(), Value::str("Down Payment Invoice")),
                ("res_model".into(), Value::str("account.move")),
                ("res_id".into(), Value::Int(inv_id)),
                (
                    "views".into(),
                    Value::list([Value::list([Value::Int(view_id), Value::str("form")])]),
                ),
                ("target".into(), Value::str("current")),
            ])
            .into(),
        ))
    }
}

#[methods(SaleOrder, addon = "sale")]
impl SaleOrder {
    /// Opens the Create Invoice / Down Payment wizard for a confirmed order.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_open_invoice_wizard(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let rec = this.ensure_one()?;
        rec.as_records().check_access(tx, Operation::Write).await?;
        let oid = rec.as_records().ids()[0];
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Create Invoice",
            "res_model": "sale.advance.payment.inv",
            "target": "new",
            "views": [[false, "form"]],
            "context": {"default_sale_order_id": oid},
        }))))
    }
}

#[cfg(test)]
mod tests {
    use super::compute_down_payment_amount;
    use erp_sdk::Decimal;
    use std::str::FromStr;

    #[test]
    fn down_payment_computation_is_exact_and_bounded() {
        let pct = compute_down_payment_amount(
            Decimal::from_str("250.00").unwrap(),
            "percentage",
            Decimal::from(30),
            Decimal::ZERO,
        )
        .unwrap();
        assert_eq!(pct, Decimal::from_str("75.00").unwrap());

        let fixed = compute_down_payment_amount(
            Decimal::from_str("250.00").unwrap(),
            "fixed",
            Decimal::ZERO,
            Decimal::from_str("45.50").unwrap(),
        )
        .unwrap();
        assert_eq!(fixed, Decimal::from_str("45.50").unwrap());

        assert!(
            compute_down_payment_amount(
                Decimal::from(100),
                "percentage",
                Decimal::from(120),
                Decimal::ZERO,
            )
            .is_err()
        );
        assert!(
            compute_down_payment_amount(Decimal::from(100), "fixed", Decimal::ZERO, Decimal::ZERO,)
                .is_err()
        );
    }
}
