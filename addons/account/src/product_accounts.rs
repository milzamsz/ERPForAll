// SPDX-License-Identifier: MIT OR Apache-2.0
//! Posting accounts on catalog records, scoped to the document company.
use erp_addon_product::{ProductCategory, ProductTemplate};
use erp_sdk::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

use crate::mapping::DefaultRole;
use crate::moves::id_cell;

const TEMPLATE: [&str; 2] = ["property_account_income_id", "property_account_expense_id"];
const CATEGORY: [&str; 2] = [
    "property_account_income_categ_id",
    "property_account_expense_categ_id",
];

#[extend(ProductTemplate, addon = "account")]
struct TemplateAccounts {
    #[field(
        many2one,
        comodel = "account.account",
        company_dependent = true,
        check_company = true,
        domain = [("active", "=", true), ("account_type", "not in", ["asset_receivable","liability_payable","asset_cash","liability_credit_card","off_balance"])],
        string = "Income account"
    )]
    pub property_account_income_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        company_dependent = true,
        check_company = true,
        domain = [("active", "=", true), ("account_type", "not in", ["asset_receivable","liability_payable","asset_cash","liability_credit_card","off_balance"])],
        string = "Expense account"
    )]
    pub property_account_expense_id: Option<RecId>,
}

#[extend(ProductCategory, addon = "account")]
struct CategoryAccounts {
    #[field(
        many2one,
        comodel = "account.account",
        company_dependent = true,
        check_company = true,
        domain = [("active", "=", true), ("account_type", "not in", ["asset_receivable","liability_payable","asset_cash","liability_credit_card","off_balance"])],
        string = "Income account"
    )]
    pub property_account_income_categ_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.account",
        company_dependent = true,
        check_company = true,
        domain = [("active", "=", true), ("account_type", "not in", ["asset_receivable","liability_payable","asset_cash","liability_credit_card","off_balance"])],
        string = "Expense account"
    )]
    pub property_account_expense_categ_id: Option<RecId>,
}

pub(crate) async fn admit_templates(
    tx: &mut Transaction,
    env: &Env,
    rows: &[RawVals],
    create: bool,
) -> Result<()> {
    admit(tx, env, rows, TEMPLATE, create).await
}

#[methods(ProductCategory, addon = "account")]
impl CategoryAccounts {
    #[method(override)]
    async fn create(
        this: &RecordSet<ProductCategory>,
        tx: &mut Transaction,
        rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        crate::tax::admit(this.as_records(), tx, &rows, erp_sdk::Operation::Create).await?;
        admit(tx, this.env(), &rows, CATEGORY, true).await?;
        sup.call(tx, this.as_records(), (rows,)).await
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<ProductCategory>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        crate::tax::admit(
            this.as_records(),
            tx,
            std::slice::from_ref(&vals),
            erp_sdk::Operation::Write,
        )
        .await?;
        admit(tx, this.env(), std::slice::from_ref(&vals), CATEGORY, false).await?;
        sup.call(tx, this.as_records(), (vals,)).await
    }
}

async fn admit(
    tx: &mut Transaction,
    env: &Env,
    rows: &[RawVals],
    fields: [&str; 2],
    create: bool,
) -> Result<()> {
    let mut accounts = BTreeSet::new();
    let mut supplied = false;
    for field in fields {
        let default = if create {
            env.context().get(&format!("default_{field}"))
        } else {
            None
        };
        for row in rows {
            let value = row
                .get(field)
                .map(Value::from_cell)
                .or_else(|| default.clone());
            if let Some(value) = value {
                supplied = true;
                match value {
                    Value::Int(id) if id > 0 => {
                        accounts.insert(id);
                    }
                    Value::False | Value::Bool(false) => {}
                    _ => {
                        return Err(Error::validation(
                            "Choose a posting account or clear the selection.",
                        ));
                    }
                }
            }
        }
    }
    if !supplied {
        return Ok(());
    }
    if !env.su() && !tx.has_group(env, "account.group_account_user").await? {
        return Err(Error::access(
            "Only accounting users may change product posting accounts.",
        ));
    }
    if !accounts.is_empty() {
        let company = env.company_id()?.ok_or_else(|| {
            Error::validation("Select a company to configure product posting accounts.")
        })?;
        check_accounts(tx, env, company, &accounts).await?;
    }
    Ok(())
}

