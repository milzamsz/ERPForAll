// SPDX-License-Identifier: MIT OR Apache-2.0
//! Signed schedule balances, with recognition on the accounting date of each posted period.
use std::collections::{BTreeMap, BTreeSet};

use crate::asset_register::company_currency;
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
use erp_sdk::{BoxFuture, Load, SearchOptions};

struct Deferrals;
const SPEC: ProviderSpec = ProviderSpec::new("account_reporting.deferrals", 1).server_search();
const ENTRY: &str = "account.recurring.entry";
const PERIOD: &str = "account.recurring.period";
const MOVE: &str = "account.move";
const KINDS: [(&str, &str); 2] = [
    ("deferred_revenue", "Deferred Revenue"),
    ("deferred_expense", "Deferred Expense"),
];

fn inaccessible() -> Error {
    Error::validation("This deferral line is unavailable for the selected company and date.")
}

fn schedules(o: &Options, kind: &str) -> Result<Domain> {
    let cutoff = o.period.to.to_string();
    // The opening journal can precede service. Manually started schedules have no opening journal.
    let opening = Domain::field("deferral_move_id")?;
    let mut domain = Domain::field("entry_kind")?.eq(kind)
        & Domain::field("company_id")?.eq(o.companies[0])
        & Domain::field("state")?.ne("draft")
        & (opening.any(posted_move(o)?)
            | (opening.eq(false) & Domain::field("start_date")?.le(cutoff)));
    if !o.search.is_empty() {
        domain = domain & Domain::field("name")?.ilike(o.search.as_str());
    }
    Ok(domain)
}

// A refund recognizes on the opposite side of the income or expense account. The stored
// installments are magnitudes: offsetting them here keeps the subtotal tied to the ledger.
async fn reversed(cx: &mut ReportCx<'_>, kind: &str, visible: &Domain) -> Result<Domain> {
    let balance = Domain::field("balance")?;
    let (opposite_balance, account, account_types) = if kind == "deferred_revenue" {
        (
            balance.gt(0),
            "debit_account_id",
            &["income", "income_other"][..],
        )
    } else {
        (
            balance.lt(0),
            "credit_account_id",
            &[
                "expense",
                "expense_other",
                "expense_depreciation",
                "expense_direct_cost",
            ][..],
        )
    };
    let opposite_account = Domain::field(account)?.any(Domain::from_json(&json!([[
        "account_type",
        "in",
        account_types
    ]]))?);
    // Limit the sign test to source items referenced by the visible schedules.
    // For a large population keep the original database semi-join instead of
    // transferring an unbounded list of ledger ids.
    let limit = cx.bounds().max_screen_lines;
    let groups = cx
        .env()
        .records(ENTRY)?
        ._read_group(
            cx.tx(),
            ReadGroup::new(visible.clone())
                .groupby(["origin_line_id"])
                .aggregates(["__count"])
                .limit(limit as u64 + 1),
        )
        .await?;
    let opposite_balance = if groups.len() <= limit {
        let ids: Vec<_> = groups
            .column(0)
            .iter()
            .filter_map(GroupValue::record_id)
            .map(|id| id.get())
            .collect();
        Domain::from_json(&json!([["id", "in", ids]]))? & opposite_balance
    } else {
        opposite_balance
    };
    let source = Domain::field("origin_line_id")?;
    // The items of its dimensions carry the balance of such a bill line, so it has no sign itself.
    let split = Domain::field("bill_commercial_only")?.eq(true);
    Ok(source.any(opposite_balance) | ((source.eq(false) | source.any(split)) & opposite_account))
}

async fn subtotal(
    cx: &mut ReportCx<'_>,
    o: &Options,
    visible: Domain,
) -> Result<Option<(Decimal, Decimal)>> {
    let entries = cx
        .env()
        .records(ENTRY)?
        ._read_group(
            cx.tx(),
            ReadGroup::new(visible.clone())
                .groupby(["entry_kind"])
                .aggregates(["total_amount:sum"]),
        )
        .await?;
    let grouped = entries.rows();
    let Some(row) = grouped.first() else {
        return Ok(None);
    };
    let total = amount(row.get(1))?;
    let scope = Domain::field("entry_id")?.any(visible) & recognized_period(o)?;
    let periods = cx
        .env()
        .records(PERIOD)?
        ._read_group(cx.tx(), ReadGroup::new(scope).aggregates(["amount:sum"]))
        .await?;
    let recognized = amount(periods.rows().first().and_then(|r| r.first()))?;
    Ok(Some((total, recognized)))
}

