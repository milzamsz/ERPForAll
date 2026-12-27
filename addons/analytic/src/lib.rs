// SPDX-License-Identifier: MIT OR Apache-2.0
//! Addon `analytic` for ERPForAll: analytic plans, hierarchical cost & profit centers,
//! validity & posting control indicators, statistical key figures, analytic items, and
//! analytic distribution models.

erp_sdk::addon!(name = "analytic", depends = ["base"], exact_only = true);

#[erp_sdk::__private::linkme::distributed_slice(erp_sdk::views::FIELD_WIDGETS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static DISTRIBUTION_WIDGET: erp_sdk::views::WidgetDecl =
    erp_sdk::views::WidgetDecl::new("analytic_distribution", &["json", "text"]);

pub mod allocation;
pub mod dimensions;

use erp_sdk::migrations::SemverVersion;
use erp_sdk::prelude::*;

pub(crate) fn strip_default_context(env: &Env) -> Env {
    let mut ctx = env.context().clone();
    let keys: Vec<String> = ctx
        .default_field_names()
        .map(|k| format!("default_{k}"))
        .collect();
    for k in keys {
        ctx.remove(&k);
    }
    env.with_context_replaced(ctx)
}

pub(crate) fn db(err: impl std::fmt::Display) -> Error {
    Error::db(format!("Analytic query failed: {err}"))
}

/// Checks whether `date` falls inside an optional `[valid_from, valid_to]` inclusive window.
pub fn is_center_valid_on(valid_from: Option<Date>, valid_to: Option<Date>, date: Date) -> bool {
    if let Some(from) = valid_from
        && date.days() < from.days()
    {
        return false;
    }
    if let Some(to) = valid_to
        && date.days() > to.days()
    {
        return false;
    }
    true
}

/// Splits `total` (rounded to `scale` decimal places) proportionally across positive `(id, weight)`
/// receivers while conserving the exact total down to the last cent on the largest-weight receiver.
pub fn split_proportional_exact(
    total: Decimal,
    weights: &[(i64, Decimal)],
    scale: u32,
) -> Result<Vec<(i64, Decimal)>> {
    split_proportional_increment(
        total,
        weights,
        erp_sdk::money::Increment::from_places(scale)?,
    )
}

/// Apportion in whole accounting units by largest fractional remainder. No share changes
/// sign when many sub-cent amounts round, even with non-decimal currency increments.
pub fn split_proportional_increment(
    total: Decimal,
    weights: &[(i64, Decimal)],
    increment: erp_sdk::money::Increment,
) -> Result<Vec<(i64, Decimal)>> {
    use erp_sdk::money::{ExactRatio, RoundingMode};
    if weights.is_empty() || weights.iter().any(|(_, weight)| *weight < Decimal::ZERO) {
        return Err(Error::validation(
            "Supply one or more non-negative allocation weights.",
        ));
    }
    let sum = weights.iter().try_fold(Decimal::ZERO, |a, (_, w)| {
        a.checked_add(*w)
            .ok_or_else(|| Error::validation("Allocation weights exceed the supported precision."))
    })?;
    if sum.is_zero() {
        return Err(Error::validation(
            "Total allocation weight must be positive.",
        ));
    }
    let target = increment.quantize(total.abs(), RoundingMode::HalfAwayFromZero)?;
    let mut remaining = target;
    let mut parts = Vec::with_capacity(weights.len());
    let mut remainders = Vec::with_capacity(weights.len());
    for (index, (id, weight)) in weights.iter().enumerate() {
        let amount =
            ExactRatio::from_decimal(target)?.checked_mul(&ExactRatio::quotient(*weight, sum)?)?;
        let down = amount.quantize(&increment, RoundingMode::TowardZero)?;
        remaining -= down;
        remainders.push((amount.checked_sub(&ExactRatio::from_decimal(down)?)?, index));
        parts.push((*id, down));
    }
    remainders.sort_by(|(a, i), (b, j)| b.cmp(a).then(i.cmp(j)));
    for (_, index) in remainders {
        if remaining.is_zero() {
            break;
        }
        parts[index].1 += increment.as_decimal();
        remaining -= increment.as_decimal();
    }
    if !remaining.is_zero() {
        return Err(Error::invariant("Unallocated accounting units remain."));
    }
    if total < Decimal::ZERO {
        for (_, part) in &mut parts {
            *part = -*part;
        }
    }
    Ok(parts)
}

