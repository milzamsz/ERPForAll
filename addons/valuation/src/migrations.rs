// SPDX-License-Identifier: MIT OR Apache-2.0
//! Upgrade steps.
use erp_sdk::migrations::SemverVersion;
use erp_sdk::{Result, Transaction};

/// 1.7 takes no admission lock, so its wait is no longer a parameter: a stored value would be a
/// key nothing declares.
#[erp_sdk::migration(addon = "valuation", version = "1.7", stage = post)]
async fn forget_admission_lock_wait(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    tx.execute(
        "DELETE FROM ir_config_parameter WHERE key = 'valuation.admission_lock_timeout_ms'",
        &[],
    )
    .await?;
    Ok(())
}

/// Never widen the old Vendor bill scope to every operation when retiring that choice.
#[erp_sdk::migration(addon = "valuation", version = "1.10", stage = post)]
async fn retire_vendor_bill_rules(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    tx.execute(
        "UPDATE stock_posting_rule SET retired_vendor_bill=true, event=NULL, published=false
        WHERE event='vendor_bill'",
        &[],
    )
    .await?;
    Ok(())
}
