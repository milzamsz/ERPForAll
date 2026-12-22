// SPDX-License-Identifier: MIT OR Apache-2.0
//! Align complete ERP month buckets by calendar month, never by row position.
use super::{amount, label, measure};
use erp_fields::{DateTime, Decimal};
use jiff::civil::Date;
use serde_json::Value as Json;
use std::collections::BTreeMap;

const EN: [&str; 12] = [
    "January",
    "February",
    "March",
    "April",
    "May",
    "June",
    "July",
    "August",
    "September",
    "October",
    "November",
    "December",
];
const ID: [&str; 12] = [
    "Januari",
    "Februari",
    "Maret",
    "April",
    "Mei",
    "Juni",
    "Juli",
    "Agustus",
    "September",
    "Oktober",
    "November",
    "Desember",
];

#[derive(PartialEq)]
struct Selection {
    model: String,
    group: String,
    measure: String,
    predicates: Vec<String>,
}

pub(super) struct Series {
    selection: Selection,
    year: i16,
    values: BTreeMap<usize, Decimal>,
}

/// Keep the verified summary and the detailed rows separate so the UI can
/// present optional interpretation without editing any part of the report.
pub(super) struct Report {
    summary: String,
    details: String,
}

impl Report {
    pub(super) fn render(&self, interpretation: &str) -> String {
        format!("{}{}{}", self.summary, interpretation, self.details)
    }
}

fn direction(change: Decimal, id: bool) -> &'static str {
    use std::cmp::Ordering;
    match (change.cmp(&Decimal::ZERO), id) {
        (Ordering::Less, true) => "turun",
        (Ordering::Greater, true) => "naik",
        (Ordering::Equal, true) => "tidak berubah",
        (Ordering::Less, false) => "fell",
        (Ordering::Greater, false) => "rose",
        (Ordering::Equal, false) => "was unchanged",
    }
}

// Date fields have plain bounds. Datetime fields are in UTC, unlike their local group labels.
fn boundary(s: &str, zone: &str) -> Option<Date> {
    if s.len() == 10 {
        return s.parse().ok();
    }
    let utc = DateTime::parse_odoo(s)?;
    let local = jiff::Timestamp::from_microsecond(utc.micros())
        .ok()?
        .in_tz(zone)
        .ok()?;
    (local.time() == jiff::civil::Time::MIN).then(|| local.date())
}

pub(super) fn focus(question: &str) -> Option<usize> {
    let question = question.to_lowercase();
    let mut words = question
        .split(|c: char| !c.is_alphabetic())
        .filter(|w| !w.is_empty());
    while let Some(w) = words.next() {
        if matches!(
            w,
            "tanpa" | "keluarkan" | "kecuali" | "excluding" | "exclude" | "without" | "except"
        ) {
            let word = words.next()?;
            let word = if matches!(word, "bulan" | "month") {
                words.next()?
            } else {
                word
            };
            if let Some(i) = ID
                .iter()
                .zip(EN)
                .position(|(a, b)| a.eq_ignore_ascii_case(word) || b.eq_ignore_ascii_case(word))
            {
                return Some(i);
            }
        }
    }
    None
}

impl Series {
    pub(super) fn read(data: &Json, zone: &str) -> Option<Self> {
        let [group] = data["groupby"].as_array()?.as_slice() else {
            return None;
        };
        let [key] = data["aggregates"].as_array()?.as_slice() else {
            return None;
        };
        let group = group.as_str()?;
        let field = group.strip_suffix(":month")?;
        let key = key.as_str()?;
        let rows = data["groups"].as_array()?;
        if data["truncated"] != false
            || data["total_groups"].as_u64()? != rows.len() as u64
            || !(key == "id:count" || key.ends_with(":sum"))
        {
            return None;
        }
        let mut predicates = Vec::new();
        let (mut from, mut until) = (None, None);
        for part in data["query"]["domain"].as_array()? {
            if part[0] != field {
                predicates.push(part.to_string());
                continue;
            }
            let op = part[1].as_str()?;
            let date = boundary(part[2].as_str()?, zone)?;
            match op {
                ">=" if from.is_none() => from = Some(date),
                "<" if until.is_none() => until = Some(date),
                _ => return None,
            }
        }
        let (start, end) = (from?, until?);
        let last = end.yesterday().ok()?;
        if start.day() != 1 || end.day() != 1 || start >= end || start.year() != last.year() {
            return None;
        }
        predicates.sort_unstable();
        let selection = Selection {
            model: data["model"].as_str()?.into(),
            group: group.into(),
            measure: key.into(),
            predicates,
        };
        let mut values = BTreeMap::new();
        let year = start.year();
        let first = start.month() as usize - 1;
        let last = last.month() as usize - 1;
        for row in rows {
            let bucket = &row[group];
            // The grouped RPC formats this label in local time. The raw UTC start can
            // belong to the previous month, including the previous calendar year.
            let (name, y) = bucket[1]
                .as_str()
                .or_else(|| bucket.as_str())?
                .split_once(' ')?;
            let month = EN.iter().position(|m| *m == name)?;
            if y.parse::<i16>().ok()? != year || !(first..=last).contains(&month) {
                return None;
            }
            let value = amount(&row[key])?;
            if values.insert(month, value).is_some() {
                return None;
            }
        }
        for month in first..=last {
            // A missing group means no records, never an assumed zero monetary value.
            if key == "id:count" {
                values.entry(month).or_insert(Decimal::ZERO);
            } else if !values.contains_key(&month) {
                return None;
            }
        }
        Some(Self {
            selection,
            year,
            values,
        })
    }

