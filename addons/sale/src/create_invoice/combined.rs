// SPDX-License-Identifier: MIT OR Apache-2.0
//! Explicitly invoice a compatible selection. Reuse each order's own discount,
//! tax and quantity calculation and keep the links to its individual lines.

use super::*;
use erp_addon_base::{
    ir_actions::IrActionsServer,
    server_action::{ActionResult, RunnerCtx},
};
use erp_sdk::BoxFuture;
use erp_sdk::serde_json::json;

#[extend(IrActionsServer, addon = "sale")]
struct InvoiceSelection {
    #[field(selection, selection_add=[("sale_invoice_selected","Create Combined Invoice")], ondelete=[("sale_invoice_selected","cascade")])]
    state: Option<Arc<str>>,
}

erp_addon_base::server_action_runner!(
    /// Open one draft for the selected sales orders.
    INVOICE_SELECTED = { state: "sale_invoice_selected", multi: true, run: selected }
);

fn selected(mut ctx: RunnerCtx<'_>) -> BoxFuture<'_, Result<Option<ActionResult>>> {
    Box::pin(async move {
        let orders = RecordSet::<SaleOrder>::try_from(ctx.records().clone())?;
        let Value::Json(action) = orders
            .as_records()
            .call(ctx.tx(), "action_create_combined_invoice", ())
            .await?
        else {
            return Err(Error::invariant(
                "Combined billing did not open a draft invoice.",
            ));
        };
        Ok(Some(ActionResult::new((*action).clone())?))
    })
}

#[methods(SaleOrder, addon = "sale")]
impl SaleOrder {
    /// Create one invoice only when all selected sales share a billing header.
    #[method]
    #[rpc(effect=write)]
    async fn action_create_combined_invoice(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let orders = this.as_records();
        authorize_billing(tx, orders).await?;
        tx.savepoint(async |tx| issue(tx, orders).await).await
    }
}

async fn issue(tx: &mut Transaction, orders: &Records) -> Result<Value> {
    let mut ids = orders.ids();
    ids.sort_unstable();
    ids.dedup();
    if ids.len() < 2 {
        return Err(Error::user(
            "Select at least two different sales orders to invoice together.",
        ));
    }
    let limit = erp_sdk::params::get_int(tx, &crate::ADDON, LIMIT_KEY).await?;
    if ids.len() as i64 > limit {
        return Err(too_many(limit));
    }
    tx.flush().await?;
    let orders = orders.browse(ids.iter().copied())?;
    orders.lock_for_update(tx, true).await?;
    let first = orders.browse([ids[0]])?;
    let company = admitted_company(tx, &first).await?;
    for field in [
        "company_id",
        "partner_id",
        "partner_invoice_id",
        "currency_id",
        "payment_term_id",
        "user_id",
    ] {
        if orders
            .cells(tx, field)
            .await?
            .windows(2)
            .any(|pair| pair[0] != pair[1])
        {
            return Err(Error::user(
                "Select orders with the same company, customer, invoice address, currency, payment terms and salesperson.",
            ));
        }
        // As on a single invoice, preserve the salesperson ID from the
        // readable order without opening that user's private profile.
        if field == "user_id" {
            continue;
        }
        first
            .related(tx, field)
            .await?
            .check_access(tx, Operation::Read)
            .await?;
    }
    if orders
        .cells(tx, "state")
        .await?
        .iter()
        .any(|s| !matches!(s,Cell::Str(v) if v.as_ref()=="sale"))
        || orders
            .cells(tx, "invoicing_closed")
            .await?
            .contains(&Cell::Bool(true))
    {
        return Err(Error::user("Select confirmed orders with invoicing open."));
    }
    let exceeded=tx.query(
        "SELECT 1 FROM sale_order_line l LEFT JOIN account_tax_sale_order_line_rel r ON r.sale_order_line_id=l.id
          WHERE l.order_id=ANY($1) HAVING COUNT(DISTINCT l.id)>$2 OR COUNT(r.account_tax_id)>$2",
        &[&ids,&limit],
    ).await?;
    if !exceeded.is_empty() {
        return Err(too_many(limit));
    }
    let env = orders
        .env()
        .with_context_replaced(Context::new().with_company_id(company));
    let invoices = env.records("account.move")?;
    invoices.check_access(tx, Operation::Create).await?;
    let mut items = Vec::new();
    let mut names = Vec::new();
    for id in ids {
        let order = orders.browse([id])?;
        let Cell::Str(name) = order.cell(tx, "name").await? else {
            return Err(Error::invariant("A confirmed order needs a number."));
        };
        if !crate::downpayment::POLICY
            .balance(tx, &env, id, false)
            .await?
            .open()
            .is_zero()
        {
            return Err(Error::user(format!(
                "Invoice {name} separately to apply its outstanding down payment."
            )));
        }
        let (kind, rows) = invoice_items(tx, &env, id, limit).await?;
        if kind != "out_invoice" {
            return Err(Error::user(format!(
                "Issue the credit note for {name} separately."
            )));
        }
        if (items.len() + 1 + rows.len()) as i64 > limit {
            return Err(too_many(limit));
        }
        names.push(name.to_string());
        items.push(Command::create(
            RawVals::new()
                .set_cell("display_type", Cell::Str("line_section".into()))
                .set_cell("name", Cell::Str(name))
                .set_cell("sequence", Cell::Int(items.len() as i32 + 1)),
        ));
        for command in rows {
            let Command::Create(values) = command else {
                return Err(Error::invariant("A new invoice must contain new lines."));
            };
            items.push(Command::create(
                values.set_cell("sequence", Cell::Int(items.len() as i32 + 1)),
            ));
        }
    }
    let name = Cell::Str(names.join(", ").into());
    let vals = invoice_values(tx, &first, "out_invoice", company, name, items).await?;
    let invoice = invoices.create(tx, vec![vals]).await?;
    invoice.check_access(tx, Operation::Read).await?;
    Ok(Value::Json(Arc::new(json!({
        "type":"ir.actions.act_window","name":"Customer Invoice","res_model":"account.move",
        "res_id":invoice.int()?,"views":[[false,"form"]],"target":"current"
    }))))
}
