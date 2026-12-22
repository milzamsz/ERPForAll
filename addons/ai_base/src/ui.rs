// SPDX-License-Identifier: MIT OR Apache-2.0
//! The constrained A2UI catalog shared by interactive turns and reusable insights.
//! Business data, RPC arguments and authorization never come from the layout.
use erp_sdk::{
    ai::{ToolName, ToolSpec},
    prelude::*,
};
use serde_json::{Value as Json, json};
use std::collections::{BTreeMap, BTreeSet};

pub const VERSION: &str = "1.0";
pub const CATALOG_ID: &str = "urn:erpforall:assistant:1";

fn identifier(s: &str, max: usize, lower: bool) -> bool {
    s.len() <= max
        && s.as_bytes().first().is_some_and(u8::is_ascii_alphabetic)
        && s.bytes().all(|b| {
            (b.is_ascii_alphanumeric() || b == b'_') && (!lower || !b.is_ascii_uppercase())
        })
}

fn qualified(s: &str) -> bool {
    s.len() <= 128 && s.split('.').all(|part| identifier(part, 63, true))
}

fn plain_text(s: &str, max: usize) -> bool {
    !s.trim().is_empty()
        && s.len() <= max
        && !s.contains(['<', '>'])
        && !s.chars().any(|c| c.is_control() && c != '\n')
}

fn plain(value: &Json, max: usize) -> bool {
    value.as_str().is_some_and(|s| plain_text(s, max))
}

/// Dashboard titles follow the same plain-text rules as report captions.
pub fn valid_title(title: &str) -> bool {
    plain_text(title, 160)
}

/// Describe only the version of the catalog mounted by this browser.
///
/// # Errors
/// Refuses malformed extension keys or an invalid built-in tool.
pub fn spec(keys: &[String]) -> Result<ToolSpec> {
    if keys.len() > 64 || keys.iter().any(|k| !qualified(k) || !k.contains('.')) {
        return Err(Error::validation("Invalid assistant component key."));
    }
    let mut description = String::from(
        "JSON array of up to 64 flat nodes with unique id and component, root id root, depth <=8. Row/Column/Grid/Card: children (id array). Tabs/Stepper: children and labels. Text/Badge/Alert: text (plain). Divider. Metric/Chart/Table: panel (zero-based index in successful aggregate_records results of this turn, in order, max 8), optional title, Chart variant bar/line. Metric needs ungrouped totals. Filter: field, panels (indices), kind date or choice, label. One choice filter lets the user select one or more groups. Link it only to panels grouped by that field. ActionForm: name (exact offered action); no values. Artifact: index of existing render_canvas output (zero-based). No HTML, code, URLs or raw figures.",
    );
    description.push_str(" Titles, labels and notes are saved. Keep them descriptive and independent of result values. Never copy ERP records or figures into captions.");
    if !keys.is_empty() {
        description.push_str(&format!(
            " Addon: optional panel and key from {}.",
            keys.join(", ")
        ));
    }
    let Json::Object(schema) = json!({"type":"object","additionalProperties":false,
        "properties":{"title":{"type":"string"},"components_json":{"type":"string","description":description},
         "revise":{"type":"boolean","description":"True only when replacing the preceding analysis. Rerun queries; keep stable component ids."}},
        "required":["title","components_json","revise"]})
    else {
        return Err(Error::programming("Invalid composition schema."));
    };
    ToolSpec::new(ToolName::new("compose_ui").map_err(|e|Error::programming(e.to_string()))?,
        "Build an interactive dashboard, form or workflow in chat and Canvas. Call once, last, after authorized queries. Discover actions before reads with find_actions. Use ActionForm for changes and let the user review each step. Reuse a panel for several views. Never claim a form has executed.",schema)
        .map_err(|e|Error::programming(e.to_string()))
}

