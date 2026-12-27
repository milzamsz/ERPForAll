// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::wire::*;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::Value as J;
use std::collections::BTreeMap;

/// The receipt accounts for exact quantities. Reject a product whose UoM would silently round
/// the corresponding move line or whose current storage policy differs from the recorded sale.
async fn validate_item(tx: &mut Transaction, env: &Env, row: &J) -> Result<bool> {
    let stocked = row["storable"]
        .as_bool()
        .ok_or_else(|| invalid("Missing receipt inventory policy."))?;
    let product = env
        .records("product.product")?
        .browse([id(&row["product_id"])?])?;
    if product.cell(tx, "is_storable").await? != Cell::Bool(stocked) {
        return Err(invalid(
            "The product inventory policy changed since this receipt was priced.",
        ));
    }
    if !stocked {
        return Ok(false);
    }
    let tracking = text(
        product
            .related(tx, "product_tmpl_id")
            .await?
            .cell(tx, "tracking")
            .await?,
    )?;
    let qty = positive(&row["qty"])?;
    validate_tracking(&tracking, row["lot_name"].as_str(), qty)?;
    let unit = env.records("uom.uom")?.browse([id(&row["uom_id"])?])?;
    let rounded: Decimal = unit.call(tx, "round", (qty,)).await?;
    if rounded != qty {
        return Err(invalid(
            "The receipt quantity does not match the inventory unit rounding.",
        ));
    }
    Ok(true)
}

fn validate_tracking(mode: &str, name: Option<&str>, qty: Decimal) -> Result<()> {
    match (mode, name) {
        ("none", None) | ("lot", Some(_)) => Ok(()),
        ("serial", Some(_)) if qty == Decimal::ONE => Ok(()),
        ("serial", Some(_)) => Err(invalid(
            "Sell each serial number on a separate receipt item with quantity one.",
        )),
        ("lot" | "serial", None) => Err(invalid(
            "Scan or enter the lot or serial number for this receipt item.",
        )),
        _ => Err(invalid(
            "The selected identity does not match the product tracking policy.",
        )),
    }
}

/// Free, company-owned stock of an untracked product in one bin at or below the register's location.
struct Balance {
    id: i64,
    product: i64,
    bin: i64,
    package: Option<i64>,
    free: Decimal,
    used: Decimal,
}

/// What the register can take of these products. Its own location comes first, then the bins
/// below it, loose goods before packages and the oldest stock before newer stock.
async fn free_stock(
    tx: &mut Transaction,
    company: i64,
    source: i64,
    products: Vec<i64>,
) -> Result<Vec<Balance>> {
    let bad = |_| invalid("Invalid stock balance.");
    tx.query(
        "SELECT q.id, q.product_id, q.location_id, q.package_id, q.quantity-q.reserved_quantity
           FROM stock_quant q JOIN stock_location site ON site.id=$3
           JOIN stock_location bin ON bin.id=q.location_id AND bin.parent_path LIKE site.parent_path || '%'
          WHERE q.company_id=$1 AND q.product_id=ANY($2) AND q.owner_id IS NULL AND q.lot_id IS NULL
            AND bin.usage='internal' AND bin.active AND q.quantity>q.reserved_quantity
          ORDER BY q.location_id<>$3, q.package_id IS NOT NULL, q.in_date, q.id",
        &[&company, &products, &source],
    )
    .await?
    .iter()
    .map(|row| {
        Ok(Balance {
            id: row.try_get(0).map_err(bad)?,
            product: row.try_get(1).map_err(bad)?,
            bin: row.try_get(2).map_err(bad)?,
            package: row.try_get(3).map_err(bad)?,
            free: row.try_get(4).map_err(bad)?,
            used: Decimal::ZERO,
        })
    })
    .collect()
}

/// Take an untracked item from `stock`. What no bin holds is taken from the register's own
/// location, whose rule on negative stock decides about it.
fn untracked_lines(
    base: &RawVals,
    product: i64,
    qty: Decimal,
    source: i64,
    stock: &mut [Balance],
) -> Vec<RawVals> {
    let line = |bin: i64, package: Option<i64>, take: Decimal| {
        base.clone()
            .set_cell("location_id", Cell::Id(bin))
            .set_cell("package_id", package.map_or(Cell::Null, Cell::Id))
            .set_cell("quantity", Cell::Decimal(take))
    };
    let mut own = qty;
    let mut lines = Vec::new();
    let mut remaining = qty;
    for balance in stock.iter_mut().filter(|b| b.product == product) {
        let take = (balance.free - balance.used).min(remaining);
        if take <= Decimal::ZERO {
            continue;
        }
        balance.used += take;
        remaining -= take;
        if balance.bin != source || balance.package.is_some() {
            own -= take;
            lines.push(line(balance.bin, balance.package, take));
        }
    }
    if own > Decimal::ZERO {
        lines.push(line(source, None, own));
    }
    lines
}

