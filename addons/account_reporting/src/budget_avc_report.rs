// SPDX-License-Identifier: MIT OR Apache-2.0
//! Budget Availability Control (AVC) dynamic report provider (`account_reporting.budget_avc`):
//! caller-scoped ORM reads showing Original, Revisions, Released, Purchase Request Reservations, PO Commitments, Actuals,
//! Available, and Utilization % with danger-tone highlighting on exceeded lines.

use erp_addon_reporting::{
    definition::ReportDef,
    line::{
        Cell as ReportCell, CellKind, DrillTarget, ExpandPage, Expansion, Line, LineId, LineKind,
        Segment, SegmentKind,
    },
    options::Options,
    provider::{ProviderSpec, ReportCx, ReportProvider},
};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{BoxFuture, Load};
use std::collections::BTreeMap;

pub(crate) struct BudgetAvcReport;
const SPEC: ProviderSpec =
    ProviderSpec::new("account_reporting.budget_avc", 1).guide(&crate::discovery::BUDGET);

fn invalid(msg: impl Into<String>) -> Error {
    Error::validation(msg.into())
}

fn day(date: Date) -> String {
    let (y, m, d) = date.ymd();
    format!("{y:04}-{m:02}-{d:02}")
}

fn cond(value: Json) -> Result<Domain> {
    Ok(Domain::from_json(&value)?)
}

fn get(row: &Value, field: &str) -> Result<Value> {
    row.dict()
        .ok_or_else(|| Error::internal("Budget AVC row is not a batch handle."))?
        .get(field)
}

fn int_field(row: &Value, field: &str) -> Result<i64> {
    match get(row, field)? {
        Value::Int(n) => Ok(n),
        other => Err(Error::internal(format!(
            "Budget AVC {field} is not an integer: {other:?}"
        ))),
    }
}

fn group_amount(value: &GroupValue) -> Result<Decimal> {
    match value {
        GroupValue::Decimal(n) => Ok(*n),
        GroupValue::Int(n) => Ok(Decimal::from(*n)),
        GroupValue::Null | GroupValue::False => Ok(Decimal::ZERO),
        _ => Err(Error::internal("Non-monetary value in a Budget AVC sum.")),
    }
}

fn dec_field(row: &Value, field: &str) -> Result<Decimal> {
    match get(row, field)? {
        Value::Decimal(d) => Ok(d),
        Value::Int(n) => Ok(Decimal::from(n)),
        Value::False => Ok(Decimal::ZERO),
        other => Err(Error::internal(format!(
            "Budget AVC {field} is not exact decimal: {other:?}"
        ))),
    }
}

fn text_field(row: &Value, field: &str) -> Result<String> {
    match get(row, field)? {
        Value::Str(s) => Ok(s.to_string()),
        Value::False => Ok(String::new()),
        other => Err(Error::internal(format!(
            "Budget AVC {field} is not text: {other:?}"
        ))),
    }
}

fn relation(row: &Value, field: &str) -> Result<Option<i64>> {
    match get(row, field)? {
        Value::False => Ok(None),
        Value::Int(id) if id > 0 => Ok(Some(id)),
        _ => Err(Error::internal(format!(
            "Budget AVC {field} is not an optional record ID."
        ))),
    }
}

fn date_field(row: &Value, field: &str) -> Result<Date> {
    match get(row, field)? {
        Value::Date(value) => Ok(value),
        _ => Err(Error::internal(format!(
            "Budget AVC {field} is not a date."
        ))),
    }
}