    pub(super) fn compare(&self, other: &Self, id: bool, focus: Option<usize>) -> Option<Report> {
        if self.selection != other.selection
            || self.year == other.year
            || !self.values.keys().eq(other.values.keys())
        {
            return None;
        }
        let (a, b) = if self.year < other.year {
            (self, other)
        } else {
            (other, self)
        };
        let total = |s: &Series| {
            s.values
                .values()
                .try_fold(Decimal::ZERO, |v, n| v.checked_add(*n))
        };
        let (before, after) = (total(a)?, total(b)?);
        let delta = after.checked_sub(before)?;
        let tr = |en, indo| if id { indo } else { en };
        let names = if id { &ID } else { &EN };
        let first = names[*a.values.keys().next()?];
        let last = names[*a.values.keys().next_back()?];
        let mut up = 0;
        let mut down = 0;
        let mut same = 0;
        let mut rows = String::new();
        let mut selected: Option<(usize, Decimal, Decimal, Decimal)> = None;
        for (&month, &old) in &a.values {
            let new = *b.values.get(&month)?;
            let change = new.checked_sub(old)?;
            match new.cmp(&old) {
                std::cmp::Ordering::Greater => up += 1,
                std::cmp::Ordering::Less => down += 1,
                std::cmp::Ordering::Equal => same += 1,
            }
            if focus == Some(month)
                || (focus.is_none() && selected.is_none_or(|(_, v, _, _)| change.abs() > v.abs()))
            {
                selected = Some((month, change, old, new));
            }
            rows.push_str(&format!(
                "\n| {} | {} | {} | {} | {} |",
                names[month],
                label(old, id),
                label(new, id),
                label(change, id),
                percent(change, old, id)?
            ));
        }
        let n = a.values.len();
        let subject = measure(&self.selection.measure, &self.selection.model, id);
        let mut summary = format!(
            "**{} · {subject} · {first}–{last}**\n\n{} {}.",
            tr("ERP summary", "Ringkasan ERP"),
            tr("The total", "Total"),
            direction(delta, id)
        );
        let mut figures = format!(
            "\n\n{} **{}** → {} **{}** · {} **{}** ({})\n\n**{up}** {} · **{same}** {} · **{down}** {} · {n} {}",
            a.year,
            label(before, id),
            b.year,
            label(after, id),
            tr("Change", "Selisih"),
            label(delta, id),
            percent(delta, before, id)?,
            tr("up", "naik"),
            tr("flat", "tetap"),
            tr("down", "turun"),
            tr("months", "bulan")
        );
        if let Some((m, d, x, y)) = selected
            && n > 1
            && (focus.is_some() || !d.is_zero())
        {
            let left = before.checked_sub(x)?;
            let right = after.checked_sub(y)?;
            let remainder = right.checked_sub(left)?;
            let month = names[m];
            summary.push_str(&format!(
                " {} {month}, {} {}.",
                tr("Excluding", "Tanpa"),
                tr("the total", "total"),
                direction(remainder, id)
            ));
            figures.push_str(&format!(
                "\n\n**{month}** · {} {} ({})\n\n**{} {month}** · {} → {} ({})",
                tr("share of net change", "porsi perubahan bersih"),
                percent(d, delta, id)?,
                label(d, id),
                tr("Excluding", "Tanpa"),
                label(left, id),
                label(right, id),
                percent(remainder, left, id)?
            ));
        }
        let mut details = format!(
            "\n\n**{}**\n\n| {} | {} | {} | {} | % |\n|---|---:|---:|---:|---:|{rows}",
            tr("ERP monthly breakdown", "Rincian bulanan ERP"),
            tr("Month", "Bulan"),
            a.year,
            b.year,
            tr("Change", "Selisih")
        );
        if figures.contains('—') || details.contains('—') {
            details.push_str(tr(
                "\n\n— Percentage unavailable for a zero base.",
                "\n\n— Persentase tidak tersedia jika pembaginya nol.",
            ));
        }
        summary.push_str(&figures);
        Some(Report { summary, details })
    }
}

// Keep the ratio in fixed-point decimal and round once at the presentation boundary.
fn percent(part: Decimal, base: Decimal, id: bool) -> Option<String> {
    if base.is_zero() {
        return Some("—".into());
    }
    let pct = part
        .checked_mul(Decimal::from(100))?
        .checked_div(base)?
        .round_dp(2);
    let result = format!("{pct:.2}%");
    Some(if id { result.replace('.', ",") } else { result })
}
