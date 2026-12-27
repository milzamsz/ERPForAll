// SPDX-License-Identifier: MIT OR Apache-2.0
//! Tax definition foundation. Calculation, children and reference probes are separate slices.
pub(crate) mod company;
pub mod compute;
pub(crate) use company::reject_effective as reject_effective_company_defaults;
mod defaults;
mod exchange_rate;
mod group;
mod lifecycle;
mod product;
mod repartition;
pub mod settings;
pub(crate) use settings::repartition_lines_parameter;
mod uniqueness;
mod validation;
pub(crate) use validation::check_inventory_accounts;

use erp_sdk::Operation;
use erp_sdk::ValueMap;
use erp_sdk::prelude::*;
pub use group::AccountTaxGroup;
pub use repartition::AccountTaxRepartitionLine;
use std::collections::BTreeSet;

/// The refusal of a duplicate tax name (K2), our own wording. The index message in the
/// model attribute below repeats it word for word; the pre-check adds one line per duplicate.
pub(crate) const DUPLICATE_NAME: &str = "Each active tax name can be used once per company tree, tax type, tax scope and country: rename the tax or archive the existing one.";
/// The fields of the uniqueness key and its predicate (K3): a write that names none of
/// them cannot create a duplicate, so the pre-check does not run.
const KEY_FIELDS: [&str; 6] = [
    "name",
    "company_id",
    "type_tax_use",
    "tax_scope",
    "country_id",
    "active",
];

