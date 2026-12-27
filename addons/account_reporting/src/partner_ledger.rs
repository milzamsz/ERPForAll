// SPDX-License-Identifier: MIT OR Apache-2.0
//! Partner Ledger dynamic report provider (`account_reporting.partner_ledger`):
//! partner -> chronological journal items with running balance, locale dates, overdue due-date
//! highlighting, caret actions (`journal_items`, `partner`, `entry`), engine `totals_below`,
//! and caller-scoped historical unreconciled cutoff admission.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_account::ledger::code::codes_by_account;
use erp_addon_reporting::{
    definition::ReportDef,
    line::{
        Cell as ReportCell, DrillTarget, ExpandPage, Expansion, Line, LineId, LineKind, Segment,
        SegmentKind,
    },
    options::Options,
    provider::{ProviderSpec, ReportCx, ReportProvider},
};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{BoxFuture, FieldOp, Load, Operation, SearchOptions, StreamOptions};

pub(crate) struct PartnerLedger;
const SPEC: ProviderSpec = ProviderSpec::new("account_reporting.partner_ledger", 2);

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

fn num(value: Option<&GroupValue>) -> Result<Decimal> {
    match value {
        None | Some(GroupValue::Null | GroupValue::False) => Ok(Decimal::ZERO),
        Some(GroupValue::Decimal(n)) => Ok(*n),
        Some(GroupValue::Int(n)) => Ok(Decimal::from(*n)),
        Some(other) => Err(Error::internal(format!(
            "Partner Ledger amount is not exact decimal: {other:?}"
        ))),
    }
}

fn get(row: &Value, field: &str) -> Result<Value> {
    row.dict()
        .ok_or_else(|| Error::internal("Partner Ledger row is not a batch handle."))?
        .get(field)
}

fn int_field(row: &Value, field: &str) -> Result<i64> {
    match get(row, field)? {
        Value::Int(n) => Ok(n),
        other => Err(Error::internal(format!(
            "Partner Ledger {field} is not an integer: {other:?}"
        ))),
    }
}

fn opt_int_field(row: &Value, field: &str) -> Result<Option<i64>> {
    match get(row, field)? {
        Value::Int(n) if n > 0 => Ok(Some(n)),
        Value::False | Value::Int(_) => Ok(None),
        other => Err(Error::internal(format!(
            "Partner Ledger {field} is not an optional id: {other:?}"
        ))),
    }
}

fn dec_field(row: &Value, field: &str) -> Result<Decimal> {
    match get(row, field)? {
        Value::Decimal(n) => Ok(n),
        Value::Int(n) => Ok(Decimal::from(n)),
        Value::False => Ok(Decimal::ZERO),
        other => Err(Error::internal(format!(
            "Partner Ledger {field} is not decimal: {other:?}"
        ))),
    }
}

fn text_field(row: &Value, field: &str) -> Result<String> {
    match get(row, field)? {
        Value::Str(s) => Ok(s.to_string()),
        Value::False => Ok(String::new()),
        other => Err(Error::internal(format!(
            "Partner Ledger {field} is not text: {other:?}"
        ))),
    }
}

fn opt_date_field(row: &Value, field: &str) -> Result<Option<Date>> {
    match get(row, field)? {
        Value::Date(d) => Ok(Some(d)),
        Value::False => Ok(None),
        other => Err(Error::internal(format!(
            "Partner Ledger {field} is not a date: {other:?}"
        ))),
    }
}

fn require_scope(options: &Options) -> Result<(i64, Date, Date)> {
    let [company] = options.companies.as_slice() else {
        return Err(invalid("Select one company for Partner Ledger."));
    };
    if options.column_groups.len() != 1 {
        return Err(invalid("Use a single period for Partner Ledger."));
    }
    let from = options
        .period
        .from
        .ok_or_else(|| invalid("Partner Ledger requires a date range."))?;
    Ok((*company, from, options.period.to))
}

/// Resolves the caller-scoped base domain (`account.move.line` up through `period.to`),
/// enforcing historical reconciliation admission when `provider.unreconciled = true`.
///
/// With `partner`, the scope is that partner's items from the start, so unfolding or drilling one partner does not
/// establish residuals for the whole company again.
async fn eligible_base(
    cx: &mut ReportCx<'_>,
    options: &Options,
    partner: Option<i64>,
) -> Result<Domain> {
    let (company, _from, cutoff) = require_scope(options)?;
    let mut base = cond(json!([
        ["company_id", "=", company],
        ["parent_state", "=", "posted"],
        ["bill_commercial_only", "!=", true],
        ["date", "<=", day(cutoff)],
        ["journal_id.journal_group_id", "=", false],
        [
            "account_id.account_type",
            "in",
            ["asset_receivable", "liability_payable"]
        ]
    ]))?;
    if let Some(partner) = partner {
        base = partner_domain(base, partner)?;
    }
    if options.provider.get("unreconciled").and_then(Json::as_bool) != Some(true) {
        return Ok(base);
    }
    let open = historical_residuals(cx, company, cutoff, &base).await?;
    Ok(base & cond(json!([["id", "in", open.into_keys().collect::<Vec<_>>()]]))?)
}

