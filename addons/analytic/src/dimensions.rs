// SPDX-License-Identifier: MIT OR Apache-2.0
//! A distribution apportions an amount once, across combinations of dimension values.
use crate::{db, is_center_valid_on};
use erp_sdk::{Operation, prelude::*, serde_json::Value as Json};
use std::collections::{BTreeMap, BTreeSet};
use std::str::FromStr;

/// A single portion of a source line. The account ids are sorted and unique.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Share {
    pub accounts: Vec<i64>,
    pub percentage: Decimal,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Usage {
    Assignment,
    Expense,
    Revenue,
    Commitment,
    Secondary,
}

/// Read the stable JSON document. An empty object or SQL NULL uses the legacy account.
pub fn parse_distribution(raw: Option<&Json>, fallback: Option<i64>) -> Result<Vec<Share>> {
    let single = || -> Result<Vec<Share>> {
        if fallback.is_some_and(|id| id <= 0) {
            return Err(Error::validation("Choose a saved analytic account."));
        }
        Ok(fallback
            .into_iter()
            .map(|account| Share {
                accounts: vec![account],
                percentage: Decimal::from(100),
            })
            .collect())
    };
    let Some(raw) = raw.filter(|v| !v.is_null()) else {
        return single();
    };
    let entries = raw.as_object().ok_or_else(|| {
        Error::validation("Enter an analytic distribution as combinations and percentages.")
    })?;
    if entries.is_empty() {
        return single();
    }
    if entries.len() > 1000 {
        return Err(Error::validation(
            "An analytic distribution can contain at most 1,000 combinations.",
        ));
    }
    let mut combinations = BTreeMap::new();
    let mut total = Decimal::ZERO;
    for (key, value) in entries {
        let mut accounts = Vec::new();
        for token in key.split(',') {
            let id: i64 = token.parse().ok().filter(|id| *id > 0).ok_or_else(|| {
                Error::validation("Every analytic combination must contain positive account ids.")
            })?;
            if token != id.to_string() {
                return Err(Error::validation(
                    "Use canonical positive analytic account ids.",
                ));
            }
            accounts.push(id);
        }
        accounts.sort_unstable();
        if accounts.len() > 64 || accounts.windows(2).any(|pair| pair[0] == pair[1]) {
            return Err(Error::validation(
                "A combination can contain up to 64 distinct dimension values.",
            ));
        }
        let percent = match value {
            Json::Number(v) => Decimal::from_str(&v.to_string()).ok(),
            Json::String(v) => Decimal::from_str(v).ok(),
            _ => None,
        }.filter(|p| *p > Decimal::ZERO && *p <= Decimal::from(100) && p.normalize().scale() <= 6)
         .ok_or_else(|| Error::validation("Every share must be a positive percentage up to 100 with at most six decimal places."))?;
        if combinations.insert(accounts, percent).is_some() {
            return Err(Error::validation("An analytic combination is repeated."));
        }
        total += percent;
    }
    if total != Decimal::from(100) {
        return Err(Error::validation(format!(
            "Analytic shares must total 100%; the entered total is {total}%."
        )));
    }
    Ok(combinations
        .into_iter()
        .map(|(accounts, percentage)| Share {
            accounts,
            percentage,
        })
        .collect())
}

/// Validates one source company's policy. Locks dimension values while the transaction posts.
pub async fn validate_distribution(
    tx: &mut Transaction,
    env: &Env,
    company_id: i64,
    date: Date,
    shares: &[Share],
    usage: Usage,
) -> Result<()> {
    if !shares.is_empty() {
        let mut combinations = BTreeSet::new();
        let mut sum = Decimal::ZERO;
        for share in shares {
            let mut accounts = share.accounts.clone();
            accounts.sort_unstable();
            if accounts.is_empty()
                || accounts[0] <= 0
                || accounts.len() > 64
                || accounts.windows(2).any(|p| p[0] == p[1])
                || share.percentage <= Decimal::ZERO
                || share.percentage > Decimal::from(100)
                || !combinations.insert(accounts)
            {
                return Err(Error::validation(
                    "Each analytic share needs a unique combination of positive account ids and a positive percentage.",
                ));
            }
            sum += share.percentage;
        }
        if sum != Decimal::from(100) {
            return Err(Error::validation("Analytic shares must total 100%."));
        }
    }
    let combinations = shares
        .iter()
        .map(|s| s.accounts.as_slice())
        .collect::<Vec<_>>();
    validate_combinations(tx, env, company_id, date, &combinations, usage).await
}