/// `account.analytic.plan`: grouping dimension for analytic accounts (e.g. Cost Centers, Profit Centers, Projects).
#[model(
    name = "account.analytic.plan",
    description = "Analytic Plan",
    order = "name, id",
    check_company_auto=true, company_access=direct(field="company_id",branch="exact",empty="allow")
)]
pub struct AccountAnalyticPlan {
    /// Empty for shared dimensions such as the original Departments and Projects plans.
    #[field(
        many2one,
        comodel = "res.company",
        index = true,
        ondelete = "restrict",
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Plan name.
    #[field(char, required = true, translate = true, string = "Name")]
    pub name: Option<Arc<str>>,
    /// Optional parent plan for hierarchical plans.
    #[field(
        many2one,
        comodel = "account.analytic.plan",
        ondelete = "restrict",
        string = "Parent"
    )]
    pub parent_id: Option<RecId>,
    /// Description of this analytic dimension.
    #[field(text, string = "Description")]
    pub description: Option<Arc<str>>,
    /// Default applicability across accounting documents.
    #[field(
        selection,
        selection = [
            ("optional", "Optional"),
            ("mandatory", "Mandatory"),
            ("unavailable", "Unavailable"),
        ],
        required = true,
        default = "optional",
        string = "Default Applicability"
    )]
    pub default_applicability: Option<Arc<str>>,
    /// Display color index.
    #[field(integer, default = 0, string = "Color")]
    pub color: i32,
}

#[methods(AccountAnalyticPlan, addon = "analytic")]
impl AccountAnalyticPlan {
    #[constrains("company_id")]
    async fn _check_dimension_company(
        this: &RecordSet<AccountAnalyticPlan>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let rows=tx.query("SELECT 1 FROM account_analytic_plan p JOIN account_analytic_account a ON a.plan_id=p.id WHERE p.id=ANY($1::int8[]) AND p.company_id IS NOT NULL AND a.company_id<>p.company_id LIMIT 1",&[&this.as_records().ids()]).await?;
        if rows.is_empty() {
            Ok(())
        } else {
            Err(Error::validation(
                "A dimension used by accounts in other companies must remain shared.",
            ))
        }
    }
}

