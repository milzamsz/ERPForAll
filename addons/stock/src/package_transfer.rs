// SPDX-License-Identifier: MIT OR Apache-2.0
//! Stage a physical handling unit on an internal transfer. Normal move-line creation
//! reserves the exact balance; validation applies it through the stock engine.
use crate::StockPicking;
use erp_sdk::{Operation, prelude::*};
use std::collections::BTreeMap;

/// Server-owned capability held only during staging of one physical handling unit.
#[derive(Default)]
pub(crate) struct StagingPackage(pub bool);

pub(crate) fn check_marker_input(
    staging: bool,
    explicit: bool,
    context_default: Option<&Value>,
) -> Result<()> {
    if !staging
        && (explicit
            || context_default.is_some_and(|v| !matches!(v, Value::False | Value::Bool(false))))
    {
        return Err(Error::validation(
            "The handling-unit reference is assigned by scanning the whole package.",
        ));
    }
    Ok(())
}

fn decode(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Could not read handling unit contents.").with_source(e)
}

struct Content {
    quant: i64,
    company: i64,
    product: i64,
    location: i64,
    lot: Option<i64>,
    package: i64,
    owner: Option<i64>,
    qty: Decimal,
    reserved: Decimal,
    unit: i64,
    in_source: bool,
}

const CONTENTS: &str = "SELECT
            q.id,q.company_id,q.product_id,q.location_id,q.lot_id,q.package_id,q.owner_id,q.quantity,q.reserved_quantity,pt.uom_id,loc.parent_path
            LIKE src.parent_path || '%'
            FROM stock_package root
            JOIN stock_package box ON box.parent_path LIKE root.parent_path || '%'
            JOIN stock_quant q ON q.package_id=box.id
            JOIN stock_location loc ON loc.id=q.location_id
            JOIN stock_location src ON src.id=$2
            JOIN product_product p ON p.id=q.product_id
            JOIN product_template pt ON pt.id=p.product_tmpl_id
            WHERE root.id=$1 AND q.quantity<>0 AND loc.usage IN ('internal','transit')
            ORDER BY q.company_id,q.product_id,q.location_id,q.lot_id NULLS FIRST,q.owner_id NULLS FIRST,q.package_id";

#[methods(StockPicking, addon = "stock")]
impl StockPicking {
    #[method]
    async fn _scan_whole_package(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
        package_id: i64,
    ) -> Result<()> {
        let records = this.as_records().clone();
        records.check_access(tx, Operation::Write).await?;
        crate::features::require(records.env(), tx, crate::features::PACKAGES, "Packages").await?;
        let id = records.ensure_one()?.int()?;
        let previous = std::mem::replace(&mut tx.extension::<StagingPackage>().0, true);
        let result = tx
            .savepoint(async move |tx| stage(&records, tx, id, package_id).await)
            .await;
        tx.extension::<StagingPackage>().0 = previous;
        result
    }

    /// Take a staged handling unit off the transfer again: all its lines go together.
    #[method]
    async fn _release_whole_package(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
        package_id: i64,
    ) -> Result<()> {
        let records = this.as_records();
        records.check_access(tx, Operation::Write).await?;
        let id = records.ensure_one()?.int()?;
        tx.flush().await?;
        let lines = tx
            .query(
                "SELECT id FROM stock_move_line WHERE picking_id=$1 AND whole_package_id=$2 \
                   AND membership='open' AND active",
                &[&id, &package_id],
            )
            .await?
            .iter()
            .map(|r| r.try_get::<_, i64>(0))
            .collect::<std::result::Result<Vec<_>, _>>()
            .map_err(decode)?;
        let lines = records.env().records("stock.move.line")?.browse(lines)?;
        let previous = std::mem::replace(&mut tx.extension::<StagingPackage>().0, true);
        let result = lines.unlink(tx).await;
        tx.extension::<StagingPackage>().0 = previous;
        result
    }
}

