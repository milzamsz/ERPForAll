// SPDX-License-Identifier: MIT OR Apache-2.0
//! Draft returns keep the completed transfer and move identities. Completing a return takes
//! the normal stock path and fences the source transfer before checking the quantity balance.

use std::collections::BTreeMap;

use erp_sdk::prelude::*;
use erp_sdk::{FieldOp, Operation, Row, ValueMap};

use crate::StockPicking;
use crate::move_counters::{lock_move_roots, lock_pickings};

const EXCESS: &str = "The return exceeds the quantity completed on its source transfer.";
const BAD_SOURCE: &str = "Return moves must belong to a completed source transfer in the same company and keep its products and units.";

/// Per move that a return `$1` takes back: its product, unit and restricted owner, and what no
/// exchange of the return replaces yet. An exchange names the return and the first move of the
/// demand, not the move it replaces, so moves of one product are filled in their order.
const REPLACEABLE: &str = "SELECT * FROM (
     SELECT m.id, m.product_id, m.uom_id, m.restrict_partner_id,
            LEAST(m.quantity, SUM(m.quantity) OVER (
                PARTITION BY m.picking_id, demand.root, m.product_id, m.uom_id ORDER BY m.id
            ) - sent.quantity) AS quantity, m.origin_returned_move_id, m.picking_id
       FROM stock_move m
       JOIN LATERAL (SELECT COALESCE(first.backorder_root_move_id, first.id) AS root
                       FROM stock_move first WHERE first.id=m.origin_returned_move_id) demand ON TRUE
       CROSS JOIN LATERAL (
            SELECT COALESCE(SUM(CASE e.state WHEN 'done' THEN e.quantity ELSE e.product_uom_qty END), 0) AS quantity
              FROM stock_move e JOIN stock_picking p ON p.id=e.picking_id AND p.return_id=m.picking_id
             WHERE e.backorder_root_move_id=demand.root
               AND e.product_id=m.product_id AND e.uom_id=m.uom_id
               AND e.state<>'cancel' AND e.is_scrap IS NOT TRUE
       ) sent
      WHERE m.picking_id=ANY($1) AND m.backorder_root_move_id IS NULL AND m.state<>'cancel'
        AND m.quantity>0 AND m.is_scrap IS NOT TRUE
     ) replaceable WHERE quantity>0 ORDER BY id";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Reversal {
    Return,
    Exchange,
}

fn decode(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading the stock return sources failed.").with_source(error)
}

fn one(records: &Records) -> Result<i64> {
    match records.ids().as_slice() {
        [id] => Ok(*id),
        _ => Err(Error::validation("Select one transfer for a stock return.")),
    }
}

fn optional_id(id: Option<i64>) -> Cell {
    id.map_or(Cell::Null, Cell::Id)
}

async fn check_read(records: &Records, tx: &mut Transaction, fields: &[&str]) -> Result<()> {
    records.check_access(tx, Operation::Read).await?;
    for field in fields {
        if !tx
            .has_field_access(records.env(), records.spec().name, field, FieldOp::Read)
            .await?
        {
            return Err(Error::access(
                "Stock returns require readable source stock records.",
            ));
        }
    }
    Ok(())
}