fn posted_move(o: &Options) -> Result<Domain> {
    Ok(Domain::field("state")?.eq("posted")
        & Domain::field("company_id")?.eq(o.companies[0])
        & Domain::field("date")?.le(o.period.to.to_string()))
}

// Soft locks may redate the journal when it posts. The installment date remains its planned date.
fn recognized_period(o: &Options) -> Result<Domain> {
    Ok(Domain::field("state")?.eq("posted") & Domain::field("move_id")?.any(posted_move(o)?))
}

fn amount(value: Option<&GroupValue>) -> Result<Decimal> {
    match value {
        Some(GroupValue::Decimal(n)) => Ok(*n),
        Some(GroupValue::Int(n)) => Ok(Decimal::from(*n)),
        None | Some(GroupValue::False | GroupValue::Null) => Ok(Decimal::ZERO),
        _ => Err(Error::internal("Expected an exact deferral amount.")),
    }
}

fn cells(
    report: &ReportDef,
    (currency, scale): (i64, u32),
    total: Decimal,
    recognized: Decimal,
) -> Vec<ReportCell> {
    report
        .columns
        .iter()
        .map(|col| {
            let n = match col.label.as_str() {
                "total" => total,
                "recognized" => recognized,
                _ => total - recognized,
            };
            let cell = ReportCell::monetary(Some(n), scale, Some(currency)).with_drillable(false);
            if col.blank_if_zero {
                cell.blank_if_zero()
            } else {
                cell
            }
        })
        .collect()
}

enum Target<'a> {
    Type(&'a str),
    Schedule(&'a str, i64),
    Period(&'a str, i64, i64),
}

fn row_id(s: &Segment, field: &str, model: &str) -> Result<i64> {
    if !matches!(s.kind(), SegmentKind::Group(f) if f == field) || s.model() != model {
        return Err(inaccessible());
    }
    s.value()
        .parse::<i64>()
        .ok()
        .filter(|id| *id > 0 && id.to_string() == s.value())
        .ok_or_else(inaccessible)
}

fn locate<'a>(report: &ReportDef, line: &'a LineId) -> Result<Target<'a>> {
    let [_, group, rest @ ..] = line.segments() else {
        return Err(inaccessible());
    };
    if line.report() != report.id
        || !matches!(group.kind(),SegmentKind::Group(f) if f=="entry_kind")
        || group.model() != ENTRY
        || !KINDS.iter().any(|(k, _)| *k == group.value())
    {
        return Err(inaccessible());
    }
    let kind = group.value();
    match rest {
        [] => Ok(Target::Type(kind)),
        [s] => Ok(Target::Schedule(kind, row_id(s, "entry_id", ENTRY)?)),
        [s, p] => Ok(Target::Period(
            kind,
            row_id(s, "entry_id", ENTRY)?,
            row_id(p, "period_id", PERIOD)?,
        )),
        _ => Err(inaccessible()),
    }
}

async fn schedule(
    cx: &mut ReportCx<'_>,
    options: &Options,
    kind: &str,
    id: i64,
) -> Result<Records> {
    let rec = cx
        .env()
        .records(ENTRY)?
        .search(
            cx.tx(),
            &(schedules(options, kind)? & Domain::field("id")?.eq(id)),
        )
        .await?;
    if rec.is_empty() {
        return Err(inaccessible());
    }
    Ok(rec)
}

async fn page(
    cx: &mut ReportCx<'_>,
    model: &str,
    domain: &Domain,
    order: &str,
    pg: ExpandPage,
) -> Result<(Records, u64)> {
    if pg.limit == 0 || pg.limit > cx.bounds().max_screen_lines as u64 {
        return Err(Error::validation("Invalid deferral report page size."));
    }
    let rec = cx.env().records(model)?;
    let count = rec.search_count(cx.tx(), domain, None).await?;
    let rows = rec
        .search_with(
            cx.tx(),
            domain,
            &SearchOptions::new()
                .order(order)
                .offset(pg.offset)
                .limit(pg.limit),
        )
        .await?;
    Ok((rows, count))
}

