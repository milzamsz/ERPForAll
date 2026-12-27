// SPDX-License-Identifier: MIT OR Apache-2.0
//! Holds a posted document back from payment. Register Payment, bank matching and reminders take
//! `not_paid` and `partial` documents only, so a `blocked` one waits until a manager releases it.
use super::AccountMove;
use super::post::{authorize, db, text_cell};
use crate::invoice::INVOICE_TYPES;
use erp_sdk::prelude::*;

const RELEASER_GROUP: &str = "account.group_account_manager";

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    /// Blocks the payment of confirmed documents with an amount due, for example of a disputed bill.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_block_payment(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let moves = this.as_records();
        authorize(tx, moves, "block the payment of").await?;
        let ids = moves.ids();
        let types = INVOICE_TYPES.to_vec();
        let mut open = Vec::with_capacity(ids.len());
        for (id, name, state, due) in statuses(tx, &ids, &types).await? {
            if !due || !matches!(state.as_str(), "not_paid" | "partial") {
                return Err(Error::user(format!(
                    "The payment of {name} cannot be blocked: only a confirmed invoice, bill or \
                     credit note that is not paid yet can be blocked."
                )));
            }
            open.push((id, state));
        }
        tx.execute(
            "UPDATE account_move SET payment_state = 'blocked' WHERE id = ANY($1::int8[])",
            &[&ids],
        )
        .await?;
        moves.modified_external(tx, &["payment_state"]).await?;
        tx.invalidate_model("account.move", Some(&["payment_state", "reset_blocked"]))
            .await?;
        tx.track_external(
            moves,
            "payment_state",
            open.iter()
                .map(|(id, state)| (*id, text_cell(state), text_cell("blocked"))),
        )
    }

    /// Lets blocked documents be paid again. The status follows from what is due by now.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_release_payment(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let moves = this.as_records();
        authorize(tx, moves, "release the payment of").await?;
        if !moves.env().su() && !tx.has_group(moves.env(), RELEASER_GROUP).await? {
            return Err(Error::access(
                "Only an accounting manager may release a document that is blocked for payment.",
            ));
        }
        let ids = moves.ids();
        for (_, name, state, _) in statuses(tx, &ids, &[]).await? {
            if state != "blocked" {
                return Err(Error::user(format!("{name} is not blocked for payment.")));
            }
        }
        crate::reconcile::release_moves(tx, &ids).await?;
        tx.invalidate_model(
            "account.move",
            Some(&["amount_residual", "payment_state", "reset_blocked"]),
        )
        .await
    }
}

/// Id, number and payment status of the locked entries `ids`, and whether each is a posted entry
/// of `types`. A payment that is registered at the same time waits for the lock and is refused.
async fn statuses(
    tx: &mut Transaction,
    ids: &[i64],
    types: &[&str],
) -> Result<Vec<(i64, String, String, bool)>> {
    tx.flush().await?;
    tx.query(
        "SELECT id::int8, COALESCE(name, id::text)::text, COALESCE(payment_state, '')::text, \
                state = 'posted' AND move_type = ANY($2::text[]) \
         FROM account_move WHERE id = ANY($1::int8[]) ORDER BY id FOR NO KEY UPDATE",
        &[&ids, &types],
    )
    .await?
    .iter()
    .map(|row| {
        Ok((
            row.try_get(0).map_err(db)?,
            row.try_get(1).map_err(db)?,
            row.try_get(2).map_err(db)?,
            row.try_get(3).map_err(db)?,
        ))
    })
    .collect()
}