/// A company-owned tax definition. Monetary calculations are supplied by the shared tax kernel.
#[model(name = "account.tax", description = "Tax", order = "sequence, id", company_access = direct(field = "company_id", branch = "ancestor", empty = "deny"), company_match = "parent_of", unique_indexes = [("_active_source_name_uniq", "(root_company_id, (name ->> 'en_US'), type_tax_use, COALESCE(tax_scope, ''), country_id) WHERE active AND type_tax_use <> 'none'", "Each active tax name can be used once per company tree, tax type, tax scope and country: rename the tax or archive the existing one.")])]
pub struct AccountTax {
    /// Source-language name participates in uniqueness; translations remain ordinary labels.
    #[field(char, required = true, translate = true)]
    pub name: Option<Arc<str>>,
    /// The tax's business use.
    #[field(selection, selection = [("sale", "Sales"), ("purchase", "Purchases"), ("none", "Group member")], default = "sale", required = true, tracking = true)]
    pub type_tax_use: Option<Arc<str>>,
    /// Optional product scope.
    #[field(selection, selection = [("service", "Services"), ("consu", "Goods")])]
    pub tax_scope: Option<Arc<str>>,
    /// Formula support arrives with the kernel-dependent formula slice.
    #[field(selection, selection = [("percent", "Percentage"), ("fixed", "Fixed"), ("division", "Percentage of price"), ("group", "Group of taxes")], default = "percent", required = true, tracking = true)]
    pub amount_type: Option<Arc<str>>,
    /// Archived taxes are retained but do not reserve the active uniqueness key.
    #[field(boolean, default = true, required = true)]
    pub active: bool,
    /// Owning company, proposed from the active company.
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        readonly = true,
        ondelete = "restrict",
        index = true
    )]
    pub company_id: Option<RecId>,
    /// Derived company-tree identity (K1), computed from `company_id`; never accepted
    /// from callers.
    #[field(
        many2one,
        comodel = "res.company",
        compute = "_compute_root_company",
        store = true,
        required = true,
        readonly = true,
        ondelete = "restrict"
    )]
    pub root_company_id: Option<RecId>,
    /// Definition order.
    #[field(integer, default = 1)]
    pub sequence: i32,
    /// Exact decimal configuration amount (not binary floating point).
    #[field(float, digits = (16,4), default = 0, required = true, tracking = true)]
    pub amount: Decimal,
    /// Sanitized rich description.
    #[field(html, translate = true)]
    pub description: Option<Arc<str>>,
    /// Translated invoice label.
    #[field(char, translate = true)]
    pub invoice_label: Option<Arc<str>>,
    /// Invoice label, falling back to the name.
    #[field(char, compute = "_compute_labels")]
    pub tax_label: Option<Arc<str>>,
    /// Whether prices include this tax.
    #[field(boolean, compute = "_compute_price_include")]
    pub price_include: bool,
    /// Company-owned default shown beside the override.
    #[field(selection, selection = [("tax_excluded", "Tax excluded"), ("tax_included", "Tax included")], related = "company_id.account_price_include")]
    pub company_price_include: Option<Arc<str>>,
    /// Empty means use the company default.
    #[field(selection, selection = [("tax_excluded", "Tax excluded"), ("tax_included", "Tax included")], tracking = true)]
    pub price_include_override: Option<Arc<str>>,
    /// Stored calculation flag; its application belongs to the tax kernel.
    #[field(boolean, default = false, tracking = true)]
    pub include_base_amount: bool,
    /// Whether an earlier tax may enlarge this tax's base.
    #[field(boolean, default = true, tracking = true)]
    pub is_base_affected: bool,
    /// The rate that brings the tax into company currency on a document in another currency: the one
    /// of the document, or the rate of type `tax` on its tax date (`invoice::sync::tax_rate`).
    #[field(
        selection,
        selection = [("document", "Rate of the document"), ("tax", "Tax rate")],
        default = "document",
        tracking = true,
        string = "Exchange Rate",
        help = "Documents in another currency book this tax at the rate of the document, or at the rate of type Tax that is valid on the tax date."
    )]
    pub exchange_rate: Option<Arc<str>>,
    /// Include the full non-recoverable tax when valuing purchased stock.
    #[field(
        boolean,
        default = false,
        tracking = true,
        string = "Include in Inventory Cost",
        help = "For a fully non-recoverable purchase tax. With perpetual posting, include it in the receipt cost and clear it with the goods on the vendor bill. Do not add it again as a landed cost."
    )]
    pub capitalize_stock_tax: bool,
    /// Propagate analytic information to tax lines.
    #[field(boolean)]
    pub analytic: bool,
    /// Totals grouping.
    #[field(
        many2one,
        comodel = "account.tax.group",
        required = true,
        ondelete = "restrict"
    )]
    pub tax_group_id: Option<RecId>,
    /// Tax jurisdiction.
    #[field(
        many2one,
        comodel = "res.country",
        required = true,
        ondelete = "restrict"
    )]
    pub country_id: Option<RecId>,
    /// Jurisdiction code.
    #[field(char, related = "country_id.code")]
    pub country_code: Option<Arc<str>>,
    /// Canonical owned lines for both document kinds; a copy of the tax repeats them.
    #[field(
        one2many,
        comodel = "account.tax.repartition.line",
        inverse_name = "tax_id",
        copy = true
    )]
    pub repartition_line_ids: Vec<RecId>,
    /// Invoice distribution.
    #[field(
        one2many,
        comodel = "account.tax.repartition.line",
        inverse_name = "tax_id",
        domain = [("document_type", "=", "invoice")]
    )]
    pub invoice_repartition_line_ids: Vec<RecId>,
    /// Refund distribution.
    #[field(
        one2many,
        comodel = "account.tax.repartition.line",
        inverse_name = "tax_id",
        domain = [("document_type", "=", "refund")]
    )]
    pub refund_repartition_line_ids: Vec<RecId>,
    /// Rich legal notes, sanitized at the field boundary.
    #[field(html, translate = true)]
    pub invoice_legal_notes: Option<Arc<str>>,
    /// Whether the invoice tax distribution contains negative factors.
    #[field(boolean, compute = "_compute_distribution")]
    pub has_negative_factor: bool,
    /// Exact sum of invoice tax factors excluded from closing.
    #[field(float, digits = 0, compute = "_compute_distribution")]
    pub non_deductible_amount: Decimal,
    /// Referencing addons extend the probe before adding usage links.
    #[field(boolean, compute = "_compute_is_used")]
    pub is_used: bool,
    /// Internal row-version fence for concurrent distribution edits; not operator configuration.
    #[field(integer, readonly = true, copy = false)]
    pub repartition_serial: i32,
    /// Positions in which this tax is available.
    #[field(
        many2many,
        comodel = "account.fiscal.position",
        relation = "account_fiscal_position_account_tax_rel",
        column1 = "account_tax_id",
        column2 = "account_fiscal_position_id"
    )]
    pub fiscal_position_ids: Vec<RecId>,
    /// Source taxes replaced by this tax. A copy replaces nothing until somebody says so.
    #[field(
        many2many,
        comodel = "account.tax",
        relation = "account_tax_alternatives",
        column1 = "dest_tax_id",
        column2 = "src_tax_id",
        copy = false
    )]
    pub original_tax_ids: Vec<RecId>,
    /// Inverse replacement relation, derived from the same relation table.
    #[field(
        many2many,
        comodel = "account.tax",
        relation = "account_tax_alternatives",
        column1 = "src_tax_id",
        column2 = "dest_tax_id",
        readonly = true,
        copy = false
    )]
    pub replacing_tax_ids: Vec<RecId>,
    /// A global tax or a tax belonging to its company's domestic position.
    #[field(boolean, compute = "_compute_fpos_domestic")]
    pub is_domestic: bool,
}

