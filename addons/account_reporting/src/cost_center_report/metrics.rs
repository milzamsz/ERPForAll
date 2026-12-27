// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_addon_analytic::dimensions::{parse_distribution, split_currency};

const MAX_GROUPS: u64 = 32_768;
const PAGE: u64 = 512;
#[derive(Default)]
pub(super) struct Center {
    pub label: String,
    pub plan: i64,
    pub parent: Option<i64>,
    pub active: bool,
}
pub(super) type Catalog = BTreeMap<i64, Center>;

fn opt_id(row: &Value, field: &str) -> Result<Option<i64>> {
    match get(row, field)? {
        Value::Int(id) => Ok(Some(id)),
        Value::False => Ok(None),
        other => Err(Error::invariant(format!("Invalid {field} id: {other:?}"))),
    }
}
fn ids(row: &Value, field: &str) -> Result<Vec<i64>> {
    match get(row, field)? {
        Value::List(v) => v
            .iter()
            .map(|id| match id {
                Value::Int(v) => Ok(*v),
                _ => Err(invalid("Invalid budget dimension value.")),
            })
            .collect(),
        Value::False => Ok(vec![]),
        _ => Err(invalid("Invalid budget dimensions.")),
    }
}

pub(super) async fn catalog(cx: &mut ReportCx<'_>, company: i64) -> Result<Catalog> {
    let env = cx.env().with_context([("active_test", Value::Bool(false))]);
    let found = env
        .records("account.analytic.account")?
        .search_with(
            cx.tx(),
            &cond(json!([["company_id", "=", company]]))?,
            &SearchOptions::new()
                .active_test(false)
                .order("id")
                .limit(MAX_GROUPS + 1),
        )
        .await?;
    if found.len() as u64 > MAX_GROUPS {
        return Err(invalid(
            "Too many analytic values for this performance report.",
        ));
    }
    let rows = found
        .read_rows(
            cx.tx(),
            &["id", "name", "code", "parent_id", "plan_id", "active"],
            Load::Raw,
        )
        .await?;
    let mut out = Catalog::new();
    let mut plans = BTreeSet::new();
    for row in rows.iter().map(Value::Row) {
        let id = int_field(&row, "id")?;
        let plan = int_field(&row, "plan_id")?;
        let name = text_field(&row, "name")?;
        let code = text_field(&row, "code")?;
        let active = matches!(get(&row, "active")?, Value::Bool(true));
        out.insert(
            id,
            Center {
                label: if code.is_empty() {
                    name
                } else {
                    format!("{code} · {name}")
                },
                plan,
                parent: opt_id(&row, "parent_id")?,
                active,
            },
        );
        plans.insert(plan);
    }
    if !plans.is_empty() {
        let plan_rows = env
            .records("account.analytic.plan")?
            .browse(plans)?
            .read_rows(cx.tx(), &["id", "name"], Load::Raw)
            .await?;
        let mut names = BTreeMap::new();
        for r in plan_rows.iter().map(Value::Row) {
            names.insert(int_field(&r, "id")?, text_field(&r, "name")?);
        }
        for center in out.values_mut() {
            let plan = names
                .get(&center.plan)
                .ok_or_else(|| Error::access("A required analytic dimension is unavailable."))?;
            center.label = format!("{plan} · {}", center.label);
        }
    }
    Ok(out)
}

fn targets(catalog: &Catalog, values: &[i64]) -> Result<BTreeSet<i64>> {
    let mut all = BTreeSet::new();
    for id in values {
        let mut next = Some(*id);
        let mut seen = BTreeSet::new();
        while let Some(id) = next {
            if !seen.insert(id) {
                return Err(invalid("A cycle exists in the analytic value hierarchy."));
            }
            let Some(c) = catalog.get(&id) else {
                break;
            };
            all.insert(id);
            next = c
                .parent
                .filter(|p| catalog.get(p).is_some_and(|parent| parent.plan == c.plan));
        }
    }
    Ok(all)
}
/// Map each dimension value to the requested centers it rolls up to.
pub(super) fn detail_targets(
    catalog: &Catalog,
    centers: &[i64],
) -> Result<BTreeMap<i64, Vec<usize>>> {
    if centers.iter().any(|id| !catalog.contains_key(id)) {
        return Err(Error::access(
            "This analytic value is unavailable in this company.",
        ));
    }
    let positions: BTreeMap<_, _> = centers
        .iter()
        .copied()
        .enumerate()
        .map(|(i, id)| (id, i))
        .collect();
    let mut out = BTreeMap::new();
    for &id in catalog.keys() {
        let indices: Vec<_> = targets(catalog, &[id])?
            .into_iter()
            .filter_map(|center| positions.get(&center).copied())
            .collect();
        if !indices.is_empty() {
            out.insert(id, indices);
        }
    }
    Ok(out)
}

pub(super) fn descendants(catalog: &Catalog, center: i64) -> Result<Vec<i64>> {
    Ok(detail_targets(catalog, &[center])?.into_keys().collect())
}

