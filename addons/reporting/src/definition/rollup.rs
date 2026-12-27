// SPDX-License-Identifier: MIT OR Apache-2.0
//! Request-local, exact grouped sums. A report may split one population by a
//! relation's category, or repeat tests on the second grouping relation. Read
//! the shared groups once, never across requests, principals or column periods.
use super::*;
use std::collections::BTreeSet;

#[derive(Default)]
pub(crate) struct Node {
    pub(super) sum: Decimal,
    children: BTreeMap<i64, Node>,
}

impl Node {
    fn add(&mut self, path: &[i64], amount: Decimal) -> Result<()> {
        self.sum = self
            .sum
            .checked_add(amount)
            .ok_or_else(|| bad("A report sum is too large."))?;
        if let Some((key, rest)) = path.split_first() {
            self.children.entry(*key).or_default().add(rest, amount)?;
        }
        Ok(())
    }

    pub(super) fn child(&self, keys: &[(String, Key)]) -> Option<&Self> {
        match keys {
            [] => Some(self),
            [(_, Key::Id(Some(id)))] => self.children.get(id),
            _ => None,
        }
    }

    pub(super) fn first_ids(&self, limit: u64) -> impl Iterator<Item = i64> + '_ {
        self.children.keys().take(limit as usize).copied()
    }

    pub(super) fn page(
        &self,
        end: u64,
        related: &Records,
        group: &str,
        specs: Vec<String>,
    ) -> Result<(Groups, u64, Option<Decimal>)> {
        let mut rows = Vec::with_capacity(self.children.len().min(end as usize));
        let mut rest = Decimal::ZERO;
        for (&id, child) in &self.children {
            if rows.len() as u64 >= end {
                rest = rest
                    .checked_add(child.sum)
                    .ok_or_else(|| bad("A report sum is too large."))?;
            } else {
                rows.push(vec![
                    GroupValue::Records(related.browse([id])?),
                    GroupValue::Decimal(child.sum),
                ]);
            }
        }
        Ok((
            Groups::from_rows(vec![group.to_owned()], specs, rows)?,
            self.children.len() as u64,
            Some(rest),
        ))
    }
}

type Rollup = BTreeMap<usize, Node>;

// Restrict this plan to flat conjunctions. In particular never lose a runtime
// restriction added by ReportDef::restricted_to, even when the XML is unchanged.
pub(super) fn terms(agg: &Agg) -> Option<Vec<Json>> {
    let input: Json = serde_json::from_str(&agg.domain_text).ok()?;
    if Domain::from_json(&input).ok()? != agg.domain {
        return None;
    }
    let terms = input.as_array()?;
    terms
        .iter()
        .all(|v| v.as_array().is_some_and(|a| a.len() == 3))
        .then(|| terms.clone())
}

pub(super) async fn prepare(cx: &mut ReportCx<'_>, def: &ReportDef, o: &Options) -> Result<Rollup> {
    if o.column_groups.len() != 1 || o.order.is_some() {
        return Ok(Rollup::new());
    }
    let mut parts = Vec::new();
    for (i, line) in def.lines.iter().enumerate() {
        let mut expressions = aggs(line);
        let Some((_, agg)) = expressions.next() else {
            continue;
        };
        if line.optional
            || expressions.next().is_some()
            || natives(line).next().is_some()
            || line.group.is_empty()
            || line.group.len() > 2
            || line.group.iter().any(|g| g.comodel.is_none())
            || !agg
                .field
                .as_deref()
                .and_then(|f| cx.env().registry().model(&agg.model)?.field(f))
                .is_some_and(|f| f.ty.type_name() == "monetary" && f.store)
        {
            return Ok(Rollup::new());
        }
        let Some(filters) = terms(agg) else {
            return Ok(Rollup::new());
        };
        parts.push((i, agg, filters));
    }
    let Some(&(index, first, _)) = parts.first() else {
        return Ok(Rollup::new());
    };
    let line = &def.lines[index];
    if parts.len() < 2
        || parts.iter().any(|(i, a, _)| {
            a.model != first.model
                || a.date != first.date
                || a.field != first.field
                || def.lines[*i].groupby != line.groupby
        })
    {
        return Ok(Rollup::new());
    }
    let result = if line.group.len() == 1 {
        // An as-of statement may split one class between current and prior years.
        // Keep one grouped read per scope, independent of the number of sections.
        let mut merged = Rollup::new();
        for scope in [
            DateScope::FromBeginning,
            DateScope::StrictRange,
            DateScope::BeforePeriod,
        ] {
            let batch: Vec<_> = parts
                .iter()
                .filter(|(_, agg, _)| agg.date_scope == scope)
                .cloned()
                .collect();
            if !batch.is_empty() {
                let Some(rows) = categories(cx, o, line, &batch).await? else {
                    return Ok(Rollup::new());
                };
                merged.extend(rows);
            }
        }
        Some(merged)
    } else {
        relations(cx, o, line, &parts).await?
    };
    Ok(result.unwrap_or_default())
}

