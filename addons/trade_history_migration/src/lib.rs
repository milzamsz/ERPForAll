// SPDX-License-Identifier: MIT OR Apache-2.0
//! Restore already-confirmed service orders during a cutover without executing today's
//! commercial workflow. The source ledger, invoices, timesheets and stock each retain
//! their own import and reconciliation controls.

use erp_sdk::prelude::*;
use erp_sdk::{Operation, Value, ValueMap};
use std::collections::BTreeMap;
use std::str::FromStr;

mod acceptance;
mod completed_receipt;
mod customer_amendment;
mod fulfilled_sale;
mod invoiced_sale;
mod multi_invoiced_sale;
mod open_delivery;
mod originals;
mod received_purchase;
mod service_progress;
mod verified_sale;

erp_sdk::addon!(
    name = "trade_history_migration",
    depends = ["base", "sale", "purchase"]
);

/// Immutable evidence that a particular source document's state was restored.
#[model(
    name = "trade.history.receipt", description = "Historical Order Import Receipt",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [
        ("_source_uniq", "UNIQUE(company_id, order_model, name)", "A source order can be restored once."),
        ("_target_uniq", "UNIQUE(order_model, order_record_id)", "A target order can have one source receipt.")
    ]
)]
pub struct TradeHistoryReceipt {
    /// Stable, qualified external identity of the source header.
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    /// SHA-256 of the export header, its lines and downstream references.
    #[field(char, required = true)]
    pub source_digest: Option<Arc<str>>,
    /// Evidence digest for restored acceptance metadata, if supplied independently.
    #[field(char)]
    pub acceptance_digest: Option<Arc<str>>,
    /// Original open transfer evidence, sealed after reconciling its sales-line reservations.
    #[field(char)]
    pub delivery_digest: Option<Arc<str>>,
    /// Evidence of one source-recorded change of customer before fulfilling or billing this sale.
    #[field(char)]
    pub customer_amendment_digest: Option<Arc<str>>,
    #[field(many2one, comodel = "res.partner", ondelete = "restrict")]
    pub previous_customer_id: Option<RecId>,
    #[field(many2one, comodel = "res.partner", ondelete = "restrict")]
    pub amended_customer_id: Option<RecId>,
    #[field(datetime)]
    pub customer_amended_at: Option<DateTime>,
    #[field(datetime)]
    pub previous_sale_date: Option<DateTime>,
    #[field(datetime)]
    pub amended_sale_date: Option<DateTime>,
    /// Target commercial document model.
    #[field(char, required = true)]
    pub order_model: Option<Arc<str>>,
    /// Target commercial document. Its model and company are checked on import.
    #[field(many2one_reference, model_field = "order_model", required = true)]
    pub order_record_id: i64,
    /// State in the source system, including the former locked-and-done state.
    #[field(char, required = true)]
    pub source_state: Option<Arc<str>>,
    /// Original invoice fully attributed to this historical sale.
    #[field(
        many2one,
        comodel = "account.move",
        ondelete = "restrict",
        groups = "account.group_account_readonly"
    )]
    pub invoice_id: Option<RecId>,
    /// Number of purchase lines with a source-proven manual service receipt.
    #[field(integer, required = true, default = 0)]
    pub manual_received_count: i32,
    /// Subsequent source-issued advances in manual purchase receipts.
    #[field(
        one2many,
        comodel = "trade.service.receipt.change",
        inverse_name = "receipt_id",
        readonly = true,
        copy = false
    )]
    pub service_change_ids: Vec<RecId>,
    /// Owning legal entity.
    #[field(many2one, comodel = "res.company", required = true, index = true)]
    pub company_id: Option<RecId>,
}

fn text<'a>(data: &'a ValueMap, key: &str) -> Result<&'a str> {
    match data.get(key) {
        Some(Value::Str(value)) if !value.is_empty() => Ok(value.as_ref()),
        _ => Err(Error::validation(format!(
            "Historical order requires {key}."
        ))),
    }
}

