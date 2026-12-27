// SPDX-License-Identifier: MIT OR Apache-2.0
//! Add one confirmed purchase at a time to an existing vendor bill. Positions
//! identify only the items being appended, even for repeated products.
use super::*;
use erp_addon_account::moves::AccountMove;
use std::collections::BTreeSet;

#[extend(AccountMove, addon = "purchase")]
struct PurchaseBill {}

#[methods(AccountMove, addon = "purchase")]
impl PurchaseBill {
    #[method]
    #[rpc(effect = read)]
    async fn action_add_purchase_order(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let bill = this.as_records().ensure_one()?;
        check_bill(tx, bill).await?;
        this.env()
            .records("purchase.bill.order")?
            .check_access(tx, Operation::Create)
            .await?;
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window", "name": "Add Purchase Order Lines",
            "res_model": "purchase.bill.order", "target": "new",
            "views": [[false, "form"]], "context": {"default_bill_id": bill.int()?}
        }))))
    }
}

#[model(
    name = "purchase.bill.order",
    description = "Add Purchase Order Lines",
    kind = "transient",
    transient_max_age_seconds = 3600,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
struct PurchaseBillOrder {
    #[field(
        many2one,
        comodel = "account.move",
        required = true,
        ondelete = "cascade",
        string = "Vendor Bill"
    )]
    bill_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "bill_id.company_id",
        store = true
    )]
    company_id: Option<RecId>,
    #[field(many2one, comodel = "res.partner", related = "bill_id.partner_id")]
    partner_id: Option<RecId>,
    #[field(many2one, comodel = "res.currency", related = "bill_id.currency_id")]
    currency_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "purchase.order",
        required = true,
        ondelete = "cascade",
        check_company = true,
        string = "Purchase Order"
    )]
    order_id: Option<RecId>,
}

#[methods(PurchaseBillOrder, addon = "purchase")]
impl PurchaseBillOrder {
    #[method]
    #[rpc(effect = write)]
    async fn action_apply(
        this: &RecordSet<PurchaseBillOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wizard = this.as_records().ensure_one()?;
        wizard.check_access(tx, Operation::Write).await?;
        tx.savepoint(async |tx| {
            wizard.lock_for_update(tx, true).await?;
            let bill = wizard.related(tx, "bill_id").await?;
            let order = wizard.related(tx, "order_id").await?;
            append(tx, bill.ensure_one()?, order.ensure_one()?).await
        })
        .await
    }
}

async fn check_bill(tx: &mut Transaction, bill: &Records) -> Result<()> {
    bill.check_access(tx, Operation::Write).await?;
    authorize_fields(
        tx,
        bill,
        &[
            "state",
            "move_type",
            "company_id",
            "partner_id",
            "currency_id",
            "invoice_payment_term_id",
            "invoice_origin",
            "invoice_line_ids",
        ],
    )
    .await?;
    if bill.cell(tx, "move_type").await? != Cell::Str("in_invoice".into())
        || bill.cell(tx, "state").await? != Cell::Str("draft".into())
        || !matches!(bill.cell(tx, "partner_id").await?, Cell::Id(_))
    {
        return Err(Error::user(
            "Save a draft vendor bill with its vendor before adding purchase orders.",
        ));
    }
    Ok(())
}

