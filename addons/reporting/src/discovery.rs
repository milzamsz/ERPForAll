// SPDX-License-Identifier: MIT OR Apache-2.0
//! Searchable descriptions of installed reports. Only the report provider produces figures.
use std::collections::BTreeSet;

use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{ErrorKind, FieldOp, Load, Operation, PrincipalKind};

use crate::definition::{self, flag, int, text};
use crate::options::{DateMode, MAX_SEARCH_CHARS, PRESETS, Preset};
use crate::{provider, settings};

/// A metric keyed to a visible column of the installed report.
#[derive(Debug, PartialEq, Eq)]
pub struct Metric {
    pub label: &'static str,
    pub definition: &'static str,
    pub unit: &'static str,
    pub drill: &'static str,
}

/// Optional documentation registered with a native provider. Source field names are
/// for authorization only and never go into the search text or the response.
#[derive(Debug, PartialEq, Eq)]
pub struct ReportGuide {
    pub area: &'static str,
    pub description: &'static str,
    pub questions: &'static [&'static str],
    pub roles: &'static [&'static str],
    pub dimensions: &'static [&'static str],
    pub dates: &'static str,
    pub source: &'static str,
    pub freshness: &'static str,
    pub metrics: &'static [Metric],
    pub requires: &'static [(&'static str, &'static [&'static str])],
}

impl ReportGuide {
    fn check(&self, provider: &str) -> Result<()> {
        let mut labels = BTreeSet::new();
        if [
            self.area,
            self.description,
            self.dates,
            self.source,
            self.freshness,
        ]
        .iter()
        .any(|s| s.trim().is_empty())
            || [self.questions, self.roles, self.dimensions]
                .iter()
                .any(|items| items.is_empty() || items.iter().any(|s| s.trim().is_empty()))
            || self.requires.is_empty()
            || self.metrics.is_empty()
            || self.metrics.iter().any(|metric| {
                !definition::is_label(metric.label)
                    || !labels.insert(metric.label)
                    || [metric.unit, metric.definition, metric.drill]
                        .iter()
                        .any(|s| s.trim().is_empty())
            })
        {
            return Err(Error::programming(format!(
                "Report guide for {provider} needs complete descriptions, sources and unique metric labels."
            )));
        }
        Ok(())
    }

    pub(crate) async fn readable(&self, env: &Env, tx: &mut Transaction) -> Result<bool> {
        for &(model, fields) in self.requires {
            if env
                .principal()
                .scope()
                .is_some_and(|s| !s.models().allows(model))
                || !env.records(model)?.has_access(tx, Operation::Read).await?
            {
                return Ok(false);
            }
            for field in fields {
                if !tx
                    .has_field_access(env, model, field, FieldOp::Read)
                    .await?
                {
                    return Ok(false);
                }
            }
        }
        Ok(true)
    }

    fn describe(&self, def: &definition::ReportDef) -> Option<Json> {
        // Descriptions can mention several related measures. Withhold the whole guide
        // if a group or a feature switch removed a required column.
        let mut metrics = Vec::new();
        for m in self.metrics {
            let column = def.columns.iter().find(|c| c.label == m.label)?;
            metrics.push(
                json!({"label": m.label, "name": column.name, "definition": m.definition,
                "unit": m.unit, "drill": m.drill}),
            );
        }
        Some(
            json!({"area":self.area, "description":self.description, "questions":self.questions,
            "roles":self.roles, "dimensions":self.dimensions, "dates":self.dates, "source":self.source,
            "freshness":self.freshness, "metrics":metrics}),
        )
    }
}

pub(crate) fn validate(env: &Env) -> Result<()> {
    for entry in provider::PROVIDERS.iter() {
        let spec = entry.provider.spec();
        let Some(guide) = spec.guide else { continue };
        if !env
            .registry()
            .addons()
            .iter()
            .any(|a| a.name == entry.addon.name)
        {
            continue;
        }
        guide.check(spec.name)?;
        for &(model, fields) in guide.requires {
            if fields.is_empty()
                || fields.iter().any(|f| {
                    env.registry()
                        .model(model)
                        .and_then(|m| m.field(f))
                        .is_none()
                })
            {
                return Err(Error::programming(format!(
                    "Invalid source fields for {model} in report guide {}.",
                    spec.name
                )));
            }
        }
    }
    Ok(())
}

fn matches(name: &str, guide: &Json, query: &str) -> bool {
    if query.is_empty() {
        return true;
    }
    let mut terms = vec![name];
    if let Some(fields) = guide.as_object() {
        terms.extend(fields.values().filter_map(Json::as_str));
        for value in fields.values().filter_map(Json::as_array).flatten() {
            if let Some(metric) = value.as_object() {
                terms.extend(metric.values().filter_map(Json::as_str));
            } else if let Some(text) = value.as_str() {
                terms.push(text);
            }
        }
    }
    let haystack = terms.join(" ").to_lowercase();
    query
        .split(|c: char| !c.is_alphanumeric())
        .all(|word| haystack.contains(word))
}