fn integer(data: &ValueMap, key: &str) -> Result<i64> {
    match data.get(key) {
        Some(Value::Int(value)) if *value >= 0 => Ok(*value),
        _ => Err(Error::validation(format!(
            "Historical order requires a nonnegative {key}."
        ))),
    }
}

fn timestamp(data: &ValueMap, key: &str) -> Result<DateTime> {
    DateTime::parse_odoo(text(data, key)?)
        .filter(|stamp| *stamp <= DateTime::now())
        .ok_or_else(|| {
            Error::validation(format!(
                "Historical {key} must be a past UTC date and time."
            ))
        })
}

#[methods(TradeHistoryReceipt)]
impl TradeHistoryReceipt {
    /// Admit one independently staged service order and store its state and original date.
    /// Only the migration role and a system administrator together can restore a state.
    #[method]
    #[rpc(effect = write, model)]
    async fn restore_service_order(
        this: &RecordSet<TradeHistoryReceipt>,
        tx: &mut Transaction,
        evidence: Value,
    ) -> Result<i64> {
        admit(tx, this.as_records(), evidence, Route::Service).await
    }

    /// Apply a later, source-identified manual service receipt on a restored purchase line.
    #[method]
    #[rpc(effect = write, model)]
    async fn advance_service_receipt(
        this: &RecordSet<TradeHistoryReceipt>,
        tx: &mut Transaction,
        evidence: Value,
    ) -> Result<i64> {
        let receipts = this.as_records();
        let data = evidence_map(tx, receipts, evidence).await?;
        tx.savepoint(async |tx| service_progress::advance(tx, receipts, &data).await)
            .await
    }

    /// Restore the witnessed change of the sole customer on an unused historical service sale.
    #[method]
    #[rpc(effect = write, model)]
    async fn restore_sale_customer_change(
        this: &RecordSet<TradeHistoryReceipt>,
        tx: &mut Transaction,
        evidence: Value,
    ) -> Result<i64> {
        let receipts = this.as_records();
        let data = evidence_map(tx, receipts, evidence).await?;
        tx.savepoint(async |tx| customer_amendment::restore(tx, receipts, &data).await)
            .await
    }

    /// Preserve the original customer acceptance on an already receipted sale.
    #[method]
    #[rpc(effect = write, model)]
    async fn restore_sale_acceptance(
        this: &RecordSet<TradeHistoryReceipt>,
        tx: &mut Transaction,
        evidence: Value,
    ) -> Result<i64> {
        let receipts = this.as_records();
        let data = evidence_map(tx, receipts, evidence).await?;
        tx.savepoint(async |tx| acceptance::restore(tx, receipts, &data).await)
            .await
    }

    /// Restore original completion times for a fully evidenced, non-storable incoming receipt.
    #[method]
    #[rpc(effect = write, model)]
    async fn restore_completed_receipt(
        this: &RecordSet<TradeHistoryReceipt>,
        tx: &mut Transaction,
        evidence: Value,
    ) -> Result<i64> {
        let receipts = this.as_records();
        let data = evidence_map(tx, receipts, evidence).await?;
        tx.savepoint(async |tx| completed_receipt::restore(tx, receipts, &data).await)
            .await
    }

    /// Relate a verified original open shipment to its receipted and fully billed sale.
    #[method]
    #[rpc(effect = write, model)]
    async fn restore_open_delivery(
        this: &RecordSet<TradeHistoryReceipt>,
        tx: &mut Transaction,
        evidence: Value,
    ) -> Result<i64> {
        let receipts = this.as_records();
        let data = evidence_map(tx, receipts, evidence).await?;
        tx.savepoint(async |tx| open_delivery::restore(tx, receipts, &data).await)
            .await
    }

    /// Bind an independently completed original inbound transfer to a staged purchase order.
    #[method]
    #[rpc(effect = write, model)]
    async fn restore_received_purchase(
        this: &RecordSet<TradeHistoryReceipt>,
        tx: &mut Transaction,
        evidence: Value,
    ) -> Result<i64> {
        admit(tx, this.as_records(), evidence, Route::ReceivedPurchase).await
    }

