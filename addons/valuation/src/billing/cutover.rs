// SPDX-License-Identifier: MIT OR Apache-2.0
//! Goods received before the book started have no receipt credit in GRNI.
//! Keep each vendor item intact and reclassify only its opening share in a linked entry.
use super::{db, profile};
use erp_sdk::money::{ExactRatio, Increment, RoundingMode};
use erp_sdk::prelude::*;

#[derive(Default)]
pub(super) struct Opening {
    pub quantity: Decimal,
    pub value: Decimal,
    pub entry: Option<i64>,
}

fn precision() -> Error {
    Error::validation("The inventory opening clearing exceeds decimal precision.")
}

#[allow(clippy::too_many_arguments)]
pub(super) async fn split(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    po: i64,
    product: i64,
    bill: i64,
    date: Date,
    grni: i64,
    quantity: Decimal,
    value: Decimal,
    reversal: Option<i64>,
) -> Result<Opening> {
    if env
        .registry()
        .model("purchase.stock.receipt.move.link")
        .is_none()
        || quantity.is_zero()
    {
        return Ok(Opening::default());
    }
    let (units, account, journal) = if let Some(original) = reversal {
        // Partial credits first reduce the valued receipts. Reverse any remaining share
        // on the original opening account, even if the current profile has changed.
        let rows = tx
            .query(
                "SELECT b.opening_quantity+coalesce(sum(r.opening_quantity),0),
                    b.quantity+coalesce(sum(r.quantity),0),o.account_id,m.journal_id
             FROM stock_cost_bill_clearing b
             JOIN account_move m ON m.id=b.opening_move_id
             JOIN account_move_line o ON o.move_id=m.id AND o.account_id<>b.account_id
             LEFT JOIN account_move_line l ON l.analytic_reversal_line_id=b.bill_line_id
             LEFT JOIN stock_cost_bill_clearing r ON r.bill_line_id=l.id
             WHERE b.bill_line_id=$1 AND b.company_id=$2 AND b.purchase_line_id=$3
             GROUP BY b.id,o.account_id,m.journal_id",
                &[&original, &company, &po],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Ok(Opening::default());
        };
        let outstanding: Decimal = row.try_get(0).map_err(db)?;
        let valued: Decimal = row.try_get(1).map_err(db)?;
        let remainder = quantity.checked_add(valued).ok_or_else(precision)?;
        if remainder >= Decimal::ZERO || outstanding <= Decimal::ZERO {
            return Ok(Opening::default());
        }
        (
            remainder.max(-outstanding),
            row.try_get(2).map_err(db)?,
            row.try_get(3).map_err(db)?,
        )
    } else {
        let rows = tx
            .query(include_str!("cutover.sql"), &[&company, &po, &product])
            .await?;
        let Some(row) = rows.first() else {
            return Ok(Opening::default());
        };
        let available: Decimal = row.try_get(0).map_err(db)?;
        let units = available.min(quantity);
        if units <= Decimal::ZERO {
            return Ok(Opening::default());
        }
        let site = row.try_get(1).map_err(db)?;
        let profile = profile::resolve(env, tx, company, product, site, date, "opening")
            .await?
            .ok_or_else(|| {
                Error::validation("Publish a primary book to clear an opening receipt.")
            })?;
        if profile.per_site && (site.is_none() || row.try_get::<_, i64>(2).map_err(db)? != 1) {
            return Err(Error::validation(
                "The opening receipts for this purchase line need a single warehouse.",
            ));
        }
        let account=profile.opening_id.ok_or_else(|| Error::validation(
            "Configure the opening clearing account before billing goods received before inventory accounting started.",
        ))?;
        (units, account, profile.journal_id)
    };
    if account == grni {
        return Err(Error::validation(
            "Use separate accounts for opening clearing and receipts not invoiced.",
        ));
    }
    let amount = if units == quantity {
        value
    } else {
        let row=tx.query("SELECT r.rounding FROM res_company c JOIN res_currency r ON r.id=c.currency_id WHERE c.id=$1",&[&company]).await?;
        let inc = Increment::new(
            row.first()
                .ok_or_else(|| Error::validation("Choose a company currency."))?
                .try_get(0)
                .map_err(db)?,
        )?;
        ExactRatio::quotient(units, quantity)?
            .checked_mul(&ExactRatio::from_decimal(value)?)?
            .quantize(&inc, RoundingMode::HalfAwayFromZero)?
    };
    let entry = crate::ledger::post_entry_with_dimension(
        env,
        tx,
        company,
        journal,
        date,
        &format!("Opening receipts · vendor bill #{bill} · purchase line #{po}"),
        &[(account, amount), (grni, -amount)],
        None,
    )
    .await?;
    Ok(Opening {
        quantity: units,
        value: amount,
        entry,
    })
}