#[methods(AccountTax, addon = "account")]
impl AccountTax {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<AccountTax>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let requested = defaults::requested(&names, true);
        let values = sup.call(tx, this.as_records(), (requested,)).await?;
        defaults::complete(this.as_records(), tx, &names, values, true).await
    }
    #[method(override)]
    async fn create(
        this: &RecordSet<AccountTax>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let records = this.as_records();
        admit(records, tx, &vals_list, Operation::Create).await?;
        for vals in &mut vals_list {
            reject_internal(vals)?;
            defaults::for_create(records, tx, vals, true).await?;
            company_defaults(records, tx, vals, true).await?;
            vals.insert("repartition_serial".into(), Cell::Int(0));
            repartition::defaults(vals);
            repartition::admit_size(vals, tx).await?;
        }
        uniqueness::check(records, tx, &vals_list, false).await?;
        let guard = lifecycle::Guard::enter(tx, &[]).await?;
        let created: Records = sup.call(tx, records, (vals_list,)).await?;
        guard.add(&created.ids())?;
        guard.validate(tx, records.env()).await?;
        Ok(created)
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<AccountTax>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.as_records();
        admit(records, tx, std::slice::from_ref(&vals), Operation::Write).await?;
        reject_internal(&vals)?;
        repartition::admit_size(&vals, tx).await?;
        if matches!(vals.get("active"), Some(Cell::Bool(false))) {
            tx.flush().await?;
            if !tx
                .query(
                    "SELECT 1 FROM res_company WHERE account_sale_tax_id = ANY($1::int8[]) \
                 OR account_purchase_tax_id = ANY($1::int8[]) LIMIT 1",
                    &[&records.ids()],
                )
                .await?
                .is_empty()
            {
                return Err(Error::validation(
                    "Choose another default tax for the company before archiving this tax.",
                ));
            }
        }
        let guard = lifecycle::Guard::enter(tx, &records.ids()).await?;
        // The purchase bridge counts orders here, including receipts awaiting a bill.
        // Their frozen receipt costs and the later credits must use the same tax policy.
        if let Some(value) = vals.get("capitalize_stock_tax") {
            let include = matches!(value, Cell::Bool(true));
            let flags = records.cells(tx, "capitalize_stock_tax").await?;
            let used: Vec<bool> = records.call(tx, "_is_used", ()).await?;
            if flags
                .into_iter()
                .zip(used)
                .any(|(old, used)| used && matches!(old, Cell::Bool(true)) != include)
            {
                return Err(Error::validation(
                    "The inventory cost setting of a tax in use cannot change. Duplicate the tax for new purchases.",
                ));
            }
        }
        let mut proposed = vals;
        // a new company moves only the derived root; country and tax group stay as they are
        if proposed.contains("company_id") {
            admit_company(records, tx, &mut proposed).await?;
        }
        if KEY_FIELDS.iter().any(|field| proposed.contains(field)) {
            let candidates = vec![proposed.clone(); records.len()];
            uniqueness::check(records, tx, &candidates, true).await?;
        }
        let check_positions = proposed.contains("company_id") || proposed.contains("type_tax_use");
        if check_positions {
            // Serialize with a concurrent mapping edit in either the old or new company.
            crate::fpos::fence_tax_change(records, tx, std::slice::from_ref(&proposed)).await?;
        }
        sup.call(tx, records, (proposed,)).await?;
        if check_positions {
            crate::fpos::tax_line::validate(tx, &[], &records.ids()).await?;
        }
        guard.validate(tx, records.env()).await
    }
    /// A copy gets a name of its own, because active taxes of one kind may not share a name.
    #[method(override)]
    async fn copy_data(
        this: &RecordSet<AccountTax>,
        tx: &mut Transaction,
        defaults: Option<ValueMap>,
        sup: Super,
    ) -> Result<Vec<Option<ValueMap>>> {
        let named = defaults.as_ref().is_some_and(|v| v.contains_key("name"));
        let mut copies: Vec<Option<ValueMap>> =
            sup.call(tx, this.as_records(), (defaults,)).await?;
        if named {
            return Ok(copies);
        }
        tx.flush().await?;
        for values in copies.iter_mut().flatten() {
            let Some(Value::Map(names)) = values.get("name") else {
                return Err(Error::invariant("A copied tax has no translated name."));
            };
            let source = match names.get("en_US") {
                Some(Value::Str(name)) => name.to_string(),
                other => return Err(Error::invariant(format!("Invalid tax name: {other:?}"))),
            };
            let taken = tx
                .query(
                    "SELECT name->>'en_US' FROM account_tax WHERE starts_with(name->>'en_US', $1)",
                    &[&format!("{source} (copy")],
                )
                .await?
                .iter()
                .map(|row| row.try_get(0))
                .collect::<std::result::Result<BTreeSet<String>, _>>()
                .map_err(|error| Error::db(format!("Naming a copied tax: {error}")))?;
            let suffix = std::iter::once(" (copy)".to_owned())
                .chain((2..).map(|n: u32| format!(" (copy {n})")))
                .find(|suffix| !taken.contains(&format!("{source}{suffix}")))
                .ok_or_else(|| Error::validation("No free name is left for a copied tax."))?;
            let copied: ValueMap = names
                .iter()
                .map(|(language, name)| match name {
                    Value::Str(name) => (
                        language.clone(),
                        Value::Str(format!("{name}{suffix}").into()),
                    ),
                    other => (language.clone(), other.clone()),
                })
                .collect();
            values.insert("name".into(), Value::Map(Arc::new(copied)));
        }
        Ok(copies)
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<AccountTax>, tx: &mut Transaction, sup: Super) -> Result<()> {
        this.as_records()
            .check_access(tx, Operation::Unlink)
            .await?;
        let used: Vec<bool> = this.as_records().call(tx, "_is_used", ()).await?;
        if used.len() != this.len() {
            return Err(Error::programming(
                "Tax usage probe returned the wrong number of rows.",
            ));
        }
        if used.into_iter().any(|used| used) {
            return Err(Error::validation(
                "A tax that is in use cannot be deleted: archive it instead.",
            ));
        }
        let guard = lifecycle::Guard::enter(tx, &this.ids()).await?;
        guard.deleting(&this.ids())?;
        sup.call(tx, this.as_records(), ()).await
    }
    /// Extend this batch probe when introducing a relation that makes a tax used.
    /// Here: the taxes of journal items, and the taxes that made a tax item.
    #[method]
    async fn _is_used(this: &RecordSet<AccountTax>, tx: &mut Transaction) -> Result<Vec<bool>> {
        used_by(
            this.as_records(),
            tx,
            "EXISTS (SELECT 1 FROM account_move_line_account_tax_rel r WHERE r.account_tax_id=t.id) \
             OR EXISTS (SELECT 1 FROM account_tax_repartition_line d \
                        JOIN account_move_line l ON l.tax_repartition_line_id=d.id \
                        WHERE d.tax_id=t.id)",
        )
        .await
    }
    #[compute(depends = [])]
    async fn _compute_is_used(
        this: &RecordSet<AccountTax>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountTax>,
    ) -> Result<()> {
        let used: Vec<bool> = this.as_records().call(tx, "_is_used", ()).await?;
        if used.len() != this.len() {
            return Err(Error::programming(
                "Tax usage probe returned the wrong number of rows.",
            ));
        }
        for (i, used) in used.into_iter().enumerate() {
            out.set(i, AccountTax::IS_USED, used)?;
        }
        Ok(())
    }
    /// The first company of the tax company's parent path (K1). A company's parent never
    /// changes (`res.company` refuses `parent_id`), so `company_id` is the only dependency.
    #[compute(depends = ["company_id"], reads = ["company_id.parent_path"])]
    fn _compute_root_company(batch: &mut Batch<'_, AccountTax>) -> Result<()> {
        for i in batch.indices() {
            let root = match batch.get(i, AccountTax::COMPANY_ID)? {
                Some(company) => {
                    let path = batch.value_of(erp_addon_base::ResCompany::PARENT_PATH, company)?;
                    match path.as_deref().and_then(|p| p.split('/').next()) {
                        Some(first) if !first.is_empty() => Some(
                            first
                                .parse::<i64>()
                                .ok()
                                .and_then(RecId::from_real)
                                .ok_or_else(|| {
                                    Error::internal(format!(
                                        "company {} has the parent path {path:?}",
                                        company.get()
                                    ))
                                })?,
                        ),
                        _ => Some(company),
                    }
                }
                None => None,
            };
            batch.set(i, AccountTax::ROOT_COMPANY_ID, root)?;
        }
        Ok(())
    }
    #[compute(depends = ["name", "invoice_label"], depends_context = ["lang"])]
    async fn _compute_labels(
        this: &RecordSet<AccountTax>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountTax>,
    ) -> Result<()> {
        for (i, tax) in this.iter().enumerate() {
            let label = tax.get(tx, AccountTax::INVOICE_LABEL).await?;
            let label = match label {
                Some(s) if !s.is_empty() => Some(s),
                _ => tax.get(tx, AccountTax::NAME).await?,
            };
            out.set(i, AccountTax::TAX_LABEL, label)?;
        }
        Ok(())
    }
    #[compute(depends = ["price_include_override", "company_id.account_price_include"])]
    async fn _compute_price_include(
        this: &RecordSet<AccountTax>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountTax>,
    ) -> Result<()> {
        for (i, tax) in this.iter().enumerate() {
            let value = tax.get(tx, AccountTax::PRICE_INCLUDE_OVERRIDE).await?;
            let value = match value {
                Some(s) if !s.is_empty() => Some(s),
                _ => tax.get(tx, AccountTax::COMPANY_PRICE_INCLUDE).await?,
            };
            out.set(
                i,
                AccountTax::PRICE_INCLUDE,
                value.as_deref() == Some("tax_included"),
            )?;
        }
        Ok(())
    }
    #[compute(depends = ["repartition_line_ids.factor_percent", "repartition_line_ids.document_type", "repartition_line_ids.repartition_type", "repartition_line_ids.use_in_tax_closing"])]
    async fn _compute_distribution(
        this: &RecordSet<AccountTax>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountTax>,
    ) -> Result<()> {
        for (i, tax) in this.iter().enumerate() {
            let (negative, share) = validation::derived(tax.as_records(), tx).await?;
            out.set(i, AccountTax::HAS_NEGATIVE_FACTOR, negative)?;
            out.set(i, AccountTax::NON_DEDUCTIBLE_AMOUNT, share)?;
        }
        Ok(())
    }
    #[constrains("tax_group_id", "country_id")]
    async fn _check_group(this: &RecordSet<AccountTax>, tx: &mut Transaction) -> Result<()> {
        for tax in this.iter() {
            let group = tax.as_records().related(tx, "tax_group_id").await?;
            let country = group.cell(tx, "country_id").await?;
            if !country.is_null() && country != tax.as_records().cell(tx, "country_id").await? {
                return Err(Error::validation(
                    "The tax group belongs to another country than the tax: choose a tax group of the tax's country, or one without a country.",
                ));
            }
        }
        Ok(())
    }
    #[onchange("price_include_override", "price_include")]
    async fn _onchange_price(
        this: &RecordSet<AccountTax>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        if this.get(tx, AccountTax::PRICE_INCLUDE).await? {
            this.as_records()
                .write_base(
                    tx,
                    RawVals::new().set_cell("include_base_amount", Cell::Bool(true)),
                )
                .await?;
        }
        Ok(OnchangeResult::none())
    }
}