/// Signed, nonzero company-currency balances at the cutoff. Only caller-visible posted
/// statutory items in the supplied company and through the cutoff are eligible.
pub(super) async fn historical_residuals(
    cx: &mut ReportCx<'_>,
    company: i64,
    cutoff: Date,
    base: &Domain,
) -> Result<BTreeMap<i64, Decimal>> {
    let marker = cx
        .tx()
        .query(
            "SELECT safe_from FROM account_reconcile_coverage WHERE name='partial_matches'",
            &[],
        )
        .await?;
    let [row] = marker.as_slice() else {
        return Err(invalid(
            "Reconciliation history coverage has not been established.",
        ));
    };
    let floor: Option<Date> = row
        .try_get(0)
        .map_err(|e| Error::db(format!("Reading historical coverage: {e}")))?;
    if let Some(floor) = floor.filter(|start| cutoff < *start) {
        let (y, m, d) = floor.ymd();
        return Err(invalid(format!(
            "Reconciliation history is available from {y:04}-{m:02}-{d:02}."
        )));
    }
    let env = cx.env().clone();
    for field in [
        "amount_residual",
        "balance",
        "company_id",
        "currency_id",
        "account_id",
        "partner_id",
        "date",
    ] {
        if !cx
            .tx()
            .has_field_access(&env, "account.move.line", field, FieldOp::Read)
            .await?
        {
            return Err(Error::access(
                "Reading historical residuals requires access to journal item reconciliation fields.",
            ));
        }
    }
    let limit = cx.bounds().max_filter_source_rows;
    let ids = env
        .records("account.move.line")?
        .search_with(cx.tx(), base, &SearchOptions::new().limit(limit as u64 + 1))
        .await?
        .ids();
    if ids.len() > limit {
        return Err(invalid(
            "The journal items exceed reporting.max_filter_source_rows. Choose an earlier cutoff or ask your administrator to review the limit.",
        ));
    }
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = cx
        .tx()
        .query(
            include_str!("partner_ledger_residual.sql"),
            &[&ids, &company, &cutoff],
        )
        .await?;
    if rows.len() != ids.len() {
        return Err(invalid(
            "The journal item scope changed. Refresh the report.",
        ));
    }
    let mut residuals = BTreeMap::new();
    for row in rows {
        let valid: bool = row
            .try_get(1)
            .map_err(|e| Error::db(format!("Reading reconciliation evidence: {e}")))?;
        if !valid {
            return Err(invalid(
                "Historical residuals cannot be established for this cutoff. Check currency, dated matching evidence, and overlapping re-matches.",
            ));
        }
        let residual: Decimal = row
            .try_get(2)
            .map_err(|e| Error::db(format!("Reading historical residual: {e}")))?;
        if !residual.is_zero() {
            let id = row
                .try_get(0)
                .map_err(|e| Error::db(format!("Reading historical journal item: {e}")))?;
            residuals.insert(id, residual);
        }
    }
    Ok(residuals)
}

/// The partner of a group row: an item without a partner belongs to the "no partner" group (0); any other key
/// that is not a record is a broken answer, never silently that group.
fn partner_key(value: Option<&GroupValue>) -> Result<i64> {
    match value {
        // The empty relational group (items without a partner) arrives as an empty record set.
        Some(GroupValue::Records(records)) if records.is_empty() => Ok(0),
        Some(key) => key
            .record_id()
            .map(|id| id.get())
            .ok_or_else(|| Error::internal("Partner Ledger partner group is not a record.")),
        None => Err(Error::internal(
            "Partner Ledger group row has no partner key.",
        )),
    }
}

fn partner_domain(base: Domain, partner_id: i64) -> Result<Domain> {
    if partner_id > 0 {
        Ok(base & cond(json!([["partner_id", "=", partner_id]]))?)
    } else {
        Ok(base & cond(json!([["partner_id", "=", false]]))?)
    }
}

