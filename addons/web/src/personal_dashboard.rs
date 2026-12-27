// SPDX-License-Identifier: MIT OR Apache-2.0
//! One private layout per internal user and active company. Cards describe how to
//! reopen existing actions. They grant no access and contain no server query results.
mod card;

use crate::metadata;
use card::{Card, id, invalid};
use erp_sdk::client_actions::ClientActionDecl;
use erp_sdk::prelude::*;
use erp_sdk::views::wire;
use erp_sdk::{PrincipalKind, ValueMap};
use serde_json::{Value as Json, json};
use std::collections::{HashMap, HashSet};

const MAX_CARDS: usize = 64;
const MAX_BYTES: usize = 256 * 1024;

#[model(
    name = "web.personal.dashboard",
    description = "Personal Dashboard",
    log_access = false,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [("_owner", "UNIQUE(company_id,user_id)", "This dashboard already exists.")]
)]
pub struct PersonalDashboard {
    #[field(many2one, required, comodel = "res.company", ondelete = "cascade")]
    pub company_id: Option<RecId>,
    #[field(many2one, required, comodel = "res.users", ondelete = "cascade")]
    pub user_id: Option<RecId>,
    #[field(bigint, required)]
    pub revision: Option<BigInt>,
    #[field(json, required, groups = ".")]
    pub cards: Option<Json>,
}

fn actions() -> Result<Vec<ClientActionDecl>> {
    Ok(vec![ClientActionDecl::new(
        "web.personal_dashboard",
        "My Dashboard",
        |env, tx, params| {
            Box::pin(async move {
                company(env, tx).await?;
                if !params.is_empty() {
                    return Err(Error::validation(
                        "My Dashboard takes no action parameters.",
                    ));
                }
                Ok(Default::default())
            })
        },
    )?])
}
erp_sdk::client_action_declarations!(actions);

async fn company(env: &Env, tx: &mut Transaction) -> Result<i64> {
    if env.principal().kind() != PrincipalKind::User
        || !tx.has_group(env, "base.group_user").await?
    {
        return Err(Error::access("Only internal users can open My Dashboard."));
    }
    env.company_id()?
        .ok_or_else(|| Error::access("Select an active company for My Dashboard."))
}

fn unavailable() -> Error {
    Error::access("A dashboard source is unavailable. Reload My Dashboard.")
}

/// Authorization lives for one RPC only. Repeated cards of one action share a
/// description, even when their groupings, filters and presentation differ.
#[derive(Default)]
struct Sources {
    windows: HashMap<i64, wire::WindowAction>,
    reports: HashSet<i64>,
    menus: Option<HashMap<i64, i64>>,
}

impl Sources {
    async fn check(&mut self, env: &Env, tx: &mut Transaction, card: &Card) -> Result<()> {
        let action = card.route_id("action")?.ok_or_else(invalid)?;
        if let Some(menu) = card.route_id("menu")? {
            if self.menus.is_none() {
                self.menus = Some(metadata::personal_dashboard_menus(env, tx).await?);
            }
            if self.menus.as_ref().and_then(|menus| menus.get(&menu)) != Some(&action) {
                return Err(unavailable());
            }
        }
        if card.model == "ir.actions.client" {
            if !self.reports.contains(&action) {
                let records = env.records("ir.actions.client")?.browse([action])?;
                if records.exists(tx).await?.is_empty() {
                    return Err(unavailable());
                }
                let loaded = metadata::load_client_action(&records, tx, 1).await?;
                if !matches!(loaded.result, wire::ActionResult::Client { tag, .. }
                    if matches!(tag.as_str(), "reporting.report" | "account_reporting.dimension_analysis"))
                {
                    return Err(unavailable());
                }
                self.reports.insert(action);
            }
            return Ok(());
        }
        let source = match self.windows.entry(action) {
            std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::hash_map::Entry::Vacant(entry) => {
                let records = env.records("ir.actions.act_window")?.browse([action])?;
                if records.exists(tx).await?.is_empty() {
                    return Err(unavailable());
                }
                entry.insert(metadata::personal_dashboard_source(&records, tx).await?)
            }
        };
        if source.model != card.model
            || !matches!(source.target, wire::ActionTarget::Current)
            || !source
                .views
                .iter()
                .any(|view| view.view_type.as_str() == card.view_type())
        {
            return Err(unavailable());
        }
        let records = env.records(&card.model)?;
        card.check_fields(&records, tx).await?;
        if let Some(record) = card.route_id("id")? {
            let domain =
                crate::dashboard::literal_domain(source.domain.as_ref(), env.uid(), "Dashboard")?
                    .ok_or_else(unavailable)?;
            let scoped = Domain::from_json(&json!([["id", "=", record]]))? & domain;
            if records.search_count(tx, &scoped, Some(1)).await? != 1 {
                return Err(unavailable());
            }
        }
        Ok(())
    }

    async fn visible(&mut self, env: &Env, tx: &mut Transaction, value: &Json) -> Result<bool> {
        let card = Card::parse(value)?;
        match self.check(env, tx, &card).await {
            Ok(()) => Ok(true),
            Err(error) if metadata::passable(error.kind()) => Ok(false),
            Err(error) => Err(error),
        }
    }
}

fn conflict() -> Error {
    Error::conflict("My Dashboard changed. Reload it before saving your changes.")
}

fn response(revision: i64, cards: Vec<Json>) -> Value {
    Value::Json(Arc::new(json!({"revision": revision, "cards": cards})))
}

