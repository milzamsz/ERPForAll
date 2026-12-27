// SPDX-License-Identifier: MIT OR Apache-2.0
//! A workflow approves the confirmed amount and discount once. Check edits through the
//! line model so that a direct import and an order form command meet the same control.
use std::collections::BTreeMap;

use erp_addon_approvals::routing;
use erp_addon_sale::{SaleOrderLine, order::given_id};
use erp_sdk::{Operation, prelude::*};

use super::{CONFIRM, DISCOUNT, db, facts};

#[extend(SaleOrderLine, addon = "sale_approvals")]
struct ReviewedLines {}

#[methods(SaleOrderLine, addon = "sale_approvals")]
impl ReviewedLines {
    #[method(override)]
    async fn create(
        this: &RecordSet<SaleOrderLine>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let lines = this.as_records();
        let mut ids = Vec::new();
        for vals in &vals_list {
            if let Some(id) = given_id(lines.env(), vals, "order_id")? {
                ids.push(id.get());
            }
        }
        let orders = lines.env().records("sale.order")?.browse(ids)?;
        let before = terms(tx, &orders).await?;
        if before.is_empty() {
            return sup.call(tx, lines, (vals_list,)).await;
        }
        tx.savepoint(async |tx| {
            let created = sup.call(tx, lines, (vals_list,)).await?;
            check(tx, &orders, &before).await?;
            Ok(created)
        })
        .await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<SaleOrderLine>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let lines = this.as_records();
        let commercial = [
            "price_unit",
            "discount",
            "tax_ids",
            "product_id",
            "product_uom_id",
            "product_uom_qty",
            "bundle_choices",
        ];
        if !commercial
            .iter()
            .any(|key| vals.contains(key) || vals.commands(key).is_some())
        {
            return sup.call(tx, lines, (vals,)).await;
        }
        lines.check_access(tx, Operation::Write).await?;
        let orders = lines.related(tx, "order_id").await?;
        let before = terms(tx, &orders).await?;
        if before.is_empty() {
            return sup.call(tx, lines, (vals,)).await;
        }
        tx.savepoint(async |tx| {
            sup.call(tx, lines, (vals,)).await?;
            check(tx, &orders, &before).await
        })
        .await
    }
}

struct Terms {
    company: i64,
    partner: i64,
    currency: i64,
    amount: Decimal,
    discount: Decimal,
    reduction: Option<Decimal>,
}

async fn terms(tx: &mut Transaction, orders: &Records) -> Result<BTreeMap<i64, Terms>> {
    if orders.is_empty()
        || !orders
            .cells(tx, "state")
            .await?
            .contains(&Cell::Str("sale".into()))
    {
        return Ok(BTreeMap::new());
    }
    orders.check_access(tx, Operation::Write).await?;
    orders.lock_for_update(tx, true).await?;
    tx.flush().await?;
    let sql = format!(
        "SELECT o.id, o.company_id, o.partner_id, o.currency_id, abs(o.amount_total),
                (SELECT {DISCOUNT} FROM sale_order_line l WHERE l.order_id=o.id)
         FROM sale_order o
         WHERE o.id=ANY($1) AND o.state='sale' AND EXISTS (
             SELECT FROM ir_approval_policy p WHERE p.company_id=o.company_id
             AND p.model='sale.order' AND p.method=$2 AND p.active
             AND p.review_mode IN ('workflow','additional'))"
    );
    let mut terms = BTreeMap::new();
    for row in tx.query(&sql, &[&orders.ids(), &CONFIRM]).await? {
        let id = row.try_get(0).map_err(db)?;
        let company = row.try_get(1).map_err(db)?;
        terms.insert(
            id,
            Terms {
                company,
                partner: row.try_get(2).map_err(db)?,
                currency: row.try_get(3).map_err(db)?,
                amount: row.try_get(4).map_err(db)?,
                discount: row.try_get(5).map_err(db)?,
                reduction: super::reduction(tx, &orders.browse([id])?, company).await?,
            },
        );
    }
    Ok(terms)
}

async fn check(
    tx: &mut Transaction,
    orders: &Records,
    before: &BTreeMap<i64, Terms>,
) -> Result<()> {
    for (id, current) in terms(tx, orders).await? {
        let Some(old) = before.get(&id) else {
            return Err(Error::invariant("Missing approved sales terms."));
        };
        if current.amount <= old.amount
            && current.discount <= old.discount
            && current.reduction <= old.reduction
        {
            continue;
        }
        let values = facts(
            current.amount,
            current.currency,
            current.partner,
            &current.discount.to_string(),
            current.reduction,
        );
        if routing::reviews(tx, orders, CONFIRM, current.company, &values).await? {
            return Err(Error::user(
                "The higher total, discount or price reduction needs another review. Submit a new quotation for the change.",
            ));
        }
    }
    Ok(())
}