/// `account.analytic.account`: hierarchical cost center, profit center, internal order, or project
/// tracking controlling costs, revenues, validity windows, and posting locks.
#[model(
    name = "account.analytic.account",
    description = "Analytic Account",
    order = "code, name, id",
    parent_store = true,
    parent_name = "parent_id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "ancestor", empty = "deny")
)]
pub struct AccountAnalyticAccount {
    /// Center name.
    #[field(char, required = true, index = true, string = "Analytic Account")]
    pub name: Option<Arc<str>>,
    /// Short reference code (e.g. CC-IT-01, PC-NORTH).
    #[field(char, index = true, string = "Reference")]
    pub code: Option<Arc<str>>,
    /// Analytic plan dimension.
    #[field(
        many2one,
        comodel = "account.analytic.plan",
        check_company = true,
        required = true,
        ondelete = "restrict",
        string = "Plan"
    )]
    pub plan_id: Option<RecId>,
    /// Controlling object classification.
    #[field(
        selection,
        selection = [
            ("cost_center", "Cost Center"),
            ("profit_center", "Profit Center"),
            ("internal_order", "Internal Order"),
            ("project", "Project"),
        ],
        required = true,
        default = "cost_center",
        index = true,
        string = "Center Type"
    )]
    pub center_type: Option<Arc<str>>,
    /// Functional cost center category.
    #[field(
        selection,
        selection = [
            ("production", "Production"),
            ("service", "Service / Shared"),
            ("sales", "Sales & Distribution"),
            ("administration", "Administration"),
            ("rd", "Research & Development"),
            ("capital", "Capital Project"),
        ],
        string = "Category"
    )]
    pub category: Option<Arc<str>>,
    /// Parent cost/profit center group in the standard hierarchy.
    #[field(
        many2one,
        comodel = "account.analytic.account",
        check_company = true,
        ondelete = "restrict",
        index = true,
        string = "Parent Group"
    )]
    pub parent_id: Option<RecId>,
    /// Materialized ancestry path managed by the ORM parent store.
    #[field(char, index = true)]
    pub parent_path: Option<Arc<str>>,
    /// Direct child cost/profit centers in the standard hierarchy.
    #[field(
        one2many,
        comodel = "account.analytic.account",
        inverse_name = "parent_id",
        string = "Sub-Centers"
    )]
    pub child_ids: Vec<RecId>,
    /// Profit center this cost center or internal order rolls up into.
    #[field(
        many2one,
        comodel = "account.analytic.account",
        check_company = true,
        ondelete = "set null",
        string = "Profit Center"
    )]
    pub profit_center_id: Option<RecId>,
    /// Responsible manager / owner of this center.
    #[field(
        many2one,
        comodel = "res.users",
        ondelete = "set null",
        string = "Responsible Manager"
    )]
    pub manager_user_id: Option<RecId>,
    /// Optional customer/partner associated with this analytic account.
    #[field(
        many2one,
        comodel = "res.partner",
        check_company = true,
        ondelete = "set null",
        string = "Customer"
    )]
    pub partner_id: Option<RecId>,
    /// Owning company.
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    /// Company currency for analytic totals.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Start date of the controlling validity window (inclusive).
    #[field(date, string = "Valid From")]
    pub valid_from: Option<Date>,
    /// End date of the controlling validity window (inclusive).
    #[field(date, string = "Valid To")]
    pub valid_to: Option<Date>,
    /// Block direct primary cost postings to this center.
    #[field(boolean, default = false, string = "Lock Primary Costs")]
    pub lock_primary_costs: bool,
    /// Block direct revenue postings to this center.
    #[field(boolean, default = false, string = "Lock Direct Revenues")]
    pub lock_revenues: bool,
    /// Block period-end secondary allocation postings to this center.
    #[field(boolean, default = false, string = "Lock Secondary Allocations")]
    pub lock_secondary_costs: bool,
    /// Block new purchase order commitments against this center.
    #[field(boolean, default = false, string = "Lock Commitments")]
    pub lock_commitment: bool,
    /// Whether this analytic account is active.
    #[field(boolean, default = true, string = "Active")]
    pub active: bool,
    /// Analytic items posted directly to this account.
    #[field(
        one2many,
        comodel = "account.analytic.line",
        inverse_name = "account_id",
        string = "Analytic Lines"
    )]
    pub line_ids: Vec<RecId>,
    /// Membership rows include this value wherever it is present in a fact combination.
    #[field(
        one2many,
        comodel = "account.analytic.line.dimension",
        inverse_name = "account_id",
        domain = [("line_id.active", "=", true)],
        readonly = true,
        string = "Analytic Items"
    )]
    pub value_item_ids: Vec<RecId>,
    /// Total negative analytic amounts (costs), shown positive.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_debit_credit_balance",
        string = "Debit"
    )]
    pub debit: Decimal,
    /// Total positive analytic amounts (revenues).
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_debit_credit_balance",
        string = "Credit"
    )]
    pub credit: Decimal,
    /// Net analytic balance (`credit - debit`).
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_debit_credit_balance",
        string = "Balance"
    )]
    pub balance: Decimal,
    /// Rolled-up costs across this center and all descendants in the standard hierarchy.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_subtree_totals",
        string = "Hierarchy Debit"
    )]
    pub subtree_debit: Decimal,
    /// Rolled-up revenues across this center and all descendants in the standard hierarchy.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_subtree_totals",
        string = "Hierarchy Credit"
    )]
    pub subtree_credit: Decimal,
    /// Rolled-up net balance across this center and all descendants in the standard hierarchy.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_subtree_totals",
        string = "Hierarchy Balance"
    )]
    pub subtree_balance: Decimal,
}

