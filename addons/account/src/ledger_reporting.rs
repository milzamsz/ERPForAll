// SPDX-License-Identifier: MIT OR Apache-2.0
//! Journal Items projects immutable GL combinations onto a selected dimension.
use crate::moves::AccountMoveLine;
use erp_sdk::{
    Operation,
    prelude::*,
    serde_json::{self, json},
};
use std::collections::{BTreeMap, BTreeSet};

const NO_DIMENSIONS: &str = "No ledger dimensions";
const MAX_SETS: u64 = 32_768;
const MAX_GROUPS: usize = 2_500;

async fn names(
    env: &Env,
    tx: &mut Transaction,
    model: &str,
    ids: &BTreeSet<i64>,
) -> Result<BTreeMap<i64, Arc<str>>> {
    if ids.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = env.records(model)?.browse(ids.iter().copied())?;
    rows.check_access(tx, Operation::Read).await?;
    rows.ids()
        .into_iter()
        .zip(rows.cells(tx, "name").await?)
        .map(|(id, cell)| match cell {
            Cell::Str(label) => Ok((id, label)),
            _ => Err(Error::invariant("A ledger dimension has no display name.")),
        })
        .collect()
}

fn id(cell: &Cell) -> Result<i64> {
    match cell {
        Cell::Id(id) => Ok(*id),
        Cell::Null | Cell::Bool(false) => Ok(0),
        _ => Err(Error::invariant("Invalid ledger dimension relation.")),
    }
}

fn ledger_domain(supplied: &serde_json::Value, company: i64) -> Result<Domain> {
    Ok(Domain::and([
        Domain::from_json(supplied)?,
        Domain::from_json(&json!([
            ["company_id", "=", company],
            ["parent_state", "=", "posted"],
            ["bill_commercial_only", "!=", true],
            [
                "display_type",
                "not in",
                ["line_section", "line_subsection", "line_note"]
            ]
        ]))?,
    ]))
}

#[derive(Default)]
struct Totals {
    debit: Decimal,
    credit: Decimal,
    count: i64,
}

impl Totals {
    fn include(&mut self, row: &[GroupValue]) -> Result<()> {
        let [
            _,
            GroupValue::Decimal(debit),
            GroupValue::Decimal(credit),
            GroupValue::Int(count),
        ] = row
        else {
            return Err(Error::invariant("Invalid Journal Items aggregate."));
        };
        let overflow = || Error::validation("Journal Items total exceeds supported precision.");
        self.debit = self.debit.checked_add(*debit).ok_or_else(overflow)?;
        self.credit = self.credit.checked_add(*credit).ok_or_else(overflow)?;
        self.count = self.count.checked_add(*count).ok_or_else(overflow)?;
        Ok(())
    }
}

#[methods(AccountMoveLine, addon = "account")]
impl AccountMoveLine {
    #[compute(depends = ["dimension_set_id", "dimension_set_id.name"])]
    async fn _compute_ledger_dimensions(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountMoveLine>,
    ) -> Result<()> {
        let ids = this
            .as_records()
            .cells(tx, "dimension_set_id")
            .await?
            .iter()
            .map(id)
            .collect::<Result<Vec<_>>>()?;
        let labels = names(
            this.env(),
            tx,
            "account.dimension.set",
            &ids.iter().copied().filter(|id| *id != 0).collect(),
        )
        .await?;
        for (idx, set_id) in ids.into_iter().enumerate() {
            let name = if set_id == 0 {
                NO_DIMENSIONS.into()
            } else {
                labels
                    .get(&set_id)
                    .cloned()
                    .ok_or_else(|| Error::access("A ledger dimension set is unavailable."))?
            };
            out.set(idx, Self::LEDGER_DIMENSION_LABEL, Some(name))?;
        }
        Ok(())
    }