/// Match the rows used by account::budget::refresh_budget_lines. The window action
/// applies the viewer's record rules to these predicates also when reopened from history.
fn actual_source(
    kind: &str,
    asset: Option<i64>,
    dimensions: &[i64],
    accounts: Option<&[i64]>,
) -> Result<(&'static str, Domain)> {
    if dimensions.is_empty() {
        let mut domain = Domain::field("parent_state")?.eq("posted");
        if let Some(id) = asset {
            domain = domain & Domain::field("asset_id")?.eq(id);
        }
        if let Some(ids) = accounts {
            domain = domain & Domain::field("account_id")?.in_(ids.to_vec());
        }
        if asset.is_none() && accounts.is_none() {
            domain = Domain::FALSE;
        }
        return Ok(("account.move.line", domain));
    }
    // Memberships are predicates on the same underlying fact, so a drill returns each share once.
    let mut dimensions_domain = Domain::field("active")?.eq(true)
        & (Domain::field("move_line_id")?.eq(false)
            | Domain::field("move_line_id.parent_state")?.eq("posted"));
    for &value in dimensions {
        dimensions_domain = dimensions_domain
            & (Domain::field("dimension_ids.account_id")?.child_of(vec![value])
                | Domain::field("account_id")?.child_of(vec![value]));
    }
    if let Some(id) = asset {
        dimensions_domain = dimensions_domain & Domain::field("move_line_id.asset_id")?.eq(id);
    }
    if let Some(ids) = accounts {
        let linked = Domain::field("move_line_id.account_id")?.in_(ids.to_vec());
        let general = (Domain::field("move_line_id")?.eq(false)
            | Domain::field("move_line_id.account_id")?.eq(false))
            & Domain::field("general_account_id")?.in_(ids.to_vec());
        dimensions_domain = dimensions_domain & (linked | general);
    }
    if asset.is_some() || accounts.is_some() {
        return Ok(("account.analytic.line", dimensions_domain));
    }
    let groups = match kind {
        "revenue" => vec!["income"],
        "capex" => vec!["asset", "expense"],
        "opex" => vec!["expense"],
        _ => return Err(invalid("Unknown budget type.")),
    };
    // The GL account on a linked journal item takes precedence over the
    // analytic entry's general account, including for secondary costs.
    let group_filter = cond(json!([[
        "move_line_id.account_id.internal_group",
        "in",
        groups
    ]]))?
        | ((Domain::field("move_line_id")?.eq(false)
            | Domain::field("move_line_id.account_id")?.eq(false))
            & cond(json!([["general_account_id.internal_group", "in", groups]]))?);
    let included = match kind {
        "capex" => group_filter | Domain::field("move_line_id.asset_id")?.ne(false),
        "opex" => {
            group_filter
                | (Domain::field("move_line_id")?.eq(false)
                    & Domain::field("cost_kind")?
                        .in_(vec!["secondary_distribution", "secondary_assessment"]))
        }
        _ => group_filter,
    };
    Ok(("account.analytic.line", dimensions_domain & included))
}

async fn company_currency(cx: &mut ReportCx<'_>, company: i64) -> Result<(i64, u32)> {
    let env = cx.env().clone();
    let crows = env
        .records("res.company")?
        .browse([company])?
        .read_rows(cx.tx(), &["currency_id"], Load::Raw)
        .await?;
    let comp = crows
        .iter()
        .next()
        .map(Value::Row)
        .ok_or_else(|| invalid("Selected company is not visible."))?;
    let cid = int_field(&comp, "currency_id")?;
    let cur_rows = env
        .records("res.currency")?
        .browse([cid])?
        .read_rows(cx.tx(), &["decimal_places"], Load::Raw)
        .await?;
    let cur = cur_rows
        .iter()
        .next()
        .map(Value::Row)
        .ok_or_else(|| invalid("Company currency is not visible."))?;
    let scale = u32::try_from(int_field(&cur, "decimal_places")?)
        .map_err(|_| invalid("Invalid currency decimal precision."))?;
    Ok((cid, scale))
}

#[derive(Default, Clone, Copy)]
struct BudgetMetrics {
    original: Decimal,
    revision: Decimal,
    released: Decimal,
    reserved: Decimal,
    committed: Decimal,
    actual: Decimal,
    exceeded: bool,
    is_revenue: bool,
}

impl BudgetMetrics {
    fn include_approved(&mut self, state: &str, line: Self) {
        if !matches!(state, "validate" | "done") || self.is_revenue != line.is_revenue {
            return;
        }
        self.original += line.original;
        self.revision += line.revision;
        self.released += line.released;
        self.reserved += line.reserved;
        self.committed += line.committed;
        self.actual += line.actual;
    }

