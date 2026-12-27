// SPDX-License-Identifier: MIT OR Apache-2.0
//! Cost Center & Profit Center Performance dynamic report provider
//! (`account_reporting.cost_center_report`): pure caller-scoped ORM reads showing Primary Actual,
//! Secondary Allocations, Total Actual, Open PO Commitments, Budget Released, and Available Budget.

use std::collections::{BTreeMap, BTreeSet};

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
use erp_sdk::{BoxFuture, Load, StreamOptions};

mod metrics;
pub(crate) struct CostCenterReport;
const SPEC: ProviderSpec = ProviderSpec::new("account_reporting.cost_center_report", 1);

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
        .ok_or_else(|| Error::internal("Cost Center Report row is not a batch handle."))?
        .get(field)
}

fn int_field(row: &Value, field: &str) -> Result<i64> {
    match get(row, field)? {
        Value::Int(n) => Ok(n),
        other => Err(Error::internal(format!(
            "Cost Center Report {field} is not an integer: {other:?}"
        ))),
    }
}

fn dec_field(row: &Value, field: &str) -> Result<Decimal> {
    match get(row, field)? {
        Value::Decimal(d) => Ok(d),
        Value::Int(n) => Ok(Decimal::from(n)),
        Value::False => Ok(Decimal::ZERO),
        other => Err(Error::internal(format!(
            "Cost Center Report {field} is not exact decimal: {other:?}"
        ))),
    }
}

fn text_field(row: &Value, field: &str) -> Result<String> {
    match get(row, field)? {
        Value::Str(s) => Ok(s.to_string()),
        Value::False => Ok(String::new()),
        other => Err(Error::internal(format!(
            "Cost Center Report {field} is not text: {other:?}"
        ))),
    }
}

fn gnum(value: Option<&GroupValue>) -> Result<Decimal> {
    match value {
        None | Some(GroupValue::Null | GroupValue::False) => Ok(Decimal::ZERO),
        Some(GroupValue::Decimal(d)) => Ok(*d),
        Some(GroupValue::Int(n)) => Ok(Decimal::from(*n)),
        Some(other) => Err(Error::internal(format!(
            "Cost Center Report aggregate is not exact decimal: {other:?}"
        ))),
    }
}

async fn company_currency(cx: &mut ReportCx<'_>, company: i64) -> Result<(i64, u32, Decimal)> {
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
        .read_rows(cx.tx(), &["decimal_places", "rounding"], Load::Raw)
        .await?;
    let cur = cur_rows
        .iter()
        .next()
        .map(Value::Row)
        .ok_or_else(|| invalid("Company currency is not visible."))?;
    let scale = u32::try_from(int_field(&cur, "decimal_places")?)
        .map_err(|_| invalid("Invalid currency decimal precision."))?;
    Ok((cid, scale, dec_field(&cur, "rounding")?))
}

#[derive(Default, Clone, Copy)]
struct CenterMetrics {
    primary: Decimal,
    secondary: Decimal,
    committed: Decimal,
    budget: Decimal,
}

fn build_cells(
    report: &ReportDef,
    currency: i64,
    scale: u32,
    m: CenterMetrics,
    drillable: bool,
) -> Result<Vec<ReportCell>> {
    let overflow = || invalid("The performance total exceeds monetary precision.");
    let total = m.primary.checked_add(m.secondary).ok_or_else(overflow)?;
    let available = m
        .budget
        .checked_sub(m.committed)
        .and_then(|remaining| remaining.checked_sub(total))
        .ok_or_else(overflow)?;
    let mut cells = Vec::with_capacity(report.columns.len());
    for col in &report.columns {
        let val = match col.label.as_str() {
            "primary" => Some(m.primary),
            "secondary" => Some(m.secondary),
            "actual" => Some(total),
            "committed" => Some(m.committed),
            "budget" => Some(m.budget),
            "available" => Some(available),
            _ => None,
        };
        let mut cell = ReportCell::monetary(val, scale, Some(currency))
            .with_drillable(drillable && col.label != "available");
        if col.label == "available" && m.budget > Decimal::ZERO && available < Decimal::ZERO {
            cell = cell.with_danger(true);
        }
        cells.push(if col.blank_if_zero {
            cell.blank_if_zero()
        } else {
            cell
        });
    }
    Ok(cells)
}

