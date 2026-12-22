// SPDX-License-Identifier: MIT OR Apache-2.0
//! Bind headlines to whole-query results, never to a page of grouped rows.
use erp_addon_ai_base::ui;
use erp_fields::{Error, Result};
use serde_json::{Value as Json, json};

// Keep successful read indices stable until composition. Only live panel references
// survive to the client, including when a repaired headline replaces a grouped read.
fn compact(nodes: &mut [Json], count: usize) -> Result<Vec<usize>> {
    let used: Vec<_> = (0..count)
        .filter(|&i| nodes.iter().any(|n| n["panel"] == i))
        .collect();
    let remap = |slot: &mut Json| -> Result<()> {
        let i = used.iter().position(|&i| *slot == i).ok_or_else(|| {
            Error::validation("Reference an existing aggregate_records result, numbered from zero.")
        })?;
        *slot = json!(i);
        Ok(())
    };
    for node in nodes {
        if let Some(slot) = node.get_mut("panel") {
            remap(slot)?;
        }
        if let Some(slots) = node.get_mut("panels").and_then(Json::as_array_mut) {
            for slot in slots {
                remap(slot)?;
            }
        }
    }
    Ok(used)
}

// Limits and ordering do not alter a whole-query total. Measure order affects
// presentation only. Never infer identity from matching numbers or captions.
fn same_total(a: &Json, b: &Json) -> bool {
    a["groupby"] == json!([])
        && a["model"] == b["model"]
        && a["domain"] == b["domain"]
        && a["aggregates"]
            .as_array()
            .zip(b["aggregates"].as_array())
            .is_some_and(|(a, b)| a.len() == b.len() && a.iter().all(|m| b.contains(m)))
}

fn invalid() -> Error {
    Error::validation("Invalid metric panel or container.")
}

fn panel(node: &Json) -> Result<usize> {
    node["panel"]
        .as_u64()
        .map(|i| i as usize)
        .ok_or_else(invalid)
}

fn same_dates(nodes: &[Json], a: usize, b: usize) -> bool {
    nodes
        .iter()
        .filter(|n| n["kind"] == "date")
        .filter_map(|n| n["panels"].as_array())
        .all(|slots| slots.contains(&json!(a)) == slots.contains(&json!(b)))
}

fn bind(nodes: &mut [Json], queries: &mut Vec<Json>) -> Result<()> {
    for index in 0..nodes.len() {
        if nodes[index]["component"] != "Metric" {
            continue;
        }
        let source = panel(&nodes[index])?;
        let query = &queries[source];
        if query["groupby"] == json!([]) {
            continue;
        }
        let existing = queries
            .iter()
            .enumerate()
            .position(|(i, q)| same_total(q, query) && same_dates(nodes, source, i));
        let target = if let Some(i) = existing {
            i
        } else {
            let mut total = query.clone();
            total["groupby"] = json!([]);
            total["order"] = json!("");
            total["limit"] = json!(1);
            queries.push(total);
            queries.len() - 1
        };
        nodes[index]["panel"] = json!(target);
        for filter in nodes
            .iter_mut()
            .filter(|n| n["component"] == "Filter" && n["kind"] == "date")
        {
            let slots = filter["panels"].as_array_mut().ok_or_else(invalid)?;
            if slots.contains(&json!(source)) && !slots.contains(&json!(target)) {
                slots.push(json!(target));
            }
        }
    }
    Ok(())
}