    fn available(&self) -> Decimal {
        self.released - self.reserved - self.committed - self.actual
    }
    fn util_pct(&self) -> Decimal {
        if self.released.is_zero() {
            Decimal::ZERO
        } else {
            ((self.reserved + self.committed + self.actual) / self.released * Decimal::from(100))
                .round_dp(2)
        }
    }
}

fn build_cells(
    report: &ReportDef,
    currency: i64,
    scale: u32,
    m: BudgetMetrics,
    drillable: bool,
) -> Vec<ReportCell> {
    let mut cells = Vec::with_capacity(report.columns.len());
    for col in &report.columns {
        let mut cell = match col.label.as_str() {
            "original" => ReportCell::monetary(Some(m.original), scale, Some(currency))
                .with_drillable(drillable),
            "revision" => ReportCell::monetary(Some(m.revision), scale, Some(currency))
                .with_drillable(drillable),
            "released" => ReportCell::monetary(Some(m.released), scale, Some(currency))
                .with_drillable(drillable),
            "reserved" => ReportCell::monetary(Some(m.reserved), scale, Some(currency))
                .with_drillable(drillable),
            "committed" => ReportCell::monetary(Some(m.committed), scale, Some(currency))
                .with_drillable(drillable),
            "actual" => ReportCell::monetary(Some(m.actual), scale, Some(currency))
                .with_drillable(drillable),
            "available" => {
                let c = ReportCell::monetary(Some(m.available()), scale, Some(currency))
                    .with_drillable(drillable);
                if !m.is_revenue && (m.exceeded || m.available() < Decimal::ZERO) {
                    c.with_danger(true)
                } else {
                    c
                }
            }
            "util_pct" => {
                let c = ReportCell::number(CellKind::Percent, Some(m.util_pct()), 2)
                    .with_drillable(drillable);
                if !m.is_revenue && (m.exceeded || m.util_pct() > Decimal::from(100)) {
                    c.with_danger(true)
                } else {
                    c
                }
            }
            _ => ReportCell::empty(),
        };
        if col.blank_if_zero {
            cell = cell.blank_if_zero();
        }
        cells.push(cell);
    }
    cells
}

enum BudgetTarget {
    Budget(i64),
    Line { budget: i64, line: i64 },
}

fn group_id(segment: &Segment, field: &str, model: &str) -> Result<i64> {
    if !matches!(segment.kind(), SegmentKind::Group(name) if name == field)
        || segment.model() != model
    {
        return Err(invalid("Unexpected Budget AVC Report group."));
    }
    segment
        .value()
        .parse::<i64>()
        .ok()
        .filter(|v| *v > 0)
        .ok_or_else(|| invalid("Invalid Budget AVC Report record ID."))
}

fn locate(report_id: i64, id: &LineId) -> Result<BudgetTarget> {
    if id.report() != report_id {
        return Err(invalid("Line id does not belong to Budget AVC Report."));
    }
    match id.segments() {
        [_, bud] => Ok(BudgetTarget::Budget(group_id(
            bud,
            "budget_id",
            "account.budget",
        )?)),
        [_, bud, line] => Ok(BudgetTarget::Line {
            budget: group_id(bud, "budget_id", "account.budget")?,
            line: group_id(line, "line_id", "account.budget.line")?,
        }),
        _ => Err(invalid("Unsupported Budget AVC Report line id.")),
    }
}

impl ReportProvider for BudgetAvcReport {
    fn spec(&self) -> &ProviderSpec {
        &SPEC
    }

