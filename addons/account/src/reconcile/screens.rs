// SPDX-License-Identifier: MIT OR Apache-2.0
//! Matching and unmatching from the screens: the Reconcile and Unreconcile actions on chosen
//! journal items, and the list of the items that a document or a payment can be matched with.

use erp_addon_base::{
    ir_actions::IrActionsServer,
    server_action::{ActionResult, RunnerCtx},
};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{BoxFuture, Operation};

use crate::moves::AccountMove;
use crate::payment::AccountPayment;
use crate::smart_buttons::{named_views, the_one};

#[extend(IrActionsServer, addon = "account")]
struct ItemActions {
    #[field(
        selection,
        selection_add = [
            ("account_match", "Reconcile journal items"),
            ("account_unmatch", "Unreconcile journal items"),
        ],
        ondelete = [("account_match", "cascade"), ("account_unmatch", "cascade")]
    )]
    state: Option<Arc<str>>,
}

erp_addon_base::server_action_runner!(
    /// `account_match`: matches the chosen journal items with each other.
    MATCH = { state: "account_match", multi: true, run: match_chosen }
);
erp_addon_base::server_action_runner!(
    /// `account_unmatch`: removes the matches of the chosen journal items.
    UNMATCH = { state: "account_unmatch", multi: true, run: unmatch_chosen }
);

fn db(error: impl std::fmt::Display) -> Error {
    Error::db(format!(
        "The matches of a journal item could not be read: {error}"
    ))
}

/// The items that the items `ids` are matched with, both ends included.
async fn matched(tx: &mut Transaction, ids: &[i64]) -> Result<Vec<(i64, i64)>> {
    tx.query(
        "SELECT debit_move_id::int8, credit_move_id::int8 FROM account_partial_reconcile \
         WHERE debit_move_id = ANY($1::int8[]) OR credit_move_id = ANY($1::int8[]) ORDER BY id",
        &[&ids],
    )
    .await?
    .iter()
    .map(|row| Ok((row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?)))
    .collect()
}

fn match_chosen(mut ctx: RunnerCtx<'_>) -> BoxFuture<'_, Result<Option<ActionResult>>> {
    Box::pin(async move {
        let items = ctx.records();
        let ids = items.ids();
        items.check_access(ctx.tx(), Operation::Write).await?;
        let before = matched(ctx.tx(), &ids).await?.len();
        items.call::<_, ()>(ctx.tx(), "reconcile", ()).await?;
        if matched(ctx.tx(), &ids).await?.len() == before {
            return Err(Error::user(
                "Nothing was reconciled: the chosen journal items do not offset each other. \
                 Choose open debit and credit items of the same account and partner.",
            ));
        }
        Ok(None)
    })
}

fn unmatch_chosen(mut ctx: RunnerCtx<'_>) -> BoxFuture<'_, Result<Option<ActionResult>>> {
    Box::pin(async move {
        let items = ctx.records();
        items.check_access(ctx.tx(), Operation::Write).await?;
        if matched(ctx.tx(), &items.ids()).await?.is_empty() {
            return Err(Error::user(
                "None of the chosen journal items is reconciled.",
            ));
        }
        items
            .call::<_, ()>(ctx.tx(), "remove_move_reconcile", ())
            .await?;
        Ok(None)
    })
}

/// The items `own`, what they are matched with, and the open items of the same account, partner
/// and company: what Reconcile and Unreconcile are used on.
async fn items_window(tx: &mut Transaction, own: Vec<i64>) -> Result<Value> {
    let field = Domain::field;
    let mut shown = own.clone();
    for (debit, credit) in matched(tx, &own).await? {
        shown.extend([debit, credit]);
    }
    shown.sort_unstable();
    shown.dedup();
    let mut found = field("id")?.in_(shown);
    let rows = tx
        .query(
            "SELECT DISTINCT account_id::int8, partner_id::int8, company_id::int8 \
             FROM account_move_line WHERE id = ANY($1::int8[]) ORDER BY 1, 2, 3",
            &[&own],
        )
        .await?;
    for row in &rows {
        let account: i64 = row.try_get(0).map_err(db)?;
        let company: i64 = row.try_get(2).map_err(db)?;
        let partner = match row.try_get::<_, Option<i64>>(1).map_err(db)? {
            Some(partner) => field("partner_id")?.eq(partner),
            None => field("partner_id")?.eq(false),
        };
        let open = field("open_item_ids")?;
        let rest = field("amount_residual")?.ne(0) | field("amount_residual_currency")?.ne(0);
        found = found
            | Domain::and([
                field("account_id")?.eq(account),
                partner,
                field("company_id")?.eq(company),
                field("parent_state")?.eq("posted"),
                field("full_reconcile_id")?.eq(false),
                open.not_any(Domain::TRUE) | open.any(rest),
            ]);
    }
    let views: Vec<_> = named_views(tx, "view_move_line_list", "view_move_line_readonly_form")
        .await?
        .into_iter()
        .map(|(id, kind)| json!([id, kind]))
        .collect();
    Ok(Value::Json(Arc::new(json!({
        "type": "ir.actions.act_window",
        "name": "Items to Reconcile",
        "res_model": "account.move.line",
        "target": "current",
        "views": views,
        "domain": found.to_json()?,
        "context": {"create": false},
    }))))
}

async fn ids(tx: &mut Transaction, sql: &str, record: i64) -> Result<Vec<i64>> {
    tx.query(sql, &[&record])
        .await?
        .iter()
        .map(|row| row.try_get(0).map_err(db))
        .collect()
}

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    /// Opens the receivable or payable items of this document with the open items of its partner.
    #[method]
    #[rpc(effect = read)]
    async fn action_items_to_reconcile(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let document = the_one(this.as_records(), tx).await?;
        let own = "SELECT id::int8 FROM account_move_line \
                   WHERE move_id = $1 AND display_type = 'payment_term' ORDER BY id";
        let own = ids(tx, own, document).await?;
        items_window(tx, own).await
    }
}

#[methods(AccountPayment, addon = "account")]
impl AccountPayment {
    /// Opens the receivable or payable item of this payment with the open items of its partner.
    #[method]
    #[rpc(effect = read)]
    async fn action_items_to_reconcile(
        this: &RecordSet<AccountPayment>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let payment = the_one(this.as_records(), tx).await?;
        let own = "SELECT l.id::int8 FROM account_payment p JOIN account_move_line l \
                   ON l.move_id = p.move_id AND l.account_id = p.destination_account_id \
                   WHERE p.id = $1 ORDER BY l.id";
        let own = ids(tx, own, payment).await?;
        items_window(tx, own).await
    }
}