pub(super) async fn item_targets(
    cx: &mut ReportCx<'_>,
    targets: &BTreeMap<i64, Vec<usize>>,
    ids: &[i64],
) -> Result<BTreeMap<i64, BTreeSet<usize>>> {
    let fields = ["line_id", "account_id"];
    let members = cx
        .env()
        .records("account.analytic.line.dimension")?
        .search_with(
            cx.tx(),
            &cond(json!([["line_id", "in", ids]]))?,
            &SearchOptions::new().order("id").fetch_fields(fields),
        )
        .await?;
    let rows = members.read_rows(cx.tx(), &fields, Load::Raw).await?;
    let mut by_item = BTreeMap::<i64, BTreeSet<usize>>::new();
    for row in rows.iter().map(Value::Row) {
        if let Some(indices) = targets.get(&int_field(&row, "account_id")?) {
            by_item
                .entry(int_field(&row, "line_id")?)
                .or_default()
                .extend(indices);
        }
    }
    Ok(by_item)
}

#[derive(Default)]
pub(super) struct Performance {
    pub by_account: BTreeMap<i64, CenterMetrics>,
    pub grand: CenterMetrics,
    pub commitments: BTreeMap<i64, BTreeSet<i64>>,
}
fn accumulate(m: &mut CenterMetrics, delta: CenterMetrics) -> Result<()> {
    fn add(a: Decimal, b: Decimal) -> Result<Decimal> {
        a.checked_add(b)
            .ok_or_else(|| Error::validation("The performance total exceeds monetary precision."))
    }
    m.primary = add(m.primary, delta.primary)?;
    m.secondary = add(m.secondary, delta.secondary)?;
    m.budget = add(m.budget, delta.budget)?;
    m.committed = add(m.committed, delta.committed)?;
    Ok(())
}
impl Performance {
    fn add(
        &mut self,
        catalog: &Catalog,
        values: &[i64],
        delta: CenterMetrics,
        commit: Option<i64>,
    ) -> Result<()> {
        let included = targets(catalog, values)?;
        if included.is_empty() {
            return Ok(());
        }
        accumulate(&mut self.grand, delta)?;
        for id in included {
            accumulate(self.by_account.entry(id).or_default(), delta)?;
            if let Some(item) = commit {
                self.commitments.entry(id).or_default().insert(item);
            }
        }
        Ok(())
    }
}

fn key_members(key: &str) -> Result<Vec<i64>> {
    if key.is_empty() {
        return Ok(Vec::new());
    }
    key.split(',')
        .map(|pair| {
            pair.split_once('=')
                .and_then(|(_, s)| s.parse::<i64>().ok())
                .filter(|id| *id > 0)
                .ok_or_else(|| Error::invariant("Invalid recorded analytic combination."))
        })
        .collect()
}
/// Keep non-ledger items and secondary allocations, but never offset costs with sales.
pub(super) fn cost_items(company: i64, from: Date, to: Date) -> Result<Domain> {
    cond(json!([
        ["company_id", "=", company],
        ["active", "=", true],
        ["date", ">=", day(from)],
        ["date", "<=", day(to)],
        "|",
        ["general_account_id", "=", false],
        ["general_account_id.internal_group", "!=", "income"]
    ]))
}