#[methods(AccountAnalyticAccount, addon = "analytic")]
impl AccountAnalyticAccount {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountAnalyticAccount>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "company_id")
            && !values.contains_key("company_id")
            && let Some(cid) = this.env().company_id()?
        {
            values.insert("company_id".to_owned(), Value::Int(cid));
        }
        if names.iter().any(|n| n == "plan_id") && !values.contains_key("plan_id") {
            let rows = tx
                .query(
                    "SELECT id::int8 FROM account_analytic_plan WHERE company_id IS NULL OR company_id=$1 ORDER BY id LIMIT 1",
                    &[&this.env().company_id()?],
                )
                .await?;
            if let Some(pid) = rows.first().and_then(|r| r.try_get::<_, i64>(0).ok()) {
                values.insert("plan_id".to_owned(), Value::Int(pid));
            }
        }
        Ok(values)
    }

    #[constrains("plan_id", "company_id", "parent_id")]
    async fn _check_dimension_identity(
        this: &RecordSet<AccountAnalyticAccount>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let rows=tx.query("SELECT 1 FROM account_analytic_account a JOIN account_analytic_plan p ON p.id=a.plan_id
             WHERE a.id=ANY($1::int8[]) AND ((p.company_id IS NOT NULL AND p.company_id<>a.company_id)
                OR EXISTS(SELECT 1 FROM account_analytic_line_dimension d WHERE d.account_id=a.id AND (d.plan_id<>a.plan_id OR d.company_id<>a.company_id))
                OR EXISTS(SELECT 1 FROM account_analytic_account other WHERE (other.id=a.parent_id OR other.parent_id=a.id) AND (other.plan_id<>a.plan_id OR other.company_id<>a.company_id))) LIMIT 1",&[&this.as_records().ids()]).await?;
        if rows.is_empty() {
            Ok(())
        } else {
            Err(Error::validation(
                "Keep a value in the company and dimension of its hierarchy and existing analytic items.",
            ))
        }
    }
    #[constrains("valid_from", "valid_to")]
    async fn _check_validity_dates(
        this: &RecordSet<AccountAnalyticAccount>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let froms = this.mapped(tx, AccountAnalyticAccount::VALID_FROM).await?;
        let tos = this.mapped(tx, AccountAnalyticAccount::VALID_TO).await?;
        for (f, t) in froms.into_iter().zip(tos) {
            if let (Some(from), Some(to)) = (f, t)
                && to.days() < from.days()
            {
                return Err(Error::validation(
                    "Cost center Valid To date cannot be earlier than Valid From date.",
                ));
            }
        }
        Ok(())
    }

    #[compute(
        depends = ["line_ids", "line_ids.amount","value_item_ids","value_item_ids.line_id.amount"],
        depends_context = ["uid", "allowed_company_ids"]
    )]
    async fn _compute_debit_credit_balance(
        this: &RecordSet<AccountAnalyticAccount>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountAnalyticAccount>,
    ) -> Result<()> {
        let rec_ids = this.as_records().rec_ids();
        let real_ids: Vec<i64> = rec_ids
            .iter()
            .filter_map(|r| r.as_real())
            .map(|r| r.get())
            .collect();
        let totals = dimensions::visible_balances(tx, this.env(), &real_ids, false).await?;
        for (i, rid) in rec_ids.iter().enumerate() {
            let (d, c, b) = rid
                .as_real()
                .and_then(|r| totals.get(&r.get()).copied())
                .unwrap_or((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
            out.set(i, AccountAnalyticAccount::DEBIT, d)?;
            out.set(i, AccountAnalyticAccount::CREDIT, c)?;
            out.set(i, AccountAnalyticAccount::BALANCE, b)?;
        }
        Ok(())
    }

    #[compute(
        depends = ["parent_path", "line_ids", "line_ids.amount", "child_ids"],
        depends_context = ["uid", "allowed_company_ids"]
    )]
    async fn _compute_subtree_totals(
        this: &RecordSet<AccountAnalyticAccount>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountAnalyticAccount>,
    ) -> Result<()> {
        let rec_ids = this.as_records().rec_ids();
        let real_ids: Vec<i64> = rec_ids
            .iter()
            .filter_map(|r| r.as_real())
            .map(|r| r.get())
            .collect();
        let totals = dimensions::visible_balances(tx, this.env(), &real_ids, true).await?;
        for (i, rid) in rec_ids.iter().enumerate() {
            let (d, c, b) = rid
                .as_real()
                .and_then(|r| totals.get(&r.get()).copied())
                .unwrap_or((Decimal::ZERO, Decimal::ZERO, Decimal::ZERO));
            out.set(i, AccountAnalyticAccount::SUBTREE_DEBIT, d)?;
            out.set(i, AccountAnalyticAccount::SUBTREE_CREDIT, c)?;
            out.set(i, AccountAnalyticAccount::SUBTREE_BALANCE, b)?;
        }
        Ok(())
    }
}

