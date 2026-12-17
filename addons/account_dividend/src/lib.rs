// SPDX-License-Identifier: MIT OR Apache-2.0
//! Cash dividends in the issuer's currency. Only direct legal owners receive payables.

erp_sdk::addon!(
    name = "account_dividend",
    exact_only = true,
    depends = ["base", "web", "account", "reporting"]
);

mod allocation;
mod analysis;
mod models;
mod posting;
mod register;
mod resolution;

mod review_settings {
    use erp_sdk::prelude::*;
    use erp_sdk::settings::{PanelItemDecl, PanelItemValue, SettingsScope};

    fn items() -> Result<Vec<PanelItemDecl>> {
        Ok(vec![
            PanelItemDecl::module_toggle(
                "account_dividend.module_approvals",
                "Install My approvals",
                "approvals",
            )?
            .app("account")?
            .block("Dividend reviews")?
            .access(&["base.group_system"])?,
        ])
    }

    // The settings service resolves module installation state and dependencies.
    fn resolve<'a>(
        _: &'a Env,
        _: &'a mut Transaction,
        _: &'a SettingsScope,
        key: &'a str,
    ) -> erp_sdk::BoxFuture<'a, Result<PanelItemValue>> {
        Box::pin(async move {
            Err(Error::programming(format!(
                "Unexpected dynamic setting: {key}."
            )))
        })
    }
    erp_sdk::settings_panel_items!(items, resolve);
}

use erp_sdk::{Operation, prelude::*};
use models::*;

fn db(e: impl std::fmt::Display) -> Error {
    Error::db(format!("Dividend query failed: {e}"))
}

async fn manager(env: &Env, tx: &mut Transaction) -> Result<()> {
    if env.su() || tx.has_group(env, "account.group_account_manager").await? {
        return Ok(());
    }
    Err(Error::access(
        "An Accounting Administrator must perform this step.",
    ))
}

async fn lock(
    tx: &mut Transaction,
    records: &Records,
    op: Operation,
    register: bool,
) -> Result<()> {
    records.check_access(tx, op).await?;
    tx.flush().await?;
    let sql = if register {
        "SELECT id FROM account_share_register WHERE id=ANY($1) ORDER BY id FOR UPDATE"
    } else {
        "SELECT id FROM account_dividend WHERE id=ANY($1) ORDER BY id FOR UPDATE"
    };
    if tx.query(sql, &[&records.ids()]).await?.len() != records.ids().len() {
        return Err(Error::missing(
            "Dividend or share register no longer exists.",
        ));
    }
    tx.invalidate_records(records, None).await?;
    records.check_access(tx, op).await
}

async fn drafts(
    tx: &mut Transaction,
    records: &Records,
    op: Operation,
    register: bool,
) -> Result<()> {
    lock(tx, records, op, register).await?;
    for id in records.ids() {
        if records.browse([id])?.cell(tx, "state").await? != Cell::Str("draft".into()) {
            return Err(Error::user("Only drafts can be edited or deleted."));
        }
    }
    Ok(())
}

// A workflow capability lives only during one internal ORM write, never in RPC context.
#[derive(Default)]
struct Transition(Option<(&'static str, i64)>);

async fn transition(tx: &mut Transaction, record: &Records, vals: RawVals) -> Result<()> {
    let id = record.int()?;
    tx.extension::<Transition>().0 = Some((record.model_name(), id));
    let result = record
        .with_env(record.env().without_default_overrides())
        .write(tx, vals)
        .await;
    tx.extension::<Transition>().0 = None;
    result
}

fn internal(tx: &mut Transaction, records: &Records) -> bool {
    if let Some((model, id)) = tx.extension::<Transition>().0.take() {
        return records.model_name() == model && records.ids() == [id];
    }
    false
}

async fn default_company(
    this: &Records,
    tx: &mut Transaction,
    names: Vec<String>,
    sup: Super<(Vec<String>,), erp_sdk::ValueMap>,
) -> Result<erp_sdk::ValueMap> {
    let mut vals: erp_sdk::ValueMap = sup.call(tx, this, (names.clone(),)).await?;
    if names.iter().any(|name| name == "company_id")
        && let Some(id) = this.env().company_id()?
    {
        vals.entry("company_id".into()).or_insert(Value::Int(id));
    }
    Ok(vals)
}