    /// Reconnect a completed outbound transfer and posted customer invoices to a closed sale.
    #[method]
    #[rpc(effect = write, model)]
    async fn restore_fulfilled_sale(
        this: &RecordSet<TradeHistoryReceipt>,
        tx: &mut Transaction,
        evidence: Value,
    ) -> Result<i64> {
        admit(tx, this.as_records(), evidence, Route::FulfilledSale).await
    }

    /// Restore original invoice links. Open sales require the complete transfer and
    /// invoices lists with matching delivered and billed quantities and invoice policies.
    #[method]
    #[rpc(effect = write, model)]
    async fn restore_invoiced_sale(
        this: &RecordSet<TradeHistoryReceipt>,
        tx: &mut Transaction,
        evidence: Value,
    ) -> Result<i64> {
        admit(tx, this.as_records(), evidence, Route::InvoicedSale).await
    }
}

#[derive(Copy, Clone, PartialEq, Eq)]
enum Route {
    Service,
    ReceivedPurchase,
    InvoicedSale,
    FulfilledSale,
}

async fn admit(
    tx: &mut Transaction,
    receipts: &Records,
    evidence: Value,
    route: Route,
) -> Result<i64> {
    let data = evidence_map(tx, receipts, evidence).await?;
    tx.savepoint(async |tx| restore(tx, receipts, &data, route).await)
        .await
}

async fn evidence_map(
    tx: &mut Transaction,
    receipts: &Records,
    evidence: Value,
) -> Result<Arc<ValueMap>> {
    let env = receipts.env();
    if !env.su()
        && (!tx.has_group(env, "base.group_system").await?
            || !tx
                .has_group(env, "trade_history_migration.group_trade_history_import")
                .await?)
    {
        return Err(Error::access(
            "Historical order import requires a migration administrator.",
        ));
    }
    let Value::Map(data) = evidence else {
        return Err(Error::validation(
            "Historical order evidence must be an object.",
        ));
    };
    Ok(data)
}

/// Validate the native line identities and manual receipt method before restoring quantities.
async fn manual_receipts(
    tx: &mut Transaction,
    lines: &Records,
    data: &ValueMap,
    model: &str,
) -> Result<BTreeMap<i64, Decimal>> {
    let Some(value) = data.get("manual_receipts") else {
        return Ok(BTreeMap::new());
    };
    let Value::Map(values) = value else {
        return Err(Error::validation(
            "Manual receipts must map purchase line IDs to decimal quantities.",
        ));
    };
    if model != "purchase.order" || values.len() > lines.len() {
        return Err(Error::validation(
            "Manual receipts must belong to this service purchase order.",
        ));
    }
    let methods = lines.cells(tx, "qty_received_method").await?;
    let eligible: std::collections::BTreeSet<i64> = lines
        .ids()
        .into_iter()
        .zip(methods)
        .filter_map(|(id, method)| (method == Cell::Str("manual".into())).then_some(id))
        .collect();
    let mut result = BTreeMap::new();
    for (key, value) in values.iter() {
        let id = key
            .parse::<i64>()
            .ok()
            .filter(|id| id.to_string() == key.as_str() && eligible.contains(id))
            .ok_or_else(|| {
                Error::validation("The manual receipt is not a service line of this order.")
            })?;
        let Value::Str(text) = value else {
            return Err(Error::validation(
                "A manual receipt quantity must be an exact decimal string.",
            ));
        };
        let qty = Decimal::from_str(text)
            .ok()
            .filter(|qty| *qty > Decimal::ZERO)
            .ok_or_else(|| Error::validation("A manual receipt quantity must be positive."))?;
        result.insert(id, qty);
    }
    Ok(result)
}

