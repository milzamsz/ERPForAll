// SPDX-License-Identifier: MIT OR Apache-2.0
//! Respect a requested arrangement for two views of one authorized result.
use erp_fields::{Error, Result};
use serde_json::{Value as Json, json};

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Arrangement {
    Together,
    Tabs,
}

impl Arrangement {
    pub(super) fn requested(message: &str) -> Option<Self> {
        let words = message
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
            .map(str::to_ascii_lowercase)
            .collect::<Vec<_>>()
            .join(" ");
        let phrase = format!(" {words} ");
        let has = |terms: &[&str]| terms.iter().any(|s| phrase.contains(&format!(" {s} ")));
        let pair = has(&[
            "berdampingan",
            "bersisian",
            "di sebelahnya",
            "side by side",
            "sebelahan",
        ]);
        let tabs = has(&[
            "dua tab",
            "2 tab",
            "tab terpisah",
            "two tabs",
            "2 tabs",
            "separate tabs",
        ]);
        match (pair, tabs) {
            (true, false) => Some(Self::Together),
            (false, true) => Some(Self::Tabs),
            _ => None,
        }
    }

    // Only reshape adjacent chart/table siblings. Keep references, all controls and
    // the original query slots intact. The catalog checks the resulting tree again.
    pub(super) fn apply(self, components: &mut Json, lang: &str) -> Result<()> {
        let Some(nodes) = components.as_array_mut() else {
            return Err(Error::validation("Expected a component list."));
        };
        let view = |id: &Json| nodes.iter().find(|v| v["id"] == *id);
        for (index, parent) in nodes.iter().enumerate() {
            let kind = parent["component"].as_str().unwrap_or_default();
            if !matches!(kind, "Tabs" | "Column" | "Row" | "Grid" | "Card") {
                continue;
            }
            let Some(children) = parent["children"].as_array() else {
                continue;
            };
            if kind == "Tabs" && children.len() != 2 {
                continue;
            }
            let Some(pos) = children.windows(2).position(|pair| {
                let (Some(a), Some(b)) = (view(&pair[0]), view(&pair[1])) else {
                    return false;
                };
                a["panel"] == b["panel"]
                    && matches!(
                        (a["component"].as_str(), b["component"].as_str()),
                        (Some("Chart"), Some("Table")) | (Some("Table"), Some("Chart"))
                    )
            }) else {
                continue;
            };
            if (kind == "Tabs" && self == Self::Tabs)
                || (self == Self::Together && matches!(kind, "Row" | "Grid") && children.len() == 2)
            {
                return Ok(());
            }
            let pair = &children[pos..pos + 2];
            let mut group = json!({"id":parent["id"],"component":"Row","children":pair});
            if self == Self::Tabs {
                group["component"] = json!("Tabs");
                group["labels"] = Json::Array(
                    pair.iter()
                        .map(|id| {
                            let chart = view(id).is_some_and(|n| n["component"] == "Chart");
                            json!(match (lang, chart) {
                                ("id_ID", true) => "Grafik",
                                ("id_ID", false) => "Tabel",
                                (_, true) => "Chart",
                                (_, false) => "Table",
                            })
                        })
                        .collect(),
                );
            }
            if children.len() == 2 && kind != "Card" {
                nodes[index] = group;
            } else {
                let id = (0..=nodes.len())
                    .map(|n| json!(format!("views{n}")))
                    .find(|id| view(id).is_none())
                    .ok_or_else(|| Error::validation("Use a unique view identifier."))?;
                group["id"] = id.clone();
                let mut siblings = children.clone();
                siblings.splice(pos..pos + 2, [id]);
                nodes[index]["children"] = Json::Array(siblings);
                nodes.push(group);
            }
            return Ok(());
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn paired_views_honor_explicit_preferences_without_changing_reads() -> Result<()> {
        let mut nodes = json!([
            {"id":"root","component":"Column","children":["views0","c","t"]},
            {"id":"views0","component":"Metric","panel":0},
            {"id":"c","component":"Chart","panel":1,"variant":"line"},
            {"id":"t","component":"Table","panel":1}
        ]);
        let original = nodes.clone();
        let tabs = Arrangement::requested("Dua tab, grafik dan tabel").expect("tabs");
        tabs.apply(&mut nodes, "id_ID")?;
        assert_eq!(nodes[0]["children"], json!(["views0", "views1"]));
        assert_eq!(nodes[4]["labels"], json!(["Grafik", "Tabel"]));
        let pair = Arrangement::requested("Show the chart and table side-by-side.").expect("pair");
        pair.apply(&mut nodes, "en_US")?;
        assert_eq!(
            nodes[4],
            json!({"id":"views1","component":"Row","children":["c","t"]})
        );
        assert_eq!(nodes[2], original[2]);
        assert_eq!(nodes[3], original[3]);
        erp_addon_ai_base::ui::validate_layout(&nodes, 2)?;
        Ok(())
    }

    #[test]
    fn unrelated_reports_and_workflow_steps_are_never_merged() -> Result<()> {
        assert!(Arrangement::requested("Tabel pesanan").is_none());
        assert!(Arrangement::requested("Dua tab yang berdampingan").is_none());
        for (kind, panel) in [("Stepper", 0), ("Column", 1)] {
            let mut nodes = json!([
                {"id":"root","component":kind,"children":["t","c"]},
                {"id":"t","component":"Table","panel":0},
                {"id":"c","component":"Chart","panel":panel}
            ]);
            let before = nodes.clone();
            Arrangement::requested("Tampilkan berdampingan")
                .expect("pair")
                .apply(&mut nodes, "id_ID")?;
            assert_eq!(before, nodes);
        }
        Ok(())
    }
}