/// The taxes selected for inventory cost, shared by purchase orders and vendor bills.
///
/// # Errors
///
/// Returns the access or read error of the selected taxes.
pub async fn inventory_taxes(
    env: &Env,
    tx: &mut Transaction,
    ids: &BTreeSet<i64>,
) -> Result<BTreeSet<i64>> {
    if ids.is_empty() {
        return Ok(BTreeSet::new());
    }
    let taxes = env.records("account.tax")?.browse(ids.iter().copied())?;
    let flags = taxes.cells(tx, "capitalize_stock_tax").await?;
    Ok(taxes
        .ids()
        .into_iter()
        .zip(flags)
        .filter_map(|(id, flag)| matches!(flag, Cell::Bool(true)).then_some(id))
        .collect())
}

/// Which of `taxes` meet `condition`, SQL on the tax `t`, for an implementation of `_is_used`.
///
/// # Errors
///
/// The errors of the statement.
pub async fn used_by(taxes: &Records, tx: &mut Transaction, condition: &str) -> Result<Vec<bool>> {
    tx.flush().await?;
    let ids = taxes.ids();
    let used = tx
        .query(
            &format!(
                "SELECT t.id::int8 FROM account_tax t WHERE t.id=ANY($1::int8[]) AND ({condition})"
            ),
            &[&ids],
        )
        .await?
        .iter()
        .map(|row| row.try_get::<_, i64>(0))
        .collect::<std::result::Result<Vec<_>, _>>()
        .map_err(|error| Error::db(format!("Reading the use of the taxes: {error}")))?;
    Ok(ids.iter().map(|id| used.contains(id)).collect())
}