/// `account.analytic.line`: a single primary or secondary controlling cost/revenue item.
#[model(
    name = "account.analytic.line",
    description = "Analytic Line",
    order = "date desc, id desc",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    indexes = [
        ("_account_date_kind", "(account_id, date, cost_kind)"),
        ("_company_date_kind", "(company_id, date, cost_kind)"),
    ],
)]
pub struct AccountAnalyticLine {
    /// Current projection. An authorized journal reset supersedes its earlier postings.
    #[field(
        boolean,
        default = true,
        readonly = true,
        index = true,
        string = "Current Posting"
    )]
    pub active: bool,
    #[field(json, string = "Manual Dimension Assignment")]
    pub analytic_distribution: Option<erp_sdk::serde_json::Value>,
    /// Numeric plan=value pairs, ordered by plan for exact ACL-aware grouping and drilldown.
    #[field(char, readonly = true, index = true, string = "Dimension Combination")]
    pub dimension_key: Option<Arc<str>>,
    #[field(
        boolean,
        default = false,
        readonly = true,
        string = "Posted assignment"
    )]
    pub sealed: bool,
    #[field(
        many2one,
        comodel = "account.analytic.line",
        readonly = true,
        ondelete = "restrict",
        string = "Reversed Item"
    )]
    pub reversal_of_id: Option<RecId>,
    #[field(
        one2many,
        comodel = "account.analytic.line.dimension",
        inverse_name = "line_id",
        readonly = true,
        string = "Dimension Values"
    )]
    pub dimension_ids: Vec<RecId>,
    /// Line description.
    #[field(char, required = true, string = "Description")]
    pub name: Option<Arc<str>>,
    /// Posting date.
    #[field(date, required = true, index = true, string = "Date")]
    pub date: Option<Date>,
    /// Target analytic account / cost center.
    #[field(
        many2one,
        comodel = "account.analytic.account",
        required = true,
        check_company = true,
        ondelete = "restrict",
        index = true,
        string = "Analytic Account"
    )]
    pub account_id: Option<RecId>,
    /// Analytic plan derived from the account.
    #[field(
        many2one,
        comodel = "account.analytic.plan",
        related = "account_id.plan_id",
        store = true,
        string = "Plan"
    )]
    pub plan_id: Option<RecId>,
    /// Whether this item originated from a direct GL entry or a period-end allocation cycle.
    #[field(
        selection,
        selection = [
            ("primary", "Primary Posting"),
            ("secondary_distribution", "Secondary Distribution"),
            ("secondary_assessment", "Secondary Assessment"),
        ],
        required = true,
        default = "primary",
        index = true,
        string = "Cost Kind"
    )]
    pub cost_kind: Option<Arc<str>>,
    /// Counterpart sender or receiver cost center for period-end allocations.
    #[field(
        many2one,
        comodel = "account.analytic.account",
        check_company = true,
        ondelete = "set null",
        string = "Partner Center"
    )]
    pub partner_center_id: Option<RecId>,
    /// Period-end cost allocation run that generated this secondary posting.
    #[field(
        many2one,
        comodel = "account.cost.allocation.run",
        ondelete = "cascade",
        index = "btree_not_null",
        string = "Allocation Run"
    )]
    pub allocation_run_id: Option<RecId>,
    /// Optional partner.
    #[field(
        many2one,
        comodel = "res.partner",
        check_company = true,
        ondelete = "set null",
        string = "Partner"
    )]
    pub partner_id: Option<RecId>,
    /// Company derived from the analytic account.
    #[field(
        many2one,
        comodel = "res.company",
        related = "account_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Currency derived from the company.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "company_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Signed analytic amount: positive = revenue/credit, negative = expense/debit.
    #[field(monetary, currency_field = "currency_id", string = "Amount")]
    pub amount: Decimal,
    /// Optional quantity (hours, units).
    #[field(float, digits = (16, 2), default = 0, string = "Quantity")]
    pub unit_amount: Decimal,
    /// Source document reference.
    #[field(char, string = "Reference")]
    pub r#ref: Option<Arc<str>>,
}