async fn read_board(
    env: &Env,
    tx: &mut Transaction,
    company: i64,
    lock: bool,
) -> Result<(i64, Vec<Json>)> {
    let sql = "SELECT revision, cards FROM web_personal_dashboard WHERE company_id=$1::bigint AND user_id=$2::bigint";
    let query = if lock {
        format!("{sql} FOR UPDATE")
    } else {
        sql.to_owned()
    };
    let rows = tx.query(&query, &[&company, &env.uid()]).await?;
    let Some(row) = rows.first() else {
        return Ok((0, Vec::new()));
    };
    let Json::Array(cards) = row.get::<_, Json>(1) else {
        return Err(Error::invariant("Invalid stored personal dashboard."));
    };
    Ok((row.get(0), cards))
}

#[methods(PersonalDashboard)]
impl PersonalDashboard {
    #[method(override, sealed)]
    async fn create(
        _this: &RecordSet<PersonalDashboard>,
        _tx: &mut Transaction,
        _vals_list: Vec<RawVals>,
        _sup: Super,
    ) -> Result<Records> {
        Err(Error::access("Use My Dashboard to save a layout."))
    }

    #[method(override, sealed)]
    async fn write(
        _this: &RecordSet<PersonalDashboard>,
        _tx: &mut Transaction,
        _vals: RawVals,
        _sup: Super,
    ) -> Result<()> {
        Err(Error::access("Use My Dashboard to change a layout."))
    }

    #[method(override, sealed)]
    async fn unlink(
        _this: &RecordSet<PersonalDashboard>,
        _tx: &mut Transaction,
        _sup: Super,
    ) -> Result<()> {
        Err(Error::access("Use My Dashboard to remove cards."))
    }

    /// Read the caller's layout. Redact the entire card when its source is no longer available.
    #[method(sealed)]
    #[rpc(effect = read, model)]
    async fn erp_load_personal_dashboard(
        this: &RecordSet<PersonalDashboard>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let env = this.as_records().env();
        let company = company(env, tx).await?;
        let (revision, mut cards) = read_board(env, tx, company, false).await?;
        let mut sources = Sources::default();
        for card in &mut cards {
            if !sources.visible(env, tx, card).await? {
                *card = json!({"id":id(card)?,"unavailable":true});
            }
        }
        Ok(response(revision, cards))
    }

    /// Validate or replace the complete layout at an expected revision. An unavailable
    /// placeholder can retain only its own previous definition, never a caller-supplied one.
    #[method(sealed)]
    #[rpc(effect = write, model)]
    async fn erp_save_personal_dashboard(
        this: &RecordSet<PersonalDashboard>,
        tx: &mut Transaction,
        expected_revision: i64,
        cards: Vec<ValueMap>,
        #[arg(default = false)] dry_run: bool,
    ) -> Result<Value> {
        let env = this.as_records().env();
        let company = company(env, tx).await?;
        if expected_revision < 0 || cards.len() > MAX_CARDS {
            return Err(invalid());
        }
        let visible = cards
            .into_iter()
            .map(|card| crate::action_result::to_json(&Value::Map(Arc::new(card)), 0))
            .collect::<Result<Vec<_>>>()?;
        if serde_json::to_vec(&visible).map_err(|_| invalid())?.len() > MAX_BYTES {
            return Err(invalid());
        }
        let (revision, previous) = read_board(env, tx, company, !dry_run).await?;
        if expected_revision != revision {
            return Err(conflict());
        }
        let mut sources = Sources::default();
        let mut seen = HashSet::new();
        let mut stored = Vec::with_capacity(visible.len());
        for card in &visible {
            let key = id(card)?;
            if !seen.insert(key) {
                return Err(invalid());
            }
            if card["unavailable"] == true {
                if card.as_object().is_none_or(|map| map.len() != 2) {
                    return Err(invalid());
                }
                let old = previous
                    .iter()
                    .find(|item| item["id"] == key)
                    .ok_or_else(invalid)?;
                if sources.visible(env, tx, old).await? {
                    return Err(conflict());
                }
                stored.push(old.clone());
            } else {
                if !sources.visible(env, tx, card).await? {
                    return Err(unavailable());
                }
                stored.push(card.clone());
            }
        }
        let stored = Json::Array(stored);
        if serde_json::to_vec(&stored).map_err(|_| invalid())?.len() > MAX_BYTES {
            return Err(invalid());
        }
        if dry_run {
            return Ok(response(revision, visible));
        }
        // The row lock serializes edits. Concurrent first saves have no row to lock:
        // the owner key resolves that race without replacing another tab's layout.
        let changed = if revision == 0 {
            tx.execute(
                "INSERT INTO web_personal_dashboard (company_id,user_id,revision,cards)
                 VALUES ($1::bigint,$2::bigint,1,$3) ON CONFLICT (company_id,user_id) DO NOTHING",
                &[&company, &env.uid(), &stored],
            )
            .await?
        } else {
            tx.execute(
                "UPDATE web_personal_dashboard SET revision=revision+1,cards=$3
                 WHERE company_id=$1::bigint AND user_id=$2::bigint AND revision=$4",
                &[&company, &env.uid(), &stored, &revision],
            )
            .await?
        };
        if changed != 1 {
            return Err(conflict());
        }
        Ok(response(revision + 1, visible))
    }
}

#[cfg(test)]
mod tests;