    /// Group only the rows visible in the caller's filtered list. Aggregate the money *before*
    /// projecting a set onto its single value for this plan; joining all memberships would multiply it.
    #[method]
    #[rpc(effect=read,model)]
    async fn ledger_dimension_groups(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
        domain_json: String,
        plan_id: i64,
    ) -> Result<Value> {
        let env = this.env();
        if domain_json.len() > 262_144 || plan_id < 0 {
            return Err(Error::validation(
                "Choose a ledger dimension and a smaller search.",
            ));
        }
        let supplied: serde_json::Value = serde_json::from_str(&domain_json)
            .map_err(|_| Error::validation("Invalid Journal Items filter."))?;
        let company = tx
            .companies(env)
            .await?
            .first()
            .map(|x| x.get())
            .ok_or_else(|| Error::access("Select a company to group journal items."))?;
        if plan_id != 0 {
            let plan = env.records("account.analytic.plan")?.browse([plan_id])?;
            plan.check_access(tx, Operation::Read).await?;
            let owner = id(&plan.ensure_one()?.cell(tx, "company_id").await?)?;
            if owner != 0 && owner != company {
                return Err(Error::access("This dimension belongs to another company."));
            }
        }
        let domain = ledger_domain(&supplied, company)?;
        let groups = erp_addon_base::report_storage::read(env, tx, async |tx| {
            this.as_records()
                ._read_group(
                    tx,
                    ReadGroup::new(domain.clone())
                        .groupby(["dimension_set_id"])
                        .aggregates(["debit:sum", "credit:sum", "__count"])
                        .limit(MAX_SETS + 1),
                )
                .await
        })
        .await?;
        if groups.len() > MAX_SETS as usize {
            return Err(Error::user(
                "Narrow the Journal Items period or filters before grouping this many combinations.",
            ));
        }
        let set_id = |row: &[GroupValue]| {
            row.first()
                .and_then(GroupValue::record_id)
                .map_or(0, |x| x.get())
        };
        let rows = groups.rows();
        let sets: BTreeSet<_> = rows
            .iter()
            .map(|r| set_id(r))
            .filter(|id| *id != 0)
            .collect();
        let mut memberships = BTreeMap::new();
        if plan_id != 0 && !sets.is_empty() {
            let accessible_sets = env
                .records("account.dimension.set")?
                .browse(sets.iter().copied())?;
            accessible_sets.check_access(tx, Operation::Read).await?;
            let members = env
                .records("account.dimension.member")?
                .search(
                    tx,
                    &Domain::from_json(&json!([
                        ["company_id", "=", company],
                        ["plan_id", "=", plan_id],
                        ["set_id", "in", sets]
                    ]))?,
                )
                .await?;
            let owners = members.cells(tx, "set_id").await?;
            for (owner, value) in owners.iter().zip(members.cells(tx, "account_id").await?) {
                if memberships.insert(id(owner)?, id(&value)?).is_some() {
                    return Err(Error::invariant(
                        "A posted combination has multiple values for one plan.",
                    ));
                }
            }
        }
        let mut totals = BTreeMap::<i64, Totals>::new();
        for row in &rows {
            let set = set_id(row);
            let key = if plan_id == 0 {
                set
            } else {
                memberships.get(&set).copied().unwrap_or_default()
            };
            totals.entry(key).or_default().include(row)?;
        }
        if totals.len() > MAX_GROUPS {
            return Err(Error::user(
                "More than 2,500 groups matched. Narrow the period or choose a ledger dimension.",
            ));
        }
        let labels = names(
            env,
            tx,
            if plan_id == 0 {
                "account.dimension.set"
            } else {
                "account.analytic.account"
            },
            &totals.keys().copied().filter(|id| *id != 0).collect(),
        )
        .await?;
        let mut groups = Vec::with_capacity(totals.len());
        for (key, totals) in totals {
            let label = match (key, plan_id) {
                (0, 0) => NO_DIMENSIONS,
                (0, _) => "Unassigned for this dimension",
                _ => labels
                    .get(&key)
                    .ok_or_else(|| Error::access("A dimension value is unavailable."))?
                    .as_ref(),
            };
            groups.push(json!({
                "id":key, "label":label, "debit":totals.debit.to_string(),
                "credit":totals.credit.to_string(), "count":totals.count
            }));
        }
        let co = env.records("res.company")?.browse([company])?;
        let currency = co.ensure_one()?.related(tx, "currency_id").await?;
        let Cell::Str(code) = currency.cell(tx, "name").await? else {
            return Err(Error::invariant("Missing ledger currency."));
        };
        let Cell::Int(digits) = currency.cell(tx, "decimal_places").await? else {
            return Err(Error::invariant("Missing ledger currency precision."));
        };
        Ok(Value::Json(Arc::new(
            json!({"groups": groups, "domain": domain.to_json()?, "currency": code.as_ref(), "digits": digits}),
        )))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn external_filters_preserve_posting_scope_and_disallow_internal_operators() {
        let scoped = ledger_domain(&json!([["account_id", "=", 42]]), 7)
            .unwrap()
            .to_json()
            .unwrap();
        let clauses = scoped.as_array().unwrap();
        for condition in [
            json!(["account_id", "=", 42]),
            json!(["company_id", "=", 7]),
            json!(["parent_state", "=", "posted"]),
            json!(["bill_commercial_only", "!=", true]),
        ] {
            assert!(clauses.contains(&condition), "{scoped}");
        }
        assert!(ledger_domain(&json!([["dimension_set_id", "any!", []]]), 7).is_err());
    }

    #[test]
    fn projecting_two_combinations_keeps_both_sides_and_counts_once() {
        let mut t = Totals::default();
        for (d, c, n) in [(600_000_i64, 0, 1), (400_000, 200_000, 2)] {
            t.include(&[
                GroupValue::False,
                GroupValue::Decimal(d.into()),
                GroupValue::Decimal(c.into()),
                GroupValue::Int(n),
            ])
            .unwrap();
        }
        assert_eq!(
            (t.debit, t.credit, t.count),
            (1_000_000.into(), 200_000.into(), 3)
        );
    }
}