    fn init_options<'a>(
        &'a self,
        _cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        options: &'a mut Options,
        _strict: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if options.order.is_some() {
                return Err(invalid(
                    "Budget AVC Report rows are ordered by budget start date.",
                ));
            }
            if let Some(key) = options.provider.keys().next() {
                return Err(invalid(format!(
                    "Budget AVC Report does not accept option '{key}'."
                )));
            }
            if options.companies.len() != 1 {
                return Err(invalid("Budget AVC Report requires one company."));
            }
            if options.column_groups.len() != 1 {
                return Err(invalid(
                    "Budget AVC Report does not support comparison periods.",
                ));
            }
            for col in &report.columns {
                let ok = match col.label.as_str() {
                    "util_pct" => col.kind == CellKind::Percent,
                    "original" | "revision" | "released" | "reserved" | "committed" | "actual"
                    | "available" => col.kind == CellKind::Monetary,
                    _ => false,
                };
                if !ok {
                    return Err(invalid(format!(
                        "Unknown Budget AVC Report column '{}'.",
                        col.label
                    )));
                }
            }
            Ok(())
        })
    }

    fn lines<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        options: &'a Options,
    ) -> BoxFuture<'a, Result<Expansion>> {
        Box::pin(async move {
            let company = options.companies[0];
            let (currency, scale) = company_currency(cx, company).await?;
            let from = options
                .period
                .from
                .ok_or_else(|| invalid("Budget AVC Report requires a date range."))?;
            let to = options.period.to;
            let limit = cx.bounds().max_screen_lines;

            let budget_rec = cx.env().records("account.budget")?;
            let found = budget_rec
                .search_with(
                    cx.tx(),
                    &cond(json!([
                        ["company_id", "=", company],
                        ["state", "in", ["confirm", "validate", "done"]],
                        ["date_from", "<=", day(to)],
                        ["date_to", ">=", day(from)]
                    ]))?,
                    &SearchOptions::new()
                        .order("date_from desc, id desc")
                        .limit(limit as u64 + 1),
                )
                .await?;
            if found.len() > limit {
                return Err(invalid(format!(
                    "Budget AVC Report exceeds reporting.max_screen_lines ({limit})."
                )));
            }
            // Compute the summary from the same visible, overlapping lines used by
            // expand(). A stored whole-year header can include lines outside the selected window.
            let scoped = cx
                .env()
                .records("account.budget.line")?
                ._read_group(
                    cx.tx(),
                    ReadGroup::new(cond(json!([
                        ["budget_id", "in", found.ids()],
                        ["company_id", "=", company],
                        ["date_from", "<=", day(to)],
                        ["date_to", ">=", day(from)]
                    ]))?)
                    .groupby(["budget_id"])
                    .aggregates([
                        "original_amount:sum",
                        "revision_amount:sum",
                        "released_amount:sum",
                        "reserved_amount:sum",
                        "committed_amount:sum",
                        "practical_amount:sum",
                    ]),
                )
                .await?;
            let mut by_budget = BTreeMap::new();
            for group in scoped.rows() {
                let [
                    budget,
                    original,
                    revision,
                    released,
                    reserved,
                    committed,
                    actual,
                ] = group.as_slice()
                else {
                    return Err(Error::internal("Unexpected Budget AVC aggregate columns."));
                };
                let budget = budget
                    .record_id()
                    .ok_or_else(|| Error::internal("Missing aggregate budget ID."))?;
                by_budget.insert(
                    budget.get(),
                    BudgetMetrics {
                        original: group_amount(original)?,
                        revision: group_amount(revision)?,
                        released: group_amount(released)?,
                        reserved: group_amount(reserved)?,
                        committed: group_amount(committed)?,
                        actual: group_amount(actual)?,
                        ..Default::default()
                    },
                );
            }
            let rows = found
                .read_rows(
                    cx.tx(),
                    &["id", "name", "version_code", "budget_type", "state"],
                    Load::Raw,
                )
                .await?;

            let root = LineId::root(report.id);
            let mut out = Vec::new();
            let mut spending = BudgetMetrics::default();
            let mut revenue = BudgetMetrics {
                is_revenue: true,
                ..Default::default()
            };

            for row in rows.iter().map(Value::Row) {
                let bid = int_field(&row, "id")?;
                let name = text_field(&row, "name")?;
                let ver = text_field(&row, "version_code")?;
                let btype = text_field(&row, "budget_type")?;
                let state = text_field(&row, "state")?;
                let mut label = if ver.is_empty() {
                    name
                } else {
                    format!("{name} ({ver})")
                };
                // A visible budget can legitimately have zero lines in this window.
                let mut m = by_budget.remove(&bid).unwrap_or_default();
                m.is_revenue = btype == "revenue";
                spending.include_approved(&state, m);
                revenue.include_approved(&state, m);
                if state == "confirm" {
                    label.push_str(" (Awaiting approval)");
                }

                let lid = root.child(Segment::group(
                    "budget_id",
                    "account.budget",
                    &bid.to_string(),
                ));
                let mut line = Line::new(
                    lid,
                    label,
                    LineKind::Group,
                    build_cells(report, currency, scale, m, false),
                );
                line.unfoldable = true;
                line.caret = vec!["open"];
                out.push(line);
            }

            for (code, label, total) in [
                ("spending", "Total Spending Budgets", spending),
                ("revenue", "Total Revenue Budgets", revenue),
            ] {
                out.push(Line::new(
                    root.child(Segment::line(code)),
                    label,
                    LineKind::Total,
                    build_cells(report, currency, scale, total, false),
                ));
            }
            Ok(Expansion::new(out))
        })
    }

    fn expand<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        options: &'a Options,
        line: &'a LineId,
        page: ExpandPage,
    ) -> BoxFuture<'a, Result<Expansion>> {
        Box::pin(async move {
            let BudgetTarget::Budget(bid) = locate(report.id, line)? else {
                return Err(invalid("Only Budget rows can be unfolded."));
            };
            let max_page = cx.bounds().max_screen_lines as u64;
            if page.limit == 0 || page.limit > max_page {
                return Err(invalid(format!(
                    "Page limit must be between 1 and {max_page}."
                )));
            }
            let company = options.companies[0];
            let from = options
                .period
                .from
                .ok_or_else(|| invalid("Budget AVC Report requires a date range."))?;
            let to = options.period.to;
            let (currency, scale) = company_currency(cx, company).await?;

            // Verify budget belongs to the selected company, is active, and overlaps the period.
            let b_rows = cx
                .env()
                .records("account.budget")?
                .search_with(
                    cx.tx(),
                    &cond(json!([
                        ["id", "=", bid],
                        ["company_id", "=", company],
                        ["state", "in", ["confirm", "validate", "done"]],
                        ["date_from", "<=", day(to)],
                        ["date_to", ">=", day(from)]
                    ]))?,
                    &SearchOptions::new().limit(1),
                )
                .await?
                .read_rows(cx.tx(), &["budget_type"], Load::Raw)
                .await?;
            let Some(brow) = b_rows.iter().next().map(Value::Row) else {
                return Err(invalid(
                    "Budget is not accessible for this company and period.",
                ));
            };
            let is_revenue = text_field(&brow, "budget_type")? == "revenue";

            let domain = cond(json!([
                ["budget_id", "=", bid],
                ["company_id", "=", company],
                ["date_from", "<=", day(to)],
                ["date_to", ">=", day(from)]
            ]))?;
            let rec = cx.env().records("account.budget.line")?;
            let total_count = rec.search_count(cx.tx(), &domain, None).await?;
            let found = rec
                .search_with(
                    cx.tx(),
                    &domain,
                    &SearchOptions::new()
                        .order("date_from, id")
                        .offset(page.offset)
                        .limit(page.limit),
                )
                .await?;
            let rows = found
                .read_rows(
                    cx.tx(),
                    &[
                        "id",
                        "name",
                        "original_amount",
                        "revision_amount",
                        "released_amount",
                        "reserved_amount",
                        "committed_amount",
                        "practical_amount",
                        "avc_status",
                    ],
                    Load::Raw,
                )
                .await?;

            let mut out = Vec::new();
            for row in rows.iter().map(Value::Row) {
                let lid = int_field(&row, "id")?;
                let name = text_field(&row, "name")?;
                let status = text_field(&row, "avc_status")?;
                let m = BudgetMetrics {
                    original: dec_field(&row, "original_amount")?,
                    revision: dec_field(&row, "revision_amount")?,
                    released: dec_field(&row, "released_amount")?,
                    reserved: dec_field(&row, "reserved_amount")?,
                    committed: dec_field(&row, "committed_amount")?,
                    actual: dec_field(&row, "practical_amount")?,
                    exceeded: status == "exceeded",
                    is_revenue,
                };
                let cid = line.child(Segment::group(
                    "line_id",
                    "account.budget.line",
                    &lid.to_string(),
                ));
                let mut dline = Line::new(
                    cid,
                    name,
                    LineKind::Detail,
                    build_cells(report, currency, scale, m, true),
                );
                dline.caret = vec!["open"];
                out.push(dline);
            }
            let end = page.offset + out.len() as u64;
            if end < total_count {
                let mut more = Line::new(
                    line.child(Segment::more()),
                    "",
                    LineKind::More,
                    vec![ReportCell::empty(); report.columns.len()],
                );
                more.remaining = Some(total_count - end);
                more.next_offset = Some(end);
                out.push(more);
            }
            Ok(Expansion::new(out))
        })
    }

    fn drill<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        options: &'a Options,
        line: &'a LineId,
        target: &'a DrillTarget,
    ) -> BoxFuture<'a, Result<Json>> {
        Box::pin(async move {
            let company = options.companies[0];
            match (locate(report.id, line)?, target) {
                (BudgetTarget::Budget(bid), DrillTarget::Item(item)) if item == "open" => {
                    let visible = cx
                        .env()
                        .records("account.budget")?
                        .search_count(
                            cx.tx(),
                            &cond(json!([["id", "=", bid], ["company_id", "=", company]]))?,
                            None,
                        )
                        .await?;
                    if visible == 0 {
                        return Err(invalid("Budget is not accessible in this company."));
                    }
                    Ok(json!({
                        "type": "ir.actions.act_window",
                        "name": "Budget",
                        "res_model": "account.budget",
                        "res_id": bid,
                        "target": "current",
                        "views": [[false, "form"]]
                    }))
                }
                (BudgetTarget::Line { budget, line: lid }, DrillTarget::Item(item))
                    if item == "open" =>
                {
                    let visible = cx
                        .env()
                        .records("account.budget.line")?
                        .search_count(
                            cx.tx(),
                            &cond(json!([
                                ["id", "=", lid],
                                ["budget_id", "=", budget],
                                ["company_id", "=", company]
                            ]))?,
                            None,
                        )
                        .await?;
                    if visible == 0 {
                        return Err(invalid("Budget Line is not accessible in this company."));
                    }
                    Ok(json!({
                        "type": "ir.actions.act_window",
                        "name": "Budget Line",
                        "res_model": "account.budget.line",
                        "res_id": lid,
                        "target": "current",
                        "views": [[false, "form"]]
                    }))
                }
                (BudgetTarget::Line { budget, line: lid }, DrillTarget::Cell(col_idx)) => {
                    let col = report
                        .columns
                        .get(*col_idx)
                        .ok_or_else(|| invalid("Budget AVC Report column index out of range."))?;
                    let from = options
                        .period
                        .from
                        .ok_or_else(|| invalid("A date range is required."))?;
                    let visible = cx
                        .env()
                        .records("account.budget.line")?
                        .search_with(
                            cx.tx(),
                            &cond(json!([
                                ["id", "=", lid],
                                ["budget_id", "=", budget],
                                ["company_id", "=", company],
                                ["budget_id.state", "in", ["confirm", "validate", "done"]],
                                ["date_from", "<=", day(options.period.to)],
                                ["date_to", ">=", day(from)]
                            ]))?,
                            &SearchOptions::new().limit(1),
                        )
                        .await?;
                    let rows = visible
                        .read_rows(
                            cx.tx(),
                            &[
                                "budget_id",
                                "account_id",
                                "account_group_id",
                                "analytic_account_id",
                                "asset_id",
                                "date_from",
                                "date_to",
                            ],
                            Load::Raw,
                        )
                        .await?;
                    let Some(row) = rows.iter().next().map(Value::Row) else {
                        return Err(invalid(
                            "Budget line is not accessible in this company and period.",
                        ));
                    };
                    let ledger_scope = cond(json!([
                        ["company_id", "=", company],
                        ["budget_line_id", "=", lid]
                    ]))?;
                    let (name, model, domain) = match col.label.as_str() {
                        "original" | "released" | "available" | "util_pct" => {
                            return Ok(json!({
                                "type": "ir.actions.act_window", "name": "Budget Line", "res_model": "account.budget.line",
                                "res_id": lid, "views": [[false, "form"]], "target": "current"
                            }));
                        }
                        "revision" => (
                            "Approved Budget Amendments",
                            "account.budget.amendment.line",
                            ledger_scope & Domain::field("amendment_id.state")?.eq("approved"),
                        ),
                        "reserved" => (
                            "Open Purchase Request Reservations",
                            "account.budget.reservation",
                            ledger_scope & Domain::field("open_amount")?.gt(0),
                        ),
                        "committed" => (
                            "Open Purchase Commitments",
                            "account.budget.commitment",
                            ledger_scope
                                & cond(json!([["state", "in", ["open", "partially_billed"]]]))?,
                        ),
                        "actual" => {
                            let budgets = cx
                                .env()
                                .records("account.budget")?
                                .browse([int_field(&row, "budget_id")?])?
                                .read_rows(cx.tx(), &["budget_type"], Load::Raw)
                                .await?;
                            let budget = budgets
                                .iter()
                                .next()
                                .map(Value::Row)
                                .ok_or_else(|| invalid("Budget is not accessible."))?;
                            let mut dimensions = visible
                                .related(cx.tx(), "dimension_account_ids")
                                .await?
                                .ids();
                            dimensions.extend(relation(&row, "analytic_account_id")?);
                            let accounts = if let Some(group) = relation(&row, "account_group_id")?
                            {
                                Some(
                                    cx.env()
                                        .records("account.budget.account.group")?
                                        .browse([group])?
                                        .related(cx.tx(), "account_ids")
                                        .await?
                                        .ids(),
                                )
                            } else {
                                relation(&row, "account_id")?.map(|id| vec![id])
                            };
                            let (model, dim) = actual_source(
                                &text_field(&budget, "budget_type")?,
                                relation(&row, "asset_id")?,
                                &dimensions,
                                accounts.as_deref(),
                            )?;
                            let domain = dim
                                & Domain::field("company_id")?.eq(company)
                                & Domain::field("date")?.ge(day(date_field(&row, "date_from")?))
                                & Domain::field("date")?.le(day(date_field(&row, "date_to")?));
                            ("Budget Actuals", model, domain)
                        }
                        _ => return Err(invalid("This column has no transaction drill-down.")),
                    };
                    Ok(json!({
                        "type": "ir.actions.act_window", "name": name, "res_model": model, "target": "current",
                        "views": [[false, "list"], [false, "form"]], "domain": domain.to_json()?, "context": {}
                    }))
                }
                _ => Err(invalid("Unsupported drill target on Budget AVC Report.")),
            }
        })
    }
}

