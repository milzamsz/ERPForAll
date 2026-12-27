// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_addon_base::feature_gate::group_enabled;
use erp_sdk::{Operation, prelude::*};

use crate::db_err;

pub(super) async fn require_feature(env: &Env, tx: &mut Transaction, group: &str) -> Result<()> {
    if !group_enabled(tx, group).await? || !tx.has_group(&env.sudo(false), group).await? {
        return Err(Error::user(
            "Enable the corresponding Inventory option and grant the operator access before using this scan.",
        ));
    }
    Ok(())
}

pub(super) async fn require_read(
    env: &Env,
    tx: &mut Transaction,
    model: &str,
    id: i64,
) -> Result<()> {
    env.records(model)?
        .browse([id])?
        .check_access(tx, Operation::Read)
        .await
}

pub(super) async fn check_package(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    id: i64,
) -> Result<()> {
    require_feature(env, tx, "stock.group_tracking_lot").await?;
    require_read(env, tx, "stock.package", id).await?;
    let rows = tx.query(
        "SELECT 1 FROM stock_package WHERE id=$1 AND company_id<>$2 UNION ALL
         SELECT 1 FROM stock_quant WHERE package_id=$1 AND company_id<>$2 AND (quantity<>0 OR reserved_quantity<>0) LIMIT 1",
        &[&id, &company],
    ).await?;
    if !rows.is_empty() {
        return Err(Error::user("Choose a pallet available to this company."));
    }
    Ok(())
}

pub(super) async fn check_owner(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    id: i64,
) -> Result<()> {
    require_feature(env, tx, "stock.group_tracking_owner").await?;
    require_read(env, tx, "res.partner", id).await?;
    if tx.query("SELECT 1 FROM res_partner WHERE id=$1 AND active AND (company_id IS NULL OR company_id=$2)", &[&id, &company]).await?.is_empty() {
        return Err(Error::user("Select an active stock owner available to this company."));
    }
    Ok(())
}

pub(super) async fn package_for_ref(
    tx: &mut Transaction,
    company: i64,
    reference: &str,
) -> Result<Option<i64>> {
    let rows = tx
        .query(
            "SELECT id FROM stock_package WHERE name=$1 AND (company_id IS NULL OR company_id=$2)
              ORDER BY id LIMIT 2",
            &[&reference, &company],
        )
        .await?;
    match rows.as_slice() {
        [] => Ok(None),
        [row] => Ok(Some(row.try_get(0).map_err(db_err)?)),
        _ => Err(Error::user(
            "More than one pallet uses that reference. Select the intended pallet in the form.",
        )),
    }
}

pub(super) async fn owner_for_ref(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    reference: &str,
) -> Result<i64> {
    let rows=tx.query("SELECT id FROM res_partner WHERE ref=$1 AND active AND (company_id IS NULL OR company_id=$2) ORDER BY id LIMIT 2",&[&reference,&company]).await?;
    let [row] = rows.as_slice() else {
        return Err(Error::user(
            "Select the owner in the form. This reference must identify exactly one active owner.",
        ));
    };
    let owner = row.try_get(0).map_err(db_err)?;
    check_owner(env, tx, company, owner).await?;
    Ok(owner)
}