// One Metric renders all measures. Collapse only standalone siblings within a
// presentation container. Separate tabs, workflow steps and filters stay distinct.
fn merge(nodes: &mut Vec<Json>, queries: &[Json], lang: &str) -> Result<()> {
    let mut remove = Vec::new();
    for parent in 0..nodes.len() {
        if !matches!(
            nodes[parent]["component"].as_str(),
            Some("Row" | "Column" | "Grid" | "Card")
        ) {
            continue;
        }
        let mut seen: Vec<(usize, usize)> = Vec::new();
        for child in nodes[parent]["children"]
            .as_array()
            .ok_or_else(invalid)?
            .clone()
        {
            let find = |id: &Json| {
                nodes
                    .iter()
                    .position(|n| n["id"] == *id)
                    .ok_or_else(invalid)
            };
            let mut i = find(&child)?;
            if nodes[i]["component"] == "Card"
                && let Some([only]) = nodes[i]["children"].as_array().map(Vec::as_slice)
            {
                i = find(only)?;
            }
            if nodes[i]["component"] != "Metric" {
                continue;
            }
            let a = panel(&nodes[i])?;
            let duplicate = seen.iter().copied().find(|&(_, b)| {
                a == b || (same_total(&queries[a], &queries[b]) && same_dates(nodes, a, b))
            });
            if let Some((prior, _)) = duplicate {
                if nodes[prior]["title"] != nodes[i]["title"] {
                    nodes[prior]["title"] = json!(if lang == "id_ID" {
                        "Ringkasan"
                    } else {
                        "Summary"
                    });
                }
                remove.push(child);
                remove.push(nodes[i]["id"].clone());
            } else {
                seen.push((i, a));
            }
        }
    }
    nodes.retain(|n| !remove.contains(&n["id"]));
    let used: Vec<_> = nodes
        .iter()
        .filter_map(|n| n.get("panel").cloned())
        .collect();
    for node in nodes {
        if let Some(ids) = node.get_mut("children").and_then(Json::as_array_mut) {
            ids.retain(|id| !remove.contains(id));
        }
        if let Some(slots) = node.get_mut("panels").and_then(Json::as_array_mut) {
            slots.retain(|slot| used.contains(slot));
        }
    }
    Ok(())
}

#[derive(Debug, PartialEq)]
pub(super) enum Panel {
    Read(usize),
    Total(Json),
}