erp_addon_reporting::provider_declarations!(BudgetAvcReport);

#[cfg(test)]
mod budget_avc_tests {
    use super::*;

    #[test]
    fn drill_ids_require_their_budget_parent_and_selected_report() -> Result<()> {
        let root = LineId::root(3);
        let detail = Segment::group("line_id", "account.budget.line", "5");
        let valid = root
            .child(Segment::group("budget_id", "account.budget", "4"))
            .child(detail.clone());
        assert!(matches!(
            locate(3, &valid)?,
            BudgetTarget::Line { budget: 4, line: 5 }
        ));
        assert!(locate(2, &valid).is_err());
        assert!(
            locate(
                3,
                &root
                    .child(Segment::group("x", "account.budget", "4"))
                    .child(detail)
            )
            .is_err()
        );
        Ok(())
    }

    #[test]
    fn totals_separate_spending_and_revenue_and_exclude_pending_budgets() {
        for is_revenue in [false, true] {
            let mut total = BudgetMetrics {
                is_revenue,
                ..Default::default()
            };
            for (state, revenue, released) in [
                ("validate", false, 100),
                ("validate", true, 60),
                ("confirm", false, 10),
                ("confirm", true, 50),
                ("done", false, 20),
            ] {
                total.include_approved(
                    state,
                    BudgetMetrics {
                        is_revenue: revenue,
                        released: Decimal::from(released),
                        actual: Decimal::from(released / 2),
                        ..Default::default()
                    },
                );
            }
            assert_eq!(
                total.released,
                Decimal::from(if is_revenue { 60 } else { 120 })
            );
            assert_eq!(
                total.available(),
                Decimal::from(if is_revenue { 30 } else { 60 })
            );
        }
    }

