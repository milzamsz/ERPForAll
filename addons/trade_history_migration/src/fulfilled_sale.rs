// SPDX-License-Identifier: MIT OR Apache-2.0
//! Restore sales lineage from existing completed stock and posted accounting documents.
use super::originals::{OriginalIds, alias, exact_ids};
use super::*;
use std::collections::BTreeSet;

fn map(value: &Value) -> Result<&ValueMap> {
    match value {
        Value::Map(entries) => Ok(entries),
        _ => Err(Error::validation(
            "Expected original document or line evidence.",
        )),
    }
}

fn group<'a>(data: &'a ValueMap, key: &str) -> Result<&'a ValueMap> {
    data.get(key)
        .map(map)
        .transpose()?
        .filter(|m| !m.is_empty())
        .ok_or_else(|| Error::validation(format!("Missing original {key}.")))
}

fn completed_at(data: &ValueMap) -> Result<DateTime> {
    let raw = text(data, "completed_at")?;
    let (seconds, fraction) = raw.split_once('.').unwrap_or((raw, ""));
    let base = DateTime::parse_odoo(seconds)
        .filter(|t| t.to_string() == seconds)
        .ok_or_else(|| Error::validation("Expected a completed UTC transfer timestamp."))?;
    if fraction.len() > 6 || !fraction.bytes().all(|d| d.is_ascii_digit()) || raw.ends_with('.') {
        return Err(Error::validation(
            "Expected at most six fractional second digits.",
        ));
    }
    let micros = fraction
        .bytes()
        .fold(0_i64, |n, d| n * 10 + i64::from(d - b'0'))
        * 10_i64.pow((6 - fraction.len()) as u32);
    Ok(DateTime::from_micros(base.micros() + micros))
}

fn number(data: &ValueMap, key: &str) -> Result<Decimal> {
    Decimal::from_str(text(data, key)?)
        .ok()
        .filter(|n| *n >= Decimal::ZERO)
        .ok_or_else(|| Error::validation(format!("Expected a nonnegative decimal for {key}.")))
}

#[derive(Default)]
struct Evidence {
    // Ordered, delivered and invoiced in the original sales line unit.
    quantities: BTreeMap<i64, [Decimal; 3]>,
    // Each original downstream item keeps its sales source and quantity.
    stock: BTreeMap<i64, (i64, Decimal)>,
    invoices: BTreeMap<i64, (i64, Decimal)>,
    owners: BTreeMap<i64, i64>,
}

fn resolve_items(
    ids: &OriginalIds,
    model: &str,
    values: &ValueMap,
    out: &mut BTreeMap<i64, (i64, Decimal)>,
) -> Result<Vec<i64>> {
    let mut items = Vec::with_capacity(values.len());
    for (key, value) in values {
        let v = map(value)?;
        let id = ids.get(model, alias(key)?)?;
        let line = ids.get("sale.order.line", alias(text(v, "line")?)?)?;
        let amount = number(v, "quantity")?;
        if amount.is_zero() || out.insert(id, (line, amount)).is_some() {
            return Err(Error::validation(
                "Original quantities must be positive and item identities distinct.",
            ));
        }
        items.push(id);
    }
    Ok(items)
}

async fn check_access(tx: &mut Transaction, records: &Records) -> Result<()> {
    records.check_access(tx, Operation::Write).await?;
    records.lock_for_update(tx, false).await
}

async fn field(tx: &mut Transaction, record: &Records, name: &str, expected: Cell) -> Result<()> {
    if record.cell(tx, name).await? != expected {
        return Err(Error::validation(format!(
            "Historical {} differs on {name}.",
            record.spec().name
        )));
    }
    Ok(())
}