pub(super) async fn actuals(
    cx: &mut ReportCx<'_>,
    company: i64,
    from: Date,
    to: Date,
    catalog: &Catalog,
    report: &mut Performance,
) -> Result<()> {
    let grouped = cx
        .env()
        .records("account.analytic.line")?
        ._read_group(
            cx.tx(),
            ReadGroup::new(cost_items(company, from, to)?)
                .groupby(["dimension_key", "cost_kind"])
                .aggregates(["amount:sum"])
                .limit(MAX_GROUPS + 1),
        )
        .await?;
    if grouped.len() as u64 > MAX_GROUPS {
        return Err(invalid(
            "Choose a shorter period to compare analytic combinations.",
        ));
    }
    for row in grouped.rows() {
        let [GroupValue::Str(key), GroupValue::Str(kind), amount] = row.as_slice() else {
            return Err(Error::invariant(
                "Unexpected dimensional performance grouping.",
            ));
        };
        let cost = -gnum(Some(amount))?;
        let mut delta = CenterMetrics::default();
        if kind.as_ref() == "primary" {
            delta.primary = cost;
        } else {
            delta.secondary = cost;
        }
        report.add(catalog, &key_members(key)?, delta, None)?;
    }
    Ok(())
}
pub(super) fn budget_filter(company: i64, from: Date, to: Date) -> Vec<Json> {
    vec![
        json!(["company_id", "=", company]),
        json!(["budget_id.state", "in", ["confirm", "validate", "done"]]),
        json!(["budget_id.budget_type", "!=", "revenue"]),
        json!(["date_from", "<=", day(to)]),
        json!(["date_to", ">=", day(from)]),
    ]
}
pub(super) async fn budgets(
    cx: &mut ReportCx<'_>,
    company: i64,
    from: Date,
    to: Date,
    catalog: &Catalog,
    report: &mut Performance,
) -> Result<()> {
    let base = cond(json!(budget_filter(company, from, to)))?;
    let model = cx.env().records("account.budget.line")?;
    let mut last = 0;
    loop {
        let records = model
            .search_with(
                cx.tx(),
                &(base.clone() & Domain::field("id")?.gt(last)),
                &SearchOptions::new().order("id").limit(PAGE),
            )
            .await?;
        if records.is_empty() {
            break;
        }
        let rows = records
            .read_rows(
                cx.tx(),
                &[
                    "id",
                    "analytic_account_id",
                    "dimension_account_ids",
                    "released_amount",
                ],
                Load::Raw,
            )
            .await?;
        for row in rows.iter().map(Value::Row) {
            last = int_field(&row, "id")?;
            let mut values = ids(&row, "dimension_account_ids")?;
            values.extend(opt_id(&row, "analytic_account_id")?);
            report.add(
                catalog,
                &values,
                CenterMetrics {
                    budget: dec_field(&row, "released_amount")?,
                    ..Default::default()
                },
                None,
            )?;
        }
        if (records.len() as u64) < PAGE {
            break;
        }
    }
    Ok(())
}
pub(super) async fn commitments(
    cx: &mut ReportCx<'_>,
    company: i64,
    to: Date,
    rounding: Decimal,
    catalog: &Catalog,
    report: &mut Performance,
) -> Result<()> {
    let base = cond(json!([
        ["company_id", "=", company],
        ["source_model", "=", "purchase.order.line"],
        ["state", "!=", "cancelled"],
        ["date", "<=", day(to)]
    ]))?;
    let model = cx.env().records("account.budget.commitment")?;
    let mut last = 0;
    let mut seen = BTreeSet::new();
    loop {
        let records = model
            .search_with(
                cx.tx(),
                &(base.clone() & Domain::field("id")?.gt(last)),
                &SearchOptions::new().order("id").limit(PAGE),
            )
            .await?;
        if records.is_empty() {
            break;
        }
        let rows = records
            .read_rows(
                cx.tx(),
                &[
                    "id",
                    "source_id",
                    "analytic_account_id",
                    "source_distribution",
                    "source_ordered_amount",
                    "source_open_amount",
                    "ordered_amount",
                    "open_amount",
                    "allocation_basis",
                ],
                Load::Raw,
            )
            .await?;
        for row in rows.iter().map(Value::Row) {
            last = int_field(&row, "id")?;
            let source = match get(&row, "source_id")? {
                Value::BigInt(v) => v.get(),
                Value::Int(v) => v,
                _ => return Err(Error::invariant("Invalid PO source identifier.")),
            };
            let current = match get(&row, "allocation_basis")? {
                Value::False => false,
                Value::Json(json) => !json.is_null(),
                _ => return Err(Error::invariant("Unexpected PO allocation basis.")),
            };
            let (ordered, open) = if current {
                (
                    dec_field(&row, "source_ordered_amount")?,
                    dec_field(&row, "source_open_amount")?,
                )
            } else {
                (
                    dec_field(&row, "ordered_amount")?,
                    dec_field(&row, "open_amount")?,
                )
            };
            if open.is_zero() || !seen.insert(source) {
                continue;
            }
            let raw = get(&row, "source_distribution")?;
            let raw = match &raw {
                Value::Json(v) => Some(v.as_ref()),
                Value::False => None,
                _ => return Err(Error::invariant("Unexpected PO distribution.")),
            };
            let shares = parse_distribution(raw, opt_id(&row, "analytic_account_id")?)?;
            if shares.is_empty() {
                continue;
            }
            let whole = split_currency(ordered, &shares, rounding)?;
            let liquidated = split_currency(ordered - open, &shares, rounding)?;
            for ((share, ordered), billed) in shares.into_iter().zip(whole).zip(liquidated) {
                let open = ordered - billed;
                if !open.is_zero() {
                    report.add(
                        catalog,
                        &share.accounts,
                        CenterMetrics {
                            committed: open,
                            ..Default::default()
                        },
                        Some(last),
                    )?;
                }
            }
        }
        if (records.len() as u64) < PAGE {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn one_intersection_rolls_up_each_axis_and_the_grand_total_once() -> Result<()> {
        let mut catalog = Catalog::new();
        for (id, plan, parent) in [(1, 1, None), (2, 1, Some(1)), (3, 2, None)] {
            catalog.insert(
                id,
                Center {
                    plan,
                    parent,
                    ..Default::default()
                },
            );
        }
        let mut report = Performance::default();
        for (members, amount) in [(vec![2, 3], 60), (vec![1, 3], 40)] {
            report.add(
                &catalog,
                &members,
                CenterMetrics {
                    primary: Decimal::from(amount),
                    ..Default::default()
                },
                None,
            )?;
        }
        assert_eq!(report.grand.primary, Decimal::from(100));
        assert_eq!(report.by_account[&1].primary, Decimal::from(100));
        assert_eq!(report.by_account[&2].primary, Decimal::from(60));
        assert_eq!(report.by_account[&3].primary, Decimal::from(100));
        Ok(())
    }
}