/// Select a set of partners, treating items without a partner as their own group.
pub(super) fn partner_filter(partners: &[i64]) -> Result<Domain> {
    let ids: Vec<_> = partners.iter().copied().filter(|id| *id > 0).collect();
    let selected = cond(json!([["partner_id", "in", ids]]))?;
    if partners.contains(&0) {
        Ok(selected | cond(json!([["partner_id", "=", false]]))?)
    } else {
        Ok(selected)
    }
}

#[derive(Default)]
pub(super) struct ItemPage {
    pub(super) count: u64,
    pub(super) rows: Vec<Value>,
}

/// One detail page per selected ledger group, in the order of `keys`. The caller
/// restricts the domain to those keys. For multiple groups, count and page a
/// narrow ORM cursor, then read only the selected rows with the same caller.
pub(super) async fn item_pages(
    cx: &mut ReportCx<'_>,
    domain: &Domain,
    group: &str,
    keys: &[i64],
    order: &str,
    page: ExpandPage,
    fields: &[&str],
) -> Result<Vec<ItemPage>> {
    group_pages(
        cx,
        cx.env().records("account.move.line")?,
        domain,
        (group, keys),
        order,
        page,
        fields,
    )
    .await
}

/// Stream the narrow id/group projection, then materialize only the selected pages.
pub(super) async fn group_pages(
    cx: &mut ReportCx<'_>,
    records: Records,
    domain: &Domain,
    (group, keys): (&str, &[i64]),
    order: &str,
    page: ExpandPage,
    fields: &[&str],
) -> Result<Vec<ItemPage>> {
    if keys.len() == 1 {
        let count = records.search_count(cx.tx(), domain, None).await?;
        let found = records
            .search_with(
                cx.tx(),
                domain,
                &SearchOptions::new()
                    .order(order)
                    .offset(page.offset)
                    .limit(page.limit),
            )
            .await?;
        let rows = found.read_rows(cx.tx(), fields, Load::Raw).await?;
        return Ok(vec![ItemPage {
            count,
            rows: rows.iter().map(Value::Row).collect(),
        }]);
    }
    let indices: BTreeMap<_, _> = keys
        .iter()
        .copied()
        .enumerate()
        .map(|(i, key)| (key, i))
        .collect();
    let mut pages: Vec<ItemPage> = keys.iter().map(|_| ItemPage::default()).collect();
    let mut cursor = records
        .stream(
            cx.tx(),
            domain,
            &["id", group],
            &StreamOptions::new().order(order).load(Load::Raw),
        )
        .await?;
    let mut selected = Vec::new();
    let end = page.offset.saturating_add(page.limit);
    while let Some(rows) = cursor.next(cx.tx()).await? {
        for row in rows.iter().map(Value::Row) {
            let key = opt_int_field(&row, group)?.unwrap_or(0);
            let index = *indices
                .get(&key)
                .ok_or_else(|| Error::internal("Unexpected report group."))?;
            let count = &mut pages[index].count;
            if (page.offset..end).contains(count) {
                selected.push((int_field(&row, "id")?, index));
            }
            *count += 1;
        }
    }
    let mut fields = fields.to_vec();
    if !fields.contains(&group) {
        fields.push(group);
    }
    let rows = records
        .browse(selected.iter().map(|(id, _)| *id))?
        .read_rows(cx.tx(), &fields, Load::Raw)
        .await?;
    let changed = || invalid("The report scope changed. Refresh the report.");
    if rows.len() != selected.len() {
        return Err(changed());
    }
    for (row, (id, index)) in rows.iter().map(Value::Row).zip(selected) {
        if int_field(&row, "id")? != id || opt_int_field(&row, group)?.unwrap_or(0) != keys[index] {
            return Err(changed());
        }
        pages[index].rows.push(row);
    }
    Ok(pages)
}

struct CurrencyCtx {
    currency: i64,
    scale: u32,
    root_company: i64,
}

async fn load_currency_ctx(cx: &mut ReportCx<'_>, company: i64) -> Result<CurrencyCtx> {
    let env = cx.env().clone();
    let comp_rows = env
        .records("res.company")?
        .browse([company])?
        .read_rows(cx.tx(), &["currency_id", "root_id"], Load::Raw)
        .await?;
    let comp = comp_rows
        .iter()
        .next()
        .map(Value::Row)
        .ok_or_else(|| invalid("The selected Partner Ledger company is not visible."))?;
    let currency = int_field(&comp, "currency_id")?;
    let root_company = opt_int_field(&comp, "root_id")?.unwrap_or(company);
    let cur_rows = env
        .records("res.currency")?
        .browse([currency])?
        .read_rows(cx.tx(), &["decimal_places"], Load::Raw)
        .await?;
    let cur = cur_rows
        .iter()
        .next()
        .map(Value::Row)
        .ok_or_else(|| invalid("The Partner Ledger currency is not visible."))?;
    let scale = u32::try_from(int_field(&cur, "decimal_places")?)
        .map_err(|_| invalid("The Partner Ledger currency precision is invalid."))?;
    Ok(CurrencyCtx {
        currency,
        scale,
        root_company,
    })
}