async fn stage(records: &Records, tx: &mut Transaction, id: i64, package_id: i64) -> Result<()> {
    let env = records.env().without_default_overrides();
    env.records("stock.package")?
        .browse([package_id])?
        .check_access(tx, Operation::Read)
        .await?;
    tx.flush().await?;
    crate::move_counters::lock_pickings(tx, &[id]).await?;
    let row=tx.query("SELECT p.company_id,p.location_id,p.location_dest_id,p.state,t.code,src.usage,dst.usage
            FROM stock_picking p
            JOIN stock_picking_type t ON t.id=p.picking_type_id
            JOIN stock_location src ON src.id=p.location_id
            JOIN stock_location dst ON dst.id=p.location_dest_id
            WHERE p.id=$1",&[&id]).await?;
    let row = row
        .first()
        .ok_or_else(|| Error::missing("Transfer not found."))?;
    let company: i64 = row.try_get(0).map_err(decode)?;
    let source: i64 = row.try_get(1).map_err(decode)?;
    let dest: i64 = row.try_get(2).map_err(decode)?;
    let state: String = row.try_get(3).map_err(decode)?;
    let kind: String = row.try_get(4).map_err(decode)?;
    let src: String = row.try_get(5).map_err(decode)?;
    let dst: String = row.try_get(6).map_err(decode)?;
    if kind != "internal"
        || src != "internal"
        || dst != "internal"
        || matches!(state.as_str(), "done" | "cancel")
        || source == dest
    {
        return Err(Error::user(
            "Choose an open internal transfer between two different internal locations.",
        ));
    }
    let mut contents = Vec::new();
    for row in tx.query(CONTENTS, &[&package_id, &source]).await? {
        contents.push(Content {
            quant: row.try_get(0).map_err(decode)?,
            company: row.try_get(1).map_err(decode)?,
            product: row.try_get(2).map_err(decode)?,
            location: row.try_get(3).map_err(decode)?,
            lot: row.try_get(4).map_err(decode)?,
            package: row.try_get(5).map_err(decode)?,
            owner: row.try_get(6).map_err(decode)?,
            qty: row.try_get(7).map_err(decode)?,
            reserved: row.try_get(8).map_err(decode)?,
            unit: row.try_get(9).map_err(decode)?,
            in_source: row.try_get(10).map_err(decode)?,
        });
    }
    if !one_source_bin(&contents, company, dest) {
        return Err(Error::user(
            "The handling unit must contain positive stock in a single source bin in the transfer company.",
        ));
    }
    env.records("stock.quant")?
        .browse(contents.iter().map(|c| c.quant))?
        .check_access(tx, Operation::Read)
        .await?;
    let move_model = env.records("stock.move")?;
    let line_model = env.records("stock.move.line")?;
    // Stage one move per missing product rather than extending an existing order's demand.
    let mut product_qty = BTreeMap::new();
    for c in &contents {
        *product_qty
            .entry((c.product, c.unit))
            .or_insert(Decimal::ZERO) += c.qty;
    }
    let mut moves = BTreeMap::new();
    for ((product, unit), qty) in product_qty {
        let existing = tx
            .query(
                "SELECT id,uom_id
            FROM stock_move
            WHERE picking_id=$1 AND product_id=$2 AND state NOT IN ('done','cancel')
            ORDER BY id LIMIT 2",
                &[&id, &product],
            )
            .await?;
        let mid = match existing.as_slice() {
            [] => move_model
                .create(
                    tx,
                    vec![
                        RawVals::new()
                            .set_cell("picking_id", Cell::Id(id))
                            .set_cell("company_id", Cell::Id(company))
                            .set_cell("product_id", Cell::Id(product))
                            .set_cell("uom_id", Cell::Id(unit))
                            .set_cell("location_id", Cell::Id(source))
                            .set_cell("location_dest_id", Cell::Id(dest))
                            .set_cell("product_uom_qty", Cell::Decimal(qty)),
                    ],
                )
                .await?
                .int()?,
            [r] if r.try_get::<_, i64>(1).map_err(decode)? == unit => {
                r.try_get(0).map_err(decode)?
            }
            _ => {
                return Err(Error::user(
                    "Whole-package scanning needs one open move per product in its stock unit. Split ambiguous work onto another transfer.",
                ));
            }
        };
        moves.insert(product, mid);
    }
    let ids: Vec<i64> = moves.values().copied().collect();
    move_model
        .browse(ids.clone())?
        .check_access(tx, Operation::Write)
        .await?;
    crate::confirm::confirm_moves(records, tx, &ids, false).await?;
    let mut create = Vec::new();
    for c in contents {
        let mid = moves[&c.product];
        let existing = tx
            .query(
                "SELECT id,quantity_product_uom,result_package_id,whole_package_id
            FROM stock_move_line
            WHERE move_id=$1 AND location_id=$2 AND lot_id IS NOT DISTINCT
            FROM $3 AND package_id=$4 AND owner_id IS NOT DISTINCT
            FROM $5 AND membership='open' AND active
            ORDER BY id LIMIT 2",
                &[&mid, &c.location, &c.lot, &c.package, &c.owner],
            )
            .await?;
        match existing.as_slice() {
            [r] if r.try_get::<_, Decimal>(1).map_err(decode)? == c.qty
                && r.try_get::<_, Option<i64>>(2)
                    .map_err(decode)?
                    .is_none_or(|p| p == c.package)
                && r.try_get::<_, Option<i64>>(3)
                    .map_err(decode)?
                    .is_none_or(|p| p == package_id) =>
            {
                line_model
                    .browse([r.try_get::<_, i64>(0).map_err(decode)?])?
                    .write(
                        tx,
                        RawVals::new()
                            .set_cell("result_package_id", Cell::Id(c.package))
                            .set_cell("whole_package_id", Cell::Id(package_id))
                            .set_cell("picked", Cell::Bool(true)),
                    )
                    .await?;
            }
            [] if c.reserved == Decimal::ZERO => {
                let mut vals = RawVals::new()
                    .set_cell("move_id", Cell::Id(mid))
                    .set_cell("location_id", Cell::Id(c.location))
                    .set_cell("location_dest_id", Cell::Id(dest))
                    .set_cell("package_id", Cell::Id(c.package))
                    .set_cell("result_package_id", Cell::Id(c.package))
                    .set_cell("whole_package_id", Cell::Id(package_id))
                    .set_cell("quantity", Cell::Decimal(c.qty))
                    .set_cell("picked", Cell::Bool(true));
                if let Some(lot) = c.lot {
                    vals.insert("lot_id".into(), Cell::Id(lot));
                }
                if let Some(owner) = c.owner {
                    vals.insert("owner_id".into(), Cell::Id(owner));
                }
                create.push(vals);
            }
            _ => {
                return Err(Error::user(
                    "Part of this package is already reserved or staged elsewhere. Resolve the existing reservation first.",
                ));
            }
        }
    }
    if !create.is_empty() {
        line_model.create(tx, create).await?;
    }
    tx.flush().await?;
    if !tx.query("SELECT 1 FROM stock_move WHERE id=ANY($1) AND quantity_product_uom>product_qty LIMIT 1",&[&ids]).await?.is_empty() {
                return Err(Error::user("The handling unit exceeds the transfer demand. Adjust the demand or scan individual items."));
            }
    verify_package_work(tx, &[id]).await
}

/// Advance each ancestor version before changing a packaged balance or repacking a box.
pub(crate) async fn fence_containers(tx: &mut Transaction, packages: &[i64]) -> Result<()> {
    if !packages.is_empty() {
        tx.execute(
            "WITH containers AS MATERIALIZED (
                SELECT p.id FROM stock_package p
                 WHERE EXISTS (SELECT 1 FROM stock_package box WHERE box.id=ANY($1)
                                    AND box.parent_path LIKE p.parent_path || '%')
                 ORDER BY p.id FOR UPDATE
             ) UPDATE stock_package p SET name=p.name FROM containers c WHERE p.id=c.id",
            &[&packages],
        )
        .await?;
    }
    Ok(())
}

