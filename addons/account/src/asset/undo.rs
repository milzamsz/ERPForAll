// SPDX-License-Identifier: MIT OR Apache-2.0
//! Take back a posted depreciation, a disposal or a closing. The journal entry and the asset change
//! together, so the entries of an asset are reversed from here and never by themselves.
use super::{AccountAsset, db, history};
use crate::moves::post;
use erp_sdk::Operation;
use erp_sdk::prelude::*;

/// The entry that its asset or settlement is reversing at the moment.
#[derive(Default)]
struct Reversing(Option<i64>);

/// Refuses to reverse one of `moves` by itself while an installment, a disposal or a settlement
/// stands on it.
pub(crate) async fn refuse_asset_entries(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    if tx
        .extension::<Reversing>()
        .0
        .is_some_and(|id| moves == [id])
    {
        return Ok(());
    }
    let rows = tx
        .query(
            "SELECT found.kind, found.name FROM account_move m CROSS JOIN LATERAL ( \
                 SELECT 1 AS kind, a.name::text AS name FROM account_asset_depreciation_line l \
                 JOIN account_asset a ON a.id = l.asset_id \
                 WHERE l.move_id = m.id AND l.state = 'posted' \
                 UNION ALL SELECT 2, a.name::text FROM account_asset a WHERE a.disposal_move_id = m.id \
                 UNION ALL SELECT CASE s.state WHEN 'posted' THEN 3 ELSE 4 END, s.name::text \
                 FROM account_asset_settlement s \
                 WHERE s.move_id = m.id OR s.reversal_move_id = m.id \
                 UNION ALL SELECT 5, a.name::text FROM account_asset a WHERE a.id=m.undone_asset_id) found \
             WHERE m.id = ANY($1::int8[]) AND m.move_type = 'entry' ORDER BY m.id LIMIT 1",
            &[&moves],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(());
    };
    let name: String = row.try_get(1).map_err(db)?;
    Err(Error::user(match row.try_get::<_, i32>(0).map_err(db)? {
        1 => format!(
            "This entry books a depreciation of asset '{name}'. Use Undo Last Depreciation on the asset, so that its schedule changes with the ledger."
        ),
        2 => format!(
            "This entry books the disposal of asset '{name}'. Use Undo Disposal on the asset instead."
        ),
        3 => format!(
            "This entry books CIP settlement '{name}'. Use Reverse Settlement on the settlement instead."
        ),
        5 => format!(
            "This entry belongs to an operation already undone on asset '{name}'. Make any further correction on the asset."
        ),
        _ => format!(
            "This entry belongs to CIP settlement '{name}', which was reversed. Post a new settlement instead."
        ),
    }))
}

/// The posted reversal that takes `entry` back today, if there is one, and the date of `entry`.
pub(crate) async fn standing_reversal(
    tx: &mut Transaction,
    entry: i64,
) -> Result<(Option<i64>, Option<Date>)> {
    let row = &tx
        .query(
            "WITH RECURSIVE chain(id, move_id, undone) AS ( \
                 SELECT id, move_id, false FROM account_move_line WHERE move_id = $1 \
                 UNION ALL SELECT r.id, r.move_id, NOT c.undone FROM chain c \
                 JOIN account_move_line r ON r.analytic_reversal_line_id = c.id \
                  AND r.parent_state = 'posted') \
             SELECT CASE WHEN count(*) FILTER (WHERE undone) >= count(*) FILTER (WHERE NOT undone) \
                         THEN (max(move_id) FILTER (WHERE undone))::int8 END, \
                    (SELECT date FROM account_move WHERE id = $1) FROM chain",
            &[&entry],
        )
        .await?[0];
    Ok((row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?))
}

/// Reverses `entry` for its asset or settlement and posts the reversal: on the day of the entry
/// (the first open month when that is locked), or today without `same_day`. An entry that a
/// release without [`refuse_asset_entries`] let somebody reverse by hand is not reversed twice.
/// Returns the reversal.
pub(super) async fn reverse_entry(
    tx: &mut Transaction,
    env: &Env,
    entry: i64,
    same_day: bool,
    reason: &str,
) -> Result<i64> {
    let (reversal, date) = standing_reversal(tx, entry).await?;
    if let Some(reversal) = reversal {
        return Ok(reversal);
    }
    let moves = post::strip_default_context(env).records("account.move")?;
    let source = moves.browse([entry])?;
    tx.extension::<Reversing>().0 = Some(entry);
    let reversal =
        post::reverse_move_with_options(tx, &source, date.filter(|_| same_day), None, Some(reason))
            .await;
    tx.extension::<Reversing>().0 = None;
    let reversal = reversal?;
    let created = moves.browse([reversal])?;
    if same_day {
        post::post_generated_moves(tx, &created).await?;
    } else {
        post::post_moves(tx, &created).await?;
    }
    Ok(reversal)
}

/// Keep permanent references before clearing a reusable schedule line or disposal link.
/// This also covers a posted manual reversal adopted by the undo action.
async fn undo_asset_entry(
    tx: &mut Transaction,
    asset: &Records,
    entry: i64,
    reason: &str,
) -> Result<()> {
    let reversal = reverse_entry(tx, asset.env(), entry, true, reason).await?;
    asset
        .env()
        .records("account.move")?
        .browse([entry, reversal])?
        .write_base(
            tx,
            RawVals::new().set_cell("undone_asset_id", Cell::Id(asset.int()?)),
        )
        .await
}