struct RowData<'a> {
    journal: &'a str,
    account: &'a str,
    date: Option<Date>,
    due_date: Option<Date>,
    due_danger: bool,
    matching: &'a str,
    opening: Option<Decimal>,
    debit: Option<Decimal>,
    credit: Option<Decimal>,
    balance: Option<Decimal>,
    drillable: bool,
}

fn build_cells(report: &ReportDef, ctx: &CurrencyCtx, row: &RowData<'_>) -> Vec<ReportCell> {
    report
        .columns
        .iter()
        .map(|col| {
            let cell = match col.label.as_str() {
                "journal" => {
                    if row.journal.is_empty() {
                        ReportCell::empty()
                    } else {
                        ReportCell::text(row.journal)
                    }
                }
                "account" => {
                    if row.account.is_empty() {
                        ReportCell::empty()
                    } else {
                        ReportCell::text(row.account)
                    }
                }
                "date" => row.date.map_or_else(ReportCell::empty, ReportCell::date),
                "due_date" => row.due_date.map_or_else(ReportCell::empty, |d| {
                    ReportCell::date(d).with_danger(row.due_danger)
                }),
                "matching" => {
                    if row.matching.is_empty() {
                        ReportCell::empty()
                    } else {
                        ReportCell::text(row.matching)
                    }
                }
                "opening" => ReportCell::monetary(row.opening, ctx.scale, Some(ctx.currency))
                    .with_drillable(row.drillable),
                "debit" => ReportCell::monetary(row.debit, ctx.scale, Some(ctx.currency))
                    .with_drillable(row.drillable),
                "credit" => ReportCell::monetary(row.credit, ctx.scale, Some(ctx.currency))
                    .with_drillable(row.drillable),
                "balance" | "closing" => {
                    ReportCell::monetary(row.balance, ctx.scale, Some(ctx.currency))
                        .with_drillable(row.drillable)
                }
                _ => ReportCell::empty(),
            };
            if col.blank_if_zero {
                cell.blank_if_zero()
            } else {
                cell
            }
        })
        .collect()
}

#[derive(Clone, Copy)]
enum Located {
    Partner(i64),
    Initial(i64),
    Item(i64, i64),
}

fn locate(report: &ReportDef, id: &LineId) -> Result<Located> {
    if id.report() != report.id {
        return Err(invalid("This line is not part of this Partner Ledger."));
    }
    let segs = id.segments();
    let bad = || invalid("This is not a Partner Ledger line.");
    let Some(partner_seg) = segs.get(1) else {
        return Err(bad());
    };
    if !matches!(partner_seg.kind(), SegmentKind::Group(f) if f == "partner_id")
        || partner_seg.model() != "res.partner"
    {
        return Err(bad());
    }
    let pid: i64 = partner_seg.value().parse().map_err(|_| bad())?;
    if pid < 0 {
        return Err(bad());
    }
    if segs.len() == 2 {
        return Ok(Located::Partner(pid));
    }
    if segs.len() != 3 {
        return Err(bad());
    }
    let child = &segs[2];
    match child.kind() {
        SegmentKind::Line(code) if code == "INITIAL" => Ok(Located::Initial(pid)),
        SegmentKind::Group(f) if f == "id" && child.model() == "account.move.line" => {
            let item_id: i64 = child.value().parse().map_err(|_| bad())?;
            if item_id <= 0 {
                return Err(bad());
            }
            Ok(Located::Item(pid, item_id))
        }
        _ => Err(bad()),
    }
}

async fn sum_balance(cx: &mut ReportCx<'_>, domain: Domain) -> Result<Decimal> {
    let groups = cx
        .env()
        .records("account.move.line")?
        ._read_group(cx.tx(), ReadGroup::new(domain).aggregates(["balance:sum"]))
        .await?;
    num(groups.column(0).first())
}

