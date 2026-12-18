// SPDX-License-Identifier: MIT OR Apache-2.0
//! Late offline receipts retain their original register and stay outside sales until
//! settlement. Only receipts submitted to the shared inbox require its decision.
use crate::{
    checkout::settle_late,
    models::PosOrder,
    operations::{scope, session_env, state},
    wire::invalid,
    wizards::open_shift,
};
use erp_sdk::prelude::*;

fn inbox(env: &Env) -> bool {
    env.registry().model("approval.workflow").is_some()
}

async fn mark(tx: &mut Transaction, receipt: &Records, status: &str) -> Result<()> {
    receipt
        .sudo(true)
        .write(
            tx,
            RawVals::new().set_cell("late_review", Cell::Str(status.into())),
        )
        .await
}

pub(super) async fn submit(tx: &mut Transaction, receipt: &Records) -> Result<bool> {
    if !inbox(receipt.env()) {
        return Ok(false);
    }
    let id = receipt.int()?;
    let submitted: bool = receipt
        .env()
        .records("approval.request.view")?
        .call(
            tx,
            "_native_submit",
            (
                receipt.model_name().to_owned(),
                id,
                format!("Late POS receipt #{id}"),
                "point_of_sale.group_manager".to_owned(),
                0_i64,
            ),
        )
        .await?;
    if submitted {
        mark(tx, receipt, "pending").await?;
    }
    Ok(submitted)
}

pub(super) async fn decide(tx: &mut Transaction, receipt: &Records) -> Result<bool> {
    let review = receipt.cell(tx, "late_review").await?;
    if review == Cell::Null {
        return Ok(false);
    }
    if review != Cell::Str("pending".into()) {
        return Err(invalid(
            "Resubmit the declined receipt for review before settling it.",
        ));
    }
    if !inbox(receipt.env())
        || !receipt
            .env()
            .records("approval.request.view")?
            .call::<_, bool>(
                tx,
                "_native_decide",
                (
                    receipt.model_name().to_owned(),
                    receipt.int()?,
                    true,
                    String::new(),
                ),
            )
            .await?
    {
        return Err(invalid(
            "This receipt requires its pending shared approval.",
        ));
    }
    Ok(true)
}

#[methods(PosOrder, addon = "point_of_sale")]
impl PosOrder {
    #[method]
    async fn _approval_apply(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        step: i64,
        approve: bool,
        _reason: String,
    ) -> Result<()> {
        let source = this.as_records();
        let env = scope(source, tx, true).await?;
        let receipt = source.with_env(env.clone());
        if step != 1
            || state(&receipt, tx).await? != "review"
            || receipt.cell(tx, "late_review").await? != Cell::Str("pending".into())
        {
            return Err(invalid("Choose a receipt pending manager review."));
        }
        if !approve {
            // Keep the immutable offline evidence. No payments, stock or sales are created.
            return mark(tx, &receipt, "declined").await;
        }
        // The review wizard and inbox both use the original register's single live session.
        let id = open_shift(&receipt, tx).await?.ok_or_else(|| {
            invalid("Open a shift on the original register before accepting this receipt.")
        })?;
        let to = env.records("pos.session")?.browse([id])?;
        session_env(&to, tx, true).await?;
        settle_late(tx, &receipt, &to).await?;
        mark(tx, &receipt, "accepted").await
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_resubmit_late(this: &RecordSet<Self>, tx: &mut Transaction) -> Result<()> {
        tx.savepoint(async |tx| {
            let source = this.as_records();
            let env = scope(source, tx, false).await?;
            let receipt = source.with_env(env);
            receipt.lock_for_update(tx, true).await?;
            let origin = receipt.related(tx, "session_id").await?;
            session_env(&origin, tx, false).await?;
            if state(&receipt, tx).await? != "review"
                || receipt.cell(tx, "late_review").await? != Cell::Str("declined".into())
            {
                return Err(invalid("Only declined late receipts can be resubmitted."));
            }
            if !submit(tx, &receipt).await? {
                return Err(invalid(
                    "Enable late receipt reviews for this company before resubmitting.",
                ));
            }
            Ok(())
        })
        .await
    }

    #[compute(depends=["late_review"],depends_context=["uid","allowed_company_ids"])]
    async fn _approval_visible(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PosOrder>,
    ) -> Result<()> {
        let source = this.as_records();
        let visible: Vec<i64> = if inbox(this.env()) {
            this.env()
                .records("approval.request.view")?
                .call(
                    tx,
                    "_native_visible",
                    (source.model_name().to_owned(), source.ids().to_vec()),
                )
                .await?
        } else {
            Vec::new()
        };
        for (i, id) in source.rec_ids().iter().enumerate() {
            out.set(
                i,
                PosOrder::APPROVAL_VISIBLE,
                visible.binary_search(&id.get()).is_ok(),
            )?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_approval_history(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let receipt = this.as_records();
        scope(receipt, tx, false).await?;
        if !inbox(this.env()) {
            return Err(invalid("Enable shared reviews to view approval history."));
        }
        this.env()
            .records("approval.request.view")?
            .call(
                tx,
                "_native_open",
                (receipt.model_name().to_owned(), receipt.int()?),
            )
            .await
    }
}