async fn create_reversal(
    records: &Records,
    tx: &mut Transaction,
    kind: Reversal,
) -> Result<Records> {
    let source = one(records)?;
    check_read(
        records,
        tx,
        &[
            "state",
            "company_id",
            "picking_type_id",
            "location_id",
            "location_dest_id",
            "partner_id",
            "owner_id",
            "name",
            "show_return",
            "return_id",
        ],
    )
    .await?;
    tx.flush().await?;
    records.call::<(), ()>(tx, "_guard_return", ()).await?;
    let env = records.env().without_default_overrides();
    let types = env.records("stock.picking.type")?;
    let Cell::Id(original) = records.cell(tx, "picking_type_id").await? else {
        return Err(Error::validation(
            "The source transfer needs an operation type.",
        ));
    };
    let original_type = types.browse([original])?;
    let operation = match original_type.cell(tx, "return_picking_type_id").await? {
        Cell::Null => original,
        Cell::Id(id) => id,
        _ => {
            return Err(Error::internal(
                "The return operation type must be a record reference.",
            ));
        }
    };
    check_read(
        &types.browse([operation])?,
        tx,
        &["code", "default_location_dest_id", "company_id", "active"],
    )
    .await?;
    let downstream = downstream_moves(tx, source).await?;
    lock_move_roots(tx, &downstream, &[source]).await?;
    let headers = tx
        .query(
            "SELECT p.state, p.company_id, p.location_dest_id,
                CASE WHEN t.code='incoming' THEN t.default_location_dest_id ELSE p.location_id END,
                p.partner_id, p.owner_id, p.name, p.show_return,
                (SELECT stage.picking_id
                   FROM stock_warehouse_transfer_stage entrance
                   JOIN stock_warehouse_transfer_stage stage ON stage.root_id=entrance.root_id AND stage.step>1
                   JOIN stock_location origin ON origin.id=p.location_id AND origin.usage='supplier'
                  WHERE entrance.picking_id=p.id AND entrance.step=1
                    AND NOT EXISTS (
                        SELECT 1 FROM stock_warehouse_transfer_stage part
                        JOIN stock_picking transfer ON transfer.id=part.picking_id
                        WHERE part.root_id=entrance.root_id
                          AND (transfer.state IS DISTINCT FROM 'done' OR transfer.company_id<>p.company_id))
                  ORDER BY stage.step DESC,stage.picking_id DESC LIMIT 1)
           FROM stock_picking p
           JOIN stock_picking_type t ON t.id=$2
                AND t.company_id=p.company_id AND t.active
          WHERE p.id=$1",
            &[&source, &operation],
        )
        .await?;
    let [header] = headers.as_slice() else {
        return Err(Error::validation(
            "The source transfer needs an active return operation type.",
        ));
    };
    let state: &str = header.try_get(0).map_err(decode)?;
    let exchange = kind == Reversal::Exchange;
    if exchange && state == "cancel" {
        return Err(Error::validation("A cancelled return cannot be exchanged."));
    }
    if !exchange && state != "done" {
        return Err(Error::validation(
            "A stock return requires a completed transfer.",
        ));
    }
    let company: i64 = header.try_get(1).map_err(decode)?;
    // The receipt still identifies the vendor and the quantities to reverse. Once
    // put-away is complete, use the end of its route for the physical withdrawal.
    let stored: Option<i64> = header.try_get(8).map_err(decode)?;
    let from: i64 = if let Some(id) = stored {
        let stored = records.browse([id])?;
        check_read(&stored, tx, &["location_dest_id", "state"]).await?;
        stored.related(tx, "location_dest_id").await?.int()?
    } else {
        header.try_get(2).map_err(decode)?
    };
    let to: Option<i64> = header.try_get(3).map_err(decode)?;
    let to =
        to.ok_or_else(|| Error::validation("The return operation needs a destination location."))?;
    let partner: Option<i64> = header.try_get(4).map_err(decode)?;
    let owner: Option<i64> = header.try_get(5).map_err(decode)?;
    let reference: &str = header.try_get(6).map_err(decode)?;
    let show_return: bool = header.try_get(7).map_err(decode)?;
    let source_rows = if exchange {
        // Two users who replace the same return conflict on it: the second one starts again and
        // sees the exchange of the first.
        tx.execute(
            "UPDATE stock_picking SET write_date=write_date WHERE id=$1",
            &[&source],
        )
        .await?;
        tx.query(REPLACEABLE, &[&[source].as_slice()]).await?
    } else {
        tx.query(
            "SELECT m.id,m.product_id,m.uom_id,m.restrict_partner_id,m.quantity,m.origin_returned_move_id
               FROM stock_move m WHERE m.picking_id=$1 AND m.company_id=$2 AND m.is_scrap IS NOT TRUE
                AND m.state='done' ORDER BY m.id",
            &[&source, &company],
        )
        .await?
    };
    if source_rows.is_empty() {
        return Err(Error::validation(if exchange {
            nothing_to_replace(tx, source).await?
        } else {
            "The source transfer has no completed moves to return.".into()
        }));
    }
    let ids = source_rows
        .iter()
        .map(|row| row.try_get(0).map_err(decode))
        .collect::<Result<Vec<i64>>>()?;
    let moves = env.records("stock.move")?;
    check_read(
        &moves.browse(ids.iter().copied())?,
        tx,
        &[
            "product_id",
            "uom_id",
            "restrict_partner_id",
            "quantity",
            "origin_returned_move_id",
        ],
    )
    .await?;
    if !downstream.is_empty() {
        moves
            .browse(downstream.clone())?
            .check_access(tx, Operation::Write)
            .await?;
        crate::reservation::unreserve_moves(records, tx, &downstream).await?;
    }
    let picking = env
        .records("stock.picking")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("picking_type_id", Cell::Id(operation))
                    .set_cell("location_id", Cell::Id(from))
                    .set_cell("location_dest_id", Cell::Id(to))
                    .set_cell("partner_id", optional_id(partner))
                    .set_cell("owner_id", optional_id(owner))
                    .set_cell("user_id", Cell::Null)
                    .set_cell("return_id", Cell::Id(source))
                    .set_cell("show_return", Cell::Bool(exchange || !show_return))
                    .set_cell("origin", Cell::Str(transfer_origin(reference, kind).into())),
            ],
        )
        .await?;
    let return_id = one(&picking)?;
    let values = source_rows
        .iter()
        .map(|row| {
            let source_move: i64 = row.try_get(0).map_err(decode)?;
            let source_origin: Option<i64> = row.try_get(5).map_err(decode)?;
            let quantity = if exchange {
                row.try_get(4).map_err(decode)?
            } else {
                Decimal::ZERO
            };
            let mut vals = RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("picking_id", Cell::Id(return_id))
                .set_cell("picking_type_id", Cell::Id(operation))
                .set_cell("product_id", Cell::Id(row.try_get(1).map_err(decode)?))
                .set_cell("uom_id", Cell::Id(row.try_get(2).map_err(decode)?))
                .set_cell(
                    "origin_returned_move_id",
                    optional_id((!exchange).then_some(source_move)),
                )
                .set_cell("location_id", Cell::Id(from))
                .set_cell("location_dest_id", Cell::Id(to))
                .set_cell("partner_id", optional_id(partner))
                .set_cell(
                    "restrict_partner_id",
                    optional_id(row.try_get(3).map_err(decode)?),
                )
                .set_cell("product_uom_qty", Cell::Decimal(quantity));
            if !exchange && source_origin.is_none() {
                let source_move = RecId::from_real(source_move)
                    .ok_or_else(|| Error::invariant("Source stock move has no real identity."))?;
                vals = vals.set_commands("move_orig_ids", [Command::Link(source_move)]);
            }
            Ok(vals)
        })
        .collect::<Result<Vec<_>>>()?;
    let created = moves.create(tx, values).await?.ids();
    tx.flush().await?;
    // Goods that leave again after they came back, and goods that replace them, belong to the demand
    // of the first move: every reader then finds them with it, as it finds a backorder.
    tx.execute(
        "UPDATE stock_move m SET backorder_root_move_id=COALESCE(first.backorder_root_move_id,first.id)
           FROM unnest($1::bigint[],$2::bigint[]) AS pair(id,source)
           JOIN stock_move source ON source.id=pair.source AND source.backorder_root_move_id IS NULL
           JOIN stock_move first ON first.id=source.origin_returned_move_id
          WHERE m.id=pair.id",
        &[&created, &ids],
    )
    .await?;
    tx.invalidate_model("stock.move", Some(&["backorder_root_move_id"]))
        .await?;
    Ok(picking)
}