async fn top_lines(
    cx: &mut ReportCx<'_>,
    report: &ReportDef,
    options: &Options,
) -> Result<Expansion> {
    let (company, from, _to) = require_scope(options)?;
    let ctx = load_currency_ctx(cx, company).await?;
    let base = eligible_base(cx, options, None).await?;
    let period = base.clone() & cond(json!([["date", ">=", day(from)]]))?;
    let env = cx.env().clone();
    let records = env.records("account.move.line")?;

    let closing_groups = records
        ._read_group(
            cx.tx(),
            ReadGroup::new(base)
                .groupby(["partner_id"])
                .aggregates(["balance:sum"]),
        )
        .await?;
    if closing_groups.is_empty() {
        return Ok(Expansion::new(Vec::new()));
    }
    let period_groups = records
        ._read_group(
            cx.tx(),
            ReadGroup::new(period)
                .groupby(["partner_id"])
                .aggregates(["debit:sum", "credit:sum"]),
        )
        .await?;

    let mut closing_by_partner: BTreeMap<i64, Decimal> = BTreeMap::new();
    for row in closing_groups.rows() {
        let pid = partner_key(row.first())?;
        closing_by_partner.insert(pid, num(row.get(1))?);
    }
    let mut period_by_partner: BTreeMap<i64, [Decimal; 2]> = BTreeMap::new();
    for row in period_groups.rows() {
        let pid = partner_key(row.first())?;
        period_by_partner.insert(pid, [num(row.get(1))?, num(row.get(2))?]);
    }

    let real_ids: Vec<i64> = closing_by_partner
        .keys()
        .copied()
        .filter(|&id| id > 0)
        .collect();
    let mut names: BTreeMap<i64, String> = BTreeMap::new();
    if !real_ids.is_empty() {
        let found = env
            .records("res.partner")?
            .browse(real_ids.iter().copied())?
            .filtered_access(cx.tx(), Operation::Read)
            .await?
            .read_rows(cx.tx(), &["id", "display_name", "name"], Load::Raw)
            .await?;
        for row in found.iter().map(Value::Row) {
            let pid = int_field(&row, "id")?;
            let dn = text_field(&row, "display_name")?;
            let n = if dn.is_empty() {
                text_field(&row, "name")?
            } else {
                dn
            };
            names.insert(pid, n);
        }
    }

    let mut ordered: Vec<(bool, String, i64, Decimal, Decimal, Decimal, Decimal)> = Vec::new();
    let mut grand_opening = Decimal::ZERO;
    let mut grand_debit = Decimal::ZERO;
    let mut grand_credit = Decimal::ZERO;
    let mut grand_closing = Decimal::ZERO;

    for (pid, closing) in closing_by_partner {
        let [debit, credit] = period_by_partner
            .get(&pid)
            .copied()
            .unwrap_or([Decimal::ZERO; 2]);
        let opening = closing - (debit - credit);
        let is_unknown = pid == 0;
        let label = if is_unknown {
            "Unknown Partner".to_owned()
        } else {
            names
                .get(&pid)
                .cloned()
                .unwrap_or_else(|| "Restricted partner".to_owned())
        };
        grand_opening += opening;
        grand_debit += debit;
        grand_credit += credit;
        grand_closing += closing;
        ordered.push((is_unknown, label, pid, opening, debit, credit, closing));
    }
    ordered.sort_by(|a, b| {
        a.0.cmp(&b.0)
            .then_with(|| a.1.to_lowercase().cmp(&b.1.to_lowercase()))
            .then_with(|| a.2.cmp(&b.2))
    });

    let root = LineId::root(report.id);
    let mut lines = Vec::with_capacity(ordered.len() + 1);
    for (_, label, pid, opening, debit, credit, closing) in ordered {
        let line_id = root.child(Segment::group(
            "partner_id",
            "res.partner",
            &pid.to_string(),
        ));
        let mut line = Line::new(
            line_id,
            label,
            LineKind::Group,
            build_cells(
                report,
                &ctx,
                &RowData {
                    journal: "",
                    account: "",
                    date: None,
                    due_date: None,
                    due_danger: false,
                    matching: "",
                    opening: Some(opening),
                    debit: Some(debit),
                    credit: Some(credit),
                    balance: Some(closing),
                    drillable: true,
                },
            ),
        );
        line.unfoldable = true;
        line.caret = if names.contains_key(&pid) {
            vec!["journal_items", "partner"]
        } else {
            vec!["journal_items"]
        };
        lines.push(line);
    }

    lines.push(Line::new(
        root.child(Segment::total()),
        "Total Partner Ledger",
        LineKind::Total,
        build_cells(
            report,
            &ctx,
            &RowData {
                journal: "",
                account: "",
                date: None,
                due_date: None,
                due_danger: false,
                matching: "",
                opening: Some(grand_opening),
                debit: Some(grand_debit),
                credit: Some(grand_credit),
                balance: Some(grand_closing),
                drillable: false,
            },
        ),
    ));

    Ok(Expansion::new(lines))
}