/// Check every edge and property, including unreachable nodes and alternate entry points.
///
/// # Errors
/// Rejects unknown component types, dangling references, cycles and unsupported properties.
pub fn validate_layout(components: &Json, panel_count: usize) -> Result<()> {
    let invalid = || {
        Error::validation(
            "Invalid assistant layout. Use one rooted tree of catalog components and valid panel references.",
        )
    };
    let nodes = components
        .as_array()
        .filter(|v| (1..=64).contains(&v.len()))
        .ok_or_else(invalid)?;
    let mut graph = BTreeMap::new();
    let panel = |value: &Json| value.as_u64().is_some_and(|v| v < panel_count as u64);
    let mut uses = BTreeSet::new();
    for node in nodes {
        let obj = node.as_object().ok_or_else(invalid)?;
        let id = node["id"]
            .as_str()
            .filter(|s| identifier(s, 48, false))
            .ok_or_else(invalid)?;
        let kind = node["component"].as_str().ok_or_else(invalid)?;
        let mut children = Vec::new();
        let allowed: &[&str] = match kind {
            "Column" | "Grid" | "Row" | "Card" | "Tabs" | "Stepper" => {
                for v in node["children"]
                    .as_array()
                    .filter(|v| !v.is_empty() && v.len() <= 63)
                    .ok_or_else(invalid)?
                {
                    children.push(v.as_str().ok_or_else(invalid)?);
                }
                if matches!(kind, "Tabs" | "Stepper") {
                    if !node["labels"].as_array().is_some_and(|v| {
                        v.len() == children.len() && v.iter().all(|s| plain(s, 160))
                    }) {
                        return Err(invalid());
                    }
                    &["children", "labels"]
                } else {
                    &["children"]
                }
            }
            "Text" | "Badge" | "Alert" if plain(&node["text"], 1024) => &["text"],
            "Divider" => &[],
            "Metric" | "Chart" | "Table"
                if panel(&node["panel"]) && obj.get("title").is_none_or(|t| plain(t, 160)) =>
            {
                uses.insert(node["panel"].as_u64());
                if kind == "Chart"
                    && obj
                        .get("variant")
                        .is_none_or(|v| matches!(v.as_str(), Some("bar" | "line")))
                {
                    &["panel", "title", "variant"]
                } else {
                    &["panel", "title"]
                }
            }
            "Filter"
                if plain(&node["label"], 160)
                    && node["field"]
                        .as_str()
                        .is_some_and(|s| identifier(s, 63, true))
                    && matches!(node["kind"].as_str(), Some("date" | "choice")) =>
            {
                let slots = node["panels"].as_array().ok_or_else(invalid)?;
                if slots.is_empty()
                    || slots.len() > panel_count
                    || !slots.iter().all(panel)
                    || slots
                        .iter()
                        .map(Json::as_u64)
                        .collect::<BTreeSet<_>>()
                        .len()
                        != slots.len()
                {
                    return Err(invalid());
                }
                &["field", "kind", "label", "panels"]
            }
            "ActionForm" if node["name"].as_str().is_some_and(qualified) => &["name"],
            "Artifact" if node["index"].as_u64().is_some_and(|i| i < 12) => &["index"],
            "Addon"
                if node["key"]
                    .as_str()
                    .is_some_and(|s| s.contains('.') && qualified(s))
                    && obj.get("panel").is_none_or(panel) =>
            {
                if obj.contains_key("panel") {
                    uses.insert(node["panel"].as_u64());
                }
                &["key", "panel"]
            }
            _ => return Err(invalid()),
        };
        if obj
            .keys()
            .any(|k| k != "id" && k != "component" && !allowed.contains(&k.as_str()))
            || graph.insert(id, children).is_some()
        {
            return Err(invalid());
        }
    }
    let mut pending = vec![("root", 1)];
    while let Some((id, depth)) = pending.pop() {
        if depth > 8 {
            return Err(invalid());
        }
        for child in graph.remove(id).ok_or_else(invalid)? {
            pending.push((child, depth + 1));
        }
    }
    if !graph.is_empty() || uses.len() != panel_count {
        return Err(invalid());
    }
    Ok(())
}