pub(crate) async fn search(
    env: &Env,
    tx: &mut Transaction,
    query: &str,
    area: &str,
) -> Result<Json> {
    if [query, area]
        .iter()
        .any(|s| s.chars().count() > MAX_SEARCH_CHARS)
    {
        return Err(Error::validation(format!(
            "Report searches allow up to {MAX_SEARCH_CHARS} characters per filter."
        )));
    }
    let principal = env.principal();
    if principal.scope().is_some_and(|scope| {
        !scope.models().allows("reporting.report") || !scope.methods().allows("discover_reports")
    }) || principal.kind() == PrincipalKind::Agent
        && (env.su() || !principal.scope().is_some_and(|s| s.read_only()))
    {
        return Err(Error::access(
            "Use a read-only connection authorized for report discovery.",
        ));
    }
    let company = tx
        .companies(env)
        .await?
        .first()
        .ok_or_else(|| Error::access("Select a company to find reports."))?
        .get();
    let records = env.records("reporting.report")?;
    let active = records
        .search(tx, &Domain::field("active")?.eq(true))
        .await?;
    let rows = active
        .read_with(
            tx,
            &[
                "name",
                "provider",
                "date_mode",
                "date_default",
                "current_only",
            ],
            Load::Raw,
        )
        .await?;
    let disabled =
        erp_addon_base::feature_gate::disabled_records(env, tx, &["reporting.report"]).await?;
    let bounds = settings::read(env, tx).await?;
    let mut areas = BTreeSet::new();
    let mut reports = Vec::new();
    let query = query.trim().to_lowercase();
    for row in rows {
        let id = int(&row, "id")?;
        if disabled
            .get("reporting.report")
            .is_some_and(|ids| ids.contains(&id))
        {
            continue;
        }
        // Search applied the ordinary record rules. Run the same audience hook as opening.
        match records
            .browse([id])?
            .call::<_, ()>(tx, "_check_report_viewer", ())
            .await
        {
            Err(error) if error.kind() == ErrorKind::Access => continue,
            result => result?,
        }
        let provider = provider::find(env, &text(&row, "provider")?)?;
        let guide = if let Some(guide) = provider.spec().guide {
            if !guide.readable(env, tx).await? {
                continue;
            }
            let def = match definition::load(env, tx, id, true, &bounds).await {
                Err(error) if error.kind() == ErrorKind::Access => continue,
                result => result?,
            };
            let Some(description) = guide.describe(&def) else {
                continue;
            };
            areas.insert(guide.area);
            description
        } else if principal.scope().is_some() {
            // An undocumented provider has no source allowlist to check on a delegated call.
            continue;
        } else {
            Json::Null
        };
        let name = text(&row, "name")?;
        if !area.trim().is_empty()
            && !guide["area"]
                .as_str()
                .is_some_and(|a| a.eq_ignore_ascii_case(area.trim()))
            || !matches(&name, &guide, &query)
        {
            continue;
        }
        let current = flag(&row, "current_only")?;
        let mode = match text(&row, "date_mode")?.as_str() {
            "single" => DateMode::Single,
            "range" => DateMode::Range,
            _ => return Err(Error::validation("Unknown date mode in Report Center.")),
        };
        let periods: Vec<_> = PRESETS
            .into_iter()
            .filter(|(_, p)| {
                *p != Preset::Custom && p.offered(mode) && (!current || *p == Preset::Today)
            })
            .map(|(key, _)| key)
            .collect();
        reports.push(
            json!({"id":id, "name":name, "guide":guide, "current_only":current,
            "periods":periods, "default_period":text(&row,"date_default")?, "last_refresh":null}),
        );
    }
    reports.sort_by_key(|report| report["guide"].is_null());
    Ok(json!({"company_id":company, "areas":areas, "reports":reports}))
}

#[cfg(test)]
mod tests {
    use super::*;

    const COUNT: Metric = Metric {
        label: "count",
        definition: "Number of contacts",
        unit: "Contacts",
        drill: "Contacts",
    };

    #[test]
    fn incomplete_or_ambiguous_guides_cannot_be_registered() {
        let mut guide = ReportGuide {
            area: "Contacts",
            description: "Contacts per country",
            questions: &["Where are our contacts?"],
            roles: &["Sales"],
            dimensions: &["Country"],
            dates: "Current addresses",
            source: "Address book",
            freshness: "Computed on request",
            requires: &[("res.partner", &["country_id"])],
            metrics: &[COUNT],
        };
        assert!(guide.check("test.contacts").is_ok());
        guide.metrics = &[COUNT, COUNT];
        assert!(guide.check("test.contacts").is_err());
        guide.metrics = &[Metric {
            label: "bad label",
            ..COUNT
        }];
        assert!(guide.check("test.contacts").is_err());
        guide.metrics = &[COUNT];
        guide.requires = &[];
        assert!(guide.check("test.contacts").is_err());
    }
}