/// Why the transfer `source` has no goods for an exchange.
async fn nothing_to_replace(tx: &mut Transaction, source: i64) -> Result<String> {
    let rows = tx
        .query(
            "SELECT p.state<>'cancel' AND EXISTS (SELECT 1 FROM stock_move m WHERE m.picking_id=p.id
                        AND m.origin_returned_move_id IS NOT NULL AND m.backorder_root_move_id IS NULL),
                    EXISTS (SELECT 1 FROM stock_picking e
                      WHERE e.return_id=p.id AND e.state<>'cancel' AND EXISTS (
                        SELECT 1 FROM stock_move m WHERE m.picking_id=e.id
                           AND m.backorder_root_move_id IS NOT NULL AND m.is_scrap IS NOT TRUE))
               FROM stock_picking p WHERE p.id=$1",
            &[&source],
        )
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::invariant("Missing return transfer."))?;
    if !row.try_get::<_, bool>(0).map_err(decode)? {
        return Ok("An exchange requires a return transfer.".into());
    }
    Ok(if row.try_get::<_, bool>(1).map_err(decode)? {
        "The goods of this return are already replaced. See Returns on this transfer.".into()
    } else {
        "Reserve or enter the return quantities before an exchange.".into()
    })
}

async fn downstream_moves(tx: &mut Transaction, picking: i64) -> Result<Vec<i64>> {
    tx.query(
        "SELECT DISTINCT downstream.id FROM stock_move original
           JOIN stock_move_move_rel rel ON rel.move_orig_id=original.id
           JOIN stock_move downstream ON downstream.id=rel.move_dest_id
          WHERE original.picking_id=$1 AND original.state<>'cancel'
            AND original.is_scrap IS NOT TRUE AND downstream.is_scrap IS NOT TRUE
            AND downstream.state NOT IN ('done','cancel') ORDER BY downstream.id",
        &[&picking],
    )
    .await?
    .iter()
    .map(|row| row.try_get(0).map_err(decode))
    .collect()
}

