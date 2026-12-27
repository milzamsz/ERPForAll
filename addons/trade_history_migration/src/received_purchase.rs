// SPDX-License-Identifier: MIT OR Apache-2.0
//! Admit only a single original inbound transfer already restored by the stock importer.
use super::originals::{OriginalIds, alias, exact_ids};
use super::*;

fn object<'a>(data: &'a ValueMap, key: &str) -> Result<&'a ValueMap> {
    match data.get(key) {
        Some(Value::Map(entries)) => Ok(entries),
        _ => Err(Error::validation(format!(
            "Supply the original {key} mapping."
        ))),
    }
}

struct Evidence {
    amounts: BTreeMap<i64, Decimal>,
    pairs: BTreeMap<i64, i64>,
}

async fn resolve(
    tx: &mut Transaction,
    data: &ValueMap,
    lines: &Records,
    moves: &Records,
) -> Result<Evidence> {
    let quantities = object(data, "received_quantities")?;
    let original_moves = object(data, "purchase_move_lines")?;
    let mut names = Vec::new();
    for k in quantities.keys().chain(original_moves.keys()) {
        names.push(alias(k)?.to_owned());
    }
    let ids = OriginalIds::load(tx, &names).await?;
    let mut amounts = BTreeMap::new();
    for (key, v) in quantities {
        let Value::Str(raw) = v else {
            return Err(Error::validation(
                "Original received quantities must be decimal strings.",
            ));
        };
        let q = Decimal::from_str(raw)
            .ok()
            .filter(|v| *v >= Decimal::ZERO)
            .ok_or_else(|| Error::validation("Invalid original received quantity."))?;
        if amounts
            .insert(ids.get("purchase.order.line", alias(key)?)?, q)
            .is_some()
        {
            return Err(Error::validation("Duplicate original purchase item."));
        }
    }
    exact_ids(lines, amounts.keys().copied())?;
    let mut pairs = BTreeMap::new();
    for (key, v) in original_moves {
        let Value::Str(line_name) = v else {
            return Err(Error::validation(
                "Every movement requires its original purchase item.",
            ));
        };
        let line = ids.get("purchase.order.line", alias(line_name)?)?;
        let movement = ids.get("stock.move", alias(key)?)?;
        if !amounts.contains_key(&line) || pairs.insert(movement, line).is_some() {
            return Err(Error::validation("Invalid original movement ownership."));
        }
    }
    exact_ids(moves, pairs.keys().copied())?;
    Ok(Evidence { amounts, pairs })
}

async fn verified_picking(
    tx: &mut Transaction,
    order: &Records,
    receipts: &Records,
    company: i64,
    stock: &ValueMap,
) -> Result<Records> {
    let original = receipts
        .search(
            tx,
            &(Domain::field("company_id")?.eq(company)
                & Domain::field("order_model")?.eq("stock.picking")
                & Domain::field("name")?.eq(text(stock, "external_id")?)),
        )
        .await?;
    let original = original
        .ensure_one()
        .map_err(|_| Error::validation("Restore the original completed stock receipt first."))?;
    // Reuse the stock replay path to prove all movement/detail identities, quantities, dates,
    // locations and unsupported chains without repeating any stock or valuation effects.
    if completed_receipt::restore(tx, receipts, stock).await? != original.int()? {
        return Err(Error::validation(
            "Completed stock receipt identity changed.",
        ));
    }
    let Cell::Id(picking_id) = original.cell(tx, "order_record_id").await? else {
        return Err(Error::invariant("Missing original stock transfer."));
    };
    let picking = order.env().records("stock.picking")?.browse([picking_id])?;
    if picking.cell(tx, "origin").await? != order.cell(tx, "name").await?
        || picking.cell(tx, "partner_id").await? != order.cell(tx, "partner_id").await?
    {
        return Err(Error::validation(
            "The received transfer differs from the original purchase reference or vendor.",
        ));
    }
    let op = picking.related(tx, "picking_type_id").await?;
    let wh = order.related(tx, "warehouse_id").await?;
    if wh.is_empty()
        || wh.related(tx, "in_type_id").await?.ids() != op.ids()
        || op.related(tx, "warehouse_id").await?.ids() != wh.ids()
    {
        return Err(Error::validation(
            "The original transfer is not a receipt for the purchase warehouse.",
        ));
    }
    Ok(picking)
}