/// Validate explicit intersections independently of the allocation unit (money or percentage).
/// Each slice describes one intersection. The caller validates its own monetary completeness.
pub async fn validate_combinations(
    tx: &mut Transaction,
    env: &Env,
    company_id: i64,
    date: Date,
    combinations: &[&[i64]],
    usage: Usage,
) -> Result<()> {
    check_combinations(tx, env, company_id, date, combinations, usage, None).await
}

/// Only an allocation from posted facts can reuse historical dimension values.
/// The sender or receiver itself must pass all current checks.
pub(crate) async fn check_combinations(
    tx: &mut Transaction,
    env: &Env,
    company_id: i64,
    date: Date,
    combinations: &[&[i64]],
    usage: Usage,
    allocation_center: Option<i64>,
) -> Result<()> {
    let ids: Vec<i64> = combinations
        .iter()
        .flat_map(|members| members.iter().copied())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    if !ids.is_empty() {
        env.records("account.analytic.account")?
            .browse(ids.iter().copied())?
            .check_access(tx, Operation::Read)
            .await?;
    }
    let rows = tx.query("SELECT p.id,p.default_applicability,COALESCE(p.name->>'en_US',p.id::text)
      FROM account_analytic_plan p WHERE p.company_id IS NULL OR p.company_id=$1 ORDER BY p.id FOR SHARE", &[&company_id]).await?;
    let mut required = BTreeMap::new();
    let mut allowed = BTreeSet::new();
    for row in rows {
        let plan: i64 = row.try_get(0).map_err(db)?;
        match row.try_get::<_, String>(1).map_err(db)?.as_str() {
            "mandatory" => {
                if allocation_center.is_none() {
                    required.insert(plan, row.try_get::<_, String>(2).map_err(db)?);
                }
                allowed.insert(plan);
            }
            "optional" => {
                allowed.insert(plan);
            }
            "unavailable" => (),
            _ => {
                return Err(Error::validation(
                    "Unknown analytic dimension applicability.",
                ));
            }
        }
    }
    let rows=tx.query("SELECT id,plan_id,name,active,valid_from,valid_to,lock_primary_costs,lock_revenues,lock_commitment,lock_secondary_costs
      FROM account_analytic_account WHERE id=ANY($1::int8[]) AND company_id=$2 ORDER BY id FOR SHARE", &[&ids,&company_id]).await?;
    let mut plans = BTreeMap::new();
    for row in rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        let plan: i64 = row.try_get(1).map_err(db)?;
        if allocation_center.is_some_and(|center| center != id) {
            plans.insert(id, plan);
            continue;
        }
        let name: String = row.try_get(2).map_err(db)?;
        if !allowed.contains(&plan) {
            return Err(Error::validation(format!(
                "The analytic dimension of '{name}' is unavailable in this company."
            )));
        }
        if !row
            .try_get::<_, Option<bool>>(3)
            .map_err(db)?
            .unwrap_or(true)
            || !is_center_valid_on(
                row.try_get(4).map_err(db)?,
                row.try_get(5).map_err(db)?,
                date,
            )
        {
            return Err(Error::validation(format!(
                "Analytic account '{name}' is archived or is not valid on {date}."
            )));
        }
        let lock = match usage {
            Usage::Assignment => None,
            Usage::Expense => Some(6),
            Usage::Revenue => Some(7),
            Usage::Commitment => Some(8),
            Usage::Secondary => Some(9),
        };
        if let Some(index) = lock
            && row
                .try_get::<_, Option<bool>>(index)
                .map_err(db)?
                .unwrap_or(false)
        {
            return Err(Error::validation(format!(
                "Analytic account '{name}' is locked for {}.",
                match usage {
                    Usage::Revenue => "direct revenue postings",
                    Usage::Expense => "primary cost postings",
                    Usage::Commitment => "commitments",
                    _ => "secondary postings",
                }
            )));
        }
        plans.insert(id, plan);
    }
    if ids.len() != plans.len() {
        return Err(Error::validation(
            "Every analytic account must belong to the source company.",
        ));
    }
    let blocked = if ids.len() > 1 {
        tx.query("SELECT first_id,second_id,name FROM account_analytic_combination_rule WHERE company_id=$1 AND active AND first_id=ANY($2::int8[]) AND second_id=ANY($2::int8[]) ORDER BY id FOR SHARE",&[&company_id,&ids]).await?
    } else {
        Vec::new()
    };
    for &members in combinations {
        for rule in &blocked {
            let first: i64 = rule.try_get(0).map_err(db)?;
            let second: i64 = rule.try_get(1).map_err(db)?;
            if allocation_center.is_some_and(|center| center != first && center != second) {
                continue;
            }
            if members.contains(&first) && members.contains(&second) {
                let reason: String = rule.try_get(2).map_err(db)?;
                return Err(Error::validation(format!(
                    "This analytic combination is blocked: {reason}"
                )));
            }
        }
        let assigned: BTreeSet<i64> = members.iter().map(|id| plans[id]).collect();
        if assigned.len() != members.len() {
            return Err(Error::validation(
                "Choose only one account from each analytic dimension in a combination.",
            ));
        }
        if let Some((_, name)) = required.iter().find(|(id, _)| !assigned.contains(id)) {
            return Err(Error::validation(format!(
                "Each analytic combination requires a value for '{name}'."
            )));
        }
    }
    if combinations.is_empty()
        && let Some(name) = required.values().next()
    {
        return Err(Error::validation(format!(
            "An analytic assignment is required for '{name}'."
        )));
    }
    Ok(())
}

/// Validate a source record that carries the JSON assignment without a legacy scalar field.
pub async fn validate_record(
    tx: &mut Transaction,
    row: &Records,
    company: i64,
    date: Date,
    usage: Usage,
) -> Result<()> {
    let cell = row.cell(tx, "analytic_distribution").await?;
    let raw = match &cell {
        Cell::Json(json) => Some(json.as_ref()),
        Cell::Null => None,
        _ => return Err(Error::validation("Invalid analytic distribution.")),
    };
    validate_distribution(
        tx,
        row.env(),
        company,
        date,
        &parse_distribution(raw, None)?,
        usage,
    )
    .await
}

/// Split a signed amount across combinations, preserving the rounded total.
pub fn split_amount(total: Decimal, shares: &[Share], scale: u32) -> Result<Vec<Decimal>> {
    let weights: Vec<_> = shares
        .iter()
        .enumerate()
        .map(|(i, share)| (i as i64, share.percentage))
        .collect();
    Ok(crate::split_proportional_exact(total, &weights, scale)?
        .into_iter()
        .map(|(_, amount)| amount)
        .collect())
}

/// Split a monetary amount using the company's currency increment, including 0.05 currencies.
pub fn split_currency(total: Decimal, shares: &[Share], rounding: Decimal) -> Result<Vec<Decimal>> {
    let weights: Vec<_> = shares
        .iter()
        .enumerate()
        .map(|(i, s)| (i as i64, s.percentage))
        .collect();
    Ok(crate::split_proportional_increment(
        total,
        &weights,
        erp_sdk::money::Increment::new(rounding)?,
    )?
    .into_iter()
    .map(|(_, amount)| amount)
    .collect())
}

/// Insert plan membership for newly created or migrated facts in one statement.
/// Amounts are stored on the fact, never on a member.
pub async fn snapshot(tx: &mut Transaction, line_ids: &[i64], account_ids: &[i64]) -> Result<()> {
    if line_ids.len() != account_ids.len() {
        return Err(Error::invariant("Fact memberships must have paired ids."));
    }
    if line_ids.is_empty() {
        return Ok(());
    }
    let n=tx.execute("INSERT INTO account_analytic_line_dimension (line_id,company_id,plan_id,account_id)
       SELECT f.id, f.company_id, a.plan_id, a.id FROM unnest($1::int8[],$2::int8[]) s(line_id,account_id)
       JOIN account_analytic_line f ON f.id=s.line_id JOIN account_analytic_account a ON a.id=s.account_id AND a.company_id=f.company_id
       ON CONFLICT (line_id,plan_id) DO UPDATE SET account_id=EXCLUDED.account_id WHERE account_analytic_line_dimension.account_id=EXCLUDED.account_id", &[&line_ids,&account_ids]).await?;
    if n != line_ids.len() as u64 {
        return Err(Error::validation(
            "A fact must have distinct dimensions in its own company.",
        ));
    }
    refresh_keys(tx, line_ids).await?;
    tx.invalidate_model("account.analytic.line.dimension", None)
        .await
}

#[model(name="account.analytic.line.dimension",description="Analytic Fact Dimension",order="plan_id, id",
    company_access=direct(field="company_id",branch="exact",empty="deny"),
    keys=[key(name="_unique_line_plan",fields=["line_id","plan_id"],message="A fact has one value per dimension.")],
    indexes=[("_value_line","(account_id,line_id)")]
)]
pub struct AnalyticLineDimension {
    #[field(
        many2one,
        comodel = "account.analytic.line",
        required = true,
        ondelete = "cascade",
        string = "Analytic Item"
    )]
    pub line_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict",
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.analytic.plan",
        required = true,
        ondelete = "restrict",
        string = "Dimension"
    )]
    pub plan_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.analytic.account",
        required = true,
        ondelete = "restrict",
        string = "Dimension Value"
    )]
    pub account_id: Option<RecId>,
}