/// Validate a transient layout and the live query metadata in the caller's environment.
///
/// # Errors
/// Fails if the reader no longer has access or a filter or query is unsupported.
pub async fn check(tx: &mut Transaction, definition: &str) -> Result<()> {
    crate::insights::validate_surface(tx, definition).await
}

pub(crate) fn bound(nodes: &[Json]) -> bool {
    nodes
        .iter()
        .any(|node| matches!(node["component"].as_str(), Some("ActionForm" | "Artifact")))
}

// Only the structure is useful to the next model turn. Never replay the owner's captions.
fn layout_hint(mut components: Json) -> Result<Json> {
    let invalid = || Error::validation("Invalid dashboard history.");
    for node in components.as_array_mut().ok_or_else(invalid)? {
        node.as_object_mut().ok_or_else(invalid)?.retain(|key, _| {
            matches!(
                key.as_str(),
                "id" | "component"
                    | "children"
                    | "panel"
                    | "panels"
                    | "field"
                    | "kind"
                    | "variant"
                    | "key"
            )
        });
    }
    Ok(components)
}

// Select the final presentation and the verified ERP definitions explicitly. The response
// also contains result rows, source domains for individual groups and possibly prefill.
fn receipt(surface: &Json, revise: bool) -> Result<Option<Json>> {
    let invalid = || Error::invariant("Invalid dashboard presentation.");
    let components = &surface["components"];
    if bound(components.as_array().ok_or_else(invalid)?) {
        return Ok(None);
    }
    let model = &surface["dataModel"];
    let panels = model["panels"].as_array().ok_or_else(invalid)?;
    if panels.is_empty() {
        return layout_hint(components.clone()).map(Some);
    }
    if !plain(&model["title"], 160) {
        return Err(invalid());
    }
    validate_layout(components, panels.len())?;
    Ok(Some(json!({"version":VERSION,"catalogId":CATALOG_ID,
        "title":model["title"],"components":components,"panels":panels,
        "lang":model["lang"],"revise":revise})))
}

/// Keep the owner's presentation apart from model history and volatile ERP results.
///
/// # Errors
/// Fails if the submission is no longer owned by this user.
pub async fn remember(
    tx: &mut Transaction,
    session: i64,
    request: Uuid,
    surface: &Json,
    revise: bool,
) -> Result<()> {
    let Some(saved) = receipt(surface, revise)? else {
        return Ok(());
    };
    let uid = tx.env().user_id().get();
    // Link revisions by request, not transcript position. An older view can become inaccessible.
    if tx
        .execute(
            "UPDATE ai_submission s SET ui_layout=
           CASE WHEN $5 THEN $1::text::jsonb || jsonb_build_object('replaces',
             (SELECT p.request_id FROM ai_submission p WHERE p.session_id=s.session_id
              AND p.owner_user_id=s.owner_user_id AND p.id<s.id AND p.ui_layout IS NOT NULL
              ORDER BY p.id DESC LIMIT 1))
           ELSE $1::text::jsonb END
         WHERE s.session_id=$2 AND s.request_id=$3::text::uuid AND s.owner_user_id=$4",
            &[
                &saved.to_string(),
                &session,
                &request.to_string(),
                &uid,
                &(revise && saved.is_object()),
            ],
        )
        .await?
        != 1
    {
        return Err(Error::access("The assistant conversation is unavailable."));
    }
    Ok(())
}

/// Return a layout hint for an already authorized conversation. It confers no action rights.
///
/// # Errors
/// Refuses a database failure or missing company.
pub async fn previous(tx: &mut Transaction, session: i64) -> Result<Option<String>> {
    let env = tx.env();
    let company = env
        .company_id()?
        .ok_or_else(|| Error::access("Select a company."))?;
    // Legacy receipts are bare component arrays. Never put query definitions into a model prompt.
    let rows=tx.query("SELECT (CASE WHEN jsonb_typeof(q.ui_layout) = 'array' THEN q.ui_layout ELSE q.ui_layout->'components' END)::text
        FROM ai_submission q JOIN ai_session s ON s.id=q.session_id
        WHERE s.id=$1 AND s.owner_user_id=$2 AND s.company_id=$3 AND q.ui_layout IS NOT NULL ORDER BY q.id DESC LIMIT 1",
        &[&session,&env.user_id().get(),&company]).await?;
    let Some(raw) = rows.first().and_then(|r| r.get::<_, Option<&str>>(0)) else {
        return Ok(None);
    };
    let components =
        serde_json::from_str(raw).map_err(|_| Error::invariant("Invalid dashboard history."))?;
    Ok(Some(layout_hint(components)?.to_string()))
}