    #[test]
    fn partial_conversion_and_partial_billing_count_each_portion_once() {
        for (reserved, committed, actual, available) in [
            (100_000, 0, 0, 20_000),
            (60_000, 48_000, 0, 12_000),
            (60_000, 24_000, 24_000, 12_000),
        ] {
            let metrics = BudgetMetrics {
                released: Decimal::from(120_000),
                reserved: Decimal::from(reserved),
                committed: Decimal::from(committed),
                actual: Decimal::from(actual),
                ..Default::default()
            };
            assert_eq!(metrics.available(), Decimal::from(available));
            assert_eq!(
                metrics.util_pct(),
                if available == 12_000 {
                    Decimal::from(90)
                } else {
                    Decimal::new(8333, 2)
                }
            );
        }
    }

    #[test]
    fn actuals_drill_prefers_asset_then_gl_and_limits_cost_centers_to_subtree() -> Result<()> {
        let (model, domain) = actual_source("capex", Some(3), &[], Some(&[7, 9]))?;
        assert_eq!(model, "account.move.line");
        assert_eq!(
            domain,
            Domain::field("parent_state")?.eq("posted")
                & Domain::field("asset_id")?.eq(3)
                & Domain::field("account_id")?.in_(vec![7, 9])
        );
        let (model, domain) = actual_source("revenue", None, &[5, 8], Some(&[7, 9]))?;
        assert_eq!(model, "account.analytic.line");
        let mut expected = Domain::field("active")?.eq(true)
            & (Domain::field("move_line_id")?.eq(false)
                | Domain::field("move_line_id.parent_state")?.eq("posted"));
        for id in [5, 8] {
            expected = expected
                & (Domain::field("dimension_ids.account_id")?.child_of(vec![id])
                    | Domain::field("account_id")?.child_of(vec![id]));
        }
        assert_eq!(
            domain,
            expected
                & (Domain::field("move_line_id.account_id")?.in_(vec![7, 9])
                    | ((Domain::field("move_line_id")?.eq(false)
                        | Domain::field("move_line_id.account_id")?.eq(false))
                        & Domain::field("general_account_id")?.in_(vec![7, 9])))
        );
        assert_eq!(actual_source("opex", None, &[], None)?.1, Domain::FALSE);
        Ok(())
    }