#[methods(AccountAnalyticLine, addon = "analytic")]
impl AccountAnalyticLine {
    #[method(override)]
    async fn create(
        this: &RecordSet<AccountAnalyticLine>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for v in &mut vals_list {
            dimensions::manual_anchor(v)?;
            dimensions::guard_fact_inputs(this.env(), v)?;
        }
        let generated = dimensions::from_posting(tx);
        tx.savepoint(async |tx| {
            let records: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
            dimensions::refresh_singletons(tx, &records.ids()).await?;
            if !generated {
                dimensions::assign_manual(tx, &records).await?;
            }
            Ok(records)
        })
        .await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<AccountAnalyticLine>,
        tx: &mut Transaction,
        mut vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        dimensions::guard_fact_inputs(this.env(), &vals)?;
        dimensions::guard_facts(tx, this.as_records()).await?;
        dimensions::manual_anchor(&mut vals)?;
        let refresh = vals.contains("account_id")
            || vals.contains("analytic_distribution")
            || vals.contains("date");
        tx.savepoint(async |tx| {
            let (): () = sup.call(tx, this.as_records(), (vals,)).await?;
            if refresh {
                dimensions::refresh_singletons(tx, &this.as_records().ids()).await?;
                dimensions::assign_manual(tx, this.as_records()).await?;
            }
            dimensions::invalidate_balances(tx).await
        })
        .await
    }
    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountAnalyticLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        dimensions::guard_facts(tx, this.as_records()).await?;
        let (): () = sup.call(tx, this.as_records(), ()).await?;
        dimensions::invalidate_balances(tx).await
    }
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountAnalyticLine>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "date") && !values.contains_key("date") {
            let today = this.env().context_today()?;
            values.insert("date".to_owned(), Value::Date(today));
        }
        Ok(values)
    }
}

/// `account.analytic.distribution.model`: rule automatically suggesting an analytic account
/// based on partner or account code prefix.
#[model(
    name = "account.analytic.distribution.model",
    description = "Analytic Distribution Model",
    order = "sequence, id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "ancestor", empty = "deny")
)]
pub struct AccountAnalyticDistributionModel {
    /// Rule name.
    #[field(char, required = true, string = "Rule Name")]
    pub name: Option<Arc<str>>,
    /// Priority order.
    #[field(integer, default = 10, string = "Sequence")]
    pub sequence: i32,
    /// Active flag.
    #[field(boolean, default = true, string = "Active")]
    pub active: bool,
    /// Owning company.
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    /// Optional partner filter.
    #[field(
        many2one,
        comodel = "res.partner",
        check_company = true,
        string = "Partner"
    )]
    pub partner_id: Option<RecId>,
    /// Optional account code prefix filter (e.g. "6" for expenses).
    #[field(char, string = "Accounts Prefix")]
    pub account_prefix: Option<Arc<str>>,
    #[field(json, string = "Analytic Distribution")]
    pub analytic_distribution: Option<erp_sdk::serde_json::Value>,
    /// Legacy analytic account applied when matched.
    #[field(
        many2one,
        comodel = "account.analytic.account",
        required = false,
        check_company = true,
        ondelete = "cascade",
        string = "Analytic Account"
    )]
    pub analytic_account_id: Option<RecId>,
    /// Compatibility field. One rule always assigns the whole amount.
    #[field(float, digits = (16, 2), default = 100, string = "Allocation %")]
    pub percentage: Decimal,
}

#[methods(AccountAnalyticDistributionModel, addon = "analytic")]
impl AccountAnalyticDistributionModel {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountAnalyticDistributionModel>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "company_id")
            && !values.contains_key("company_id")
            && let Some(cid) = this.env().company_id()?
        {
            values.insert("company_id".to_owned(), Value::Int(cid));
        }
        Ok(values)
    }

    #[constrains("analytic_account_id", "analytic_distribution", "company_id")]
    async fn _check_distribution(
        this: &RecordSet<AccountAnalyticDistributionModel>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for row in this.as_records().iter() {
            let cell = row.cell(tx, "analytic_distribution").await?;
            let raw = if let Cell::Json(v) = &cell {
                Some(v.as_ref())
            } else {
                None
            };
            let legacy = row.related(tx, "analytic_account_id").await?;
            let shares = dimensions::parse_distribution(raw, legacy.ids().first().copied())?;
            if shares.is_empty() {
                return Err(Error::validation(
                    "Choose a default analytic account or distribution.",
                ));
            }
            let company = row.related(tx, "company_id").await?.int()?;
            dimensions::validate_distribution(
                tx,
                row.env(),
                company,
                row.env().context_today()?,
                &shares,
                dimensions::Usage::Assignment,
            )
            .await?;
        }
        Ok(())
    }
    #[constrains("percentage")]
    async fn _check_percentage(
        this: &RecordSet<AccountAnalyticDistributionModel>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for pct in this
            .mapped(tx, AccountAnalyticDistributionModel::PERCENTAGE)
            .await?
        {
            if pct != Decimal::from(100) {
                return Err(Error::validation(
                    "An assignment rule always assigns 100%. Use Analytic Distribution to split it between centers.",
                ));
            }
        }
        Ok(())
    }
}