/// Before 1.51 a line did not show its archived taxes, and a tax that somebody chose instead was
/// added beside the hidden one. Such a line would now calculate both. This removes the archived
/// link where the stored amounts prove that they were made without it; other lines keep theirs.
///
/// `links` is the relation table, `column` its line, and `lines` selects the id, untaxed amount,
/// tax amount and rounding of each line, and whether its amounts are final.
///
/// # Errors
///
/// The errors of the statement.
pub async fn drop_replaced(
    tx: &mut Transaction,
    links: &str,
    column: &str,
    lines: &str,
) -> Result<()> {
    tx.execute(
        &format!(
            "WITH stale AS (
                 SELECT l.id FROM ({lines}) l(id, net, tax, step, booked)
                 JOIN {links} r ON r.{column}=l.id JOIN account_tax t ON t.id=r.account_tax_id
                 WHERE l.id IN (SELECT a.{column} FROM {links} a
                                JOIN account_tax h ON h.id=a.account_tax_id AND NOT h.active)
                 GROUP BY l.id, l.net, l.tax, l.step, l.booked
                 HAVING (l.booked OR bool_or(t.active))
                    AND bool_and(t.amount_type='percent' AND 100=(
                        SELECT SUM(d.factor_percent) FROM account_tax_repartition_line d
                        WHERE d.tax_id=t.id AND d.document_type='invoice' AND d.repartition_type='tax'))
                    AND abs(l.tax-l.net*COALESCE(SUM(t.amount) FILTER (WHERE t.active),0)/100)<=2*l.step
                    AND abs(l.tax-l.net*SUM(t.amount)/100)>2*l.step
             )
             DELETE FROM {links} r USING stale, account_tax t
             WHERE r.{column}=stale.id AND t.id=r.account_tax_id AND NOT t.active AND t.amount<>0"
        ),
        &[],
    )
    .await?;
    Ok(())
}

