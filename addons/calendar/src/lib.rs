// SPDX-License-Identifier: MIT OR Apache-2.0
//! Calendar appointments, bounded recurring meetings, invitations and availability.
use erp_sdk::client_actions::ClientActionDecl;
use erp_sdk::prelude::*;

erp_sdk::addon!(name = "calendar", depends = ["base", "web", "mail"]);
mod agenda;
mod conflicts;
mod meetings;
mod models;
use models::Event;

fn actions() -> Result<Vec<ClientActionDecl>> {
    Ok(vec![ClientActionDecl::new(
        "calendar.agenda",
        "Calendar",
        |env, tx, params| {
            Box::pin(async move {
                if !params.is_empty() || !tx.has_group(env, "base.group_user").await? {
                    return Err(Error::access("Sign in as an internal calendar user."));
                }
                Ok(Default::default())
            })
        },
    )?])
}
erp_sdk::client_action_declarations!(actions);

/// Every company the caller selected, the current one first.
async fn companies(tx: &mut Transaction, env: &Env) -> Result<Vec<i64>> {
    tx.flush().await?;
    if !tx.has_group(env, "base.group_user").await? {
        return Err(Error::access("Sign in as an internal calendar user."));
    }
    let selected: Vec<i64> = tx.companies(env).await?.iter().map(|c| c.get()).collect();
    if selected.is_empty() {
        return Err(Error::access("Select an active company."));
    }
    Ok(selected)
}
async fn company(tx: &mut Transaction, env: &Env) -> Result<i64> {
    Ok(companies(tx, env).await?[0])
}
fn output(v: erp_sdk::serde_json::Value) -> Value {
    Value::Json(Arc::new(v))
}