/// If an item was added, removed or repacked after the scan, don't post a partial pallet.
pub(crate) async fn verify_package_work(tx: &mut Transaction, pickings: &[i64]) -> Result<()> {
    let roots=tx.query(
        "SELECT DISTINCT whole_package_id FROM stock_move_line
          WHERE picking_id=ANY($1) AND whole_package_id IS NOT NULL AND membership='open' AND active",
        &[&pickings],
    ).await?.iter().map(|r|r.try_get::<_,i64>(0)).collect::<std::result::Result<Vec<_>,_>>().map_err(decode)?;
    if roots.is_empty() {
        return Ok(());
    }
    fence_containers(tx, &roots).await?;
    let mismatch=tx.query(
        "WITH work AS (SELECT l.*
            FROM stock_move_line l
            WHERE l.picking_id=ANY($1) AND l.whole_package_id IS NOT NULL AND l.membership='open' AND l.active),
            roots AS (SELECT DISTINCT picking_id,whole_package_id
            FROM work),
            current AS (SELECT
            r.picking_id,r.whole_package_id,q.company_id,q.product_id,q.location_id,q.lot_id,q.package_id,q.owner_id,q.quantity
            AS qty
            FROM roots r
            JOIN stock_package root ON root.id=r.whole_package_id
            JOIN stock_package box ON box.parent_path LIKE root.parent_path || '%'
            JOIN stock_quant q ON q.package_id=box.id
            JOIN stock_location loc ON loc.id=q.location_id
            WHERE q.quantity<>0 AND loc.usage IN ('internal','transit')),
            staged AS (SELECT
            w.picking_id,w.whole_package_id,w.company_id,w.product_id,w.location_id,w.lot_id,w.package_id,w.owner_id,SUM(w.quantity_product_uom)
            AS qty
            FROM work w
            JOIN stock_picking p ON p.id=w.picking_id
            WHERE w.result_package_id=w.package_id AND w.location_dest_id=p.location_dest_id
            GROUP BY 1,2,3,4,5,6,7,8)
            SELECT 1
            FROM ((SELECT *
            FROM current EXCEPT SELECT *
            FROM staged)
            UNION ALL (SELECT *
            FROM staged EXCEPT SELECT *
            FROM current)) mismatch LIMIT 1",&[&pickings]).await?;
    if !mismatch.is_empty() {
        return Err(Error::user(
            "The scanned handling unit contents or destination changed. Review and rescan the entire package before validating.",
        ));
    }
    Ok(())
}