#[methods(AnalyticLineDimension, addon = "analytic")]
impl AnalyticLineDimension {
    #[method(override)]
    async fn create(
        _this: &RecordSet<AnalyticLineDimension>,
        _tx: &mut Transaction,
        _vals_list: Vec<RawVals>,
        _sup: Super,
    ) -> Result<Records> {
        Err(Error::access(
            "Dimension memberships are generated by their analytic item.",
        ))
    }
    #[method(override)]
    async fn write(
        _this: &RecordSet<AnalyticLineDimension>,
        _tx: &mut Transaction,
        _vals: RawVals,
        _sup: Super,
    ) -> Result<()> {
        Err(Error::access(
            "A recorded dimension membership is immutable.",
        ))
    }
    #[method(override)]
    async fn unlink(
        _this: &RecordSet<AnalyticLineDimension>,
        _tx: &mut Transaction,
        _sup: Super,
    ) -> Result<()> {
        Err(Error::access(
            "A recorded dimension membership is immutable.",
        ))
    }
}

pub(crate) fn guard_fact_inputs(env: &Env, vals: &RawVals) -> Result<()> {
    for name in [
        "active",
        "source_journal_item_number",
        "dimension_key",
        "reversal_of_id",
        "sealed",
        "dimension_ids",
        "allocation_run_id",
        "move_line_id",
    ] {
        if vals.contains(name)
            || vals.commands(name).is_some()
            || env
                .context()
                .default_field_names()
                .any(|field| field == name)
        {
            return Err(Error::access(
                "Analytic source links and dimension snapshots are maintained by posting.",
            ));
        }
    }
    Ok(())
}
pub(crate) async fn guard_facts(tx: &mut Transaction, records: &Records) -> Result<()> {
    let rows=tx.query("SELECT sealed FROM account_analytic_line WHERE id=ANY($1::int8[]) ORDER BY id FOR UPDATE",&[&records.ids()]).await?;
    for row in rows {
        if row
            .try_get::<_, Option<bool>>(0)
            .map_err(db)?
            .unwrap_or(false)
        {
            return Err(Error::user(
                "Posted analytic items are immutable. Reverse their originating document.",
            ));
        }
    }
    Ok(())
}
pub(crate) async fn refresh_singletons(tx: &mut Transaction, ids: &[i64]) -> Result<()> {
    tx.flush().await?;
    tx.execute(
        "DELETE FROM account_analytic_line_dimension WHERE line_id=ANY($1::int8[])",
        &[&ids],
    )
    .await?;
    tx.execute("INSERT INTO account_analytic_line_dimension (line_id,company_id,plan_id,account_id)
        SELECT f.id, a.company_id, a.plan_id, a.id FROM account_analytic_line f JOIN account_analytic_account a ON a.id=f.account_id WHERE f.id=ANY($1::int8[])",&[&ids]).await?;
    refresh_keys(tx, ids).await?;
    tx.invalidate_model("account.analytic.line.dimension", None)
        .await
}

async fn refresh_keys(tx: &mut Transaction, ids: &[i64]) -> Result<()> {
    tx.execute("UPDATE account_analytic_line f SET dimension_key=(
        SELECT COALESCE(string_agg(d.plan_id::text||'='||d.account_id::text,',' ORDER BY d.plan_id),'')
        FROM account_analytic_line_dimension d WHERE d.line_id=f.id) WHERE f.id=ANY($1::int8[])",&[&ids]).await?;
    invalidate_balances(tx).await?;
    tx.invalidate_model(
        "account.analytic.line",
        Some(&["dimension_key", "dimension_ids"]),
    )
    .await
}

pub(crate) async fn invalidate_balances(tx: &mut Transaction) -> Result<()> {
    tx.invalidate_model(
        "account.analytic.account",
        Some(&[
            "debit",
            "credit",
            "balance",
            "subtree_debit",
            "subtree_credit",
            "subtree_balance",
            "value_item_ids",
        ]),
    )
    .await
}

/// Backfill every pre-upgrade item, including manual and secondary postings.
#[erp_sdk::migration(addon="analytic",version="1.3",stage=post)]
async fn backfill_dimension_members(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    tx.execute(
        "UPDATE account_analytic_line SET active=true WHERE active IS NULL",
        &[],
    )
    .await?;
    tx.execute("INSERT INTO account_analytic_line_dimension(line_id,company_id,plan_id,account_id)
        SELECT f.id,a.company_id,a.plan_id,a.id FROM account_analytic_line f JOIN account_analytic_account a ON a.id=f.account_id
        ON CONFLICT(line_id,plan_id) DO NOTHING",&[]).await?;
    tx.execute(
        "UPDATE account_analytic_line SET sealed=true WHERE allocation_run_id IS NOT NULL",
        &[],
    )
    .await?;
    tx.execute(
        "UPDATE account_analytic_line SET sealed=false WHERE sealed IS NULL",
        &[],
    )
    .await?;
    tx.execute("UPDATE account_analytic_line f SET dimension_key=COALESCE((SELECT string_agg(d.plan_id::text||'='||d.account_id::text,',' ORDER BY d.plan_id) FROM account_analytic_line_dimension d WHERE d.line_id=f.id),'') WHERE f.dimension_key IS NULL",&[]).await?;
    Ok(())
}

/// Explicit finance cross-validation rules for dimension values that cannot be posted together.
#[model(name="account.analytic.combination.rule",description="Blocked Analytic Combination",order="name, id",
    check_company_auto=true, company_access=direct(field="company_id",branch="exact",empty="deny"))]