/// Validate every distinct selected account under the caller and the target company's chart.
async fn check_accounts(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    ids: &BTreeSet<i64>,
) -> Result<()> {
    if ids.is_empty() {
        return Ok(());
    }
    let path = env
        .records("res.company")?
        .browse([company])?
        .cell(tx, "parent_path")
        .await?;
    let path = match &path {
        Cell::Str(path) => Some(path.as_ref()),
        Cell::Null => None,
        _ => return Err(Error::invariant("Invalid company hierarchy.")),
    };
    let eligible = env
        .records("account.account")?
        .search(
            tx,
            &Domain::and([
                Domain::condition("id", Operator::In, ids.iter().copied().collect::<Vec<_>>())?,
                Domain::condition("active", Operator::Eq, true)?,
                Domain::condition(
                    "company_ids",
                    Operator::In,
                    crate::invoice::company_with_parents(company, path)?,
                )?,
            ]),
        )
        .await?;
    if eligible.len() != ids.len()
        || eligible
            .cells(tx, "account_type")
            .await?
            .iter()
            .any(|kind| !matches!(kind, Cell::Str(name) if DefaultRole::Income.accepts(name)))
    {
        return Err(Error::validation(
            "Choose an active posting account available to the document company.",
        ));
    }
    Ok(())
}

/// The configured accounts, refused when one of them cannot be posted to.
pub(crate) async fn product_accounts(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    sale: bool,
    variants: &BTreeSet<i64>,
) -> Result<BTreeMap<i64, i64>> {
    let found = configured_accounts(tx, env, company, sale, variants).await?;
    let env = env.with_company(company)?;
    check_accounts(tx, &env, company, &found.values().copied().collect()).await?;
    Ok(found)
}

/// Resolve each variant once per company and side. Walk shared category ancestors in batches.
async fn configured_accounts(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    sale: bool,
    variants: &BTreeSet<i64>,
) -> Result<BTreeMap<i64, i64>> {
    let mut result = BTreeMap::new();
    if variants.is_empty() {
        return Ok(result);
    }
    let env = env.with_company(company)?;
    let side = usize::from(!sale);
    let products = env
        .records("product.product")?
        .browse(variants.iter().copied())?;
    let mut pending: BTreeMap<i64, Vec<i64>> = BTreeMap::new();
    for ((id, account), category) in products
        .ids()
        .into_iter()
        .zip(products.cells(tx, TEMPLATE[side]).await?)
        .zip(products.cells(tx, "categ_id").await?)
    {
        if let Some(account) = id_cell(Some(&account), TEMPLATE[side])? {
            result.insert(id, account);
        } else if let Some(category) = id_cell(Some(&category), "categ_id")? {
            pending.entry(category).or_default().push(id);
        }
    }
    // Read both the category and all parent IDs from the materialized path. A shared ancestor
    // is loaded once, regardless of how many descendants occur on the same invoice.
    let categories = env
        .records("product.category")?
        .browse(pending.keys().copied())?;
    let mut ancestors = BTreeSet::new();
    let mut paths = Vec::new();
    for (id, path) in categories
        .ids()
        .into_iter()
        .zip(categories.cells(tx, "parent_path").await?)
    {
        let path = match path {
            Cell::Str(path) => crate::invoice::ancestor_path("product category", id, Some(&path))?,
            Cell::Null => vec![id],
            _ => return Err(Error::invariant("Invalid product category hierarchy.")),
        };
        ancestors.extend(path.iter().copied());
        paths.push((id, path));
    }
    let parents = env.records("product.category")?.browse(ancestors)?;
    let mut configured = BTreeMap::new();
    for (id, value) in parents
        .ids()
        .into_iter()
        .zip(parents.cells(tx, CATEGORY[side]).await?)
    {
        if let Some(account) = id_cell(Some(&value), CATEGORY[side])? {
            configured.insert(id, account);
        }
    }
    for (category, path) in paths {
        if let Some(account) = path.into_iter().rev().find_map(|id| configured.get(&id)) {
            for id in &pending[&category] {
                result.insert(*id, *account);
            }
        }
    }
    Ok(result)
}