/// `account.analytic.skf`: Statistical Key Figure definition (e.g. Headcount, Floor Area m2,
/// Machine Hours) used as a quantitative tracing driver for period-end cost center allocations.
#[model(
    name = "account.analytic.skf",
    description = "Statistical Key Figure",
    order = "code, name, id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "ancestor", empty = "deny"),
    keys = [key(
        name = "_unique_company_code",
        fields = ["company_id", "code"],
        message = "Statistical Key Figure code must be unique per company."
    )]
)]
pub struct AccountAnalyticSkf {
    /// Display name (e.g. "Employee Headcount").
    #[field(char, required = true, string = "Name")]
    pub name: Option<Arc<str>>,
    /// Short code (e.g. "HEADCOUNT", "SQM").
    #[field(char, required = true, index = true, string = "Code")]
    pub code: Option<Arc<str>>,
    /// Unit description (e.g. "Employees", "m2", "Servers").
    #[field(char, required = true, default = "Units", string = "Unit")]
    pub unit_label: Option<Arc<str>>,
    /// Fixed values carry forward until replaced; Total values sum within the allocation period.
    #[field(
        selection,
        selection = [
            ("fixed", "Fixed Value (Latest as of Period End)"),
            ("total", "Total Value (Sum in Period)"),
        ],
        required = true,
        default = "fixed",
        string = "SKF Category"
    )]
    pub skf_type: Option<Arc<str>>,
    /// Owning company.
    #[field(many2one, comodel = "res.company", required = true, string = "Company")]
    pub company_id: Option<RecId>,
    /// Active flag.
    #[field(boolean, default = true, string = "Active")]
    pub active: bool,
    /// Posted statistical measurements per cost center.
    #[field(
        one2many,
        comodel = "account.analytic.skf.line",
        inverse_name = "skf_id",
        string = "Measurements"
    )]
    pub line_ids: Vec<RecId>,
}

#[methods(AccountAnalyticSkf, addon = "analytic")]
impl AccountAnalyticSkf {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountAnalyticSkf>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "company_id")
            && !values.contains_key("company_id")
            && let Some(cid) = this.env().company_id()?
        {
            values.insert("company_id".to_owned(), Value::Int(cid));
        }
        Ok(values)
    }
}

/// `account.analytic.skf.line`: quantitative statistical key figure measurement for a cost center.
#[model(
    name = "account.analytic.skf.line",
    description = "Statistical Key Figure Entry",
    order = "date desc, id desc",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    indexes = [
        ("_skf_account_latest", "(skf_id, analytic_account_id, date DESC, id DESC)"),
    ],
)]
pub struct AccountAnalyticSkfLine {
    /// Parent SKF definition.
    #[field(
        many2one,
        comodel = "account.analytic.skf",
        required = true,
        ondelete = "cascade",
        index = true,
        string = "Statistical Key Figure"
    )]
    pub skf_id: Option<RecId>,
    /// Owning company.
    #[field(
        many2one,
        comodel = "res.company",
        related = "skf_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Measured cost center.
    #[field(
        many2one,
        comodel = "account.analytic.account",
        required = true,
        check_company = true,
        ondelete = "cascade",
        index = true,
        string = "Cost Center"
    )]
    pub analytic_account_id: Option<RecId>,
    /// Effective date of the measurement.
    #[field(date, required = true, index = true, string = "Date")]
    pub date: Option<Date>,
    /// Positive quantitative measure (e.g. 25 employees, 450.5 m2).
    #[field(float, digits = (16, 4), required = true, default = 0, string = "Quantity")]
    pub quantity: Decimal,
    /// Optional note.
    #[field(char, string = "Note")]
    pub note: Option<Arc<str>>,
}

