// SPDX-License-Identifier: MIT OR Apache-2.0
//! Keep alternative quotes visible without treating them as confirmed demand.
use crate::request::{PurchaseRequest, PurchaseRequestLine};
use crate::request_exposure::{converted_quantity, db};
use erp_sdk::money::{ExactRatio, Increment, RoundingMode};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{Operation, SearchOptions};
use std::collections::{BTreeMap, BTreeSet};

pub(super) async fn last_vendor(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    product: i64,
) -> Result<Cell> {
    let domain = Domain::from_json(&json!([
        ["company_id", "=", company],
        ["state", "=", "purchase"],
        ["order_line", "any", [["product_id", "=", product]]]
    ]))?;
    let order = env
        .records("purchase.order")?
        .search_with(
            tx,
            &domain,
            &SearchOptions::new()
                .order("date_approve desc, id desc")
                .limit(1),
        )
        .await?;
    if order.is_empty() {
        return Ok(Cell::Null);
    }
    let vendor = order
        .related(tx, "partner_id")
        .await?
        .filtered_access(tx, Operation::Read)
        .await?;
    Ok(vendor.ids().first().copied().map_or(Cell::Null, Cell::Id))
}

const ORDER_LINKS: &str = "SELECT DISTINCT s.request_id, l.order_id
    FROM purchase_request_line s JOIN purchase_order_line l ON l.request_line_id=s.id
    WHERE s.request_id=ANY($1)";

#[methods(PurchaseRequest, addon = "purchase")]
impl PurchaseRequest {
    #[compute(depends = ["line_ids.purchase_line_ids.order_id"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _compute_order_count(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PurchaseRequest>,
    ) -> Result<()> {
        let records = this.as_records();
        let found = crate::readable_links(tx, records, ORDER_LINKS, "purchase.order").await?;
        for (i, count) in crate::counts(records, &found)?.into_iter().enumerate() {
            out.set(i, Self::ORDER_COUNT, count)?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect = read)]
    async fn action_view_orders(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let records = this.ensure_one()?.as_records();
        records.check_access(tx, Operation::Read).await?;
        let found = crate::readable_links(tx, records, ORDER_LINKS, "purchase.order").await?;
        Ok(crate::window(
            "RFQs / Purchase Orders",
            "purchase.order",
            Vec::new(),
            crate::flat(found),
        ))
    }
}

struct Tracking {
    documents: BTreeSet<RecId>,
    quoted: ExactRatio,
    ordered: ExactRatio,
}

#[methods(PurchaseRequestLine, addon = "purchase")]
impl PurchaseRequestLine {
    #[compute(depends = ["product_qty", "uom_id", "purchase_line_ids.product_qty", "purchase_line_ids.uom_id", "purchase_line_ids.order_id.state"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _compute_order_tracking(
        this: &RecordSet<PurchaseRequestLine>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PurchaseRequestLine>,
    ) -> Result<()> {
        let env = this.env();
        let lines = this
            .as_records()
            .origin()
            .related(tx, "purchase_line_ids")
            .await?
            .filtered_access(tx, Operation::Read)
            .await?;
        let orders = lines
            .related(tx, "order_id")
            .await?
            .filtered_access(tx, Operation::Read)
            .await?;
        let mut by_line = BTreeMap::new();
        let mut units = BTreeMap::new();
        if !lines.is_empty() {
            tx.flush().await?;
            for row in tx
                .query(
                    "SELECT s.id, o.id, o.state::text, l.product_qty, l.uom_id, s.uom_id
                    FROM purchase_order_line l JOIN purchase_order o ON o.id=l.order_id
                    JOIN purchase_request_line s ON s.id=l.request_line_id
                    WHERE l.id=ANY($1) AND o.id=ANY($2) AND l.product_id=s.product_id",
                    &[&lines.ids(), &orders.ids()],
                )
                .await?
            {
                let source: i64 = row.try_get(0).map_err(db)?;
                let tracking = by_line.entry(source).or_insert_with(|| Tracking {
                    documents: BTreeSet::new(),
                    quoted: ExactRatio::zero(),
                    ordered: ExactRatio::zero(),
                });
                let order = RecId::from_real(row.try_get(1).map_err(db)?)
                    .ok_or_else(|| Error::invariant("Invalid order ID."))?;
                tracking.documents.insert(order);
                let state: &str = row.try_get(2).map_err(db)?;
                let total = match state {
                    "cancel" => continue,
                    "purchase" => &mut tracking.ordered,
                    _ => &mut tracking.quoted,
                };
                let quantity = converted_quantity(
                    tx,
                    env,
                    &mut units,
                    row.try_get(3).map_err(db)?,
                    row.try_get(4).map_err(db)?,
                    row.try_get(5).map_err(db)?,
                )
                .await?;
                *total = total.checked_add(&quantity)?;
            }
        }

        let precision = Increment::from_places(
            erp_addon_base::decimal_precision::precision_get(env, tx, "Product Unit").await?,
        )?;
        let display = |q: &ExactRatio| q.quantize(&precision, RoundingMode::HalfAwayFromZero);
        for (i, line) in this.iter().enumerate() {
            let qty = line.get(tx, Self::PRODUCT_QTY).await?;
            let (ids, quoted, ordered) = match line
                .as_records()
                .origin()
                .ids()
                .first()
                .and_then(|id| by_line.get(id))
            {
                Some(t) => (
                    t.documents.iter().copied().collect::<Vec<_>>(),
                    display(&t.quoted)?,
                    display(&t.ordered)?,
                ),
                None => (Vec::new(), Decimal::ZERO, Decimal::ZERO),
            };
            out.set(i, Self::ORDER_IDS, ids)?;
            out.set(i, Self::RFQ_QTY, quoted)?;
            out.set(i, Self::ORDERED_QTY, ordered)?;
            out.set(i, Self::REMAINING_QTY, qty - ordered)?;
        }
        Ok(())
    }
}