fn locate(report: &ReportDef, id: &LineId) -> Result<i64> {
    if id.report() != report.id {
        return Err(invalid("Line id does not belong to Cost Center Report."));
    }
    match id.segments() {
        [_, seg]
            if seg.kind() == &SegmentKind::Group("account_id".to_owned())
                && seg.model() == "account.analytic.account" =>
        {
            seg.value()
                .parse::<i64>()
                .ok()
                .filter(|v| *v > 0)
                .ok_or_else(|| invalid("Invalid cost center line id."))
        }
        _ => Err(invalid("Unsupported Cost Center Report line id.")),
    }
}

fn detail_line(
    parent: &LineId,
    row: &Value,
    report: &ReportDef,
    currency: i64,
    scale: u32,
) -> Result<Line> {
    let cost = -dec_field(row, "amount")?;
    let mut m = CenterMetrics::default();
    if text_field(row, "cost_kind")? == "primary" {
        m.primary = cost;
    } else {
        m.secondary = cost;
    }
    Ok(Line::new(
        parent.child(Segment::group(
            "line_id",
            "account.analytic.line",
            &int_field(row, "id")?.to_string(),
        )),
        text_field(row, "name")?,
        LineKind::Detail,
        build_cells(report, currency, scale, m, false)?,
    ))
}

async fn detail_pages(
    cx: &mut ReportCx<'_>,
    report: &ReportDef,
    options: &Options,
    lines: &[LineId],
    page: ExpandPage,
) -> Result<Vec<Expansion>> {
    let centers = lines
        .iter()
        .map(|line| locate(report, line))
        .collect::<Result<Vec<_>>>()?;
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
        .ok_or_else(|| invalid("Cost Center Report requires a date range."))?;
    let (currency, scale, _) = company_currency(cx, company).await?;
    let catalog = metrics::catalog(cx, company).await?;
    let targets = metrics::detail_targets(&catalog, &centers)?;
    let values: Vec<_> = targets.keys().copied().collect();
    let domain = Domain::and([
        metrics::cost_items(company, from, options.period.to)?,
        cond(json!([[
            "dimension_ids",
            "any",
            [["account_id", "in", values]]
        ]]))?,
    ]);
    let items = cx.env().records("account.analytic.line")?;
    let fields = ["id", "name", "cost_kind", "amount"];
    let mut counts = vec![0_u64; lines.len()];
    let mut pages = vec![Expansion::new(Vec::new()); lines.len()];
    if let [parent] = lines {
        counts[0] = items.search_count(cx.tx(), &domain, None).await?;
        let found = items
            .search_with(
                cx.tx(),
                &domain,
                &SearchOptions::new()
                    .order("date, id")
                    .offset(page.offset)
                    .limit(page.limit)
                    .fetch_fields(fields),
            )
            .await?;
        let rows = found.read_rows(cx.tx(), &fields, Load::Raw).await?;
        for row in rows.iter().map(Value::Row) {
            pages[0]
                .lines
                .push(detail_line(parent, &row, report, currency, scale)?);
        }
    } else {
        // One ordered scan for all centers. Resolve memberships as the caller in
        // each window so a hidden dimension cannot contribute to a second axis.
        let mut cursor = items
            .stream(
                cx.tx(),
                &domain,
                &fields,
                &StreamOptions::new().order("date, id").load(Load::Raw),
            )
            .await?;
        let range = page.offset..page.offset.saturating_add(page.limit);
        while let Some(rows) = cursor.next(cx.tx()).await? {
            let ids = rows
                .iter()
                .map(|r| int_field(&Value::Row(r), "id"))
                .collect::<Result<Vec<_>>>()?;
            let by_item = metrics::item_targets(cx, &targets, &ids).await?;
            for (row, id) in rows.iter().map(Value::Row).zip(ids) {
                let Some(indices) = by_item.get(&id) else {
                    continue;
                };
                for &i in indices {
                    if range.contains(&counts[i]) {
                        pages[i]
                            .lines
                            .push(detail_line(&lines[i], &row, report, currency, scale)?);
                    }
                    counts[i] += 1;
                }
            }
        }
    }

    for ((parent, result), total) in lines.iter().zip(&mut pages).zip(counts) {
        let end = page.offset.saturating_add(result.lines.len() as u64);
        if end < total {
            let mut more = Line::new(
                parent.child(Segment::more()),
                "",
                LineKind::More,
                vec![ReportCell::empty(); report.columns.len()],
            );
            more.remaining = Some(total - end);
            more.next_offset = Some(end);
            result.lines.push(more);
        }
    }
    Ok(pages)
}

