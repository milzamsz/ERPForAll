// SPDX-License-Identifier: MIT OR Apache-2.0
//! Owner-only presentation choices for one completed dashboard. No report values or filters.
use crate::{conversation::identity, session::AiSession};
use erp_sdk::prelude::*;
use serde::{Deserialize, Serialize};
use serde_json::Value as Json;
use std::collections::{BTreeMap, BTreeSet};

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct View {
    #[serde(skip_serializing_if = "Option::is_none")]
    together: Option<bool>,
    selected: Vec<(String, String)>,
    charts: Vec<(String, String)>,
}

fn invalid() -> Error {
    Error::validation("Choose pages and chart modes available on this dashboard.")
}

impl View {
    fn validate(&self, components: &Json, panels: usize) -> Result<()> {
        crate::ui::validate_layout(components, panels)?;
        let nodes = components.as_array().ok_or_else(invalid)?;
        if crate::ui::bound(nodes) {
            return Err(invalid());
        }
        let mut by_id = BTreeMap::new();
        for node in nodes {
            by_id.insert(node["id"].as_str().ok_or_else(invalid)?, node);
        }
        // As in the client, a shared layout switch belongs to exactly one matching pair.
        let mut pairs = nodes.iter().filter_map(|node| {
            if !matches!(
                node["component"].as_str(),
                Some("Tabs" | "Row" | "Grid" | "Column")
            ) {
                return None;
            }
            let [left, right] = node["children"].as_array()?.as_slice() else {
                return None;
            };
            let a = by_id.get(left.as_str()?)?;
            let b = by_id.get(right.as_str()?)?;
            let views = (a["component"].as_str()?, b["component"].as_str()?);
            (a["panel"] == b["panel"] && matches!(views, ("Chart", "Table") | ("Table", "Chart")))
                .then_some(node["id"].as_str()?)
        });
        let pair = pairs.next().filter(|_| pairs.next().is_none());
        if self.together.is_some() && pair.is_none() {
            return Err(invalid());
        }
        let mut seen = BTreeSet::new();
        for (id, child) in &self.selected {
            let parent = by_id.get(id.as_str()).ok_or_else(invalid)?;
            if !seen.insert(id)
                || !(pair == Some(id.as_str())
                    || matches!(parent["component"].as_str(), Some("Tabs" | "Stepper")))
                || !parent["children"]
                    .as_array()
                    .is_some_and(|ids| ids.iter().any(|v| v == child.as_str()))
            {
                return Err(invalid());
            }
        }
        for (id, mode) in &self.charts {
            let chart = by_id.get(id.as_str()).ok_or_else(invalid)?;
            if !seen.insert(id)
                || chart["component"] != "Chart"
                || !matches!(mode.as_str(), "line" | "bar" | "table")
                || (mode == "table"
                    && nodes
                        .iter()
                        .any(|n| n["component"] == "Table" && n["panel"] == chart["panel"]))
            {
                return Err(invalid());
            }
        }
        Ok(())
    }
}

#[methods(AiSession, addon = "ai_base")]
impl AiSession {
    #[method(sealed)]
    #[rpc(effect = write, model)]
    async fn set_dashboard_view(
        _this: &RecordSet<AiSession>,
        tx: &mut Transaction,
        request: String,
        view: String,
    ) -> Result<Value> {
        let (uid, company) = identity(tx)?;
        let request = Uuid::parse(&request)?.to_string();
        // A dashboard has at most 64 components with identifiers of at most 48 bytes.
        if view.len() > 8192 || !view.trim_start().starts_with('{') {
            return Err(invalid());
        }
        let view: View = serde_json::from_str(&view).map_err(|_| invalid())?;
        let rows = tx.query(
            "SELECT a.id::bigint, (a.ui_layout->'components')::text, jsonb_array_length(a.ui_layout->'panels')
             FROM ai_submission a JOIN ai_session s ON s.id=a.session_id
             WHERE a.request_id=$1::text::uuid AND a.owner_user_id=$2 AND s.owner_user_id=$2 AND s.company_id=$3
               AND jsonb_typeof(a.ui_layout->'title')='string' AND a.ui_layout->'panels'->0 IS NOT NULL
               AND EXISTS (SELECT 1 FROM ai_session_event e WHERE e.session_id=s.id AND e.turn_id=a.request_id
                   AND e.kind='turn_end' AND e.payload->>'outcome'='interactive_completed')
             FOR UPDATE OF a",
            &[&request, &uid, &company],
        ).await?;
        let unavailable = || Error::access("This dashboard is unavailable in the active company.");
        let row = rows.first().ok_or_else(unavailable)?;
        let components = serde_json::from_str(row.get::<_, Option<&str>>(1).ok_or_else(invalid)?)
            .map_err(|_| invalid())?;
        view.validate(&components, row.get::<_, i32>(2) as usize)?;
        let encoded = serde_json::to_string(&view).map_err(|_| invalid())?;
        if tx.execute(
            "UPDATE ai_submission SET ui_layout=jsonb_set(ui_layout,'{view}',$2::text::jsonb) WHERE id=$1",
            &[&row.get::<_, i64>(0), &encoded],
        ).await? != 1 {
            return Err(unavailable());
        }
        Ok(Value::Bool(true))
    }
}