// Older dashboards only retained the structure. Synthesize labels only for those receipts.
fn legacy_labels(components: &mut Json) -> Result<()> {
    let invalid = || Error::validation("Invalid dashboard history.");
    let nodes = components.as_array_mut().ok_or_else(invalid)?;
    let mut kinds = BTreeMap::new();
    for item in nodes.iter() {
        let id = item["id"].as_str().ok_or_else(invalid)?;
        let kind = item["component"].as_str().ok_or_else(invalid)?;
        kinds.insert(id.to_owned(), kind.to_owned());
    }
    for node in nodes {
        match node["component"].as_str() {
            Some("Text" | "Badge" | "Alert") => node["component"] = json!("Divider"),
            Some("Filter") => node["label"] = node["field"].clone(),
            Some("Tabs" | "Stepper") => {
                let children = node["children"].as_array().ok_or_else(invalid)?;
                let labels = children
                    .iter()
                    .map(|id| {
                        kinds
                            .get(id.as_str().ok_or_else(invalid)?)
                            .ok_or_else(invalid)
                    })
                    .collect::<Result<Vec<_>>>()?;
                node["labels"] = json!(labels);
            }
            _ => {}
        }
    }
    Ok(())
}

// Remove browser-only metadata before passing the original surface to the strict catalog.
fn presentation(surface: &mut Json, turn: &str) -> Result<Json> {
    let invalid = || Error::validation("Invalid dashboard history.");
    if bound(surface["components"].as_array().ok_or_else(invalid)?)
        || surface["panels"].as_array().is_none_or(Vec::is_empty)
    {
        return Err(invalid());
    }
    let fields = surface.as_object_mut().ok_or_else(invalid)?;
    let lang = fields.remove("lang").ok_or_else(invalid)?;
    if !matches!(lang.as_str(), Some("id_ID" | "en_US")) {
        return Err(invalid());
    }
    let mut result = json!({"surfaceId":turn,"lang":lang});
    if let Some(title) = fields.remove("title") {
        if !plain(&title, 160) {
            return Err(invalid());
        }
        result["title"] = title;
        for key in ["revise", "replaces", "view"] {
            if let Some(value) = fields.remove(key) {
                result[key] = value;
            }
        }
    } else {
        legacy_labels(&mut surface["components"])?;
    }
    Ok(result)
}

