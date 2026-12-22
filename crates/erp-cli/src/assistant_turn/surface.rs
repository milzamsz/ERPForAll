// SPDX-License-Identifier: MIT OR Apache-2.0
//! Assemble a surface exclusively from the current turn's bounded, authorized results.
#[path = "surface_arrangement.rs"]
mod arrangement;
#[path = "surface_metrics.rs"]
mod metrics;
use super::{analysis, configured_tools::Aliases};
use crate::assistant_business::{Business, Catalog};
use crate::assistant_read;
use arrangement::Arrangement;
use erp_addon_ai_base::{canvas, operation, ui};
use erp_fields::{Error, Result, Uuid};
use erp_orm::Transaction;
use erp_sdk::ai::{LabelledData, ToolCall};
use serde::Deserialize;
use serde_json::{Value as Json, json};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Compose {
    title: String,
    components_json: String,
    revise: bool,
}

pub(super) struct Composer {
    lang: &'static str,
    arrangement: Option<Arrangement>,
    reads: Vec<(LabelledData, Vec<Json>)>,
    layout: Option<Layout>,
    pub(super) total_reads: i64,
}

struct Layout {
    title: String,
    revise: bool,
    components: Json,
    actions: Vec<String>,
    prefill: Json,
    panels: Vec<Json>,
    data: Vec<Json>,
}

/// A client asking for a confirmation form must never silently fall back to executing a write.
pub(super) fn needs_form(
    read_only: bool,
    catalog: Option<&str>,
    interactive: bool,
) -> Result<bool> {
    if read_only || catalog.is_none() {
        return Ok(false);
    }
    if catalog != Some(ui::CATALOG_ID) || !interactive {
        return Err(Error::access(
            "erp.ai.ui_unavailable: This action needs a supported confirmation form. Open the source document to continue.",
        ));
    }
    Ok(true)
}

impl Composer {
    pub(super) fn new(indonesian: bool, message: &str) -> Self {
        Self {
            lang: if indonesian { "id_ID" } else { "en_US" },
            arrangement: Arrangement::requested(message),
            reads: Vec::new(),
            layout: None,
            total_reads: 0,
        }
    }

    pub(super) fn read(&mut self, data: &LabelledData, domains: Vec<Json>) {
        if self.reads.len() < 8 && data.source().tool().as_str() == "aggregate_records" {
            self.reads.push((data.clone(), domains));
        }
    }

    pub(super) fn replace_series(&mut self, reads: Vec<(LabelledData, Vec<Json>)>) {
        // A corrected source replaces the failed attempt, including its panel indices.
        self.reads = reads;
    }

    pub(super) fn has_reads(&self) -> bool {
        !self.reads.is_empty()
    }

    // Hints describe only the indices and grouping keys already returned to the provider.
    // Never repeat record values, domains or action arguments in a correction.
    pub(super) fn correction(
        &self,
        request: analysis::SurfaceRequest,
        actions: &Catalog,
    ) -> Option<String> {
        match request {
            analysis::SurfaceRequest::Form if actions.has_offers() => Some(
                "The requested form is missing. Call compose_ui now with ActionForm for the matching offered action. If the target is ambiguous or unavailable, ask for clarification instead.".into()
            ),
            analysis::SurfaceRequest::Dashboard if self.has_reads() => {
                let panels: Vec<_> = self.reads.iter().enumerate().map(|(panel, (read, _))| {
                    json!({"panel":panel,"groupby":read.value()["groupby"]})
                }).collect();
                Some(format!("The interactive view is missing. Call compose_ui now. Reuse the same panel for the chart and table. One Metric shows all measures in a panel. Prefer its matching ungrouped total. A choice Filter can only target panels grouped by its field. Available panels: {}", Json::Array(panels)))
            }
            _ => None,
        }
    }

    pub(super) fn staged(&self) -> bool {
        self.layout.is_some()
    }

    // A provider attempting a write on a negotiated UI turn can only propose a form.
    pub(super) fn propose(&mut self, name: &str, arguments: &[u8]) -> Result<()> {
        let values: Json = serde_json::from_slice(arguments)
            .map_err(|_| Error::validation("Invalid proposed fields."))?;
        if !values.is_object() {
            return Err(Error::validation("Invalid proposed fields."));
        }
        self.layout = Some(Layout {
            title: name.to_owned(),
            revise: false,
            components: json!([{"component":"ActionForm","id":"root","name":name}]),
            actions: vec![name.to_owned()],
            prefill: json!({"root":values}),
            panels: vec![],
            data: vec![],
        });
        Ok(())
    }