type Part<'a> = (usize, &'a Agg, Vec<Json>);

async fn categories(
    cx: &mut ReportCx<'_>,
    o: &Options,
    line: &LineDef,
    parts: &[Part<'_>],
) -> Result<Option<Rollup>> {
    let (_, first, filters) = &parts[0];
    let Some((last, prefix)) = filters.split_last() else {
        return Ok(None);
    };
    let Some(dimension) = last[0].as_str() else {
        return Ok(None);
    };
    let group = &line.group[0];
    let Some(field) = dimension.strip_prefix(&format!("{}.", group.name)) else {
        return Ok(None);
    };
    if !group
        .comodel
        .as_ref()
        .and_then(|m| cx.env().registry().model(m))
        .and_then(|m| m.field(field))
        .is_some_and(|f| f.store && f.ty.type_name() == "selection")
    {
        return Ok(None);
    }
    let mut buckets = BTreeMap::new();
    let mut out = Rollup::new();
    for (i, agg, terms) in parts {
        let Some((clause, common)) = terms.split_last() else {
            return Ok(None);
        };
        if common != prefix || agg.date_scope != first.date_scope || clause[0] != last[0] {
            return Ok(None);
        }
        let values = match clause[1].as_str() {
            Some("=") => std::slice::from_ref(&clause[2]),
            Some("in") => match clause[2].as_array() {
                Some(v) => v.as_slice(),
                None => return Ok(None),
            },
            _ => return Ok(None),
        };
        for value in values {
            let Some(key) = value.as_str() else {
                return Ok(None);
            };
            if buckets.insert(key, *i).is_some() {
                return Ok(None);
            }
        }
        out.insert(*i, Node::default());
    }
    let mut combined = (*first).clone();
    let mut terms = prefix.to_vec();
    terms.push(json!([dimension, "in", buckets.keys().collect::<Vec<_>>()]));
    combined.domain = Domain::from_json(&Json::Array(terms))?;
    let limit = cx.bounds().max_screen_lines;
    let query = ReadGroup::new(scope(cx.env(), &combined, o, 0)?)
        .groupby([dimension, group.name.as_str()])
        .aggregates([spec(first)])
        .limit(limit as u64 + 1);
    let groups = cx
        .env()
        .records(&first.model)?
        ._read_group(cx.tx(), query)
        .await?;
    if groups.len() > limit {
        return Ok(None);
    }
    for (row, v) in groups.column(0).iter().enumerate() {
        let GroupValue::Str(key) = v else {
            return Ok(None);
        };
        let Some(node) = buckets.get(key.as_ref()).and_then(|i| out.get_mut(i)) else {
            return Ok(None);
        };
        let Some(id) = groups.column(1)[row].record_id() else {
            return Ok(None);
        };
        node.add(&[id.get()], numeric(groups.column(2).get(row))?)?;
    }
    Ok(Some(out))
}

// Classify a dated population by tests on its siblings (e.g. which other
// accounts occur on the same journal entry). Only the group key of a sibling
// may affect the extra predicates. All other domains use ordinary expansion.
async fn relations(
    cx: &mut ReportCx<'_>,
    o: &Options,
    line: &LineDef,
    parts: &[Part<'_>],
) -> Result<Option<Rollup>> {
    let env = cx.env().clone();
    let [key, parent] = line.group.as_slice() else {
        return Ok(None);
    };
    let Some(target) = parent.comodel.as_deref() else {
        return Ok(None);
    };
    let Some(model) = env.registry().model(target) else {
        return Ok(None);
    };
    let Some((_, full, base)) = parts
        .iter()
        .find(|(_, a, _)| a.date_scope == DateScope::FromBeginning)
    else {
        return Ok(None);
    };
    let Some((date, false)) = &full.date else {
        return Ok(None);
    };
    let Some(source) = env.registry().model(&full.model) else {
        return Ok(None);
    };
    let Some(start) = o.column_groups[0].from else {
        return Ok(None);
    };
    if model.field("active").is_some()
        || source.field("active").is_some()
        || !source
            .field(date)
            .is_some_and(|f| f.store && f.search_method.is_none())
        || !line.group.iter().all(|g| {
            source
                .field(&g.name)
                .is_some_and(|f| f.store && f.search_method.is_none())
        })
        || !parts
            .iter()
            .any(|(_, a, _)| a.date_scope == DateScope::BeforePeriod)
    {
        return Ok(None);
    }
    let prefix = format!("{}.", parent.name);
    let mut probes: Vec<&Vec<Json>> = Vec::new();
    let mut members = Vec::new();
    let mut out = Rollup::new();
    for (i, agg, terms) in parts {
        let Some(extra) = terms.strip_prefix(base.as_slice()) else {
            return Ok(None);
        };
        let mut tests = Vec::new();
        for term in extra {
            if agg.date_scope != DateScope::StrictRange
                || !matches!(term[1].as_str(), Some("any" | "not any"))
            {
                return Ok(None);
            }
            let Some(field) = term[0]
                .as_str()
                .and_then(|x| x.strip_prefix(&prefix))
                .and_then(|n| model.field(n))
            else {
                return Ok(None);
            };
            let erp_sdk::FieldType::One2many { comodel, inverse } = &field.ty else {
                return Ok(None);
            };
            if comodel.as_str() != full.model
                || inverse.as_str() != parent.name
                || field.domain.is_some()
                || field.context.is_some()
                || field.search_method.is_some()
                || field.compute.is_some()
            {
                return Ok(None);
            }
            let Some(conditions) = term[2].as_array() else {
                return Ok(None);
            };
            let n = probes
                .iter()
                .position(|p| *p == conditions)
                .unwrap_or_else(|| {
                    probes.push(conditions);
                    probes.len() - 1
                });
            tests.push((n, term[1] == "any"));
        }
        members.push((*i, agg.date_scope, tests));
        out.insert(*i, Node::default());
    }
    let Some(common) = probes.iter().copied().min_by_key(|p| p.len()) else {
        return Ok(None);
    };
    if common.is_empty() || !common.iter().all(|v| v.is_array()) {
        return Ok(None);
    }
    let key_prefix = format!("{}.", key.name);
    for probe in &probes {
        let Some(extra) = probe.strip_prefix(common.as_slice()) else {
            return Ok(None);
        };
        if !extra.iter().all(|c| {
            c == "|"
                || c == "&"
                || c == "!"
                || c[0].as_str().is_some_and(|f| f.starts_with(&key_prefix))
        }) {
            return Ok(None);
        }
        if !extra.is_empty() && Domain::from_json(&Json::Array(extra.to_vec())).is_err() {
            return Ok(None);
        }
    }

    let records = env.records(&full.model)?;
    // Check every original path and its field access, including the one2many
    // which is traversed in reverse by the batched query below.
    for (_, agg, _) in parts {
        records
            .search_query(
                cx.tx(),
                &scope(&env, agg, o, 0)?,
                &erp_sdk::SearchOptions::new(),
            )
            .await?;
    }
    let mut budget = cx.bounds().max_screen_lines.saturating_mul(8);
    let query = ReadGroup::new(scope(&env, full, o, 0)?)
        .groupby(line.groupby.clone())
        .aggregates([spec(full), format!("{date}:min"), format!("{date}:max")])
        .limit(budget as u64 + 1);
    let rows = records._read_group(cx.tx(), query).await?;
    if rows.len() > budget {
        return Ok(None);
    }
    let mut current = BTreeSet::new();
    let mut values = Vec::with_capacity(rows.len());
    for i in 0..rows.len() {
        let (Some(k), Some(p), GroupValue::Date(day)) = (
            rows.column(0)[i].record_id(),
            rows.column(1)[i].record_id(),
            &rows.column(3)[i],
        ) else {
            return Ok(None);
        };
        // Each source group must belong entirely to one side of the cutoff.
        if rows.column(3)[i] != rows.column(4)[i] {
            return Ok(None);
        }
        if *day >= start {
            current.insert(p.get());
        }
        values.push((
            k.get(),
            p.get(),
            *day >= start,
            numeric(rows.column(2).get(i))?,
        ));
    }
    drop(rows);
    let mut flags = vec![BTreeSet::new(); probes.len()];
    if !current.is_empty() {
        let parents = Domain::from_json(&json!([["id", "in", current]]))?;
        if env
            .records(target)?
            .search_count(cx.tx(), &parents, None)
            .await?
            != current.len() as u64
        {
            return Ok(None);
        }
        let eligible = Domain::from_json(&json!([[parent.name, "in", current]]))?
            & Domain::from_json(&Json::Array(common.clone()))?;
        let pairs = records
            ._read_group(
                cx.tx(),
                ReadGroup::new(eligible)
                    .groupby(line.groupby.clone())
                    .aggregates(["id:min"])
                    .limit(budget as u64 + 1),
            )
            .await?;
        if pairs.len() > budget {
            return Ok(None);
        }
        // On the common population each remaining test depends only on the
        // related key. Evaluate it once per distinct key using a readable source
        // row. This retains the original path semantics for archived relations.
        let mut representatives = BTreeMap::new();
        let mut by_key = BTreeMap::<i64, Vec<i64>>::new();
        for r in 0..pairs.len() {
            let (Some(k), Some(p), GroupValue::Int(id)) = (
                pairs.column(0)[r].record_id(),
                pairs.column(1)[r].record_id(),
                &pairs.column(2)[r],
            ) else {
                return Ok(None);
            };
            representatives.entry(k.get()).or_insert(*id);
            by_key.entry(k.get()).or_default().push(p.get());
        }
        let candidates = Domain::from_json(&json!([[
            "id",
            "in",
            representatives.values().copied().collect::<Vec<_>>()
        ]]))?;
        for (probe, found) in probes.iter().zip(&mut flags) {
            if *probe == common {
                found.extend(by_key.values().flatten().copied());
                continue;
            }
            let predicate = Domain::from_json(&Json::Array((*probe).clone()))? & candidates.clone();
            let matches = records
                .search_query(cx.tx(), &predicate, &erp_sdk::SearchOptions::new())
                .await?
                .records(cx.tx())
                .await?;
            let ids: BTreeSet<_> = matches.ids().into_iter().collect();
            for (key, id) in &representatives {
                if ids.contains(id) {
                    found.extend(by_key[key].iter().copied())
                }
            }
        }
    }
    for (key, parent, inside, amount) in values {
        for (i, scope, tests) in &members {
            if match scope {
                DateScope::BeforePeriod => inside,
                DateScope::StrictRange => !inside,
                DateScope::FromBeginning => false,
            } {
                continue;
            }
            if tests
                .iter()
                .all(|(probe, positive)| flags[*probe].contains(&parent) == *positive)
            {
                if budget == 0 {
                    return Ok(None);
                }
                budget -= 1;
                out.get_mut(i)
                    .ok_or_else(|| Error::internal("Missing report group."))?
                    .add(&[key, parent], amount)?;
            }
        }
    }
    Ok(Some(out))
}