/// The account that a vendor bill of `company` will propose for each product, for budgets that
/// must know it before the bill exists. A product without a known account is left out. The vendor is
/// not known here, so an account that its fiscal position replaces on the bill is not foreseen.
///
/// # Errors
///
/// Product, company or account access failure, an invalid company default, or a database error.
pub async fn expected_bill_accounts(
    tx: &mut Transaction,
    env: &Env,
    company: i64,
    date: Date,
    products: &BTreeSet<i64>,
) -> Result<BTreeMap<i64, i64>> {
    let mut found = configured_accounts(tx, env, company, false, products).await?;
    if found.len() < products.len() {
        // a buyer may not read journals; only the id of the default account is used
        let env = env.with_company(company)?.sudo(true);
        let document = Document {
            company,
            sale: false,
            partner: None,
            journal: crate::invoice::find_journal(tx, &env, company, "purchase", None).await?,
            date: Some(date),
        };
        if let Some(account) = Fallbacks::default().get(tx, &env, document, true).await? {
            for &product in products {
                found.entry(product).or_insert(account);
            }
        }
    }
    if tx.registry().model("stock.posting.book").is_some() {
        // The bill of a stock product clears its receipt. The cost becomes an expense on issue.
        let ids: Vec<i64> = products.iter().copied().collect();
        for row in tx
            .query(
                "SELECT p.id::int8 FROM product_product p JOIN product_template t ON t.id=p.product_tmpl_id
                 WHERE p.id=ANY($1::int8[]) AND t.is_storable AND EXISTS (
                     SELECT 1 FROM stock_posting_book b WHERE b.company_id=$2 AND b.purpose='primary' AND b.published
                     AND $3::date <@ daterange(b.effective_from,b.effective_to,'[]'))",
                &[&ids, &company, &date],
            )
            .await?
        {
            let product: i64 = row
                .try_get(0)
                .map_err(|e| Error::db(format!("The stock products could not be read: {e}")))?;
            found.remove(&product);
        }
    }
    Ok(found)
}

/// What decides the default accounts of an invoice.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Document {
    pub(crate) company: i64,
    pub(crate) sale: bool,
    pub(crate) partner: Option<i64>,
    pub(crate) journal: Option<i64>,
    pub(crate) date: Option<Date>,
}

struct PendingLine {
    index: usize,
    product: Option<i64>,
    document: Document,
}

/// Company/chart and journal fallback values are shared by all lines in this creation call.
#[derive(Default)]
struct Fallbacks {
    charts: BTreeMap<(i64, bool, Option<Date>), Option<i64>>,
    journals: BTreeMap<i64, Option<i64>>,
}

impl Fallbacks {
    async fn get(
        &mut self,
        tx: &mut Transaction,
        env: &Env,
        doc: Document,
        has_product: bool,
    ) -> Result<Option<i64>> {
        if has_product {
            let key = (doc.company, doc.sale, doc.date);
            let account = if let Some(cached) = self.charts.get(&key) {
                *cached
            } else {
                let role = if doc.sale {
                    DefaultRole::Income
                } else {
                    DefaultRole::Expense
                };
                let date = doc.date.map_or(
                    crate::mapping::ResolutionDate::Current,
                    crate::mapping::ResolutionDate::Document,
                );
                let found = crate::mapping::CompanyDefault::new(doc.company, role)?
                    .resolve_as(tx, env, date)
                    .await?;
                self.charts.insert(key, found);
                found
            };
            if account.is_some() {
                return Ok(account);
            }
        }
        let Some(journal) = doc.journal else {
            return Ok(None);
        };
        if let Some(cached) = self.journals.get(&journal) {
            return Ok(*cached);
        }
        let cell = env
            .records("account.journal")?
            .browse([journal])?
            .cell(tx, "default_account_id")
            .await?;
        let account = id_cell(Some(&cell), "default_account_id")?;
        self.journals.insert(journal, account);
        Ok(account)
    }
}