/// Allocate only the register's own stock of this identity. The ordinary move-line writer
/// reserves these exact keys, including their bins and packages, in the sale transaction.
async fn tracked_lines(
    tx: &mut Transaction,
    item: &Records,
    source: i64,
    receipt_item: &Records,
    input: &J,
    refund: bool,
    used: &mut BTreeMap<i64, Decimal>,
) -> Result<Vec<RawVals>> {
    let base = RawVals::new().set_cell("move_id", Cell::Id(item.int()?));
    let qty = positive(&input["qty"])?;
    let Some(name) = input["lot_name"].as_str() else {
        return Ok(vec![base.set_cell("quantity", Cell::Decimal(qty))]);
    };
    if refund {
        let original = receipt_item
            .related(tx, "original_line_id")
            .await?
            .related(tx, "stock_move_id")
            .await?;
        let lots = tx.query("SELECT DISTINCT lot_id FROM stock_move_line WHERE move_id=$1 AND membership='done'", &[&original.int()?]).await?;
        let [lot] = lots.as_slice() else {
            return Err(invalid(
                "The original receipt item must identify one shipped lot or serial number.",
            ));
        };
        let lot: i64 = lot
            .try_get(0)
            .map_err(|_| invalid("The original sale has no tracked stock identity."))?;
        return Ok(vec![
            base.set_cell("lot_id", Cell::Id(lot))
                .set_cell("quantity", Cell::Decimal(qty)),
        ]);
    }
    let company = relation(item.cell(tx, "company_id").await?)?;
    let product = id(&input["product_id"])?;
    let rows = tx.query(
        "SELECT q.id, q.location_id, q.package_id, q.lot_id, q.quantity-q.reserved_quantity
           FROM stock_quant q JOIN stock_lot lot ON lot.id=q.lot_id
           JOIN stock_location site ON site.id=$3
           JOIN stock_location bin ON bin.id=q.location_id AND bin.parent_path LIKE site.parent_path || '%'
          WHERE q.company_id=$1 AND q.product_id=$2 AND q.owner_id IS NULL AND lot.name=$4
            AND (lot.company_id=$1 OR lot.company_id IS NULL) AND bin.usage='internal' AND bin.active
            AND q.quantity>q.reserved_quantity ORDER BY q.id FOR UPDATE OF q",
        &[&company,&product,&source,&name]).await?;
    let mut remaining = qty;
    let mut lines = Vec::new();
    for row in rows {
        let id: i64 = row
            .try_get(0)
            .map_err(|_| invalid("Invalid stock balance."))?;
        let already = used.entry(id).or_default();
        let free: Decimal = row
            .try_get(4)
            .map_err(|_| invalid("Invalid stock quantity."))?;
        let take = (free - *already).min(remaining);
        if take <= Decimal::ZERO {
            continue;
        }
        let bin: i64 = row
            .try_get(1)
            .map_err(|_| invalid("Invalid register bin."))?;
        let package: Option<i64> = row
            .try_get(2)
            .map_err(|_| invalid("Invalid stock package."))?;
        let lot: i64 = row.try_get(3).map_err(|_| invalid("Invalid stock lot."))?;
        let mut line = base
            .clone()
            .set_cell("location_id", Cell::Id(bin))
            .set_cell("lot_id", Cell::Id(lot))
            .set_cell("quantity", Cell::Decimal(take));
        if let Some(package) = package {
            line.insert("package_id".into(), Cell::Id(package));
        }
        lines.push(line);
        *already += take;
        remaining -= take;
        if remaining.is_zero() {
            return Ok(lines);
        }
    }
    Err(invalid(
        "Insufficient available stock for this lot or serial number at the register.",
    ))
}

async fn route_location(
    tx: &mut Transaction,
    location: &Records,
    company: i64,
    usage: &str,
) -> Result<i64> {
    if location.is_empty()
        || text(location.cell(tx, "usage").await?)? != usage
        || matches!(location.cell(tx, "company_id").await?, Cell::Id(other) if other != company)
        || location.cell(tx, "active").await? != Cell::Bool(true)
    {
        return Err(invalid(format!(
            "Choose an active {usage} location for this register company."
        )));
    }
    location.int()
}