async fn verified_invoices(
    tx: &mut Transaction,
    order: &Records,
    values: &ValueMap,
    ids: &OriginalIds,
    proof: &mut Evidence,
) -> Result<Records> {
    let mut moves = BTreeMap::new();
    for (key, value) in values {
        let id = ids.get("account.move", alias(key)?)?;
        if moves.insert(id, map(value)?).is_some() {
            return Err(Error::validation("Duplicate original invoice."));
        }
    }
    let invoices = order
        .env()
        .records("account.move")?
        .browse(moves.keys().copied())?;
    check_access(tx, &invoices).await?;
    let items = invoices.related(tx, "invoice_line_ids").await?;
    check_access(tx, &items).await?;
    let company = order.cell(tx, "company_id").await?;
    let partner = order.cell(tx, "partner_invoice_id").await?;
    let currency = order.cell(tx, "currency_id").await?;
    for (id, src) in moves {
        let invoice = invoices.browse([id])?;
        let date = text(src, "date")?;
        let date = Date::parse_odoo(date)
            .filter(|d| d.to_string() == date && *d <= Date::today())
            .ok_or_else(|| Error::validation("Expected an original invoice date."))?;
        for (name, value) in [
            ("state", Cell::Str("posted".into())),
            ("move_type", Cell::Str("out_invoice".into())),
            ("ref", Cell::Str(text(src, "reference")?.into())),
            ("company_id", company.clone()),
            ("partner_id", partner.clone()),
            ("currency_id", currency.clone()),
            ("invoice_date", Cell::Date(date)),
            ("amount_total", Cell::Decimal(number(src, "amount_total")?)),
        ] {
            field(tx, &invoice, name, value).await?;
        }
        let originals = resolve_items(
            ids,
            "account.move.line",
            group(src, "items")?,
            &mut proof.invoices,
        )?;
        proof
            .owners
            .extend(originals.into_iter().map(|item| (item, id)));
    }
    exact_ids(&items, proof.invoices.keys().copied())?;
    Ok(items)
}

fn breakdown(map: &BTreeMap<i64, (i64, Decimal)>) -> (Vec<i64>, Vec<i64>, Vec<String>) {
    (
        map.keys().copied().collect(),
        map.values().map(|(l, _)| *l).collect(),
        map.values().map(|(_, q)| q.to_string()).collect(),
    )
}