/// Recheck the saved aggregate definitions under the current reader before returning any query.
pub(crate) async fn dashboard(tx: &mut Transaction, raw: &str, turn: &str) -> Result<Json> {
    let mut surface: Json =
        serde_json::from_str(raw).map_err(|_| Error::validation("Invalid dashboard history."))?;
    let mut report = presentation(&mut surface, turn)?;
    let definition = json!({"surface":surface}).to_string();
    report["panels"] = json!(crate::insights::surface_queries(tx, &definition).await?);
    report["components"] = surface["components"].take();
    Ok(report)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn dashboard_history_excludes_workflows_and_embedded_artifacts() {
        for node in [
            json!({"id":"root","component":"ActionForm","name":"sale.order.action_confirm"}),
            json!({"id":"root","component":"Artifact","index":0}),
        ] {
            let mut saved = json!({"components":[node],"panels":[{}],"lang":"id_ID"});
            assert!(receipt(&saved, false).unwrap().is_none());
            assert!(presentation(&mut saved.clone(), "one").is_err());
            saved["title"] = json!("Contoh");
            assert!(presentation(&mut saved, "one").is_err());
        }
    }

    #[test]
    fn receipt_keeps_presentation_out_of_provider_hints_and_omits_live_values() {
        let components = json!([
            {"component":"Row","id":"root","children":["note","plot"]},
            {"component":"Text","id":"note","text":"Private note"},
            {"component":"Chart","id":"plot","panel":0,"title":"Private plot","variant":"line"}
        ]);
        let mut surface = json!({"components":components,"dataModel":{
            "title":"Private report","lang":"id_ID","panels":[{"title":"Record count"}],
            "data":[{"records":[{"id:count":123}]}],"prefill":{"root":{"extra":1}},"artifacts":[{}]
        }});
        let mut saved = receipt(&surface, true).unwrap().unwrap();
        assert_eq!(
            saved,
            json!({"version":VERSION,"catalogId":CATALOG_ID,
            "title":"Private report","lang":"id_ID","revise":true,
            "components":components,"panels":[{"title":"Record count"}]})
        );
        saved["view"] = json!({"together":true});
        let meta = presentation(&mut saved, "turn").unwrap();
        assert_eq!(meta["view"]["together"], true);
        assert_eq!(saved["components"], components);
        assert!(saved.get("view").is_none());
        assert!(
            !layout_hint(components)
                .unwrap()
                .to_string()
                .contains("Private")
        );
        for title in ["", "   ", "<script>", "a\tb"] {
            surface["dataModel"]["title"] = json!(title);
            assert!(receipt(&surface, false).is_err());
        }
        let note = json!({"components":[{"id":"root","component":"Text","text":"Private note"}],
            "dataModel":{"panels":[]}});
        assert_eq!(
            receipt(&note, false).unwrap().unwrap(),
            json!([{"id":"root","component":"Text"}])
        );
    }

    #[test]
    fn legacy_receipts_keep_structural_fallbacks_without_guessing_a_title() {
        let mut saved = json!({"lang":"id_ID","panels":[{}],"components":[
            {"id":"root","component":"Column","children":["note","filter","tabs"]},
            {"id":"note","component":"Text"},
            {"id":"filter","component":"Filter","field":"state","panels":[0],"kind":"choice"},
            {"id":"tabs","component":"Tabs","children":["plot","rows"]},
            {"id":"plot","component":"Chart","panel":0},
            {"id":"rows","component":"Table","panel":0}
        ]});
        let meta = presentation(&mut saved, "turn").unwrap();
        assert_eq!(meta, json!({"surfaceId":"turn","lang":"id_ID"}));
        let nodes = &saved["components"];
        assert_eq!(nodes[1]["component"], "Divider");
        assert_eq!(nodes[2]["label"], "state");
        assert_eq!(nodes[3]["labels"], json!(["Chart", "Table"]));
        validate_layout(nodes, 1).unwrap();
    }

    #[test]
    fn closed_tree_binds_valid_sources_only() {
        let tree = json!([{"id":"root","component":"Grid","children":["chart","form"]},
            {"id":"chart","component":"Chart","panel":0},{"id":"form","component":"ActionForm","name":"sale.order.action_confirm"}]);
        validate_layout(&tree, 1).unwrap();
        for (pointer, value) in [
            ("/0/children/0", json!("root")),
            ("/0/children/1", json!("chart")),
            ("/0/children/1", json!("missing")),
            ("/1/panel", json!(1)),
            ("/2/name", json!("/api")),
            ("/1/component", json!("Html")),
        ] {
            let mut bad = tree.clone();
            *bad.pointer_mut(pointer).unwrap() = value;
            assert!(validate_layout(&bad, 1).is_err());
        }
        let mut bad = tree;
        bad[2]["arguments"] = json!({"ids":[1]});
        assert!(validate_layout(&bad, 1).is_err());
        assert!(
            validate_layout(
                &json!([{"id":"root","component":"Text","text":"<script>"}]),
                0
            )
            .is_err()
        );
        assert!(spec(&["sale.card".into()]).is_ok());
        assert!(spec(&["sale;bad".into()]).is_err());
    }
}