/// The journal items of [`drop_replaced`]. A posted item without any tax amount was booked without
/// its archived tax, also when nobody chose another one, and its credit note has to repeat that.
#[erp_sdk::migration(addon = "account", version = "1.51", stage = post)]
pub async fn drop_replaced_taxes(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    drop_replaced(
        tx,
        "account_move_line_account_tax_rel",
        "account_move_line_id",
        "SELECT i.id, i.price_subtotal, i.price_total-i.price_subtotal, c.rounding, m.state='posted'
         FROM account_move_line i JOIN account_move m ON m.id=i.move_id
         JOIN res_currency c ON c.id=m.currency_id
         WHERE i.display_type='product' AND m.move_type<>'entry'",
    )
    .await
}

fn reject_internal(vals: &RawVals) -> Result<()> {
    if vals.contains("root_company_id") || vals.contains("repartition_serial") {
        return Err(Error::validation(
            "root_company_id and repartition_serial are derived tax fields and cannot be supplied.",
        ));
    }
    Ok(())
}

pub(crate) async fn admit(
    records: &Records,
    tx: &mut Transaction,
    vals: &[RawVals],
    operation: Operation,
) -> Result<()> {
    records.check_access(tx, operation).await?;
    for row in vals {
        for name in row
            .iter()
            .map(|(n, _)| n)
            .chain(row.iter_commands().map(|(n, _)| n))
        {
            if !tx
                .has_field_access(records.env(), records.spec().name, name, FieldOp::Write)
                .await?
            {
                return Err(Error::access(format!(
                    "Field {}.{name} cannot be written.",
                    records.spec().name
                )));
            }
        }
    }
    Ok(())
}