fn complete(
    mut lines: Vec<Line>,
    line: &LineId,
    report: &ReportDef,
    offset: u64,
    count: u64,
) -> Expansion {
    let end = offset.saturating_add(lines.len() as u64);
    if end < count {
        let mut more = Line::new(
            line.child(Segment::more()),
            "",
            LineKind::More,
            vec![ReportCell::empty(); report.columns.len()],
        );
        more.next_offset = Some(end);
        more.remaining = Some(count - end);
        lines.push(more);
    }
    Expansion::new(lines)
}

/// Authorize schedules by kind and resolve posted dates once per batch. Neither
/// the supplied parent ids nor the planned installment dates prove recognition.
async fn period_pages(
    cx: &mut ReportCx<'_>,
    report: &ReportDef,
    o: &Options,
    lines: &[LineId],
    pg: ExpandPage,
    cur: (i64, u32),
) -> Result<Vec<Expansion>> {
    if pg.limit == 0 || pg.limit > cx.bounds().max_screen_lines as u64 {
        return Err(Error::validation("Invalid deferral report page size."));
    }
    let mut ids = Vec::with_capacity(lines.len());
    let mut grouped = BTreeMap::<&str, Vec<i64>>::new();
    for line in lines {
        let Target::Schedule(kind, id) = locate(report, line)? else {
            return Err(inaccessible());
        };
        ids.push(id);
        grouped.entry(kind).or_default().push(id);
    }
    let entries = cx.env().records(ENTRY)?;
    let mut offsets = BTreeSet::new();
    for (kind, keys) in grouped {
        let selected = Domain::from_json(&json!([["id", "in", keys]]))?;
        let visible = selected & schedules(o, kind)?;
        if entries.search_count(cx.tx(), &visible, None).await? != keys.len() as u64 {
            return Err(inaccessible());
        }
        let reverse = reversed(cx, kind, &visible).await?;
        offsets.extend(entries.search(cx.tx(), &(visible & reverse)).await?.ids());
    }
    let periods = cx.env().records(PERIOD)?;
    let domain = Domain::from_json(&json!([["entry_id", "in", ids]]))?;
    let pages = super::partner_ledger::group_pages(
        cx,
        periods.clone(),
        &domain,
        ("entry_id", &ids),
        "date, sequence, id",
        pg,
        &["id", "date", "sequence", "amount"],
    )
    .await?;
    let mut selected = Vec::new();
    for row in pages.iter().flat_map(|page| &page.rows) {
        let Value::Int(id) = row.dict().ok_or_else(inaccessible)?.get("id")? else {
            return Err(inaccessible());
        };
        selected.push(id);
    }
    let on_page = Domain::from_json(&json!([["id", "in", selected]]))?;
    let recognized: BTreeSet<_> = periods
        .search(cx.tx(), &(on_page & recognized_period(o)?))
        .await?
        .ids()
        .into_iter()
        .collect();
    let mut result = Vec::with_capacity(lines.len());
    for ((line, id), page) in lines.iter().zip(ids).zip(pages) {
        let is_reversed = offsets.contains(&id);
        let mut out = Vec::with_capacity(page.rows.len());
        for row in page.rows {
            let row = row.dict().ok_or_else(inaccessible)?;
            let (Value::Int(pid), Value::Date(date), Value::Int(seq), Value::Decimal(total)) = (
                row.get("id")?,
                row.get("date")?,
                row.get("sequence")?,
                row.get("amount")?,
            ) else {
                return Err(Error::internal("Incomplete recognition period."));
            };
            let total = if is_reversed { -total } else { total };
            let recognized = recognized.contains(&pid);
            let mut l = Line::new(
                line.child(Segment::group("period_id", PERIOD, &pid.to_string())),
                format!("Period {seq} · Due {date}"),
                LineKind::Detail,
                cells(
                    report,
                    cur,
                    total,
                    if recognized { total } else { Decimal::ZERO },
                ),
            );
            if recognized {
                l.caret = vec!["entry"];
            }
            out.push(l);
        }
        result.push(complete(out, line, report, pg.offset, page.count));
    }
    Ok(result)
}