pub(super) async fn adopt(
    tx: &mut Transaction,
    order: &Records,
    lines: &Records,
    data: &ValueMap,
) -> Result<i64> {
    if order.spec().field("direct_delivery_id").is_none() {
        return Err(Error::validation(
            "Install Sales Inventory before restoring a completed sale.",
        ));
    }
    let qty = group(data, "quantities")?;
    let delivery = group(data, "delivery")?;
    let movements = group(delivery, "moves")?;
    let invoices = group(data, "invoices")?;
    let mut names = Vec::new();
    for name in qty.keys().chain(movements.keys()).chain(invoices.keys()) {
        names.push(alias(name)?.to_owned());
    }
    let picking_alias = alias(text(delivery, "external_id")?)?;
    names.push(picking_alias.to_owned());
    for v in invoices.values() {
        for name in group(map(v)?, "items")?.keys() {
            names.push(alias(name)?.to_owned());
        }
    }
    let ids = OriginalIds::load(tx, &names).await?;
    let mut proof = Evidence::default();
    for (key, value) in qty {
        let row = map(value)?;
        let amounts = [
            number(row, "ordered")?,
            number(row, "delivered")?,
            number(row, "invoiced")?,
        ];
        if amounts[0].is_zero()
            || amounts[1] > amounts[0]
            || amounts[2] > amounts[0]
            || proof
                .quantities
                .insert(ids.get("sale.order.line", alias(key)?)?, amounts)
                .is_some()
        {
            return Err(Error::validation(
                "Original ordered, shipped or billed quantities are inconsistent.",
            ));
        }
    }
    check_access(tx, lines).await?;
    exact_ids(lines, proof.quantities.keys().copied())?;
    let env = order.env();
    let picking_id = ids.get("stock.picking", picking_alias)?;
    let picking = env.records("stock.picking")?.browse([picking_id])?;
    check_access(tx, &picking).await?;
    let moves = picking.related(tx, "move_ids").await?;
    check_access(tx, &moves).await?;
    resolve_items(&ids, "stock.move", movements, &mut proof.stock)?;
    exact_ids(&moves, proof.stock.keys().copied())?;
    let shipped_lines: BTreeSet<_> = proof.stock.values().map(|(line, _)| *line).collect();
    if shipped_lines.len() != moves.len() {
        return Err(Error::validation(
            "A direct shipment requires one original movement per shipped line.",
        ));
    }
    let items = verified_invoices(tx, order, invoices, &ids, &mut proof).await?;
    field(
        tx,
        &picking,
        "name",
        Cell::Str(text(delivery, "number")?.into()),
    )
    .await?;
    field(
        tx,
        &picking,
        "date_done",
        Cell::DateTime(completed_at(delivery)?),
    )
    .await?;
    let company = integer(data, "company_id")?;
    let order_id = order.int()?;
    let (move_ids, stock_sources, stock_qty) = breakdown(&proof.stock);
    let (item_ids, invoice_sources, invoice_qty) = breakdown(&proof.invoices);
    let owners: Vec<_> = proof.owners.values().copied().collect();
    tx.flush().await?;
    let eligible = tx
        .query(
            include_str!("fulfilled_sale.sql"),
            &[
                &order_id,
                &picking_id,
                &move_ids,
                &stock_sources,
                &stock_qty,
                &item_ids,
                &invoice_sources,
                &invoice_qty,
                &owners,
            ],
        )
        .await?;
    if eligible.len() != lines.len() {
        return Err(Error::validation(
            "The original warehouse, movement, invoice or sales item differs from the staged documents.",
        ));
    }
    for row in eligible {
        let id: i64 = row.get(0);
        let actual = [row.get::<_, Decimal>(1), row.get(2), row.get(3)];
        if proof.quantities.get(&id) != Some(&actual) {
            return Err(Error::validation(
                "The original ordered, delivered or invoiced breakdown differs.",
            ));
        }
    }
    let internal = env.sudo(true);
    let receipts = internal.records("trade.history.receipt")?;
    let key = text(data, "external_id")?;
    let digest = text(data, "digest")?;
    let receipt = receipts
        .search(
            tx,
            &(Domain::field("order_model")?.eq("sale.order")
                & Domain::field("order_record_id")?.eq(order_id)),
        )
        .await?;
    let replay = !receipt.is_empty();
    let headers=tx.query("SELECT order_id,picking_id FROM sale_stock_delivery_link WHERE order_id=$1 OR picking_id=$2",&[&order_id,&picking_id]).await?;
    let stock_links=tx.query("SELECT move_id,sale_line_id,bundle_slot FROM sale_stock_delivery_move_link WHERE move_id=ANY($1) OR sale_line_id=ANY($2)",&[&move_ids,&lines.ids()]).await?;
    let invoice_links=tx.query("SELECT invoice_item_id,sale_line_id,bundle_slot FROM sale_invoice_item WHERE invoice_item_id=ANY($1) OR sale_line_id=ANY($2)",&[&item_ids,&lines.ids()]).await?;
    if replay {
        for (name, val) in [
            ("name", Cell::Str(key.into())),
            ("source_digest", Cell::Str(digest.into())),
            ("delivery_digest", Cell::Str(digest.into())),
            ("source_state", Cell::Str("done".into())),
            ("company_id", Cell::Id(company)),
            ("invoice_id", Cell::Null),
        ] {
            field(tx, &receipt, name, val).await?;
        }
        field(tx, order, "state", Cell::Str("sale".into())).await?;
        field(tx, order, "locked", Cell::Bool(true)).await?;
        if headers.len() != 1
            || (headers[0].get::<_, i64>(0), headers[0].get::<_, i64>(1)) != (order_id, picking_id)
        {
            return Err(Error::validation(
                "The completed shipment association changed.",
            ));
        }
        for (actual, expected) in [
            (&stock_links, &proof.stock),
            (&invoice_links, &proof.invoices),
        ] {
            if actual.len() != expected.len()
                || actual.iter().any(|r| {
                    r.get::<_, Option<i64>>(2).is_some()
                        || expected.get(&r.get::<_, i64>(0)).map(|v| v.0) != Some(r.get(1))
                })
            {
                return Err(Error::validation(
                    "The original sales line associations changed.",
                ));
            }
        }
    } else {
        field(tx, order, "state", Cell::Str("draft".into())).await?;
        if order.cell(tx, "locked").await? == Cell::Bool(true)
            || !headers.is_empty()
            || !stock_links.is_empty()
            || !invoice_links.is_empty()
        {
            return Err(Error::validation(
                "A staged sale or downstream document already has commercial history.",
            ));
        }
        for field in ["qty_delivered", "qty_invoiced"] {
            if lines
                .cells(tx, field)
                .await?
                .iter()
                .any(|v| *v != Cell::Decimal(Decimal::ZERO))
            {
                return Err(Error::validation(
                    "The staged sales lines already have fulfilled or invoiced quantities.",
                ));
            }
        }
        order
            .write_base(
                tx,
                RawVals::new()
                    .set_cell("state", Cell::Str("sale".into()))
                    .set_cell("locked", Cell::Bool(true)),
            )
            .await?;
        lines
            .write_base(
                tx,
                RawVals::new().set_cell("qty_delivered_method", Cell::Str("stock_move".into())),
            )
            .await?;
        internal
            .records("sale.stock.delivery.link")?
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
            .records("sale.stock.delivery.move.link")?
            .create(
                tx,
                proof
                    .stock
                    .iter()
                    .map(|(movement, (line, _))| {
                        RawVals::new()
                            .set_cell("company_id", Cell::Id(company))
                            .set_cell("sale_line_id", Cell::Id(*line))
                            .set_cell("move_id", Cell::Id(*movement))
                    })
                    .collect(),
            )
            .await?;
        lines
            .sudo(true)
            .call::<_, ()>(tx, "_refresh_original_delivery", ())
            .await?;
        let sources: BTreeMap<_, _> = proof
            .invoices
            .iter()
            .map(|(item, (line, _))| (*item, *line))
            .collect();
        items
            .sudo(true)
            .call::<_, ()>(tx, "_adopt_original_sale_sources", (sources,))
            .await?;
        tx.invalidate_records(&picking, Some(&["sale_order_id", "sale_order_count"]))
            .await?;
        tx.invalidate_records(
            order,
            Some(&["direct_delivery_id", "delivery_count", "invoice_count"]),
        )
        .await?;
    }
    let delivered = lines.cells(tx, "qty_delivered").await?;
    let invoiced = lines.cells(tx, "qty_invoiced").await?;
    for ((id, d), i) in lines.ids().into_iter().zip(delivered).zip(invoiced) {
        if d != Cell::Decimal(proof.quantities[&id][1])
            || i != Cell::Decimal(proof.quantities[&id][2])
        {
            return Err(Error::validation(
                "Native sales quantities differ from original stock or accounting.",
            ));
        }
    }
    if replay {
        return receipt.int();
    }
    receipts
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(key.into()))
                    .set_cell("source_digest", Cell::Str(digest.into()))
                    .set_cell("delivery_digest", Cell::Str(digest.into()))
                    .set_cell("order_model", Cell::Str("sale.order".into()))
                    .set_cell("order_record_id", Cell::Id(order_id))
                    .set_cell("source_state", Cell::Str("done".into()))
                    .set_cell("company_id", Cell::Id(company)),
            ],
        )
        .await?
        .int()
}