    #[test]
    fn analytic_actuals_select_gl_groups_and_include_unlinked_secondary_costs_for_expenses()
    -> Result<()> {
        let (model, domain) = actual_source("opex", None, &[4], None)?;
        assert_eq!(model, "account.analytic.line");
        let gl = Domain::field("move_line_id.account_id.internal_group")?.in_(vec!["expense"]);
        let fallback = (Domain::field("move_line_id")?.eq(false)
            | Domain::field("move_line_id.account_id")?.eq(false))
            & Domain::field("general_account_id.internal_group")?.in_(vec!["expense"]);
        let secondary = Domain::field("move_line_id")?.eq(false)
            & Domain::field("cost_kind")?
                .in_(vec!["secondary_distribution", "secondary_assessment"]);
        let center = Domain::field("active")?.eq(true)
            & (Domain::field("move_line_id")?.eq(false)
                | Domain::field("move_line_id.parent_state")?.eq("posted"))
            & (Domain::field("dimension_ids.account_id")?.child_of(vec![4i64])
                | Domain::field("account_id")?.child_of(vec![4i64]));
        assert_eq!(domain, center & (gl | fallback | secondary));
        assert_ne!(domain, actual_source("revenue", None, &[4], None)?.1);
        assert_ne!(domain, actual_source("capex", None, &[4], None)?.1);
        Ok(())
    }
}