fn transfer_origin(reference: &str, kind: Reversal) -> String {
    match kind {
        Reversal::Return => format!("Return of {reference}"),
        Reversal::Exchange => format!("Exchange for {reference}"),
    }
}

fn form_action(picking: &Records, kind: Reversal) -> Result<Value> {
    let name = match kind {
        Reversal::Return => "Returned Transfer",
        Reversal::Exchange => "Exchange Transfer",
    };
    let return_id = one(picking)?;
    Ok(Value::Map(
        ValueMap::from([
            ("type".into(), Value::str("ir.actions.act_window")),
            ("name".into(), Value::str(name)),
            ("res_model".into(), Value::str("stock.picking")),
            ("res_id".into(), Value::Int(return_id)),
            (
                "views".into(),
                Value::list([Value::list([Value::False, Value::str("form")])]),
            ),
            ("target".into(), Value::str("current")),
        ])
        .into(),
    ))
}

async fn return_demands(records: &Records, tx: &mut Transaction, clear: bool) -> Result<()> {
    let picking = one(records)?;
    records.check_access(tx, Operation::Write).await?;
    tx.flush().await?;
    let origins = completion_origins(records, tx, &[picking]).await?;
    let [origin] = origins.as_slice() else {
        return Err(Error::validation("Select an open return transfer."));
    };
    lock_pickings(tx, &[picking, *origin]).await?;
    let rows = tx.query(
        "SELECT m.id, source.id, source.quantity - COALESCE((
             SELECT SUM(other.quantity) FROM stock_move other
               JOIN stock_picking sibling ON sibling.id=other.picking_id AND sibling.return_id=source.picking_id
              WHERE other.origin_returned_move_id=source.id AND other.id<>m.id AND other.state<>'cancel'
                AND other.is_scrap IS NOT TRUE
         ),0), m.uom_id
           FROM stock_move m
           LEFT JOIN stock_move source ON source.id=m.origin_returned_move_id AND source.picking_id=$2
                AND source.company_id=m.company_id AND source.product_id=m.product_id
                AND source.uom_id=m.uom_id AND source.state='done' AND source.is_scrap IS NOT TRUE
          WHERE m.picking_id=$1 AND m.state NOT IN ('done','cancel') AND m.is_scrap IS NOT TRUE
          ORDER BY m.id",
        &[&picking, origin],
    ).await?;
    let moves = records.env().records("stock.move")?;
    check_read(
        &moves.browse(source_ids(&rows, 1)?)?,
        tx,
        &["quantity", "uom_id"],
    )
    .await?;
    let units = records.env().records("uom.uom")?;
    for row in rows {
        let id: i64 = row.try_get(0).map_err(decode)?;
        let remaining: Decimal = row.try_get(2).map_err(decode)?;
        let quantity = if clear {
            Decimal::ZERO
        } else {
            if remaining < Decimal::ZERO {
                return Err(Error::validation(EXCESS));
            }
            let unit: i64 = row.try_get(3).map_err(decode)?;
            units
                .browse([unit])?
                .call::<(Decimal,), Decimal>(tx, "round", (remaining,))
                .await?
        };
        moves
            .browse([id])?
            .write(
                tx,
                RawVals::new().set_cell("product_uom_qty", Cell::Decimal(quantity)),
            )
            .await?;
    }
    Ok(())
}