fn one_source_bin(contents: &[Content], company: i64, dest: i64) -> bool {
    contents.first().is_some_and(|first| {
        contents.iter().all(|c| {
            c.company == company
                && c.in_source
                && c.qty > Decimal::ZERO
                && c.location != dest
                && c.location == first.location
        })
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    fn item(location: i64, company: i64) -> Content {
        Content {
            quant: 1,
            company,
            product: 2,
            location,
            lot: Some(3),
            package: 4,
            owner: None,
            qty: Decimal::ONE,
            reserved: Decimal::ZERO,
            unit: 2,
            in_source: true,
        }
    }
    #[test]
    fn whole_transfer_reference_is_assigned_only_by_stock_staging() {
        assert!(check_marker_input(false, false, None).is_ok());
        assert!(check_marker_input(false, true, None).is_err());
        assert!(check_marker_input(false, false, Some(&Value::Int(42))).is_err());
        assert!(check_marker_input(true, true, None).is_ok());
    }
    #[test]
    fn handling_unit_has_one_physical_source_and_company() {
        assert!(one_source_bin(&[item(1, 2), item(1, 2)], 2, 3));
        assert!(!one_source_bin(&[], 2, 3));
        assert!(!one_source_bin(&[item(1, 2), item(2, 2)], 2, 3));
        assert!(!one_source_bin(&[item(1, 2), item(1, 4)], 2, 3));
        assert!(!one_source_bin(&[item(1, 2)], 2, 1));
    }
}