/// The account that a line of each product gets on `document`.
pub(crate) async fn propose(
    tx: &mut Transaction,
    env: &Env,
    document: Document,
    products: &BTreeSet<i64>,
) -> Result<BTreeMap<i64, i64>> {
    let env = env.with_company(document.company)?;
    let mut found = product_accounts(tx, &env, document.company, document.sale, products).await?;
    if found.len() < products.len()
        && let Some(account) = Fallbacks::default().get(tx, &env, document, true).await?
    {
        for product in products {
            found.entry(*product).or_insert(account);
        }
    }
    let accounts = found.values().copied().collect();
    let mapped = crate::fpos::partner_accounts(tx, &env, document.partner, accounts).await?;
    for account in found.values_mut() {
        *account = mapped.get(account).copied().unwrap_or(*account);
    }
    Ok(found)
}

/// The invoices among the entries `ids`.
async fn documents(
    tx: &mut Transaction,
    env: &Env,
    ids: BTreeSet<i64>,
) -> Result<BTreeMap<i64, Document>> {
    let moves = env.records("account.move")?.browse(ids)?;
    let kinds = moves.cells(tx, "move_type").await?;
    let companies = moves.cells(tx, "company_id").await?;
    let partners = moves.cells(tx, "partner_id").await?;
    let journals = moves.cells(tx, "journal_id").await?;
    let dates = moves.cells(tx, "date").await?;
    let mut docs = BTreeMap::new();
    for (((((id, kind), company), partner), journal), date) in moves
        .ids()
        .into_iter()
        .zip(kinds)
        .zip(companies)
        .zip(partners)
        .zip(journals)
        .zip(dates)
    {
        let Cell::Str(kind) = kind else { continue };
        if !crate::invoice::is_invoice(&kind) {
            continue;
        }
        let company = id_cell(Some(&company), "company_id")?
            .ok_or_else(|| Error::invariant("An invoice needs a company."))?;
        let date = match date {
            Cell::Date(d) => Some(d),
            Cell::Null => None,
            _ => return Err(Error::invariant("Invalid accounting date.")),
        };
        docs.insert(
            id,
            Document {
                company,
                sale: crate::invoice::is_sale(&kind),
                partner: id_cell(Some(&partner), "partner_id")?,
                journal: id_cell(Some(&journal), "journal_id")?,
                date,
            },
        );
    }
    Ok(docs)
}

/// The invoice lines among `lines` by the account they get when their product becomes `product`.
/// Under `None` are the lines that keep their account: they have this product already, no account
/// is configured for it, or they are no product lines of an invoice.
pub(crate) async fn on_new_product(
    tx: &mut Transaction,
    lines: &Records,
    product: i64,
) -> Result<BTreeMap<Option<i64>, Vec<i64>>> {
    let kinds = lines.cells(tx, "display_type").await?;
    let products = lines.cells(tx, "product_id").await?;
    let mut owners = BTreeMap::new();
    for (((line, owner), kind), old) in lines
        .ids()
        .into_iter()
        .zip(lines.cells(tx, "move_id").await?)
        .zip(kinds)
        .zip(products)
    {
        if matches!(kind, Cell::Str(kind) if kind.as_ref() == "product")
            && id_cell(Some(&old), "product_id")? != Some(product)
            && let Some(owner) = id_cell(Some(&owner), "move_id")?
        {
            owners.insert(line, owner);
        }
    }
    let docs = documents(tx, lines.env(), owners.values().copied().collect()).await?;
    let mut proposed = BTreeMap::new();
    for doc in docs.values().copied().collect::<BTreeSet<_>>() {
        let account = propose(tx, lines.env(), doc, &BTreeSet::from([product]))
            .await?
            .remove(&product);
        proposed.insert(doc, account);
    }
    let mut groups: BTreeMap<Option<i64>, Vec<i64>> = BTreeMap::new();
    for line in lines.ids() {
        let doc = owners.get(&line).and_then(|owner| docs.get(owner));
        let account = doc.and_then(|doc| proposed.get(doc).copied().flatten());
        groups.entry(account).or_default().push(line);
    }
    Ok(groups)
}