#[methods(AccountAnalyticSkfLine, addon = "analytic")]
impl AccountAnalyticSkfLine {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountAnalyticSkfLine>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<erp_sdk::ValueMap> {
        let mut values: erp_sdk::ValueMap =
            sup.call(tx, this.as_records(), (names.clone(),)).await?;
        if names.iter().any(|n| n == "date") && !values.contains_key("date") {
            let today = this.env().context_today()?;
            values.insert("date".to_owned(), Value::Date(today));
        }
        Ok(values)
    }

    #[constrains("quantity")]
    async fn _check_quantity(
        this: &RecordSet<AccountAnalyticSkfLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        for qty in this.mapped(tx, AccountAnalyticSkfLine::QUANTITY).await? {
            if qty < Decimal::ZERO {
                return Err(Error::validation(
                    "Statistical Key Figure quantity cannot be negative.",
                ));
            }
        }
        Ok(())
    }
}

/// Post-schema migration for `analytic` 1.2: initialize center_type, cost_kind, active flags,
/// and root parent_path values for pre-existing analytic accounts.
#[erp_sdk::migration(addon = "analytic", version = "1.2", stage = post)]
async fn backfill_analytic_controlling_fields(
    tx: &mut Transaction,
    _from: &SemverVersion,
) -> Result<()> {
    tx.execute(
        "UPDATE account_analytic_account \
         SET center_type = COALESCE(center_type, 'cost_center'), \
             lock_primary_costs = COALESCE(lock_primary_costs, false), \
             lock_revenues = COALESCE(lock_revenues, false), \
             lock_secondary_costs = COALESCE(lock_secondary_costs, false), \
             lock_commitment = COALESCE(lock_commitment, false), \
             parent_path = COALESCE(parent_path, id::text || '/') \
         WHERE center_type IS NULL \
            OR lock_primary_costs IS NULL \
            OR lock_revenues IS NULL \
            OR lock_secondary_costs IS NULL \
            OR lock_commitment IS NULL \
            OR parent_path IS NULL",
        &[],
    )
    .await?;
    tx.execute(
        "UPDATE account_analytic_line \
         SET cost_kind = 'primary' WHERE cost_kind IS NULL",
        &[],
    )
    .await?;
    tx.execute(
        "UPDATE account_analytic_distribution_model \
         SET active = true WHERE active IS NULL",
        &[],
    )
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{is_center_valid_on, split_proportional_exact};
    use erp_sdk::{Date, Decimal};
    use std::str::FromStr;

    #[test]
    fn proportional_split_conserves_exact_total_with_cent_remainder() {
        let total = Decimal::from_str("1000.00").unwrap();
        let weights = vec![
            (1, Decimal::from_str("1").unwrap()),
            (2, Decimal::from_str("1").unwrap()),
            (3, Decimal::from_str("1").unwrap()),
        ];
        let shares = split_proportional_exact(total, &weights, 2).unwrap();
        assert_eq!(shares.len(), 3);
        let sum: Decimal = shares.iter().map(|(_, a)| *a).sum();
        assert_eq!(sum, total);
        assert_eq!(shares[0].1, Decimal::from_str("333.34").unwrap());
        assert_eq!(shares[1].1, Decimal::from_str("333.33").unwrap());
        assert_eq!(shares[2].1, Decimal::from_str("333.33").unwrap());
    }

    #[test]
    fn center_validity_window_checks_inclusive_bounds() {
        let d_from = Date::from_ymd(2026, 1, 1).unwrap();
        let d_to = Date::from_ymd(2026, 12, 31).unwrap();
        assert!(is_center_valid_on(
            Some(d_from),
            Some(d_to),
            Date::from_ymd(2026, 1, 1).unwrap()
        ));
        assert!(is_center_valid_on(
            Some(d_from),
            Some(d_to),
            Date::from_ymd(2026, 12, 31).unwrap()
        ));
        assert!(!is_center_valid_on(
            Some(d_from),
            Some(d_to),
            Date::from_ymd(2025, 12, 31).unwrap()
        ));
        assert!(!is_center_valid_on(
            Some(d_from),
            Some(d_to),
            Date::from_ymd(2027, 1, 1).unwrap()
        ));
    }
}