    pub(super) async fn compose(
        &mut self,
        business: &Business<'_>,
        call: &ToolCall,
        catalog: &Catalog,
        aliases: &Aliases,
        keys: &[String],
        artifacts: &[Json],
    ) -> Result<()> {
        let invalid =
            || Error::validation("Use a short title and a valid compose_ui components_json array.");
        let spec: Compose =
            serde_json::from_value(call.arguments().clone()).map_err(|_| invalid())?;
        if !ui::valid_title(&spec.title) || spec.components_json.len() > 32768 {
            return Err(invalid());
        }
        let nodes: Vec<Json> =
            serde_json::from_str(&spec.components_json).map_err(|_| invalid())?;
        let mut actions = Vec::new();
        let mut embedded = false;
        for node in &nodes {
            match node["component"].as_str() {
                Some("ActionForm") => {
                    let name = node["name"].as_str().ok_or_else(invalid)?;
                    if !catalog.offered(name)
                        && !aliases
                            .get(name)
                            .is_some_and(|a| a.model.is_none() && catalog.offered(&a.target))
                    {
                        return Err(Error::validation(
                            "Use only an action discovered before reading records.",
                        ));
                    }
                    if actions.iter().any(|item| item == name) {
                        return Err(Error::validation("Use each action once per workflow."));
                    }
                    actions.push(name.to_owned());
                }
                Some("Artifact") => {
                    let index = node["index"].as_u64().ok_or_else(invalid)?;
                    if index >= artifacts.len() as u64 {
                        return Err(Error::validation(
                            "Render the referenced Canvas output first.",
                        ));
                    }
                    embedded = true;
                }
                Some("Addon") if !keys.iter().any(|k| node["key"] == *k) => {
                    return Err(Error::validation("This addon component is unavailable."));
                }
                _ => {}
            }
        }
        let queries: Vec<_> = self
            .reads
            .iter()
            .map(|(read, _)| &read.value()["query"])
            .collect();
        let (mut components, plan) = metrics::plan(nodes, &queries, self.lang)?;
        if let Some(preference) = self.arrangement {
            preference.apply(&mut components, self.lang)?;
        }
        let (mut panels, mut data) = (Vec::new(), Vec::new());
        for panel in plan {
            let mut extra = Vec::new();
            let result;
            let (source, domains) = match panel {
                metrics::Panel::Read(i) => (&self.reads[i].0, &self.reads[i].1),
                metrics::Panel::Total(query) => {
                    // Re-run only an authorized query with its grouping removed. The
                    // audited read repeats currency, scope, field and session checks.
                    if self.total_reads >= 8 {
                        return Err(Error::validation("Too many dashboard totals in one turn."));
                    }
                    let total = ToolCall::new(call.id().clone(), "aggregate_records".into(), query)
                        .map_err(|_| invalid())?;
                    self.total_reads += 1;
                    result = assistant_read::grouped_read(
                        business.service,
                        business.auth.clone(),
                        business.secret.clone(),
                        business.company,
                        &total,
                        Some(&mut extra),
                    )
                    .await?;
                    (result.data(), &extra)
                }
            };
            let mut title = analysis::chart_title(source.value());
            title.truncate(title.floor_char_boundary(160));
            let mut payload = canvas::analytical_output("table", &title, source)?;
            let mut values = payload["data"].take();
            let rows = values["records"].as_array_mut().ok_or_else(invalid)?;
            if rows.len() != domains.len() {
                return Err(Error::internal(
                    "Missing source domains on an assistant panel.",
                ));
            }
            for (row, domain) in rows.iter_mut().zip(domains) {
                row["__extra_domain"] = domain.clone();
            }
            let mut definition = values
                .as_object_mut()
                .and_then(|v| v.remove("analysis_definition"))
                .ok_or_else(invalid)?;
            panels.push(definition["panels"][0].take());
            data.push(values);
        }
        let definition = json!({"surface":{"version":ui::VERSION,"catalogId":ui::CATALOG_ID,"panels":panels,"components":components}});
        let mut tx = business.begin().await?;
        let checked = ui::check(&mut tx, &definition.to_string()).await;
        tx.rollback().await?;
        checked?;
        self.layout = Some(Layout {
            title: spec.title,
            revise: spec.revise && !embedded && actions.is_empty(),
            components,
            actions,
            prefill: json!({}),
            panels,
            data,
        });
        Ok(())
    }

    pub(super) async fn finish(
        self,
        tx: &mut Transaction,
        session: i64,
        request: Uuid,
        aliases: &Aliases,
        artifacts: Vec<Json>,
        reply: &mut Json,
    ) -> Result<()> {
        let Some(layout) = self.layout else {
            return Ok(());
        };
        operation::bind_actions(tx, session, request, &layout.actions, aliases).await?;
        let artifacts = if layout
            .components
            .as_array()
            .is_some_and(|nodes| nodes.iter().any(|node| node["component"] == "Artifact"))
        {
            artifacts
        } else {
            Vec::new()
        };
        let message = json!({"version":ui::VERSION,"createSurface":{"catalogId":ui::CATALOG_ID,"surfaceId":request.to_string(),
            "components":layout.components,"sendDataModel":false,
            "dataModel":{"title":layout.title,"lang":self.lang,"panels":layout.panels,"data":layout.data,"artifacts":artifacts,"prefill":layout.prefill}}});
        if message.to_string().len() > 524_288 {
            return Err(Error::validation(
                "The interactive result exceeds 512 KiB. Narrow the data.",
            ));
        }
        ui::remember(
            tx,
            session,
            request,
            &message["createSurface"],
            layout.revise,
        )
        .await?;
        reply["ui"] = message;
        reply["ui_revise"] = json!(layout.revise);
        Ok(())
    }
}

#[test]
fn a_disabled_or_unknown_form_catalog_keeps_reads_but_refuses_writes() -> Result<()> {
    assert!(!needs_form(false, None, false)?);
    assert!(needs_form(false, Some(ui::CATALOG_ID), true)?);
    for catalog in [ui::CATALOG_ID, "urn:erpforall:assistant:unknown"] {
        assert!(!needs_form(true, Some(catalog), false)?);
        assert!(needs_form(false, Some(catalog), false).is_err());
    }
    assert!(needs_form(false, Some("unknown"), true).is_err());
    Ok(())
}