/// The given company, or the active one, admitted for the caller and set in `vals`.
async fn admit_company(model: &Records, tx: &mut Transaction, vals: &mut RawVals) -> Result<i64> {
    let company = match vals.get("company_id") {
        Some(Cell::Id(id)) if *id > 0 => *id,
        Some(other) => return Err(Error::validation(format!("Invalid tax company: {other:?}"))),
        None => model
            .env()
            .company_id()?
            .ok_or_else(|| Error::validation("Select a company before configuring taxes."))?,
    };
    if !model.env().is_superuser() {
        let active: Vec<i64> = model.env().companies()?.iter().map(|id| id.get()).collect();
        let allowed = tx.query("SELECT EXISTS (SELECT 1 FROM res_company owner JOIN res_company selected ON selected.parent_path LIKE owner.parent_path || '%' WHERE owner.id=$1 AND selected.id=ANY($2::int8[]))", &[&company, &active]).await?;
        let allowed: bool = allowed[0]
            .try_get(0)
            .map_err(|e| Error::db(format!("Tax company admission: {e}")))?;
        if !allowed {
            return Err(Error::access(
                "The tax company is outside the active company hierarchy.",
            ));
        }
    }
    vals.insert("company_id".into(), Cell::Id(company));
    model
        .env()
        .records("res.company")?
        .browse([company])?
        .check_access(tx, Operation::Read)
        .await?;
    Ok(company)
}

pub(crate) async fn company_defaults(
    model: &Records,
    tx: &mut Transaction,
    vals: &mut RawVals,
    tax: bool,
) -> Result<()> {
    let company = admit_company(model, tx, vals).await?;
    let company_record = model.env().records("res.company")?.browse([company])?;
    if !vals.contains("country_id") {
        let fiscal = company_record.cell(tx, "account_fiscal_country_id").await?;
        let country = if fiscal.is_null() {
            company_record
                .related(tx, "partner_id")
                .await?
                .cell(tx, "country_id")
                .await?
        } else {
            fiscal
        };
        vals.insert("country_id".into(), country);
    }
    if tax && !vals.contains("tax_group_id") {
        let groups = model.env().records("account.tax.group")?;
        for country in [
            vals.get("country_id").cloned().unwrap_or(Cell::Null),
            Cell::Null,
        ] {
            let value = match country {
                Cell::Id(id) => erp_sdk::domain::Value::from(id),
                Cell::Null => erp_sdk::domain::Value::from(false),
                _ => return Err(Error::validation("A tax needs a country.")),
            };
            let domain = Domain::and([
                Domain::condition("company_id", Operator::ParentOf, company)?,
                Domain::condition("country_id", Operator::Eq, value)?,
            ]);
            let found = groups
                .search_with(tx, &domain, &SearchOptions::new().limit(1))
                .await?;
            if let Some(id) = found.ids().first() {
                vals.insert("tax_group_id".into(), Cell::Id(*id));
                break;
            }
        }
    }
    Ok(())
}