/// Find source transfers before acquiring the normal ascending transfer roots.
pub(crate) async fn completion_origins(
    records: &Records,
    tx: &mut Transaction,
    pickings: &[i64],
) -> Result<Vec<i64>> {
    let ids = tx.query(
        "SELECT DISTINCT return_id FROM stock_picking
          WHERE id=ANY($1) AND state NOT IN ('done','cancel') AND return_id IS NOT NULL ORDER BY return_id",
        &[&pickings],
    ).await?.iter().map(|row| row.try_get(0).map_err(decode)).collect::<Result<Vec<i64>>>()?;
    if !ids.is_empty() {
        let sources = records
            .env()
            .records("stock.picking")?
            .browse(ids.clone())?;
        sources.check_access(tx, Operation::Read).await?;
        sources.call::<(), ()>(tx, "_guard_return", ()).await?;
    }
    Ok(ids)
}

fn source_ids(rows: &[Row], column: usize) -> Result<Vec<i64>> {
    rows.iter()
        .map(|row| {
            row.try_get::<_, Option<i64>>(column)
                .map_err(decode)?
                .ok_or_else(|| Error::validation(BAD_SOURCE))
        })
        .collect()
}

/// Check completed and proposed line quantities in the physical product unit. A source tuple
/// version prevents a second return from checking an earlier snapshot after the first commits.
pub(crate) async fn guard_completion(
    records: &Records,
    tx: &mut Transaction,
    origins: &[i64],
    lines: &[i64],
) -> Result<()> {
    if origins.is_empty() {
        return Ok(());
    }
    let source_moves = tx
        .query(
            "SELECT DISTINCT CASE WHEN src.id IS NOT NULL THEN src.id ELSE exchange.id END
           FROM stock_move_line l
           JOIN stock_move m ON m.id=l.move_id
           JOIN stock_picking p ON p.id=m.picking_id
           LEFT JOIN stock_picking source ON source.id=p.return_id AND source.company_id=p.company_id
           LEFT JOIN stock_move src ON src.id=m.origin_returned_move_id
                AND src.picking_id=source.id AND source.state='done'
                AND src.state='done' AND src.company_id=m.company_id AND src.is_scrap IS NOT TRUE
                AND src.product_id=m.product_id AND src.uom_id=m.uom_id
           LEFT JOIN LATERAL (
                SELECT e.id FROM stock_move e
                 WHERE e.picking_id=source.id AND e.company_id=m.company_id
                   AND e.product_id=m.product_id AND e.uom_id=m.uom_id
                   AND e.state<>'cancel' AND e.quantity>0 AND e.is_scrap IS NOT TRUE
                 ORDER BY e.id LIMIT 1
           ) exchange ON m.origin_returned_move_id IS NULL AND source.return_id IS NOT NULL
                AND source.state<>'cancel' AND p.show_return
                AND p.location_id=source.location_dest_id AND m.location_id=p.location_id
          WHERE l.id=ANY($1) AND p.return_id IS NOT NULL AND m.is_scrap IS NOT TRUE",
            &[&lines],
        )
        .await?;
    check_read(
        &records
            .env()
            .records("stock.move")?
            .browse(source_ids(&source_moves, 0)?)?,
        tx,
        &["quantity", "product_id", "uom_id"],
    )
    .await?;
    // Transfer roots were already locked ascending by the validation entry point.
    tx.execute(
        "UPDATE stock_picking SET write_date=write_date WHERE id=ANY($1)",
        &[&origins],
    )
    .await?;
    let exceeded = tx
        .query(
            "WITH proposed AS (
             SELECT m.origin_returned_move_id AS origin, l.lot_id, l.owner_id,
                    SUM(l.quantity_product_uom) AS qty,
                    GROUPING(l.lot_id) AS all_lots, GROUPING(l.owner_id) AS all_owners
               FROM stock_move_line l JOIN stock_move m ON m.id=l.move_id
               JOIN stock_picking p ON p.id=m.picking_id
              WHERE l.id=ANY($1) AND p.return_id IS NOT NULL AND m.origin_returned_move_id IS NOT NULL
                AND m.is_scrap IS NOT TRUE
              GROUP BY GROUPING SETS ((m.origin_returned_move_id), (m.origin_returned_move_id, l.lot_id),
                                      (m.origin_returned_move_id, l.lot_id, l.owner_id))
         )
         SELECT pr.all_lots, pr.all_owners, src.product_id FROM proposed pr JOIN stock_move src ON src.id=pr.origin
          WHERE pr.qty + COALESCE((
                SELECT SUM(l.quantity_product_uom) FROM stock_move m
                  JOIN stock_picking p ON p.id=m.picking_id AND p.return_id=src.picking_id
                  JOIN stock_move_line l ON l.move_id=m.id AND l.membership='done'
                 WHERE m.origin_returned_move_id=src.id AND m.company_id=src.company_id
                   AND m.product_id=src.product_id AND m.state='done' AND m.is_scrap IS NOT TRUE
                   AND (pr.all_lots=1 OR l.lot_id IS NOT DISTINCT FROM pr.lot_id)
                   AND (pr.all_owners=1 OR l.owner_id IS NOT DISTINCT FROM pr.owner_id)
          ),0) > COALESCE((
                SELECT SUM(l.quantity_product_uom) FROM stock_move_line l
                 WHERE l.move_id=src.id AND l.membership='done'
                   AND (pr.all_lots=1 OR l.lot_id IS NOT DISTINCT FROM pr.lot_id)
                   AND (pr.all_owners=1 OR l.owner_id IS NOT DISTINCT FROM pr.owner_id)
          ),0)
          ORDER BY pr.all_lots DESC, pr.all_owners DESC LIMIT 1",
            &[&lines],
        )
        .await?;
    let replaced = tx
        .query(
            "WITH proposed AS (
             SELECT p.return_id,m.backorder_root_move_id AS root,m.product_id,SUM(l.quantity_product_uom) AS qty
               FROM stock_move_line l JOIN stock_move m ON m.id=l.move_id
               JOIN stock_picking p ON p.id=m.picking_id AND p.return_id IS NOT NULL
              WHERE l.id=ANY($1) AND (m.origin_returned_move_id IS NULL OR m.backorder_root_move_id IS NOT NULL) AND m.is_scrap IS NOT TRUE
              GROUP BY p.return_id,m.backorder_root_move_id,m.product_id
         )
         SELECT 1 FROM proposed pr
          WHERE pr.qty + COALESCE((
                SELECT SUM(l.quantity_product_uom) FROM stock_picking p
                  JOIN stock_move m ON m.picking_id=p.id AND m.state='done'
                  JOIN stock_move_line l ON l.move_id=m.id AND l.membership='done'
                 WHERE p.return_id=pr.return_id
                   AND m.backorder_root_move_id IS NOT DISTINCT FROM pr.root
                   AND m.product_id=pr.product_id AND m.is_scrap IS NOT TRUE
          ),0) > COALESCE((
                SELECT SUM(l.quantity_product_uom) FROM stock_move m
                  JOIN stock_move first ON first.id=m.origin_returned_move_id
                  JOIN stock_move_line l ON l.move_id=m.id AND l.active
                 WHERE m.picking_id=pr.return_id AND m.state<>'cancel' AND m.is_scrap IS NOT TRUE
                   AND m.product_id=pr.product_id
                   AND COALESCE(first.backorder_root_move_id,first.id) IS NOT DISTINCT FROM pr.root
          ),0) LIMIT 1",
            &[&lines],
        )
        .await?;
    if !replaced.is_empty() {
        return Err(Error::validation(
            "The exchange sends more than the return brought back. Lower its quantity, or send the extra goods with a new order.",
        ));
    }
    if let Some(row) = exceeded.first() {
        let all_lots: i32 = row.try_get(0).map_err(decode)?;
        let all_owners: i32 = row.try_get(1).map_err(decode)?;
        if all_owners == 0 {
            let product = records
                .env()
                .records("product.product")?
                .browse([row.try_get::<_, i64>(2).map_err(decode)?])?
                .cell(tx, "display_name")
                .await?;
            let Cell::Str(product) = product else {
                return Err(Error::internal("A returned product has no display name."));
            };
            return Err(Error::validation(format!(
                "The owners of the returned {product} do not match the original transfer. Confirm the return if it is still a draft. Then enter one line for each owner in Detailed Operations, and leave From Owner empty for your own goods."
            )));
        }
        return Err(Error::validation(if all_lots == 1 {
            EXCESS
        } else {
            "The selected lot or serial number exceeds its remaining quantity on the original transfer."
        }));
    }
    Ok(())
}