impl ReportProvider for CostCenterReport {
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
                    "Cost Center Report rows are ordered by cost center code.",
                ));
            }
            if let Some(key) = options.provider.keys().next() {
                return Err(invalid(format!(
                    "Cost Center Report does not accept option '{key}'."
                )));
            }
            if options.companies.len() != 1 {
                return Err(invalid("Cost Center Report requires exactly one company."));
            }
            if options.column_groups.len() != 1 {
                return Err(invalid(
                    "Cost Center Report does not support comparison periods.",
                ));
            }
            for col in &report.columns {
                if col.kind != CellKind::Monetary
                    || !matches!(
                        col.label.as_str(),
                        "primary" | "secondary" | "actual" | "committed" | "budget" | "available"
                    )
                {
                    return Err(invalid(format!(
                        "Unknown Cost Center Report column '{}'.",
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
            let (currency, scale, rounding) = company_currency(cx, company).await?;
            let from = options
                .period
                .from
                .ok_or_else(|| invalid("Cost Center Report requires a date range."))?;
            let to = options.period.to;
            let limit = cx.bounds().max_screen_lines;

            let catalog = metrics::catalog(cx, company).await?;
            let mut performance = metrics::Performance::default();
            metrics::actuals(cx, company, from, to, &catalog, &mut performance).await?;
            metrics::budgets(cx, company, from, to, &catalog, &mut performance).await?;
            metrics::commitments(cx, company, to, rounding, &catalog, &mut performance).await?;
            let grand = performance.grand;
            let root = LineId::root(report.id);
            let mut out = Vec::new();
            let mut centers: Vec<_> = catalog.iter().collect();
            centers.sort_by(|(a, x), (b, y)| x.label.cmp(&y.label).then(a.cmp(b)));
            for (&id, center) in centers {
                let m = performance.by_account.get(&id).copied().unwrap_or_default();
                let zero = m.primary.is_zero()
                    && m.secondary.is_zero()
                    && m.committed.is_zero()
                    && m.budget.is_zero();
                if zero && !center.active {
                    continue;
                }
                if out.len() >= limit {
                    return Err(invalid(format!(
                        "Cost Center Report exceeds reporting.max_screen_lines ({limit})."
                    )));
                }
                let label = center.label.clone();
                let lid = root.child(Segment::group(
                    "account_id",
                    "account.analytic.account",
                    &id.to_string(),
                ));
                let mut line = Line::new(
                    lid,
                    label,
                    LineKind::Group,
                    build_cells(report, currency, scale, m, true)?,
                );
                line.unfoldable = true;
                line.caret = vec!["open"];
                out.push(line);
            }

            out.push(Line::new(
                root.child(Segment::total()),
                "Total across unique source amounts",
                LineKind::Total,
                build_cells(report, currency, scale, grand, false)?,
            ));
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
            detail_pages(cx, report, options, std::slice::from_ref(line), page)
                .await?
                .pop()
                .ok_or_else(|| Error::invariant("Cost Center Report lost its detail page."))
        })
    }

    fn expand_many<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        options: &'a Options,
        lines: &'a [LineId],
        page: ExpandPage,
    ) -> BoxFuture<'a, Result<Option<Vec<Expansion>>>> {
        Box::pin(async move {
            detail_pages(cx, report, options, lines, page)
                .await
                .map(Some)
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
            let center_id = locate(report, line)?;
            let company = options.companies[0];
            let from = options
                .period
                .from
                .ok_or_else(|| invalid("Cost Center Report requires a date range."))?;
            let to = options.period.to;

            let catalog = metrics::catalog(cx, company).await?;
            let values = metrics::descendants(&catalog, center_id)?;
            match target {
                DrillTarget::Item(item) if item == "open" => Ok(json!({
                    "type": "ir.actions.act_window",
                    "name": "Cost / Profit Center",
                    "res_model": "account.analytic.account",
                    "res_id": center_id,
                    "target": "current",
                    "views": [[false, "form"]]
                })),
                DrillTarget::Cell(col_idx) => {
                    let col = report
                        .columns
                        .get(*col_idx)
                        .ok_or_else(|| invalid("Cost Center Report column index out of range."))?;
                    match col.label.as_str() {
                        "primary" => {
                            let dom = Domain::and([
                                metrics::cost_items(company, from, to)?,
                                cond(json!([[
                                    "dimension_ids",
                                    "any",
                                    [["account_id", "in", values]]
                                ]]))?,
                                cond(json!([["cost_kind", "=", "primary"]]))?,
                            ]);
                            Ok(json!({
                                "type": "ir.actions.act_window",
                                "name": "Primary Cost Center Items",
                                "res_model": "account.analytic.line",
                                "target": "current",
                                "views": [[false, "list"], [false, "form"]],
                                "domain": dom.to_json()?,
                                "context": {}
                            }))
                        }
                        "secondary" => {
                            let dom = Domain::and([
                                metrics::cost_items(company, from, to)?,
                                cond(json!([[
                                    "dimension_ids",
                                    "any",
                                    [["account_id", "in", values]]
                                ]]))?,
                                cond(json!([["cost_kind", "!=", "primary"]]))?,
                            ]);
                            Ok(json!({
                                "type": "ir.actions.act_window",
                                "name": "Secondary Allocation Items",
                                "res_model": "account.analytic.line",
                                "target": "current",
                                "views": [[false, "list"], [false, "form"]],
                                "domain": dom.to_json()?,
                                "context": {}
                            }))
                        }
                        "committed" => {
                            let mut perf = metrics::Performance::default();
                            let (_, _, rounding) = company_currency(cx, company).await?;
                            metrics::commitments(cx, company, to, rounding, &catalog, &mut perf)
                                .await?;
                            let ids = perf
                                .commitments
                                .remove(&center_id)
                                .unwrap_or_default()
                                .into_iter()
                                .collect::<Vec<_>>();
                            let dom =
                                cond(json!([["id", "in", ids], ["company_id", "=", company]]))?;
                            Ok(json!({
                                "type": "ir.actions.act_window",
                                "name": "Open Purchase Commitments",
                                "res_model": "account.budget.commitment",
                                "target": "current",
                                "views": [[false, "list"], [false, "form"]],
                                "domain": dom.to_json()?,
                                "context": {}
                            }))
                        }
                        "budget" => {
                            let dom = cond(json!([
                                ["company_id", "=", company],
                                "|",
                                ["analytic_account_id", "in", values],
                                ["dimension_account_ids", "in", values],
                                ["budget_id.state", "in", ["confirm", "validate", "done"]],
                                ["budget_id.budget_type", "!=", "revenue"],
                                ["date_from", "<=", day(to)],
                                ["date_to", ">=", day(from)]
                            ]))?;
                            Ok(json!({
                                "type": "ir.actions.act_window",
                                "name": "Cost Center Budget Lines",
                                "res_model": "account.budget.line",
                                "target": "current",
                                "views": [[false, "list"], [false, "form"]],
                                "domain": dom.to_json()?,
                                "context": {}
                            }))
                        }
                        "actual" => {
                            let dom = Domain::and([
                                metrics::cost_items(company, from, to)?,
                                cond(json!([[
                                    "dimension_ids",
                                    "any",
                                    [["account_id", "in", values]]
                                ]]))?,
                            ]);
                            Ok(json!({
                                "type": "ir.actions.act_window",
                                "name": "Cost Center Items",
                                "res_model": "account.analytic.line",
                                "target": "current",
                                "views": [[false, "list"], [false, "form"]],
                                "domain": dom.to_json()?,
                                "context": {}
                            }))
                        }
                        _ => Err(invalid("Unsupported drill column on Cost Center Report.")),
                    }
                }
                _ => Err(invalid("Unsupported drill target on Cost Center Report.")),
            }
        })
    }
}

erp_addon_reporting::provider_declarations!(CostCenterReport);
