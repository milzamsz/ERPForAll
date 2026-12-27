// SPDX-License-Identifier: MIT OR Apache-2.0
//! Short-lived, process-local comparison evidence. Eviction and node changes degrade to
//! current-only. Never accept earlier numbers or their labels back from a client.
use super::{Json, Result, invalid, json, meter};
use crate::assistant_turn::figures::amount;
use erp_fields::{Decimal, Error};
use erp_orm::{CompanyId, Transaction, signal::SignalKey};
use erp_security::auth::{SessionId, secret::random_uuid_text};
use std::{
    collections::VecDeque,
    sync::Mutex,
    time::{Duration, Instant},
};

#[derive(Default)]
pub(in crate::assistant_turn) struct Evidence(Mutex<VecDeque<Snapshot>>);

struct Snapshot {
    proof: String,
    session: SessionId,
    company: CompanyId,
    authority: meter::Authority,
    generations: Option<(u64, u64)>,
    created: Instant,
    source: Json,
}
fn generations(tx: &Transaction) -> Option<(u64, u64)> {
    tx.began_generations()
        .map(|g| (g.get(&SignalKey::Policy), g.get(&SignalKey::Membership)))
}

impl Evidence {
    fn expire(cache: &mut VecDeque<Snapshot>) {
        while cache
            .front()
            .is_some_and(|s| s.created.elapsed() >= Duration::from_secs(600))
        {
            cache.pop_front();
        }
    }

    pub(super) fn capture(
        &self,
        session: SessionId,
        tx: &Transaction,
        source: Json,
    ) -> Result<String> {
        let proof =
            random_uuid_text().map_err(|_| Error::internal("Cannot create dashboard evidence."))?;
        let mut cache = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        Self::expire(&mut cache);
        while cache.len() >= 256 {
            cache.pop_front();
        }
        cache.push_back(Snapshot {
            proof: proof.clone(),
            session,
            company: tx.env().company()?.ok_or_else(invalid)?,
            authority: meter::Authority::capture(tx),
            generations: generations(tx),
            created: Instant::now(),
            source,
        });
        Ok(proof)
    }

    pub(super) fn compare(
        &self,
        session: SessionId,
        tx: &Transaction,
        proof: &str,
        current: &Json,
    ) -> Result<Option<Json>> {
        let company = tx.env().company()?.ok_or_else(invalid)?;
        let previous = {
            let mut cache = self
                .0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            Self::expire(&mut cache);
            let Some(snapshot) = cache.iter().find(|s| {
                s.proof == proof
                    && s.session == session
                    && s.company == company
                    && s.generations == generations(tx)
                    && s.authority.check(tx).is_ok()
                    && s.source["query"] == current["query"]
            }) else {
                return Ok(None);
            };
            snapshot.source.clone()
        };
        comparison(&previous, current).map(Some)
    }
}

fn group_value(value: &Json) -> &Json {
    value
        .as_array()
        .and_then(|pair| pair.first())
        .unwrap_or(value)
}

fn changes(old: &Json, new: &Json) -> Result<Json> {
    let (Some(before), Some(after)) = (amount(old), amount(new)) else {
        return Ok(Json::Null);
    };
    let delta = after.checked_sub(before).ok_or_else(invalid)?;
    let percent = if before.is_zero() {
        None
    } else {
        Some(
            delta
                .checked_mul(Decimal::from(100))
                .and_then(|n| n.checked_div(before))
                .ok_or_else(invalid)?
                .round_dp(2)
                .to_string(),
        )
    };
    Ok(json!({"previous":before.to_string(), "delta":delta.to_string(), "percent":percent}))
}

fn comparison(previous: &Json, current: &Json) -> Result<Json> {
    let keys = current["query"]["groupby"].as_array().ok_or_else(invalid)?;
    let metrics = current["query"]["aggregates"]
        .as_array()
        .ok_or_else(invalid)?;
    let old = previous["groups"].as_array().ok_or_else(invalid)?;
    let mut rows = Vec::new();
    let mut matched = 0usize;
    for row in current["groups"].as_array().ok_or_else(invalid)? {
        let prior = old.iter().find(|item| {
            keys.iter().all(|key| {
                key.as_str()
                    .is_some_and(|k| group_value(&item[k]) == group_value(&row[k]))
            })
        });
        let mut data = json!({});
        if let Some(prior) = prior {
            matched += 1;
            for metric in metrics.iter().filter_map(Json::as_str).chain(["__count"]) {
                data[metric] = changes(&prior[metric], &row[metric])?;
            }
        }
        rows.push(data);
    }
    // A group no longer accessible in the current read cannot contribute any content or labels.
    Ok(json!({"at":previous["at"],"rows":rows,"omitted":matched < old.len()}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn changes_use_decimal_values_and_current_group_identity() {
        let previous = json!({"groups":[{"partner":[2,"Old name"],"amount:sum":"0.20","__count":2},
            {"partner":[3,"Not visible"],"amount:sum":"99","__count":4}]});
        let current = json!({"query":{"groupby":["partner"],"aggregates":["amount:sum"]},"groups":[
            {"partner":[4,"New group"],"amount:sum":"5","__count":1},
            {"partner":[2,"Renamed"],"amount:sum":"0.30","__count":3}]});
        let values = comparison(&previous, &current).unwrap();
        assert_eq!(values["omitted"], true);
        assert_eq!(values["rows"][0], json!({}));
        assert_eq!(values["rows"][1]["amount:sum"]["delta"], "0.10");
        assert_eq!(values["rows"][1]["__count"]["percent"], "50");
        assert!(!values.to_string().contains("Not visible"));
        assert!(changes(&json!(0), &json!(12)).unwrap()["percent"].is_null());
        assert_eq!(changes(&json!(3), &json!(4)).unwrap()["percent"], "33.33");
    }
}