// The order alias is already locked by the caller. An imported identity or
// a second export would make this existing service draft ambiguous.
async fn require_single_purchase_alias(tx: &mut Transaction, order_id: i64) -> Result<()> {
    let aliases = tx.query(
        "SELECT id FROM ir_model_data WHERE model='purchase.order' AND res_id=$1 LIMIT 2 FOR SHARE",
        &[&order_id],
    ).await?;
    if aliases.len() != 1 {
        return Err(Error::validation(
            "An exported service purchase must have a single external identity.",
        ));
    }
    Ok(())
}

fn goods_refusal() -> Error {
    Error::validation(
        "For goods, provide the completed purchase receipt or the original sales delivery and posted invoices. An open sale needs the invoices list, matching delivered and billed quantities, and each line's invoice_policy. Without this evidence, import a new order with only the quantity still to deliver, keep the old order number as its customer reference, and enter goods that are invoiced but not delivered and customer advances through the opening balances.",
    )
}

async fn restore(
    tx: &mut Transaction,
    receipts: &Records,
    data: &ValueMap,
    route: Route,
) -> Result<i64> {
    let model = text(data, "model")?;
    let source_state = text(data, "state")?;
    let native_state = match (model, source_state) {
        ("sale.order", "sale" | "done") => "sale",
        ("purchase.order", "purchase" | "done") => "purchase",
        ("purchase.order", "draft" | "cancel") => source_state,
        _ => {
            return Err(Error::validation(
                "Unsupported historical order model or state.",
            ));
        }
    };
    let sale_with_goods = matches!(route, Route::InvoicedSale | Route::FulfilledSale);
    let open_sale =
        route == Route::InvoicedSale && data.contains_key("invoices") && source_state == "sale";
    if sale_with_goods && (model, source_state) == ("sale.order", "sale") && !open_sale {
        return Err(goods_refusal());
    }
    if sale_with_goods
        && (model != "sale.order"
            || !(source_state == "done" || open_sale)
            || !matches!(data.get("source_has_stock_moves"), Some(Value::Bool(true))))
    {
        return Err(Error::validation(
            "Invoice adoption requires a completed historical sale with stock movements.",
        ));
    }
    if route == Route::ReceivedPurchase
        && (model != "purchase.order"
            || !matches!(source_state, "purchase" | "done")
            || !matches!(data.get("source_has_stock_moves"), Some(Value::Bool(true))))
    {
        return Err(Error::validation(
            "Supply the original approved purchase order with its completed receipt.",
        ));
    }
    if route == Route::Service
        && !matches!(data.get("source_has_stock_moves"), Some(Value::Bool(false)))
    {
        return Err(goods_refusal());
    }
    let key = text(data, "external_id")?;
    let digest = text(data, "digest")?;
    let open_purchase = model == "purchase.order" && matches!(source_state, "draft" | "cancel");
    let exported_service = route == Route::Service
        && matches!(
            (model, source_state),
            ("sale.order", "done") | ("purchase.order", "purchase")
        );
    let (namespace, alias) = key
        .split_once('.')
        .filter(|(ns, name)| {
            !name.is_empty()
                && (*ns == "__import__"
                    || ((open_purchase || exported_service) && *ns == "__export__"))
        })
        .ok_or_else(|| {
            Error::validation("This historical order requires an eligible external ID.")
        })?;
    if key.len() > 240
        || !key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'.')
        || digest.len() != 64
        || !digest.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err(Error::validation(
            "Invalid source identity or evidence SHA-256.",
        ));
    }
    let order_date = timestamp(data, "order_date")?;
    let approved = if model == "purchase.order" {
        Some(timestamp(data, "approval_date")?)
    } else {
        None
    };
    let company = integer(data, "company_id")?;
    let id = integer(data, "order_id")?;
    let env = receipts.env();
    if env.company_id()? != Some(company) {
        return Err(Error::access(
            "Select the historical order's company before restoring it.",
        ));
    }
    let binding = tx
        .query(
            "SELECT 1 FROM ir_model_data WHERE module=$1 AND name=$2 AND model=$3 AND res_id=$4 FOR SHARE",
            &[&namespace, &alias, &model, &id],
        )
        .await?;
    if binding.len() != 1 {
        return Err(Error::validation(
            "The source external ID does not resolve to this staged order.",
        ));
    }
    let order = env.records(model)?.browse([id])?;
    order.check_access(tx, Operation::Write).await?;
    order.lock_for_update(tx, route == Route::Service).await?;
    let exported_purchase =
        exported_service && model == "purchase.order" && namespace == "__export__";
    if exported_purchase {
        require_single_purchase_alias(tx, id).await?;
    }
    let total = Decimal::from_str(text(data, "amount_total")?)
        .map_err(|_| Error::validation("Historical order total must be a decimal."))?;
    for (field, expected) in [
        ("company_id", Cell::Id(company)),
        ("name", Cell::Str(text(data, "number")?.into())),
        ("partner_id", Cell::Id(integer(data, "partner_id")?)),
        ("currency_id", Cell::Id(integer(data, "currency_id")?)),
        ("amount_total", Cell::Decimal(total)),
        ("date_order", Cell::DateTime(order_date)),
    ] {
        if order.cell(tx, field).await? != expected {
            if matches!(field, "partner_id" | "date_order")
                && route == Route::Service
                && model == "sale.order"
                && customer_amendment::matches_original(
                    tx,
                    id,
                    company,
                    key,
                    digest,
                    integer(data, "partner_id")?,
                    order_date,
                )
                .await?
            {
                continue;
            }
            return Err(Error::validation(format!(
                "Order differs from historical evidence on {field}."
            )));
        }
    }
    let lines = order.related(tx, "order_line").await?;
    if i64::try_from(lines.len()).ok() != Some(integer(data, "line_count")?) {
        return Err(Error::validation(
            "Order lines differ from historical evidence.",
        ));
    }
    if route == Route::FulfilledSale {
        return fulfilled_sale::adopt(tx, &order, &lines, data).await;
    }
    if route == Route::InvoicedSale {
        if data.contains_key("invoices") {
            return multi_invoiced_sale::adopt(tx, &order, &lines, data).await;
        }
        return invoiced_sale::adopt(tx, &order, &lines, data).await;
    }
    if route == Route::ReceivedPurchase {
        return received_purchase::adopt(tx, &order, &lines, data).await;
    }
    let products = lines.related(tx, "product_id").await?;
    if products
        .cells(tx, "type")
        .await?
        .iter()
        .any(|v| !matches!(v, Cell::Str(kind) if kind.as_ref() == "service"))
    {
        return Err(goods_refusal());
    }
    if model == "purchase.order" {
        lines.check_access(tx, Operation::Write).await?;
        lines.lock_for_update(tx, true).await?;
    }
    let manual = manual_receipts(tx, &lines, data, model).await?;
    let count =
        i32::try_from(manual.len()).map_err(|_| Error::validation("Too many manual receipts."))?;
    let locked = source_state == "done";
    let completed = order.cell(tx, "state").await? == Cell::Str(native_state.into())
        && order.cell(tx, "locked").await? == Cell::Bool(locked);
    let receipt = env
        .sudo(true)
        .records("trade.history.receipt")?
        .search(
            tx,
            &(Domain::field("company_id")?.eq(company)
                & Domain::field("order_model")?.eq(model)
                & Domain::field("name")?.eq(key)),
        )
        .await?;
    if !receipt.is_empty() {
        if !completed
            || receipt.cell(tx, "invoice_id").await? != Cell::Null
            || receipt.cell(tx, "order_record_id").await? != Cell::Id(id)
            || receipt.cell(tx, "source_digest").await? != Cell::Str(digest.into())
            || receipt.cell(tx, "manual_received_count").await? != Cell::Int(count)
            || receipt.cell(tx, "source_state").await? != Cell::Str(source_state.into())
            || (approved.is_some()
                && order.cell(tx, "date_approve").await?
                    != approved.map_or(Cell::Null, Cell::DateTime))
        {
            return Err(Error::validation(
                "A previously restored order or its evidence changed.",
            ));
        }
        if model == "purchase.order" {
            let mut expected_quantities = manual;
            let advances = tx.query(
                "SELECT line_id::bigint, previous_quantity, received_quantity FROM trade_service_receipt_change WHERE receipt_id=$1 ORDER BY id",
                &[&receipt.ensure_one()?.int()?],
            ).await?;
            for change in advances {
                let line: i64 = change.get(0);
                let expected = expected_quantities.entry(line).or_default();
                if *expected != change.get::<_, Decimal>(1) {
                    return Err(Error::validation(
                        "The original manual receipt differs from its later evidence.",
                    ));
                }
                *expected = change.get(2);
            }
            let quantities = lines.cells(tx, "qty_received").await?;
            for (id, quantity) in lines.ids().into_iter().zip(quantities) {
                let expected = expected_quantities
                    .get(&id)
                    .copied()
                    .unwrap_or(Decimal::ZERO);
                if quantity != Cell::Decimal(expected) {
                    return Err(Error::validation(
                        "Previously restored service receipts differ from this evidence.",
                    ));
                }
            }
        }
        return receipt.ensure_one()?.int();
    }
    // An existing local review must never be replaced by imported approval evidence.
    if exported_purchase
        && (order.cell(tx, "date_approve").await? != Cell::Null
            || !tx.query(
                "SELECT 1 FROM ir_approval_request WHERE target_model=$1 AND document_id=$2 LIMIT 1",
                &[&model, &id],
            ).await?.is_empty())
    {
        return Err(Error::validation(
            "The staged purchase already has a local approval history.",
        ));
    }
    let expected_staging_state = if model == "purchase.order" && source_state == "cancel" {
        "cancel"
    } else {
        "draft"
    };
    if order.cell(tx, "state").await? != Cell::Str(expected_staging_state.into())
        || order.cell(tx, "locked").await? == Cell::Bool(true)
    {
        return Err(Error::validation(
            "The staged order must be unlocked and in its expected original or draft state.",
        ));
    }
    for field in ["picking_ids", "invoice_ids"] {
        if order.spec().field(field).is_some() && !order.related(tx, field).await?.is_empty() {
            return Err(Error::validation(
                "This draft already has downstream documents.",
            ));
        }
    }
    if model == "purchase.order"
        && lines
            .cells(tx, "qty_received")
            .await?
            .iter()
            .any(|qty| *qty != Cell::Decimal(Decimal::ZERO))
    {
        return Err(Error::validation(
            "A staged service line has an unexpected preexisting receipt.",
        ));
    }
    let mut lines_by_quantity = BTreeMap::<Decimal, Vec<i64>>::new();
    for (id, quantity) in manual {
        lines_by_quantity.entry(quantity).or_default().push(id);
    }
    for (quantity, ids) in lines_by_quantity {
        lines
            .browse(ids)?
            .write_base(
                tx,
                RawVals::new().set_cell("qty_received", Cell::Decimal(quantity)),
            )
            .await?;
    }
    let mut vals = RawVals::new()
        .set_cell("state", Cell::Str(native_state.into()))
        .set_cell("locked", Cell::Bool(locked));
    if let Some(date) = approved {
        vals.insert("date_approve".into(), Cell::DateTime(date));
    }
    order.write_base(tx, vals).await?;
    if model == "purchase.order" && source_state == "purchase" {
        order
            .call::<_, ()>(tx, "_record_restored_commitment", ())
            .await?;
    }
    let receipt = env
        .sudo(true)
        .records("trade.history.receipt")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(key.into()))
                    .set_cell("source_digest", Cell::Str(digest.into()))
                    .set_cell("source_state", Cell::Str(source_state.into()))
                    .set_cell("manual_received_count", Cell::Int(count))
                    .set_cell("order_model", Cell::Str(model.into()))
                    .set_cell("order_record_id", Cell::Id(id))
                    .set_cell("company_id", Cell::Id(company)),
            ],
        )
        .await?;
    receipt.ensure_one()?.int()
}