#[methods(AccountAsset, addon = "account")]
impl AccountAsset {
    /// Reverses the entry of the last posted installment and schedules the installment again. An
    /// asset that this installment closed runs again.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_undo_last_depreciation(
        this: &RecordSet<AccountAsset>,
        tx: &mut Transaction,
    ) -> Result<()> {
        crate::require_feature(tx, crate::ASSET_CIP_GROUP).await?;
        let asset = this.ensure_one()?.as_records();
        asset.check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let aid = asset.ids()[0];
        history::protect_assets(tx, &[aid]).await?;
        let rows = tx
            .query(
                "SELECT COALESCE(state, 'draft')::text FROM account_asset WHERE id = $1 FOR UPDATE",
                &[&aid],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Err(Error::missing("Asset no longer exists."));
        };
        let state: String = row.try_get(0).map_err(db)?;
        if state == "disposed" {
            return Err(Error::user(
                "This asset is disposed. Use Undo Disposal before Undo Last Depreciation.",
            ));
        }
        let rows = tx
            .query(
                "SELECT id::int8, move_id::int8, sequence FROM account_asset_depreciation_line \
                 WHERE asset_id = $1 AND state = 'posted' \
                 ORDER BY sequence DESC, id DESC LIMIT 1 FOR UPDATE",
                &[&aid],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Err(Error::user(
                "This asset has no posted depreciation to take back.",
            ));
        };
        let line: i64 = row.try_get(0).map_err(db)?;
        let entry: i64 = row
            .try_get::<_, Option<i64>>(1)
            .map_err(db)?
            .ok_or_else(|| {
                Error::invariant("The posted installment has no journal entry to reverse.")
            })?;
        undo_asset_entry(tx, asset, entry, "Depreciation taken back").await?;
        let uid = asset.env().uid();
        tx.execute(
            "UPDATE account_asset_depreciation_line \
             SET state = 'draft', move_id = NULL, write_uid = $2, \
                 write_date = now() AT TIME ZONE 'UTC' WHERE id = $1",
            &[&line, &uid],
        )
        .await?;
        tx.execute(
            "UPDATE account_asset SET state = 'open', write_uid = $2, \
                    write_date = now() AT TIME ZONE 'UTC' WHERE id = $1",
            &[&aid, &uid],
        )
        .await?;
        tx.invalidate_records(asset, None).await?;
        tx.invalidate_model("account.asset.depreciation.line", None)
            .await
    }

    /// Takes back the disposal of an asset (its entry is reversed) or its closing. With value left
    /// to depreciate the asset runs again on a rebuilt schedule; a disposed asset without any is
    /// closed, as it was after its last installment.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_reopen(this: &RecordSet<AccountAsset>, tx: &mut Transaction) -> Result<()> {
        crate::require_feature(tx, crate::ASSET_CIP_GROUP).await?;
        let typed = this.ensure_one()?;
        let asset = typed.as_records();
        asset.check_access(tx, Operation::Write).await?;
        tx.flush().await?;
        let aid = asset.ids()[0];
        let rows = tx
            .query(
                "SELECT COALESCE(state, 'draft')::text, disposal_move_id::int8, \
                        COALESCE(original_value, 0), history_board IS NOT NULL, \
                        COALESCE(original_value, 0) - COALESCE(salvage_value, 0) \
                          - COALESCE(opening_depreciation, 0) \
                 FROM account_asset WHERE id = $1 FOR UPDATE",
                &[&aid],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Err(Error::missing("Asset no longer exists."));
        };
        let state: String = row.try_get(0).map_err(db)?;
        let disposal: Option<i64> = row.try_get(1).map_err(db)?;
        let original: Decimal = row.try_get(2).map_err(db)?;
        let issued: bool = row.try_get(3).map_err(db)?;
        let depreciable: Decimal = row.try_get(4).map_err(db)?;
        if !matches!(state.as_str(), "disposed" | "close") {
            return Err(Error::user(
                "Only a disposed or closed asset can be reopened.",
            ));
        }
        if original <= Decimal::ZERO {
            return Err(Error::user(
                "This asset has no value: the CIP settlement that created it was reversed. Post a new settlement instead.",
            ));
        }
        let posted: Decimal = tx
            .query(
                "SELECT COALESCE(SUM(amount), 0) FROM account_asset_depreciation_line \
                 WHERE asset_id = $1 AND state = 'posted'",
                &[&aid],
            )
            .await?[0]
            .try_get(0)
            .map_err(db)?;
        // an issued board is complete when its asset closes and is never rebuilt
        let runs = !issued && depreciable > posted;
        if state == "disposed" {
            let entry = disposal.ok_or_else(|| {
                Error::invariant("The disposed asset has no disposal entry to reverse.")
            })?;
            undo_asset_entry(tx, asset, entry, "Disposal taken back").await?;
        } else if !runs {
            return Err(Error::user(
                "This asset is fully depreciated, so there is nothing to continue. Use Dispose / Scrap to remove it from the books, or Undo Last Depreciation to correct an installment.",
            ));
        }
        let state = if runs { "open" } else { "close" };
        let uid = asset.env().uid();
        tx.execute(
            "UPDATE account_asset SET state = $2, disposal_date = NULL, disposal_move_id = NULL, \
                    write_uid = $3, write_date = now() AT TIME ZONE 'UTC' WHERE id = $1",
            &[&aid, &state, &uid],
        )
        .await?;
        tx.invalidate_records(asset, None).await?;
        if runs {
            super::rebuild_board(tx, typed).await?;
        }
        Ok(())
    }
}
