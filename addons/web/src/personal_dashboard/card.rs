// SPDX-License-Identifier: MIT OR Apache-2.0
//! Only persist declarative presentation state. A card cannot pick the effective
//! user, company, RPC method or action parameters.
use erp_sdk::prelude::*;
use serde::Deserialize;
use serde_json::{Map, Value as Json};
use std::collections::{BTreeMap, HashSet};

pub(super) fn invalid() -> Error {
    Error::validation(
        "Invalid personal dashboard. Check the cards, source views and layout limits.",
    )
}

pub(super) fn id(value: &Json) -> Result<&str> {
    let key = value["id"].as_str().ok_or_else(invalid)?;
    if Uuid::parse(key)?.is_nil() {
        return Err(invalid());
    }
    Ok(key)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    field: String,
    mode: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Series {
    measure: String,
    kind: String,
    axis: String,
    label: String,
    color: String,
    digits: u8,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Chart {
    mode: String,
    groups: Vec<String>,
    details: Vec<String>,
    series: Vec<Series>,
    legend: String,
    order: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Card {
    id: String,
    title: String,
    pub(super) model: String,
    route: BTreeMap<String, String>,
    width: u8,
    height: u8,
    #[serde(default)]
    mapping: BTreeMap<String, Mapping>,
    chart: Option<Chart>,
    #[serde(default)]
    state: Map<String, Json>,
    #[serde(skip)]
    fields: Vec<(String, Usage)>,
}

#[derive(Clone, Copy)]
enum Usage {
    Filter,
    Group,
    Date,
    Measure,
}

fn label(text: &str, limit: usize) -> bool {
    !text.trim().is_empty() && text.chars().count() <= limit && !text.chars().any(char::is_control)
}

fn safe_key(key: &str) -> bool {
    !matches!(key, "__proto__" | "constructor" | "prototype") && !key.contains('\0')
}

fn safe_state(value: &Json) -> bool {
    match value {
        Json::Object(items) => items.iter().all(|(k, v)| safe_key(k) && safe_state(v)),
        Json::Array(items) => items.iter().all(safe_state),
        Json::String(text) => !text.contains('\0'),
        _ => true,
    }
}

fn positive(text: &str) -> bool {
    !text.starts_with('0')
        && text.bytes().all(|b| b.is_ascii_digit())
        && text
            .parse::<i64>()
            .is_ok_and(|v| (1..=9_007_199_254_740_991).contains(&v))
}

// A malformed structured parameter would make routeUrl reject the entire
// dashboard when it reopens, even if the user never opens that card.
fn address_key(value: &Json, units: usize) -> bool {
    value.is_boolean()
        || value
            .as_i64()
            .is_some_and(|n| n.unsigned_abs() <= 9_007_199_254_740_991)
        || value
            .as_str()
            .is_some_and(|text| text.encode_utf16().count() <= units)
}

fn escaped_header(text: &str) -> bool {
    // The shell uses encodeURIComponent for labels with address delimiters.
    let plain = |byte: u8| byte.is_ascii_alphanumeric() || b"-_.!~*'()".contains(&byte);
    let mut bytes = text.bytes();
    let mut decoded = Vec::new();
    while let Some(byte) = bytes.next() {
        if plain(byte) {
            decoded.push(byte);
        } else if byte == b'%' {
            let hex = |digit: u8| match digit {
                b'0'..=b'9' => Some(digit - b'0'),
                b'A'..=b'F' => Some(digit - b'A' + 10),
                _ => None,
            };
            let (Some(hi), Some(lo)) = (bytes.next().and_then(hex), bytes.next().and_then(hex))
            else {
                return false;
            };
            let value = hi * 16 + lo;
            if plain(value) {
                return false;
            }
            decoded.push(value);
        } else {
            return false;
        }
    }
    std::str::from_utf8(&decoded).is_ok_and(|s| s.encode_utf16().count() <= 256)
}

fn pivot_path(value: &Json) -> bool {
    value.as_array().is_some_and(|items| {
        items.len() <= 16
            && items.iter().all(|key| {
                address_key(key, 256)
                    || key.as_object().is_some_and(|map| {
                        map.len() == 1 && key["text"].as_str().is_some_and(escaped_header)
                    })
            })
    })
}

fn search_panel(data: &Json) -> bool {
    data.as_object().is_some_and(|sections| {
        sections.len() <= 64
            && sections.iter().all(|(key, values)| {
                let mut seen = HashSet::new();
                positive(key)
                    && key.parse::<u32>().is_ok()
                    && values.as_array().is_some_and(|values| {
                        values.len() <= 256
                            && values.iter().all(|v| {
                                seen.insert(v)
                                    && address_key(v, 256)
                                    && (v.as_i64().is_some_and(|n| n > 0)
                                        || v.as_str().is_some_and(|s| !s.is_empty()))
                            })
                    })
            })
    })
}

fn kanban_fold(value: &str, data: &Json, fields: &mut Vec<(String, Usage)>) -> Result<bool> {
    let (Some(by), Some(folded), Some(opened)) = (
        data["by"].as_str(),
        data["f"].as_array(),
        data["o"].as_array(),
    ) else {
        return Ok(false);
    };
    field(fields, by, Usage::Group)?;
    let mut seen = HashSet::new();
    Ok(value.encode_utf16().count() <= 1024
        && folded.len() <= 64
        && opened.len() <= 64
        && folded
            .iter()
            .chain(opened)
            .all(|key| address_key(key, 64) && seen.insert(key))
        && value
            == format!(
                r#"{{"by":{},"f":{},"o":{}}}"#,
                data["by"], data["f"], data["o"]
            ))
}

fn field(fields: &mut Vec<(String, Usage)>, spec: &str, usage: Usage) -> Result<()> {
    if matches!(usage, Usage::Measure) && spec == "__count" {
        return Ok(());
    }
    let (name, kind) = match spec.split_once(':') {
        Some((name, "day" | "week" | "month" | "quarter" | "year"))
            if matches!(usage, Usage::Group) =>
        {
            (name, Usage::Date)
        }
        Some(_) => return Err(invalid()),
        None => (spec, usage),
    };
    if name.is_empty()
        || name.len() > 128
        || name.as_bytes()[0].is_ascii_digit()
        || !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'_')
    {
        return Err(invalid());
    }
    fields.push((name.to_owned(), kind));
    Ok(())
}

impl Chart {
    fn validate(&self, fields: &mut Vec<(String, Usage)>) -> Result<()> {
        if self.groups.len() > 2
            || self.details.len() > 12
            || !(1..=16).contains(&self.series.len())
            || !matches!(self.legend.as_str(), "top" | "bottom" | "none")
            || !matches!(self.order.as_str(), "default" | "asc" | "desc")
        {
            return Err(invalid());
        }
        match self.mode.as_str() {
            "pie" if self.groups.len() == 1 && self.series.len() == 1 => {}
            "kpi" if self.groups.is_empty() => {}
            "plot" | "split" => {}
            _ => return Err(invalid()),
        }
        for group in self.groups.iter().chain(&self.details) {
            field(fields, group, Usage::Group)?;
        }
        let mut seen = HashSet::new();
        for series in &self.series {
            if !seen.insert(&series.measure)
                || !matches!(series.kind.as_str(), "line" | "bar")
                || !matches!(series.axis.as_str(), "left" | "right")
                || !(series.label.is_empty() || label(&series.label, 80))
                || series.digits > 6
                || series.color.len() != 7
                || !series
                    .color
                    .strip_prefix('#')
                    .is_some_and(|hex| hex.bytes().all(|b| b.is_ascii_hexdigit()))
            {
                return Err(invalid());
            }
            field(fields, &series.measure, Usage::Measure)?;
        }
        Ok(())
    }
}

impl Card {
    pub(super) fn parse(value: &Json) -> Result<Self> {
        let mut card = Self::deserialize(value).map_err(|_| invalid())?;
        if card.id != id(value)?
            || !label(&card.title, 128)
            || !(1..=12).contains(&card.width)
            || !(1..=12).contains(&card.height)
            || card.model.is_empty()
            || card.model.len() > 128
            || card.mapping.len() > 64
            || value.get("chart").is_some_and(Json::is_null)
            || !card.state.iter().all(|(k, v)| safe_key(k) && safe_state(v))
        {
            return Err(invalid());
        }
        for (key, map) in &card.mapping {
            if !safe_key(key)
                || !label(key, 128)
                || !matches!(map.mode.as_str(), "and" | "replace" | "ignore")
            {
                return Err(invalid());
            }
            if map.mode != "ignore" || !map.field.is_empty() {
                field(&mut card.fields, &map.field, Usage::Filter)?;
            }
        }
        if let Some(chart) = &card.chart {
            chart.validate(&mut card.fields)?;
        }
        if card.view_type() == "list" {
            if let Some(columns) = card.state.get("columns") {
                for column in columns.as_array().ok_or_else(invalid)? {
                    field(
                        &mut card.fields,
                        column.as_str().ok_or_else(invalid)?,
                        Usage::Filter,
                    )?;
                }
            }
            if let Some(order) = card.state.get("order") {
                let Some((name, "asc" | "desc")) =
                    order.as_str().and_then(|order| order.split_once(' '))
                else {
                    return Err(invalid());
                };
                if name != "id" {
                    field(&mut card.fields, name, Usage::Filter)?;
                }
            }
        }
        card.validate_route()?;
        Ok(card)
    }

    fn validate_route(&mut self) -> Result<()> {
        let report = self.model == "ir.actions.client";
        let Some(action) = self.route.get("action") else {
            return Err(invalid());
        };
        if !positive(action)
            || self.route.contains_key("view_type") == report
            || (report && (self.chart.is_some() || !self.fields.is_empty()))
            || (self.route.contains_key("id") && self.view_type() != "form")
        {
            return Err(invalid());
        }
        // Match the length of routeUrl, including URLSearchParams' UTF-8 escaping.
        let mut size = "/erp/action-".len() + action.len();
        for (key, text) in &self.route {
            if key == "action" {
                continue;
            }
            size += 2
                + key.len()
                + text
                    .bytes()
                    .map(|b| {
                        if b.is_ascii_alphanumeric() || b"*-._ ".contains(&b) {
                            1
                        } else {
                            3
                        }
                    })
                    .sum::<usize>();
            if size > 2048
                || text.is_empty()
                || text.chars().any(char::is_control)
                || text.contains('\\')
                || text.contains("//")
            {
                return Err(invalid());
            }
            let value = text.as_str();
            let valid = match key.as_str() {
                "model" => text == &self.model,
                "menu" => positive(value),
                _ if report => false,
                "view_type" => matches!(
                    value,
                    "list"
                        | "form"
                        | "pivot"
                        | "calendar"
                        | "gantt"
                        | "graph"
                        | "kanban"
                        | "hierarchy"
                        | "activity"
                        | "map"
                        | "grid"
                ),
                "id" | "active_id" | "kanban_scope" => positive(value),
                "calendar_scale" => matches!(value, "day" | "week" | "month" | "year"),
                "gantt_scale" => matches!(value, "day" | "week" | "month" | "quarter"),
                "calendar_date" | "gantt_date" => {
                    !value.starts_with('0') && Date::parse_odoo(value).is_some()
                }
                "gantt_offset" => value == "0" || positive(value) && value.parse::<i32>().is_ok(),
                "gantt_query" => value.chars().count() <= 120,
                "graph_mode" => matches!(value, "bar" | "line" | "pie"),
                "graph_order" => matches!(value, "asc" | "desc" | "none"),
                "graph_stacked" | "graph_cumulated" => matches!(value, "0" | "1"),
                "graph_measure" | "pivot_measures" | "graph_groupby" | "pivot_rows"
                | "pivot_cols" => {
                    let (limit, usage) = match key.as_str() {
                        "graph_measure" => (1, Usage::Measure),
                        "pivot_measures" => (16, Usage::Measure),
                        "graph_groupby" => (2, Usage::Group),
                        _ => (6, Usage::Group),
                    };
                    let mut seen = HashSet::new();
                    for spec in value.split(',') {
                        if !seen.insert(spec) || seen.len() > limit {
                            return Err(invalid());
                        }
                        field(&mut self.fields, spec, usage)?;
                    }
                    true
                }
                "search_facets" | "search_filters" | "search_groupby" | "search_panel"
                | "kanban_fold" | "pivot_open" | "pivot_sort" => {
                    let data: Json = serde_json::from_str(value).map_err(|_| invalid())?;
                    match key.as_str() {
                        "search_facets" | "search_filters" => {
                            for entry in data.as_array().ok_or_else(invalid)? {
                                if let Some(name) = entry.get("field") {
                                    field(
                                        &mut self.fields,
                                        name.as_str().ok_or_else(invalid)?,
                                        Usage::Filter,
                                    )?;
                                }
                            }
                            true
                        }
                        "search_groupby" => {
                            for spec in data
                                .get("by")
                                .unwrap_or(&data)
                                .as_array()
                                .ok_or_else(invalid)?
                            {
                                field(
                                    &mut self.fields,
                                    spec.as_str().ok_or_else(invalid)?,
                                    Usage::Group,
                                )?;
                            }
                            true
                        }
                        "pivot_sort" => {
                            let sort = data.as_array().ok_or_else(invalid)?;
                            if !sort.is_empty() {
                                field(
                                    &mut self.fields,
                                    sort[0].as_str().ok_or_else(invalid)?,
                                    Usage::Measure,
                                )?;
                            }
                            sort.is_empty()
                                || sort.len() == 3
                                    && matches!(sort[1].as_str(), Some("asc" | "desc"))
                                    && pivot_path(&sort[2])
                        }
                        "pivot_open" => data.as_object().is_some_and(|axes| {
                            axes.iter().all(|(axis, list)| {
                                matches!(axis.as_str(), "r" | "c")
                                    && list
                                        .as_array()
                                        .is_some_and(|paths| paths.iter().all(pivot_path))
                            })
                        }),
                        "search_panel" => search_panel(&data),
                        "kanban_fold" => kanban_fold(value, &data, &mut self.fields)?,
                        _ => false,
                    }
                }
                "search" | "list_tab" => true,
                _ => false,
            };
            if !valid {
                return Err(invalid());
            }
        }
        Ok(())
    }

    pub(super) fn route_id(&self, key: &str) -> Result<Option<i64>> {
        self.route
            .get(key)
            .map(|text| text.parse().map_err(|_| invalid()))
            .transpose()
    }
    pub(super) fn view_type(&self) -> &str {
        self.route.get("view_type").map_or("", String::as_str)
    }

    pub(super) async fn check_fields(&self, records: &Records, tx: &mut Transaction) -> Result<()> {
        if self.fields.is_empty() {
            return Ok(());
        }
        let names: Vec<_> = self.fields.iter().map(|(name, _)| name.as_str()).collect();
        let readable = records
            .fields_get(tx, Some(&names), Some(&["readonly"]))
            .await?;
        for (name, usage) in &self.fields {
            let Some(spec) = records.spec().field(name) else {
                return Err(super::unavailable());
            };
            if !readable.contains_key(name) || spec.secret || spec.encrypted {
                return Err(super::unavailable());
            }
            let ty = spec.ty.type_name();
            match usage {
                Usage::Measure if !matches!(ty, "integer" | "float" | "monetary") => {
                    return Err(invalid());
                }
                Usage::Date if !matches!(ty, "date" | "datetime") => return Err(invalid()),
                _ => {}
            }
        }
        Ok(())
    }
}