async fn purchase_quantities(
    tx: &mut Transaction,
    order_id: i64,
    move_ids: &[i64],
    line_ids: &[i64],
    proof: &Evidence,
) -> Result<(Vec<i64>, BTreeMap<Decimal, Vec<i64>>)> {
    let mut manual = BTreeMap::<Decimal, Vec<i64>>::new();
    let mut goods = Vec::new();
    // Count mismatched rows before summing, including a second move for the same SKU.
    let rows = tx
        .query(
            include_str!("received_purchase.sql"),
            &[&order_id, &move_ids, &line_ids],
        )
        .await?;
    if rows.len() != proof.amounts.len() {
        return Err(Error::validation("Purchase line membership changed."));
    }
    for r in rows {
        let id: i64 = r.get(0);
        let expected = proof
            .amounts
            .get(&id)
            .ok_or_else(|| Error::validation("A purchase item has no original quantity."))?;
        let received: Option<Decimal> = r.get(2);
        match (r.get::<_, String>(1).as_str(), received) {
            ("goods", actual) if actual.unwrap_or_default() == *expected => goods.push(id),
            ("layout", None) if expected.is_zero() => (),
            ("service", None) => {
                if *expected > Decimal::ZERO {
                    manual.entry(*expected).or_default().push(id);
                }
            }
            _ => {
                return Err(Error::validation(
                    "An original purchase quantity, product, unit or movement relationship differs.",
                ));
            }
        }
    }
    Ok((goods, manual))
}