async fn expand_partners(
    cx: &mut ReportCx<'_>,
    report: &ReportDef,
    options: &Options,
    ids: &[LineId],
    page: ExpandPage,
) -> Result<Vec<Expansion>> {
    let partners = ids
        .iter()
        .map(|id| match locate(report, id)? {
            Located::Partner(pid) => Ok(pid),
            _ => Err(invalid("This Partner Ledger line has no children.")),
        })
        .collect::<Result<Vec<_>>>()?;
    let (company, from, _to) = require_scope(options)?;
    // The same page bound as the General Ledger: a client cannot ask for an offset past what a screen may hold.
    page.offset
        .checked_add(page.limit)
        .filter(|end| *end <= cx.bounds().max_screen_lines as u64)
        .ok_or_else(|| {
            invalid("Partner Ledger paging exceeds reporting.max_screen_lines; narrow the scope.")
        })?;
    let today = cx.env().context_today()?;
    let ctx = load_currency_ctx(cx, company).await?;
    let env = cx.env().clone();
    let base = match partners.as_slice() {
        [pid] => eligible_base(cx, options, Some(*pid)).await?,
        _ => eligible_base(cx, options, None).await? & partner_filter(&partners)?,
    };
    let opening_domain = base.clone() & cond(json!([["date", "<", day(from)]]))?;
    let period_domain = base.clone() & cond(json!([["date", ">=", day(from)]]))?;
    let mut openings = BTreeMap::new();
    if page.offset == 0 {
        let groups = env
            .records("account.move.line")?
            ._read_group(
                cx.tx(),
                ReadGroup::new(opening_domain)
                    .groupby(["partner_id"])
                    .aggregates(["balance:sum"]),
            )
            .await?;
        for row in groups.rows() {
            openings.insert(partner_key(row.first())?, num(row.get(1))?);
        }
    }
    let pages = item_pages(
        cx,
        &period_domain,
        "partner_id",
        &partners,
        "date, id",
        page,
        &[
            "id",
            "move_name",
            "name",
            "journal_id",
            "account_id",
            "date",
            "date_maturity",
            "matching_number",
            "full_reconcile_id",
            "debit",
            "credit",
            "balance",
        ],
    )
    .await?;

    let mut journal_ids = BTreeSet::new();
    let mut account_ids = BTreeSet::new();
    for row in pages.iter().flat_map(|items| &items.rows) {
        if let Some(jid) = opt_int_field(row, "journal_id")? {
            journal_ids.insert(jid);
        }
        if let Some(aid) = opt_int_field(row, "account_id")? {
            account_ids.insert(aid);
        }
    }

    let mut journal_codes: BTreeMap<i64, String> = BTreeMap::new();
    if !journal_ids.is_empty() {
        let jrows = env
            .records("account.journal")?
            .browse(journal_ids.iter().copied())?
            .read_rows(cx.tx(), &["id", "code"], Load::Raw)
            .await?;
        for r in jrows.iter().map(Value::Row) {
            journal_codes.insert(int_field(&r, "id")?, text_field(&r, "code")?);
        }
    }
    let account_id_vec: Vec<i64> = account_ids.into_iter().collect();
    let account_codes = codes_by_account(cx.tx(), &env, &account_id_vec, ctx.root_company).await?;

    let mut result = Vec::with_capacity(ids.len());
    for ((id, pid), ItemPage { count, rows }) in ids.iter().zip(partners).zip(pages) {
        let opening = openings.get(&pid).copied().unwrap_or_default();
        let mut lines = Vec::new();
        if page.offset == 0 && !opening.is_zero() {
            lines.push(Line::new(
                id.child(Segment::line("INITIAL")),
                "Initial balance",
                LineKind::Detail,
                build_cells(
                    report,
                    &ctx,
                    &RowData {
                        journal: "",
                        account: "",
                        date: None,
                        due_date: None,
                        due_danger: false,
                        matching: "",
                        opening: Some(opening),
                        debit: None,
                        credit: None,
                        balance: Some(opening),
                        drillable: true,
                    },
                ),
            ));
        }

        let mut running = match rows.first() {
            Some(first) if page.offset > 0 => {
                let first_date = opt_date_field(first, "date")?
                    .ok_or_else(|| Error::internal("Partner Ledger item has no date."))?;
                let first_id = int_field(first, "id")?;
                let before = partner_domain(base.clone(), pid)?
                    & cond(json!([
                        "|",
                        ["date", "<", day(first_date)],
                        "&",
                        ["date", "=", day(first_date)],
                        ["id", "<", first_id]
                    ]))?;
                sum_balance(cx, before).await?
            }
            _ => opening,
        };

        for row in rows {
            let item_id = int_field(&row, "id")?;
            let move_name = text_field(&row, "move_name")?;
            let desc = text_field(&row, "name")?;
            let label = if !move_name.is_empty() && move_name != "/" {
                move_name
            } else if !desc.is_empty() {
                desc
            } else {
                format!("Item #{item_id}")
            };
            let jcode = opt_int_field(&row, "journal_id")?
                .and_then(|jid| journal_codes.get(&jid))
                .map(String::as_str)
                .unwrap_or("");
            let acode = opt_int_field(&row, "account_id")?
                .and_then(|aid| account_codes.get(&aid))
                .map(String::as_str)
                .unwrap_or("");
            let item_date = opt_date_field(&row, "date")?;
            // The due date is shown as recorded: an item without one has none, and is never painted overdue.
            let due_date = opt_date_field(&row, "date_maturity")?;
            let matching = text_field(&row, "matching_number")?;
            let reconciled = opt_int_field(&row, "full_reconcile_id")?.is_some();
            let debit = dec_field(&row, "debit")?;
            let credit = dec_field(&row, "credit")?;
            let bal = dec_field(&row, "balance")?;
            running = running
                .checked_add(bal)
                .ok_or_else(|| invalid("Partner Ledger running balance is too large."))?;
            let due_danger = due_date.is_some_and(|d| d < today) && !reconciled && !bal.is_zero();

            let mut detail = Line::new(
                id.child(Segment::group(
                    "id",
                    "account.move.line",
                    &item_id.to_string(),
                )),
                label,
                LineKind::Detail,
                build_cells(
                    report,
                    &ctx,
                    &RowData {
                        journal: jcode,
                        account: acode,
                        date: item_date,
                        due_date,
                        due_danger,
                        matching: &matching,
                        opening: None,
                        debit: Some(debit),
                        credit: Some(credit),
                        balance: Some(running),
                        drillable: true,
                    },
                ),
            );
            detail.caret = vec!["entry"];
            lines.push(detail);
        }

        let end = page.offset.saturating_add(page.limit);
        if count > end {
            let mut more = Line::new(
                id.child(Segment::more()),
                "",
                LineKind::More,
                build_cells(
                    report,
                    &ctx,
                    &RowData {
                        journal: "",
                        account: "",
                        date: None,
                        due_date: None,
                        due_danger: false,
                        matching: "",
                        opening: None,
                        debit: None,
                        credit: None,
                        balance: None,
                        drillable: false,
                    },
                ),
            );
            more.remaining = Some(count - end);
            more.next_offset = Some(end);
            lines.push(more);
        }

        result.push(Expansion::new(lines));
    }
    Ok(result)
}