pub(super) fn plan(
    mut nodes: Vec<Json>,
    reads: &[&Json],
    lang: &str,
) -> Result<(Json, Vec<Panel>)> {
    let sources = compact(&mut nodes, reads.len())?;
    let mut layout = Json::Array(nodes);
    ui::validate_layout(&layout, sources.len())?;
    let nodes = layout.as_array_mut().ok_or_else(invalid)?;
    if !nodes.iter().any(|n| n["component"] == "Metric") {
        return Ok((layout, sources.into_iter().map(Panel::Read).collect()));
    }
    let mut queries: Vec<_> = sources.iter().map(|&i| reads[i].clone()).collect();
    bind(nodes, &mut queries)?;
    merge(nodes, &queries, lang)?;
    let slots = compact(nodes, queries.len())?;
    if slots.len() > 8 {
        return Err(Error::validation(
            "Use at most eight live panels, including totals.",
        ));
    }
    ui::validate_layout(&layout, slots.len())?;
    let plan = slots
        .into_iter()
        .map(|i| {
            // An exploratory total can be reused even when no original node referenced it.
            if let Some(&index) = sources.get(i) {
                Panel::Read(index)
            } else if let Some(index) = reads.iter().position(|q| same_total(q, &queries[i])) {
                Panel::Read(index)
            } else {
                Panel::Total(queries[i].take())
            }
        })
        .collect();
    Ok((layout, plan))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn orders() -> Json {
        json!({"model":"sale.order","domain":[["state","=","sent"],["currency_id","=",1]],
            "aggregates":["id:count","amount_total:sum"],"groupby":[],"order":"","limit":10})
    }

    fn pair() -> Vec<Json> {
        vec![
            json!({"id":"root","component":"Row","children":["a","b"]}),
            json!({"id":"a","component":"Metric","title":"Total","panel":0}),
            json!({"id":"b","component":"Metric","title":"Count","panel":1}),
        ]
    }

    #[test]
    fn grouped_headlines_request_the_original_scope_without_sort_or_page() -> Result<()> {
        let mut q = orders();
        q["groupby"] = json!(["validity_date:day"]);
        q["order"] = json!("validity_date asc");
        let nodes = vec![
            json!({"id":"root","component":"Column","children":["date","a","plot","table"]}),
            json!({"id":"date","component":"Filter","kind":"date","label":"End","field":"validity_date","panels":[0]}),
            json!({"id":"a","component":"Metric","panel":0}),
            json!({"id":"plot","component":"Chart","panel":0}),
            json!({"id":"table","component":"Table","panel":0}),
        ];
        let (layout, panels) = plan(nodes.clone(), &[&q], "id_ID")?;
        let mut total = orders();
        total["limit"] = json!(1);
        assert_eq!(panels, vec![Panel::Read(0), Panel::Total(total)]);
        assert_eq!(layout[1]["panels"], json!([0, 1]));
        assert_eq!(layout[2]["panel"], 1);
        assert_eq!(layout[3]["panel"], 0);
        assert_eq!(layout[4]["panel"], 0);
        let (_, panels) = plan(nodes, &[&q, &orders()], "id_ID")?;
        assert_eq!(panels, vec![Panel::Read(0), Panel::Read(1)]);
        Ok(())
    }

    #[test]
    fn equivalent_wrapped_metrics_share_one_card_and_prune_unused_filters() -> Result<()> {
        let q = orders();
        let mut other = q.clone();
        other["aggregates"] = json!(["amount_total:sum", "id:count"]);
        other["limit"] = json!(1);
        let mut nodes = pair();
        nodes[0]["children"] = json!(["f", "a", "wrapper"]);
        nodes.push(json!({"id":"wrapper","component":"Card","children":["b"]}));
        nodes.push(json!({"id":"f","component":"Filter","kind":"date","field":"validity_date","label":"Date","panels":[0,1]}));
        let (layout, panels) = plan(nodes, &[&q, &other], "id_ID")?;
        assert_eq!(layout[0]["children"], json!(["f", "a"]));
        assert_eq!(layout[1]["title"], "Ringkasan");
        assert_eq!(layout[2]["panels"], json!([0]));
        assert_eq!(panels, vec![Panel::Read(0)]);
        Ok(())
    }

    #[test]
    fn distinct_scopes_measures_dates_and_tabs_are_not_collapsed() -> Result<()> {
        let q = orders();
        for (key, change) in [
            (
                "domain",
                json!([["state", "=", "draft"], ["currency_id", "=", 1]]),
            ),
            ("aggregates", json!(["id:count"])),
            ("model", json!("purchase.order")),
        ] {
            let mut other = q.clone();
            other[key] = change;
            assert_eq!(plan(pair(), &[&q, &other], "en_US")?.1.len(), 2);
        }
        let mut dated = pair();
        dated[0]["children"] = json!(["date", "a", "b"]);
        dated.push(json!({"id":"date","component":"Filter","kind":"date","field":"validity_date","label":"Date","panels":[1]}));
        assert_eq!(plan(dated, &[&q, &q], "en_US")?.1.len(), 2);
        for kind in ["Tabs", "Stepper"] {
            let mut nodes = pair();
            nodes[0]["component"] = json!(kind);
            nodes[0]["labels"] = json!(["One", "Two"]);
            assert_eq!(plan(nodes, &[&q, &q], "en_US")?.1.len(), 2);
        }
        Ok(())
    }

    #[test]
    fn a_standalone_metric_keeps_its_filter_but_never_reuses_another_currency() -> Result<()> {
        let mut by_day = orders();
        by_day["groupby"] = json!(["validity_date:day"]);
        let mut other = orders();
        other["domain"][1][2] = json!(2);
        let nodes = vec![
            json!({"id":"root","component":"Column","children":["date","total"]}),
            json!({"id":"date","component":"Filter","kind":"date","label":"Through","field":"validity_date","panels":[1]}),
            json!({"id":"total","component":"Metric","panel":1}),
        ];
        let (layout, panels) = plan(nodes, &[&other, &by_day], "en_US")?;
        assert_eq!(layout[1]["panels"], json!([0]));
        assert_eq!(layout[2]["panel"], 0);
        let mut expected = orders();
        expected["limit"] = json!(1);
        assert_eq!(panels, vec![Panel::Total(expected)]);
        Ok(())
    }

    #[test]
    fn invalid_nodes_cannot_hide_behind_duplicates() {
        let mut nodes = pair();
        nodes[2]["html"] = json!("unsupported");
        assert!(plan(nodes, &[&orders(), &orders()], "id_ID").is_err());
        assert!(plan(pair(), &[&orders()], "id_ID").is_err());
    }
}