impl ReportProvider for Deferrals {
    fn spec(&self) -> &ProviderSpec {
        &SPEC
    }
    fn init_options<'a>(
        &'a self,
        _: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        o: &'a mut Options,
        _: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if o.companies.len() != 1
                || o.column_groups.len() != 1
                || o.order.is_some()
                || !o.provider.is_empty()
            {
                return Err(Error::validation(
                    "Deferral Balances requires one company and one as-of date, in schedule order.",
                ));
            }
            if report.columns.iter().any(|c| {
                c.kind != CellKind::Monetary
                    || !matches!(c.label.as_str(), "total" | "recognized" | "remaining")
            }) {
                return Err(Error::validation("Invalid Deferral Balances column."));
            }
            Ok(())
        })
    }
    fn lines<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        o: &'a Options,
    ) -> BoxFuture<'a, Result<Expansion>> {
        Box::pin(async move {
            let cur = company_currency(cx, o.companies[0]).await?;
            let mut lines = Vec::new();
            let root = LineId::root(report.id);
            for (kind, label) in KINDS {
                let visible = schedules(o, kind)?;
                let reverse = reversed(cx, kind, &visible).await?;
                let regular = subtotal(cx, o, visible.clone() & !reverse.clone()).await?;
                let offsets = subtotal(cx, o, visible & reverse).await?;
                if regular.is_none() && offsets.is_none() {
                    continue;
                }
                let (basis, posted) = regular.unwrap_or_default();
                let (contra_basis, contra_posted) = offsets.unwrap_or_default();
                let mut l = Line::new(
                    root.child(Segment::group("entry_kind", ENTRY, kind)),
                    label,
                    LineKind::Group,
                    cells(report, cur, basis - contra_basis, posted - contra_posted),
                );
                l.unfoldable = true;
                lines.push(l);
            }
            Ok(Expansion::new(lines))
        })
    }
    fn expand<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        o: &'a Options,
        line: &'a LineId,
        pg: ExpandPage,
    ) -> BoxFuture<'a, Result<Expansion>> {
        Box::pin(async move {
            let target = locate(report, line)?;
            let cur = company_currency(cx, o.companies[0]).await?;
            let offset = pg.offset;
            let mut out = Vec::new();
            let count = match target {
                Target::Type(kind) => {
                    let (entries, count) =
                        page(cx, ENTRY, &schedules(o, kind)?, "name, id", pg).await?;
                    let mut recognized = BTreeMap::new();
                    let mut offsets = BTreeSet::new();
                    if !entries.is_empty() {
                        let ids = entries.ids();
                        let page_domain = Domain::from_json(&json!([["id", "in", ids]]))?;
                        let reverse = reversed(cx, kind, &page_domain).await?;
                        offsets.extend(
                            cx.env()
                                .records(ENTRY)?
                                .search(cx.tx(), &(page_domain & reverse))
                                .await?
                                .ids(),
                        );
                        let scope = Domain::from_json(&json!([["entry_id", "in", ids]]))?
                            & recognized_period(o)?;
                        let sums = cx
                            .env()
                            .records(PERIOD)?
                            ._read_group(
                                cx.tx(),
                                ReadGroup::new(scope)
                                    .groupby(["entry_id"])
                                    .aggregates(["amount:sum"]),
                            )
                            .await?;
                        for row in sums.rows() {
                            let id = row
                                .first()
                                .and_then(GroupValue::record_id)
                                .ok_or_else(|| {
                                    Error::internal("Missing deferral schedule on a period.")
                                })?
                                .get();
                            recognized.insert(id, amount(row.get(1))?);
                        }
                    }
                    for row in entries
                        .read_rows(cx.tx(), &["id", "name", "total_amount"], Load::Raw)
                        .await?
                        .iter()
                    {
                        let (Value::Int(id), Value::Str(name), Value::Decimal(total)) =
                            (row.get("id")?, row.get("name")?, row.get("total_amount")?)
                        else {
                            return Err(Error::internal("Incomplete deferral schedule."));
                        };
                        let recognized = recognized.get(&id).copied().unwrap_or(Decimal::ZERO);
                        let (total, recognized) = if offsets.contains(&id) {
                            (-total, -recognized)
                        } else {
                            (total, recognized)
                        };
                        let mut l = Line::new(
                            line.child(Segment::group("entry_id", ENTRY, &id.to_string())),
                            name.as_ref(),
                            LineKind::Detail,
                            cells(report, cur, total, recognized),
                        );
                        l.unfoldable = true;
                        l.caret = vec!["schedule", "entries"];
                        out.push(l);
                    }
                    count
                }
                Target::Schedule(_, _) => {
                    return period_pages(cx, report, o, std::slice::from_ref(line), pg, cur)
                        .await?
                        .pop()
                        .ok_or_else(inaccessible);
                }
                Target::Period(..) => return Err(inaccessible()),
            };
            Ok(complete(out, line, report, offset, count))
        })
    }
    fn expand_many<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        o: &'a Options,
        lines: &'a [LineId],
        pg: ExpandPage,
    ) -> BoxFuture<'a, Result<Option<Vec<Expansion>>>> {
        Box::pin(async move {
            if !lines
                .iter()
                .all(|line| matches!(locate(report, line), Ok(Target::Schedule(..))))
            {
                return Ok(None);
            }
            let cur = company_currency(cx, o.companies[0]).await?;
            period_pages(cx, report, o, lines, pg, cur).await.map(Some)
        })
    }
    fn drill<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        o: &'a Options,
        line: &'a LineId,
        target: &'a DrillTarget,
    ) -> BoxFuture<'a, Result<Json>> {
        Box::pin(async move {
            let t = locate(report, line)?;
            let (kind, id, period) = match t {
                Target::Schedule(k, id) => (k, id, None),
                Target::Period(k, id, p) => (k, id, Some(p)),
                Target::Type(_) => return Err(inaccessible()),
            };
            let entry = schedule(cx, o, kind, id).await?;
            let DrillTarget::Item(item) = target else {
                return Err(inaccessible());
            };
            if period.is_none() && item == "schedule" {
                return Ok(
                    json!({"type":"ir.actions.act_window","name":"Deferral Schedule","res_model":ENTRY,"res_id":id,"views":[[false,"form"]],"target":"current"}),
                );
            }
            let mut scope = Domain::field("entry_id")?.eq(id) & recognized_period(o)?;
            match (period, item.as_str()) {
                (Some(p), "entry") => scope = scope & Domain::field("id")?.eq(p),
                (None, "entries") => {}
                _ => return Err(inaccessible()),
            }
            let periods = cx.env().records(PERIOD)?.search(cx.tx(), &scope).await?;
            let mut ids = Vec::new();
            for r in periods
                .read_rows(cx.tx(), &["move_id"], Load::Raw)
                .await?
                .iter()
            {
                if let Value::Int(id) = r.get("move_id")? {
                    ids.push(id);
                }
            }
            if period.is_none()
                && let Cell::Id(opening) = entry.cell(cx.tx(), "deferral_move_id").await?
            {
                ids.push(opening);
            }
            let visible = cx
                .env()
                .records(MOVE)?
                .search(
                    cx.tx(),
                    &(Domain::from_json(&json!([["id", "in", ids]]))? & posted_move(o)?),
                )
                .await?;
            let visible_ids = visible.ids();
            if period.is_some() {
                let [entry_id] = visible_ids.as_slice() else {
                    return Err(inaccessible());
                };
                return Ok(
                    json!({"type":"ir.actions.act_window","name":"Recognition Entry","res_model":MOVE,"res_id":entry_id,"views":[[false,"form"]],"target":"current"}),
                );
            }
            Ok(
                json!({"type":"ir.actions.act_window","name":"Deferral Journal Entries","res_model":MOVE,"domain":[["id","in",visible_ids]],"views":[[false,"list"],[false,"form"]],"target":"current"}),
            )
        })
    }
}
erp_addon_reporting::provider_declarations!(Deferrals);
