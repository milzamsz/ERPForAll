// SPDX-License-Identifier: MIT OR Apache-2.0
//! Detailed Operations on a transfer: its move lines (the other side of
//! `stock.move.line.picking_id`). No column; line writes keep the move line model's own checks.
use std::collections::{BTreeSet, HashMap};

use crate::move_counters::{cell_id, lock_pickings};
use crate::picking::StockPicking;
use crate::quant_engine::QuantKey;
use erp_sdk::prelude::*;
use erp_sdk::{Command, Operation};

#[extend(StockPicking)]
pub(crate) struct StockPickingMoveLines {
    /// Move lines of the transfer.
    #[field(
        one2many,
        comodel = "stock.move.line",
        inverse_name = "picking_id",
        copy = false,
        string = "Operations"
    )]
    pub move_line_ids: Vec<RecId>,
}

/// Each ORM command still checks and locks its lines. Settle only once, including the moves
/// whose last line was removed. This is separate from the trusted completion/cancel flag:
/// editing a transfer must not give permission to remove a staged handling unit.
#[derive(Default)]
pub(crate) struct DetailChanges {
    pub lines: BTreeSet<i64>,
    pub moves: BTreeSet<i64>,
    pub roots: BTreeSet<i64>,
    pub nets: HashMap<QuantKey, Decimal>,
}

/// The open-line unique index is immediate. When two lines exchange lots, first put the
/// conflicting serials back into their named (unresolved) form. The ordinary updates then
/// replace those names with the requested ids. Both steps run under the same savepoint.
async fn stage_swaps(tx: &mut Transaction, roots: &[i64], vals: &mut RawVals) -> Result<()> {
    let Some(mut edits) = vals.remove_commands("move_line_ids") else {
        return Ok(());
    };
    let mut changed = Vec::new();
    let mut targets = Vec::new();
    for edit in &edits {
        match edit {
            Command::Update(id, fields) if fields.contains("lot_id") => {
                changed.push(id.get());
                targets.extend(fields.get("lot_id").and_then(cell_id));
            }
            Command::Delete(id) => changed.push(id.get()),
            _ => {}
        }
    }
    let mut staged = Vec::new();
    if changed.len() > 1 && !targets.is_empty() {
        let rows = tx
            .query(
                "SELECT l.id, lot.name FROM stock_move_line l JOIN stock_lot lot ON lot.id=l.lot_id
              WHERE l.picking_id=ANY($1) AND l.id=ANY($2) AND l.lot_id=ANY($3)
                AND l.membership='open' AND l.done_at IS NULL AND NULLIF(btrim(l.lot_name), '') IS NULL
              ORDER BY l.id",
                &[&roots, &changed, &targets],
            )
            .await?;
        let mut pending = BTreeSet::new();
        for row in rows {
            let id: i64 = row
                .try_get(0)
                .map_err(|e| Error::db("Cannot read the operation line.").with_source(e))?;
            let name: String = row
                .try_get(1)
                .map_err(|e| Error::db("Cannot read the lot name.").with_source(e))?;
            let id = RecId::from_real(id)
                .ok_or_else(|| Error::invariant("Invalid operation line id."))?;
            pending.insert(id);
            staged.push(Command::Update(
                id,
                RawVals::new()
                    .set_cell("lot_id", Cell::Null)
                    .set_cell("lot_name", Cell::Str(name.into())),
            ));
        }
        for edit in &mut edits {
            if let Command::Update(id, fields) = edit
                && fields.contains("lot_id")
                && pending.remove(id)
                && !fields.contains("lot_name")
            {
                fields.insert("lot_name".into(), Cell::Null);
            }
        }
    }
    staged.append(&mut edits);
    vals.insert_commands("move_line_ids".into(), staged);
    Ok(())
}

pub(crate) async fn write_details(
    records: &Records,
    tx: &mut Transaction,
    mut vals: RawVals,
    sup: Super<(RawVals,), ()>,
) -> Result<()> {
    records.check_access(tx, Operation::Write).await?;
    tx.savepoint(async move |tx| {
        tx.flush().await?;
        let roots = records.ids();
        lock_pickings(tx, &roots).await?;
        stage_swaps(tx, &roots, &mut vals).await?;
        let outer = tx.extension::<Option<DetailChanges>>().is_none();
        if outer {
            *tx.extension::<Option<DetailChanges>>() = Some(DetailChanges::default());
        }
        let result = sup.call(tx, records, (vals,)).await;
        if !outer {
            return result;
        }
        let changes = tx
            .extension::<Option<DetailChanges>>()
            .take()
            .ok_or_else(|| Error::invariant("Missing transfer reservation changes."))?;
        result?;
        if changes.moves.is_empty() {
            return Ok(());
        }
        tx.flush().await?;
        let lines = records
            .env()
            .records("stock.move.line")?
            .browse(changes.lines)?;
        let moves: Vec<_> = changes.moves.into_iter().collect();
        let roots: Vec<_> = changes.roots.into_iter().collect();
        crate::move_lines::settle(&lines, tx, &moves, &roots, changes.nets, false).await
    })
    .await
}