fn needs_account(line: &RawVals, default_product_line: bool) -> bool {
    !line.contains("account_id")
        && match line.get("display_type") {
            None => default_product_line,
            Some(Cell::Null) => true,
            Some(Cell::Str(kind)) => kind.as_ref() == "product",
            _ => false,
        }
}

/// Resolve defaults at the child create, shared by nested line commands and direct ORM creates.
pub(crate) async fn fill_new(tx: &mut Transaction, env: &Env, lines: &mut [RawVals]) -> Result<()> {
    if env.context().contains("default_account_id") {
        return Ok(());
    }
    let default_product_line = match env.context().get("default_display_type") {
        None | Some(Value::False | Value::Bool(false)) => true,
        Some(Value::Str(kind)) => kind.as_ref() == "product",
        _ => false,
    };
    let default_product = match env.context().get("default_product_id") {
        Some(Value::Int(id)) => Some(id),
        _ => None,
    };
    let mut wanted = BTreeSet::new();
    for line in lines
        .iter()
        .filter(|l| needs_account(l, default_product_line))
    {
        if let Some(id) = id_cell(line.get("move_id"), "move_id")? {
            wanted.insert(id);
        }
    }
    if wanted.is_empty() {
        return Ok(());
    }
    let docs = documents(tx, env, wanted).await?;
    let mut groups: BTreeMap<(i64, bool), Vec<PendingLine>> = BTreeMap::new();
    for (index, line) in lines
        .iter()
        .enumerate()
        .filter(|(_, line)| needs_account(line, default_product_line))
    {
        let owner = id_cell(line.get("move_id"), "move_id")?;
        if let Some(doc) = owner.and_then(|id| docs.get(&id)) {
            groups
                .entry((doc.company, doc.sale))
                .or_default()
                .push(PendingLine {
                    index,
                    product: match line.get("product_id") {
                        Some(value) => id_cell(Some(value), "product_id")?,
                        None => default_product,
                    },
                    document: *doc,
                });
        }
    }
    let mut fallback = Fallbacks::default();
    let mut proposed = BTreeMap::<_, Vec<_>>::new();
    for ((company, sale), group) in groups {
        let variants = group.iter().filter_map(|line| line.product).collect();
        let accounts = product_accounts(tx, env, company, sale, &variants).await?;
        let company_env = env.with_company(company)?;
        for line in group {
            let account = match line.product.and_then(|id| accounts.get(&id).copied()) {
                Some(account) => account,
                None => fallback
                    .get(tx, &company_env, line.document, line.product.is_some())
                    .await?
                    .ok_or_else(|| Error::user("Choose a posting account on the invoice line or configure a default account on the product, category, company or journal."))?,
            };
            proposed
                .entry((company, line.document.partner))
                .or_default()
                .push((line.index, account));
        }
    }
    for ((company, partner), found) in proposed {
        let env = env.with_company(company)?;
        let accounts = found.iter().map(|(_, account)| *account).collect();
        let mapped = crate::fpos::partner_accounts(tx, &env, partner, accounts).await?;
        for (index, account) in found {
            let account = mapped.get(&account).copied().unwrap_or(account);
            lines[index].insert("account_id".into(), Cell::Id(account));
        }
    }
    Ok(())
}