async fn drill_line(
    cx: &mut ReportCx<'_>,
    report: &ReportDef,
    options: &Options,
    id: &LineId,
    target: &DrillTarget,
) -> Result<Json> {
    let loc = locate(report, id)?;
    let (_company, from, _to) = require_scope(options)?;
    let (Located::Partner(scope) | Located::Initial(scope) | Located::Item(scope, _)) = loc;
    let base = eligible_base(cx, options, Some(scope)).await?;
    let env = cx.env().clone();

    match (loc, target) {
        (Located::Partner(pid), DrillTarget::Item(item)) if item == "partner" && pid > 0 => {
            Ok(json!({
                "type": "ir.actions.act_window",
                "name": "Partner",
                "res_model": "res.partner",
                "res_id": pid,
                "target": "current",
                "views": [[false, "form"]],
            }))
        }
        (Located::Item(pid, item_id), DrillTarget::Item(item)) if item == "entry" => {
            let pdom = partner_domain(base, pid)? & cond(json!([["id", "=", item_id]]))?;
            let found = env
                .records("account.move.line")?
                .search(cx.tx(), &pdom)
                .await?;
            let rows = found.read_rows(cx.tx(), &["move_id"], Load::Raw).await?;
            let row = rows.iter().next().map(Value::Row).ok_or_else(|| {
                invalid("This journal item is not visible in the Partner Ledger scope.")
            })?;
            let move_id = int_field(&row, "move_id")?;
            Ok(json!({
                "type": "ir.actions.act_window",
                "name": "Journal Entry",
                "res_model": "account.move",
                "res_id": move_id,
                "target": "current",
                "views": [[false, "form"]],
            }))
        }
        (Located::Partner(pid), DrillTarget::Item(item)) if item == "journal_items" => {
            let domain = partner_domain(base, pid)?;
            Ok(json!({
                "type": "ir.actions.act_window",
                "name": report.name,
                "res_model": "account.move.line",
                "target": "current",
                "views": [[false, "list"], [false, "form"]],
                "domain": domain.to_json()?,
                "context": {},
            }))
        }
        (Located::Partner(pid), DrillTarget::Cell(col_idx)) => {
            let label = report
                .columns
                .get(*col_idx)
                .ok_or_else(|| invalid("Partner Ledger has no such column."))?
                .label
                .as_str();
            let pdom = partner_domain(base, pid)?;
            let domain = match label {
                "opening" => pdom & cond(json!([["date", "<", day(from)]]))?,
                "debit" | "credit" => pdom & cond(json!([["date", ">=", day(from)]]))?,
                "balance" | "closing" => pdom,
                _ => return Err(invalid("This Partner Ledger cell has no amount to drill.")),
            };
            Ok(json!({
                "type": "ir.actions.act_window",
                "name": report.name,
                "res_model": "account.move.line",
                "target": "current",
                "views": [[false, "list"], [false, "form"]],
                "domain": domain.to_json()?,
                "context": {},
            }))
        }
        (Located::Initial(pid), DrillTarget::Cell(_)) => {
            let domain = partner_domain(base, pid)? & cond(json!([["date", "<", day(from)]]))?;
            Ok(json!({
                "type": "ir.actions.act_window",
                "name": report.name,
                "res_model": "account.move.line",
                "target": "current",
                "views": [[false, "list"], [false, "form"]],
                "domain": domain.to_json()?,
                "context": {},
            }))
        }
        (Located::Item(pid, item_id), DrillTarget::Cell(col_idx)) => {
            let label = report
                .columns
                .get(*col_idx)
                .ok_or_else(|| invalid("Partner Ledger has no such column."))?
                .label
                .as_str();
            let pdom = partner_domain(base, pid)?;
            let item_dom = pdom.clone() & cond(json!([["id", "=", item_id]]))?;
            let found = env
                .records("account.move.line")?
                .search(cx.tx(), &item_dom)
                .await?;
            let rows = found.read_rows(cx.tx(), &["id", "date"], Load::Raw).await?;
            let row = rows.iter().next().map(Value::Row).ok_or_else(|| {
                invalid("This journal item is not visible in the Partner Ledger scope.")
            })?;
            let item_date = opt_date_field(&row, "date")?
                .ok_or_else(|| Error::internal("Partner Ledger item has no date."))?;
            let domain = match label {
                "balance" | "closing" => {
                    pdom & cond(json!([
                        "|",
                        ["date", "<", day(item_date)],
                        "&",
                        ["date", "=", day(item_date)],
                        ["id", "<=", item_id]
                    ]))?
                }
                _ => item_dom,
            };
            Ok(json!({
                "type": "ir.actions.act_window",
                "name": report.name,
                "res_model": "account.move.line",
                "target": "current",
                "views": [[false, "list"], [false, "form"]],
                "domain": domain.to_json()?,
                "context": {},
            }))
        }
        _ => Err(invalid("This Partner Ledger action is not supported.")),
    }
}

impl ReportProvider for PartnerLedger {
    fn spec(&self) -> &ProviderSpec {
        &SPEC
    }
    fn init_options<'a>(
        &'a self,
        _cx: &'a mut ReportCx<'_>,
        _report: &'a ReportDef,
        options: &'a mut Options,
        _strict: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            for (key, value) in &options.provider {
                if key != "unreconciled" || !value.is_boolean() {
                    return Err(invalid(format!(
                        "Invalid Partner Ledger option {key}. Use unreconciled with a boolean value."
                    )));
                }
            }
            options
                .provider
                .entry("unreconciled".to_owned())
                .or_insert(Json::Bool(false));
            Ok(())
        })
    }
    fn lines<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        options: &'a Options,
    ) -> BoxFuture<'a, Result<Expansion>> {
        Box::pin(top_lines(cx, report, options))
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
            expand_partners(cx, report, options, std::slice::from_ref(line), page)
                .await?
                .pop()
                .ok_or_else(|| Error::internal("Missing Partner Ledger page."))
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
            expand_partners(cx, report, options, lines, page)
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
        Box::pin(drill_line(cx, report, options, line, target))
    }
}

erp_addon_reporting::provider_declarations!(PartnerLedger);