#[methods(StockPicking, addon = "stock")]
impl StockPicking {
    #[compute(depends = ["return_ids"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _compute_return_count(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
        out: &mut Assign<'_, StockPicking>,
    ) -> Result<()> {
        let records = this.as_records();
        let ids = records.ids();
        let mut counts = BTreeMap::new();
        if !ids.is_empty() {
            let groups = this
                .env()
                .records("stock.picking")?
                ._read_group(
                    tx,
                    ReadGroup::new(Domain::field("return_id")?.in_(ids))
                        .groupby(["return_id"])
                        .aggregates(["__count"]),
                )
                .await?;
            for (key, quantity) in groups.column(0).iter().zip(groups.column(1)) {
                let id = key.record_id().ok_or_else(|| {
                    Error::invariant("Return count group has no source transfer.")
                })?;
                let GroupValue::Int(count) = quantity else {
                    return Err(Error::invariant(
                        "Return count aggregate is not an integer.",
                    ));
                };
                counts.insert(
                    id.get(),
                    i32::try_from(*count).map_err(|e| {
                        Error::validation("Return count exceeds the supported integer range.")
                            .with_source(e)
                    })?,
                );
            }
        }
        for (index, rec_id) in records.rec_ids().iter().enumerate() {
            // New records and source transfers with no visible returns get 0.
            let count = rec_id
                .as_real()
                .and_then(|id| counts.get(&id.get()).copied())
                .unwrap_or(0);
            out.set(index, StockPicking::RETURN_COUNT, count)?;
        }
        Ok(())
    }

    /// Exchange is offered while goods of a completed return are not replaced yet.
    #[compute(depends = ["state", "return_ids", "return_ids.state", "return_ids.move_ids.product_uom_qty", "return_ids.move_ids.state"])]
    async fn _compute_can_exchange(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
        out: &mut Assign<'_, StockPicking>,
    ) -> Result<()> {
        tx.flush().await?;
        let mut open = std::collections::BTreeSet::new();
        for row in tx
            .query(
                &format!(
                    "SELECT DISTINCT r.picking_id FROM ({REPLACEABLE}) r
                       JOIN stock_picking p ON p.id=r.picking_id AND p.state='done'"
                ),
                &[&this.ids()],
            )
            .await?
        {
            open.insert(row.try_get::<_, i64>(0).map_err(decode)?);
        }
        for (index, id) in this.rec_ids().iter().enumerate() {
            let offered = id.as_real().is_some_and(|id| open.contains(&id.get()));
            out.set(index, StockPicking::CAN_EXCHANGE, offered)?;
        }
        Ok(())
    }

    /// Refuses the return of transfers that belong to another document, which has to be corrected
    /// itself. An addon that posts transfers for its own documents extends this.
    #[method]
    async fn _guard_return(this: &RecordSet<StockPicking>, tx: &mut Transaction) -> Result<()> {
        crate::bundle::guard_return(tx, &this.ids()).await
    }

    /// Open a new draft return of a completed transfer.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_return(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let records = this.as_records().clone();
        tx.savepoint(async move |tx| {
            let picking = create_reversal(&records, tx, Reversal::Return).await?;
            form_action(&picking, Reversal::Return)
        })
        .await
    }

    /// Create and assign the transfer that replaces the goods of a return, once.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_exchange(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let records = this.as_records().clone();
        tx.savepoint(async move |tx| {
            let picking = create_reversal(&records, tx, Reversal::Exchange).await?;
            picking.call::<(), ()>(tx, "action_confirm", ()).await?;
            picking.call::<(), ()>(tx, "action_assign", ()).await?;
            form_action(&picking, Reversal::Exchange)
        })
        .await
    }

    /// Set the outstanding demands on a return using its original completed quantities.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_return_all(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let records = this.as_records().clone();
        tx.savepoint(async move |tx| return_demands(&records, tx, false).await)
            .await
    }

    /// Clear the demands on an unfinished return.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_clear_return(
        this: &RecordSet<StockPicking>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let records = this.as_records().clone();
        tx.savepoint(async move |tx| return_demands(&records, tx, true).await)
            .await
    }
}