pub struct AnalyticCombinationRule {
    #[field(char, required = true, string = "Reason")]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        index = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.analytic.account",
        required = true,
        check_company = true,
        ondelete = "restrict",
        string = "First Value"
    )]
    pub first_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.analytic.account",
        required = true,
        check_company = true,
        ondelete = "restrict",
        string = "Incompatible Value"
    )]
    pub second_id: Option<RecId>,
    #[field(boolean, default = true, string = "Active")]
    pub active: bool,
}

#[methods(AnalyticCombinationRule, addon = "analytic")]
impl AnalyticCombinationRule {
    #[constrains("company_id", "first_id", "second_id")]
    async fn _check_pair(
        this: &RecordSet<AnalyticCombinationRule>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let invalid=tx.query("SELECT 1 FROM account_analytic_combination_rule r JOIN account_analytic_account a ON a.id=r.first_id
           JOIN account_analytic_account b ON b.id=r.second_id WHERE r.id=ANY($1::int8[]) AND (a.plan_id=b.plan_id OR a.company_id<>r.company_id OR b.company_id<>r.company_id) LIMIT 1",&[&this.as_records().ids()]).await?;
        if invalid.is_empty() {
            Ok(())
        } else {
            Err(Error::validation(
                "Choose two values from different dimensions in this company.",
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use erp_sdk::serde_json::json;

    #[test]
    fn combinations_ignore_order_but_reject_aliases_and_unbalanced_fractions() {
        let result =
            parse_distribution(Some(&json!({"5,1":"50.000001","2,5":"49.999999"})), None).unwrap();
        assert_eq!(result[0].accounts, vec![1, 5]);
        let amounts = split_amount(Decimal::from_str("-100.01").unwrap(), &result, 2).unwrap();
        assert_eq!(
            amounts.iter().copied().sum::<Decimal>(),
            Decimal::from_str("-100.01").unwrap()
        );
        for malformed in [
            json!({"5,1":50,"1,5":50}),
            json!({"1,1":100}),
            json!({"01":100}),
            json!({"8":99.999999}),
            json!({"4":"100.000001"}),
        ] {
            assert!(parse_distribution(Some(&malformed), None).is_err());
        }
        assert_eq!(
            parse_distribution(Some(&json!({})), Some(9)).unwrap()[0].accounts,
            vec![9]
        );
        assert!(parse_distribution(None, None).unwrap().is_empty());
        let shares: Vec<_> = (1..=100)
            .map(|id| Share {
                accounts: vec![id],
                percentage: Decimal::ONE,
            })
            .collect();
        let pennies = split_currency(Decimal::new(-51, 2), &shares, Decimal::new(1, 2)).unwrap();
        assert!(pennies.iter().all(|p| *p <= Decimal::ZERO));
        assert_eq!(pennies.into_iter().sum::<Decimal>(), Decimal::new(-51, 2));
        let nickels = split_currency(Decimal::new(105, 2), &result, Decimal::new(5, 2)).unwrap();
        assert_eq!(nickels, vec![Decimal::new(55, 2), Decimal::new(50, 2)]);
    }
}

// A native posting producer finalizes every membership before its savepoint is released.
// The marker belongs to this transaction and cannot be supplied by an RPC context.
#[derive(Default)]
struct SourcePosting(std::sync::Arc<std::sync::atomic::AtomicUsize>);
struct PostingScope(std::sync::Arc<std::sync::atomic::AtomicUsize>);
impl Drop for PostingScope {
    fn drop(&mut self) {
        self.0.fetch_sub(1, std::sync::atomic::Ordering::SeqCst);
    }
}
pub(crate) fn from_posting(tx: &mut Transaction) -> bool {
    tx.extension::<SourcePosting>()
        .0
        .load(std::sync::atomic::Ordering::SeqCst)
        > 0
}
pub async fn create_generated(
    tx: &mut Transaction,
    env: &Env,
    values: Vec<RawVals>,
) -> Result<Records> {
    let scope = PostingScope(tx.extension::<SourcePosting>().0.clone());
    scope.0.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    env.records("account.analytic.line")?
        .create(tx, values)
        .await
}

pub(crate) fn manual_anchor(vals: &mut RawVals) -> Result<()> {
    if let Some(Cell::Json(raw)) = vals.get("analytic_distribution") {
        let shares = parse_distribution(Some(raw), None)?;
        if shares.len() > 1 {
            return Err(Error::validation(
                "A manual analytic item carries one combination. Use a journal item for weighted splits.",
            ));
        }
        if let Some(share) = shares.first() {
            if let Some(Cell::Id(id)) = vals.get("account_id")
                && !share.accounts.contains(id)
            {
                return Err(Error::validation(
                    "The analytic account must belong to the manual item's combination.",
                ));
            }
            if !vals.contains("account_id") {
                vals.insert("account_id".into(), Cell::Id(share.accounts[0]));
            }
        }
    }
    Ok(())
}
pub(crate) async fn assign_manual(tx: &mut Transaction, records: &Records) -> Result<()> {
    for row in records.iter() {
        let raw = row.cell(tx, "analytic_distribution").await?;
        let account = row.related(tx, "account_id").await?.int()?;
        let company = row.related(tx, "company_id").await?.int()?;
        let Cell::Date(date) = row.cell(tx, "date").await? else {
            return Err(Error::validation("Set the date of the analytic item."));
        };
        let raw = if let Cell::Json(v) = &raw {
            Some(v.as_ref())
        } else {
            None
        };
        let shares = parse_distribution(raw, Some(account))?;
        if shares.len() != 1 || !shares[0].accounts.contains(&account) {
            return Err(Error::validation(
                "A manual item needs one combination containing its analytic account.",
            ));
        }
        validate_distribution(tx, row.env(), company, date, &shares, Usage::Assignment).await?;
        let members = &shares[0].accounts;
        snapshot(tx, &vec![row.int()?; members.len()], members).await?;
    }
    Ok(())
}

/// Combine visible posted/manual items at the exact combination grain. Row policies
/// apply inside the grouped read before a balance can reach the master-data screen.
pub(crate) async fn visible_balances(
    tx: &mut Transaction,
    env: &Env,
    accounts: &[i64],
    subtree: bool,
) -> Result<BTreeMap<i64, (Decimal, Decimal, Decimal)>> {
    let mut targets: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    if accounts.is_empty() {
        return Ok(BTreeMap::new());
    }
    if subtree {
        tx.flush().await?;
        for row in tx.query("SELECT p.id,d.id FROM account_analytic_account p JOIN account_analytic_account d
           ON p.company_id=d.company_id AND p.plan_id=d.plan_id AND (p.id=d.id OR starts_with(d.parent_path,p.parent_path)) WHERE p.id=ANY($1::int8[])",&[&accounts]).await?{
            targets.entry(row.try_get(1).map_err(db)?).or_default().push(row.try_get(0).map_err(db)?);
        }
    } else {
        for id in accounts {
            targets.insert(*id, vec![*id]);
        }
    }
    let nested: Vec<_> = targets.keys().copied().collect();
    let mut totals: BTreeMap<i64, (Decimal, Decimal, Decimal)> = BTreeMap::new();
    for (sign, debit) in [("<", true), (">", false)] {
        let domain = Domain::from_json(&erp_sdk::serde_json::json!([
            ["active", "=", true],
            ["amount", sign, 0],
            ["dimension_ids", "any", [["account_id", "in", nested]]]
        ]))?;
        let grouped = env
            .records("account.analytic.line")?
            ._read_group(
                tx,
                ReadGroup::new(domain)
                    .groupby(["dimension_key"])
                    .aggregates(["amount:sum"]),
            )
            .await?;
        for row in grouped.rows() {
            let [GroupValue::Str(key), GroupValue::Decimal(amount)] = row.as_slice() else {
                return Err(Error::invariant("Invalid grouped analytic balance."));
            };
            let mut affected = BTreeSet::new();
            for pair in key.split(',') {
                let (_, value) = pair
                    .split_once('=')
                    .ok_or_else(|| Error::invariant("Invalid historic dimension key."))?;
                let id = value
                    .parse::<i64>()
                    .map_err(|_| Error::invariant("Invalid historic value id."))?;
                if let Some(parents) = targets.get(&id) {
                    affected.extend(parents.iter().copied());
                }
            }
            for id in affected {
                let total = totals.entry(id).or_default();
                if debit {
                    total.0 -= *amount;
                } else {
                    total.1 += *amount;
                }
                total.2 += *amount;
            }
        }
    }
    Ok(totals)
}