/// Fulfil only the receipt's validated assortment, through Stock's usual transfer lifecycle.
/// Returns also reference the completed sale moves so Stock checks previously returned quantities.
pub(crate) async fn fulfil(
    tx: &mut Transaction,
    config: &Records,
    receipt: &Records,
    lines: &[J],
    refund: bool,
) -> Result<Option<i64>> {
    let env = receipt.env().without_default_overrides().sudo(true);
    let receipt = receipt.with_env(env.clone());
    let config = config.with_env(env.clone());
    let mut stocked = Vec::new();
    for line in lines {
        if validate_item(tx, &env, line).await? {
            stocked.push(line);
        }
    }
    if stocked.is_empty() {
        return Ok(None);
    }
    let company = relation(receipt.cell(tx, "company_id").await?)?;
    let op = config
        .related(
            tx,
            if refund {
                "return_type_id"
            } else {
                "picking_type_id"
            },
        )
        .await?;
    if op.cell(tx, "active").await? != Cell::Bool(true)
        || op.cell(tx, "company_id").await? != Cell::Id(company)
    {
        return Err(invalid(
            "Choose an active stock operation for the register company.",
        ));
    }
    let (from, origin) = if refund {
        let original = receipt.related(tx, "original_id").await?;
        let transfer = original.related(tx, "picking_id").await?;
        if transfer.is_empty()
            || transfer.cell(tx, "state").await? != Cell::Str("done".into())
            || transfer.cell(tx, "company_id").await? != Cell::Id(company)
        {
            return Err(invalid(
                "A stock refund needs its completed original delivery.",
            ));
        }
        (
            transfer.related(tx, "location_dest_id").await?,
            Some(transfer.int()?),
        )
    } else {
        (op.related(tx, "default_location_src_id").await?, None)
    };
    let to = op.related(tx, "default_location_dest_id").await?;
    let src = route_location(
        tx,
        &from,
        company,
        if refund { "customer" } else { "internal" },
    )
    .await?;
    let dst = route_location(
        tx,
        &to,
        company,
        if refund { "internal" } else { "customer" },
    )
    .await?;
    let common = RawVals::new()
        .set_cell("company_id", Cell::Id(company))
        .set_cell("origin", receipt.cell(tx, "name").await?)
        .set_cell("partner_id", receipt.cell(tx, "partner_id").await?)
        .set_cell("picking_type_id", Cell::Id(op.int()?))
        .set_cell("location_id", Cell::Id(src))
        .set_cell("location_dest_id", Cell::Id(dst));
    let mut header = common.clone();
    if let Some(id) = origin {
        header.insert("return_id".into(), Cell::Id(id));
        header.insert("show_return".into(), Cell::Bool(true));
    }
    let at = Cell::DateTime(tx.now().unwrap_or_else(DateTime::now));
    let picking = env
        .records("stock.picking")?
        .create(tx, vec![header.set_cell("scheduled_date", at.clone())])
        .await?;
    let mut receipt_rows = BTreeMap::new();
    for line in receipt.related(tx, "line_ids").await?.iter() {
        receipt_rows.insert(text(line.cell(tx, "key").await?)?, line);
    }

    let mut move_vals = Vec::with_capacity(stocked.len());
    let mut sale_lines = Vec::with_capacity(stocked.len());
    for &line in &stocked {
        let line_key = line["key"]
            .as_str()
            .ok_or_else(|| invalid("Missing receipt item key."))?;
        let sale_line = receipt_rows
            .remove(line_key)
            .ok_or_else(|| invalid("Missing physical receipt item."))?;
        let mut vals = common
            .clone()
            .set_cell("picking_id", Cell::Id(picking.int()?))
            .set_cell("date", at.clone())
            .set_cell("product_id", Cell::Id(id(&line["product_id"])?))
            .set_cell("uom_id", Cell::Id(id(&line["uom_id"])?))
            .set_cell("product_uom_qty", Cell::Decimal(positive(&line["qty"])?));
        if refund {
            let original_line = sale_line.related(tx, "original_line_id").await?;
            let original_move = original_line.cell(tx, "stock_move_id").await?;
            vals.insert(
                "origin_returned_move_id".into(),
                Cell::Id(relation(original_move)?),
            );
        }
        sale_lines.push(sale_line);
        move_vals.push(vals);
    }

    let moves = env.records("stock.move")?.create(tx, move_vals).await?;
    if moves.len() != sale_lines.len() {
        return Err(Error::invariant(
            "Inventory did not preserve POS movement membership.",
        ));
    }
    let mut free = if refund {
        Vec::new()
    } else {
        let products = stocked
            .iter()
            .filter(|row| !row["lot_name"].is_string())
            .map(|row| id(&row["product_id"]))
            .collect::<Result<Vec<_>>>()?;
        free_stock(tx, company, src, products).await?
    };
    // Without explicit lines Stock takes the whole demand from the register's own location.
    if stocked.iter().any(|r| r["lot_name"].is_string())
        || free.iter().any(|b| b.bin != src || b.package.is_some())
    {
        let mut used = BTreeMap::new();
        let mut lines = Vec::new();
        for ((movement, item), row) in moves.iter().zip(&sale_lines).zip(&stocked) {
            if refund || row["lot_name"].is_string() {
                lines
                    .extend(tracked_lines(tx, &movement, src, item, row, refund, &mut used).await?);
            } else {
                let base = RawVals::new().set_cell("move_id", Cell::Id(movement.int()?));
                let (product, qty) = (id(&row["product_id"])?, positive(&row["qty"])?);
                lines.extend(untracked_lines(&base, product, qty, src, &mut free));
            }
        }
        // Another sale may have emptied a bin since it was read. The lock, in the order Stock locks
        // its balances, then fails and the receipt is tried again.
        let taken: Vec<i64> = free
            .iter()
            .filter(|b| !b.used.is_zero())
            .map(|b| b.id)
            .collect();
        tx.query(
            "SELECT 1 FROM stock_quant WHERE id=ANY($1) ORDER BY product_id, location_id, package_id FOR UPDATE",
            &[&taken],
        )
        .await?;
        env.records("stock.move.line")?.create(tx, lines).await?;
    }
    picking
        .call::<(), ()>(tx, "_validate_automatic_transfer", ())
        .await?;
    // Check the settled source balances while Stock still holds its quant row locks. This
    // handles competing offline receipts even on a location that allows negative stock.
    if !refund {
        let bundle_skus = lines
            .iter()
            .filter(|row| row.get("bundle_free_qty").is_some())
            .map(|row| id(&row["product_id"]))
            .collect::<Result<Vec<_>>>()?;
        if !bundle_skus.is_empty()
            && !tx
                .query(
                    "SELECT 1 FROM stock_quant q JOIN stock_location site ON site.id=$3
                       JOIN stock_location bin ON bin.id=q.location_id AND bin.parent_path LIKE site.parent_path || '%'
                      WHERE q.company_id=$1 AND q.product_id=ANY($2) AND q.owner_id IS NULL
                        AND q.lot_id IS NULL AND bin.usage='internal'
                      GROUP BY q.product_id HAVING sum(q.quantity-q.reserved_quantity)<0 LIMIT 1",
                    &[&company, &bundle_skus, &src],
                )
                .await?
                .is_empty()
        {
            return Err(invalid(
                "The register no longer has enough company-owned stock to fulfil this bundle. Receive the goods or remove the bundle.",
            ));
        }
    }
    if picking.cell(tx, "state").await? != Cell::Str("done".into()) {
        return Err(invalid("Stock did not complete the register transfer."));
    }
    for (line, movement) in sale_lines.iter().zip(moves.iter()) {
        if movement.cell(tx, "state").await? != Cell::Str("done".into())
            || amount(movement.cell(tx, "quantity").await?)?
                != amount(line.cell(tx, "qty").await?)?.abs()
        {
            return Err(invalid(
                "The completed movement quantity must match its exact receipt item.",
            ));
        }
        line.write(
            tx,
            RawVals::new().set_cell("stock_move_id", Cell::Id(movement.int()?)),
        )
        .await?;
    }
    Ok(Some(picking.int()?))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn tracked_receipts_require_one_identity_and_one_unit_for_serials() {
        assert!(validate_tracking("serial", Some("SN1"), Decimal::TWO).is_err());
        assert!(validate_tracking("serial", Some("SN1"), Decimal::ONE).is_ok());
        assert!(validate_tracking("lot", Some("B17"), Decimal::TWO).is_ok());
        assert!(validate_tracking("lot", None, Decimal::ONE).is_err());
        assert!(validate_tracking("none", Some("SN1"), Decimal::ONE).is_err());
    }
}