async fn append(tx: &mut Transaction, bill: &Records, order: &Records) -> Result<Value> {
    let (env, company) = lock_source(tx, order).await?;
    bill.check_access(tx, Operation::Write).await?;
    bill.lock_for_update(tx, true).await?;
    let bill = bill.with_env(env.clone());
    check_bill(tx, &bill).await?;
    // The fiscal position is resolved from the vendor and company. Keep the
    // order lines' mapped tax IDs rather than proposing fresh product taxes.
    for field in ["company_id", "partner_id", "currency_id"] {
        if bill.cell(tx, field).await? != order.cell(tx, field).await? {
            return Err(Error::validation(
                "Choose a confirmed purchase order of the same vendor, company and currency as the bill.",
            ));
        }
    }
    let order_id = order.int()?;
    let bill_id = bill.int()?;
    let limit = erp_sdk::params::get_int(tx, &crate::ADDON, SOURCE_LIMIT).await?;
    let history = crate::bill_history::read(tx, &env, company, order_id, limit).await?;
    let links = tx
        .query(
            "SELECT order_id FROM purchase_direct_bill_line WHERE bill_id=$1 LIMIT $2",
            &[&bill_id, &(limit + 1)],
        )
        .await?;
    let mut orders = BTreeSet::new();
    for row in &links {
        orders.insert(row.try_get::<_, i64>(0).map_err(decode)?);
    }
    // Retry a lost response without restoring items the clerk has removed.
    if !orders.insert(order_id) {
        return document_action(tx, bill_id).await;
    }
    // A draft's payment terms may have been edited since the previous import.
    // Apply the same vendor default to every source with no explicit terms.
    let orders = env.records("purchase.order")?.browse(orders)?;
    authorize_fields(tx, &orders, &["payment_term_id"]).await?;
    let terms = orders.cells(tx, "payment_term_id").await?;
    let vendor_term = if terms.iter().any(Cell::is_null) {
        bill.related(tx, "partner_id")
            .await?
            .cell(tx, "property_supplier_payment_term_id")
            .await?
    } else {
        Cell::Null
    };
    let target = bill.cell(tx, "invoice_payment_term_id").await?;
    if terms.iter().any(|term| {
        let effective = if term.is_null() { &vendor_term } else { term };
        effective != &target
    }) {
        return Err(Error::validation(
            "Use a separate bill for orders with different payment terms.",
        ));
    }
    if !tx
        .query(
            "SELECT 1 FROM account_move m WHERE m.id=$1 AND (
            m.reversal_control_account_id IS NOT NULL OR m.issued_tax_items IS NOT NULL
            OR m.issued_installments IS NOT NULL OR EXISTS (
                SELECT 1 FROM purchase_deposit_item d WHERE d.bill_id=m.id))",
            &[&bill_id],
        )
        .await?
        .is_empty()
        || !crate::deposit::POLICY
            .balance(tx, &env, order_id, false)
            .await?
            .open()
            .is_zero()
    {
        return Err(Error::user(
            "Use a separate, ordinary vendor bill. Bill an order with an open advance from its purchase order so the advance can be deducted.",
        ));
    }
    env.records("account.move.line")?
        .check_access(tx, Operation::Create)
        .await?;
    let rows = tx
        .query(
            "SELECT COALESCE(MAX(sequence)::bigint + 1, 0), COUNT(*) FROM account_move_line
         WHERE move_id=$1 AND display_type='product'",
            &[&bill_id],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::invariant("Missing bill item count."))?;
    let first = i32::try_from(row.try_get::<_, i64>(0).map_err(decode)?)
        .map_err(|_| Error::validation("The bill has no free line positions."))?;
    let existing: i64 = row.try_get(1).map_err(decode)?;
    let (items, sources) = billable_items(tx, &env, company, order_id, limit, first).await?;
    if items.is_empty() {
        return Err(Error::user(
            "There are no remaining quantities to bill on that purchase order.",
        ));
    }
    let used = existing.max(i64::try_from(history.link_count.max(links.len())).map_err(decode)?);
    if used
        .checked_add(i64::try_from(items.len()).map_err(decode)?)
        .is_none_or(|n| n > limit)
    {
        return Err(Error::validation(format!(
            "Adding this order would exceed {SOURCE_LIMIT} ({limit}) purchase items."
        )));
    }
    let Cell::Str(name) = order.cell(tx, "name").await? else {
        return Err(Error::invariant("The purchase order has no number."));
    };
    let origin = match bill.cell(tx, "invoice_origin").await? {
        Cell::Str(was) if !was.is_empty() => format!("{was}, {name}").into(),
        _ => name,
    };
    publish_order(tx, order_id, company).await?;
    bill.write(
        tx,
        RawVals::new()
            .set_cell("invoice_origin", Cell::Str(origin))
            .set_commands("invoice_line_ids", items),
    )
    .await?;
    if matches!(bill.cell(tx, "amount_total").await?, Cell::Decimal(total) if total < Decimal::ZERO)
    {
        return Err(Error::user(
            "Record a negative total as a vendor credit note in Accounting.",
        ));
    }
    link_items(tx, company, order_id, bill_id, &sources, first).await?;
    document_action(tx, bill_id).await
}