pub(super) async fn adopt(
    tx: &mut Transaction,
    order: &Records,
    lines: &Records,
    data: &ValueMap,
) -> Result<i64> {
    if order.spec().field("direct_receipt_id").is_none() {
        return Err(Error::validation(
            "Install Purchase Inventory before adopting a goods receipt.",
        ));
    }
    let env = order.env();
    let company = integer(data, "company_id")?;
    let order_id = order.int()?;
    let locked = text(data, "state")? == "done";
    let approval = timestamp(data, "approval_date")?;
    let stock = object(data, "completed_receipt")?;
    if integer(stock, "company_id")? != company
        || approval < timestamp(data, "order_date")?
        || approval > timestamp(stock, "completed_at")?
    {
        return Err(Error::validation(
            "The original order, approval and receipt must agree in company and chronology.",
        ));
    }
    let receipts = env.records("trade.history.receipt")?;
    let owned = Domain::field("company_id")?.eq(company);
    let picking = verified_picking(tx, order, &receipts, company, stock).await?;
    let picking_id = picking.int()?;
    let moves = picking.related(tx, "move_ids").await?;
    lines.check_access(tx, Operation::Write).await?;
    lines.lock_for_update(tx, false).await?;
    let proof = resolve(tx, data, lines, &moves).await?;
    let (move_ids, line_ids): (Vec<_>, Vec<_>) = proof.pairs.iter().map(|(&m, &l)| (m, l)).unzip();
    let (goods, manual) = purchase_quantities(tx, order_id, &move_ids, &line_ids, &proof).await?;
    let key = text(data, "external_id")?;
    let digest = text(data, "digest")?;
    let prior = receipts
        .search(
            tx,
            &(owned
                & Domain::field("order_model")?.eq("purchase.order")
                & Domain::field("name")?.eq(key)),
        )
        .await?;
    let headers = tx
        .query(
            "SELECT company_id,order_id,picking_id FROM purchase_stock_receipt_link
         WHERE order_id=$1 OR picking_id=$2",
            &[&order_id, &picking_id],
        )
        .await?;
    let stored = tx
        .query(
            "SELECT move_id,purchase_line_id FROM purchase_stock_receipt_move_link
         WHERE move_id=ANY($1) OR purchase_line_id=ANY($2)",
            &[&move_ids, &lines.ids()],
        )
        .await?;
    let count = i32::try_from(manual.values().map(Vec::len).sum::<usize>())
        .map_err(|_| Error::validation("Too many services."))?;
    let replay = !prior.is_empty();
    if replay {
        let links: BTreeMap<i64, i64> = stored.iter().map(|r| (r.get(0), r.get(1))).collect();
        // Goods that arrived or were awaited after the restore have receipts of their own.
        if !headers
            .iter()
            .any(|r| (r.get(0), r.get(1), r.get(2)) == (company, order_id, picking_id))
            || proof
                .pairs
                .iter()
                .any(|(movement, line)| links.get(movement) != Some(line))
            || prior.cell(tx, "source_digest").await? != Cell::Str(digest.into())
            || prior.cell(tx, "order_record_id").await? != Cell::Id(order_id)
            || prior.cell(tx, "source_state").await? != Cell::Str(text(data, "state")?.into())
            || prior.cell(tx, "manual_received_count").await? != Cell::Int(count)
            || order.cell(tx, "state").await? != Cell::Str("purchase".into())
            || order.cell(tx, "locked").await? != Cell::Bool(locked)
            || order.cell(tx, "date_approve").await? != Cell::DateTime(approval)
        {
            return Err(Error::validation(
                "The original purchase receipt, approval or movement ownership changed.",
            ));
        }
    } else {
        let has_bill = !tx
            .query(
                "SELECT 1 FROM purchase_direct_bill_line WHERE purchase_line_id=ANY($1) LIMIT 1",
                &[&lines.ids()],
            )
            .await?
            .is_empty();
        if !headers.is_empty()
            || !stored.is_empty()
            || has_bill
            || order.cell(tx, "state").await? != Cell::Str("draft".into())
            || order.cell(tx, "locked").await? == Cell::Bool(true)
            || lines
                .cells(tx, "qty_received")
                .await?
                .iter()
                .any(|v| *v != Cell::Decimal(Decimal::ZERO))
        {
            return Err(Error::validation(
                "Stage a fresh draft with unclaimed transfer and purchase items.",
            ));
        }
        let internal = env.sudo(true);
        internal
            .records("purchase.stock.receipt.link")?
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("order_id", Cell::Id(order_id))
                        .set_cell("picking_id", Cell::Id(picking_id)),
                ],
            )
            .await?;
        internal
            .records("purchase.stock.receipt.move.link")?
            .create(
                tx,
                proof
                    .pairs
                    .iter()
                    .map(|(&m, &l)| {
                        RawVals::new()
                            .set_cell("company_id", Cell::Id(company))
                            .set_cell("move_id", Cell::Id(m))
                            .set_cell("purchase_line_id", Cell::Id(l))
                    })
                    .collect(),
            )
            .await?;
        tx.invalidate_records(
            &picking,
            Some(&["purchase_order_id", "purchase_order_count"]),
        )
        .await?;
        tx.invalidate_records(order, Some(&["direct_receipt_id", "receipt_count"]))
            .await?;
        lines
            .browse(goods.iter().copied())?
            .call::<_, ()>(tx, "_refresh_linked_receipt_quantities", ())
            .await?;
        for (q, ids) in manual {
            lines
                .browse(ids)?
                .write_base(
                    tx,
                    RawVals::new().set_cell("qty_received", Cell::Decimal(q)),
                )
                .await?;
        }
        order
            .write_base(
                tx,
                RawVals::new()
                    .set_cell("state", Cell::Str("purchase".into()))
                    .set_cell("locked", Cell::Bool(locked))
                    .set_cell("date_approve", Cell::DateTime(approval)),
            )
            .await?;
        if !locked {
            order
                .call::<_, ()>(tx, "_record_restored_commitment", ())
                .await?;
            if order.cell(tx, "receipt_missing").await? == Cell::Bool(true) {
                order.call::<_, ()>(tx, "action_create_receipt", ()).await?;
            }
        }
    }
    for (id, qty) in lines
        .ids()
        .into_iter()
        .zip(lines.cells(tx, "qty_received").await?)
    {
        if qty != Cell::Decimal(proof.amounts[&id]) && !(replay && goods.contains(&id)) {
            return Err(Error::validation(
                "Native received quantities differ from the original order.",
            ));
        }
    }
    if replay {
        return prior.int();
    }
    receipts
        .sudo(true)
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(key.into()))
                    .set_cell("source_digest", Cell::Str(digest.into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("order_model", Cell::Str("purchase.order".into()))
                    .set_cell("order_record_id", Cell::Id(order_id))
                    .set_cell("source_state", Cell::Str(text(data, "state")?.into()))
                    .set_cell("manual_received_count", Cell::Int(count)),
            ],
        )
        .await?
        .int()
}
