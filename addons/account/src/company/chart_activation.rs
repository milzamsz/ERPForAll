// SPDX-License-Identifier: MIT OR Apache-2.0
//! Chart of Accounts template activation, Incoterms 2020 and Cash Rounding configuration.

use std::collections::BTreeMap;

use erp_addon_base::ResCompany;
use erp_sdk::{Operation, prelude::*, serde_json};

use crate::mapping::{CompanyDefault, DefaultRole};

fn db_err(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Accounting setup data could not be read.").with_source(e)
}

/// `account.incoterms`: international commercial terms used on invoices, orders and company defaults.
#[model(
    name = "account.incoterms",
    description = "Incoterms",
    order = "code, name",
    constraints = [(
        "_unique_code",
        "UNIQUE (code)",
        "An Incoterm with this code already exists."
    )]
)]
pub struct AccountIncoterms {
    /// Three-letter Incoterms code (e.g. `EXW`, `FOB`, `CIF`, `DDP`).
    #[field(char, required = true, size = 3, string = "Code")]
    pub code: Option<Arc<str>>,
    /// Full commercial term name.
    #[field(char, required = true, string = "Name")]
    pub name: Option<Arc<str>>,
    /// Active flag.
    #[field(boolean, default = true)]
    pub active: bool,
}

/// `account.cash.rounding`: invoice total cash rounding rules.
#[model(
    name = "account.cash.rounding",
    description = "Account Cash Rounding",
    order = "name, id",
    company_access = direct(field = "company_id", branch = "exact", empty = "allow"),
    constraints = [(
        "_positive_rounding",
        "CHECK (rounding > 0)",
        "Cash rounding precision must be strictly greater than zero."
    )]
)]
pub struct AccountCashRounding {
    /// Rule name (e.g. `Round to 0.05`, `Round to 100 IDR`).
    #[field(char, required = true, string = "Name")]
    pub name: Option<Arc<str>>,
    /// Rounding step (e.g. `0.05`, `1`, `100`).
    #[field(
        float,
        digits = 0,
        required = true,
        default = 1,
        string = "Rounding Precision"
    )]
    pub rounding: Decimal,
    /// Rounding strategy.
    #[field(
        selection,
        selection = [
            ("biggest_tax", "Modify tax amount"),
            ("add_invoice_line", "Add a rounding line")
        ],
        default = "add_invoice_line",
        required = true,
        string = "Rounding Strategy"
    )]
    pub strategy: Option<Arc<str>>,
    /// Rounding direction.
    #[field(
        selection,
        selection = [
            ("UP", "Up"),
            ("DOWN", "Down"),
            ("HALF-UP", "Half towards nearest")
        ],
        default = "HALF-UP",
        required = true,
        string = "Rounding Method"
    )]
    pub rounding_method: Option<Arc<str>>,
    /// Profit account when rounding decreases payable / increases receivable.
    #[field(many2one, comodel = "account.account", string = "Profit Account")]
    pub profit_account_id: Option<RecId>,
    /// Loss account when rounding decreases receivable / increases payable.
    #[field(many2one, comodel = "account.account", string = "Loss Account")]
    pub loss_account_id: Option<RecId>,
    /// Optional owning company.
    #[field(many2one, comodel = "res.company", string = "Company")]
    pub company_id: Option<RecId>,
}

// A shared rule uses the active company switch. Company-owned rules must also belong
// to an enabled company, including when multiple companies are selected.
async fn check_cash_rounding_companies(records: &Records, tx: &mut Transaction) -> Result<()> {
    let env = records.env();
    if env.principal().kind() == erp_sdk::PrincipalKind::System && env.su() {
        return Ok(());
    }
    let active = tx
        .companies(env)
        .await?
        .first()
        .map(|id| id.get())
        .ok_or_else(|| Error::access("Choose a company to configure cash rounding."))?;
    let mut companies = records.related(tx, "company_id").await?.ids();
    companies.push(active);
    companies.sort_unstable();
    companies.dedup();
    let enabled = env
        .records("res.company")?
        .browse(companies.iter().copied())?
        .values(tx, "account_cash_rounding_enabled")
        .await?;
    if enabled.len() != companies.len()
        || !enabled
            .iter()
            .all(|value| matches!(value, Value::Bool(true)))
    {
        return Err(Error::access(
            "Enable cash rounding rules in the company accounting settings.",
        ));
    }
    Ok(())
}

#[methods(AccountCashRounding, addon = "account")]
impl AccountCashRounding {
    #[constrains(
        "name",
        "company_id",
        "rounding",
        "strategy",
        "rounding_method",
        "profit_account_id",
        "loss_account_id"
    )]
    async fn _check_cash_rounding_enabled(
        this: &RecordSet<AccountCashRounding>,
        tx: &mut Transaction,
    ) -> Result<()> {
        check_cash_rounding_companies(this.as_records(), tx).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountCashRounding>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        check_cash_rounding_companies(this.as_records(), tx).await?;
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountCashRounding>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        check_cash_rounding_companies(this.as_records(), tx).await?;
        sup.call(tx, this.as_records(), ()).await
    }
}

/// One seed account definition inside a Chart of Accounts template.
#[derive(Debug, Clone, Copy)]
pub struct ChartAccountSpec {
    /// Account code (e.g. `101000`).
    pub code: &'static str,
    /// Account name.
    pub name: &'static str,
    /// Account type from `account.account.account_type`.
    pub account_type: &'static str,
    /// Whether items on this account can be reconciled.
    pub reconcile: bool,
    /// Optional company role column to populate if currently empty.
    pub company_role: Option<&'static str>,
}

const GENERIC_COA: &[ChartAccountSpec] = &[
    ChartAccountSpec {
        code: "101000",
        name: "Cash",
        account_type: "asset_cash",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "102000",
        name: "Bank",
        account_type: "asset_cash",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "110000",
        name: "Accounts Receivable",
        account_type: "asset_receivable",
        reconcile: true,
        company_role: None,
    },
    ChartAccountSpec {
        code: "115000",
        name: "Bank Suspense Account",
        account_type: "asset_current",
        reconcile: false,
        company_role: Some("account_journal_suspense_account_id"),
    },
    ChartAccountSpec {
        code: "116000",
        name: "Liquidity Transfer",
        account_type: "asset_current",
        reconcile: true,
        company_role: Some("transfer_account_id"),
    },
    ChartAccountSpec {
        code: "121000",
        name: "Tax Receivable",
        account_type: "asset_current",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "201000",
        name: "Accounts Payable",
        account_type: "liability_payable",
        reconcile: true,
        company_role: None,
    },
    ChartAccountSpec {
        code: "210000",
        name: "Tax Payable",
        account_type: "liability_current",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "301000",
        name: "Share Capital",
        account_type: "equity",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "302000",
        name: "Retained Earnings",
        account_type: "equity",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "400000",
        name: "Product Sales",
        account_type: "income",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "410000",
        name: "Foreign Exchange Gain",
        account_type: "income_other",
        reconcile: false,
        company_role: Some("income_currency_exchange_account_id"),
    },
    ChartAccountSpec {
        code: "420000",
        name: "Cash Discount Gain",
        account_type: "income_other",
        reconcile: false,
        company_role: Some("account_journal_early_pay_discount_gain_account_id"),
    },
    ChartAccountSpec {
        code: "500000",
        name: "Cost of Goods Sold",
        account_type: "expense_direct_cost",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "600000",
        name: "General Expenses",
        account_type: "expense",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "610000",
        name: "Foreign Exchange Loss",
        account_type: "expense",
        reconcile: false,
        company_role: Some("expense_currency_exchange_account_id"),
    },
    ChartAccountSpec {
        code: "620000",
        name: "Cash Discount Loss",
        account_type: "expense",
        reconcile: false,
        company_role: Some("account_journal_early_pay_discount_loss_account_id"),
    },
];

const ID_SAK_COA: &[ChartAccountSpec] = &[
    ChartAccountSpec {
        code: "111100",
        name: "Kas",
        account_type: "asset_cash",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "111200",
        name: "Bank",
        account_type: "asset_cash",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "112100",
        name: "Piutang Usaha",
        account_type: "asset_receivable",
        reconcile: true,
        company_role: None,
    },
    ChartAccountSpec {
        code: "115100",
        name: "Akun Sementara Bank",
        account_type: "asset_current",
        reconcile: false,
        company_role: Some("account_journal_suspense_account_id"),
    },
    ChartAccountSpec {
        code: "116100",
        name: "Transfer Likuiditas",
        account_type: "asset_current",
        reconcile: true,
        company_role: Some("transfer_account_id"),
    },
    ChartAccountSpec {
        code: "117100",
        name: "PPN Masukan",
        account_type: "asset_current",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "211100",
        name: "Utang Usaha",
        account_type: "liability_payable",
        reconcile: true,
        company_role: None,
    },
    ChartAccountSpec {
        code: "212100",
        name: "PPN Keluaran",
        account_type: "liability_current",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "311000",
        name: "Modal Disetor",
        account_type: "equity",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "321000",
        name: "Laba Ditahan",
        account_type: "equity",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "411000",
        name: "Pendapatan Penjualan",
        account_type: "income",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "421000",
        name: "Laba Selisih Kurs",
        account_type: "income_other",
        reconcile: false,
        company_role: Some("income_currency_exchange_account_id"),
    },
    ChartAccountSpec {
        code: "422000",
        name: "Potongan Pembayaran Awal",
        account_type: "income_other",
        reconcile: false,
        company_role: Some("account_journal_early_pay_discount_gain_account_id"),
    },
    ChartAccountSpec {
        code: "511000",
        name: "Beban Pokok Penjualan",
        account_type: "expense_direct_cost",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "611000",
        name: "Beban Operasional",
        account_type: "expense",
        reconcile: false,
        company_role: None,
    },
    ChartAccountSpec {
        code: "621000",
        name: "Rugi Selisih Kurs",
        account_type: "expense",
        reconcile: false,
        company_role: Some("expense_currency_exchange_account_id"),
    },
    ChartAccountSpec {
        code: "622000",
        name: "Beban Diskon Pembayaran Awal",
        account_type: "expense",
        reconcile: false,
        company_role: Some("account_journal_early_pay_discount_loss_account_id"),
    },
];

/// Return the seed account list for a chart template key.
pub fn chart_template_accounts(template: &str) -> Result<&'static [ChartAccountSpec]> {
    match template {
        "generic_coa" => Ok(GENERIC_COA),
        "id_sak" => Ok(ID_SAK_COA),
        other => Err(Error::validation(format!(
            "Unknown chart of accounts template '{other}'. Choose 'generic_coa' or 'id_sak'."
        ))),
    }
}

/// A journal a chart starts with: its type, its name and the code of its default account. The
/// sales and purchase accounts are also the default income and expense accounts of the company.
type ChartJournal = (&'static str, &'static str, Option<&'static str>);

const GENERIC_JOURNALS: [ChartJournal; 5] = [
    ("sale", "Customer Invoices", Some("400000")),
    ("purchase", "Vendor Bills", Some("500000")),
    ("bank", "Bank", Some("102000")),
    ("cash", "Cash", Some("101000")),
    ("general", "Miscellaneous Operations", None),
];

const ID_SAK_JOURNALS: [ChartJournal; 5] = [
    ("sale", "Faktur Penjualan", Some("411000")),
    ("purchase", "Tagihan Pembelian", Some("511000")),
    ("bank", "Bank", Some("111200")),
    ("cash", "Kas", Some("111100")),
    ("general", "Jurnal Umum", None),
];

/// The label of a chart, its journals and the name of its first tax group.
fn chart_setup(template: &str) -> (&'static str, &'static [ChartJournal], &'static str) {
    match template {
        "id_sak" => (
            "Indonesian SAK Chart of Accounts",
            &ID_SAK_JOURNALS,
            "Pajak",
        ),
        _ => (
            "Generic International Chart of Accounts",
            &GENERIC_JOURNALS,
            "Taxes",
        ),
    }
}

/// The account that has the code of a template entry. A company can have its own account there.
struct ChartAccount {
    id: i64,
    active: bool,
    /// It has the type of the entry.
    same_type: bool,
    /// The languages in which it still has the name of the entry.
    languages: Vec<String>,
}

/// The account with the code of `spec` that `company` can use: the root company keeps the codes,
/// a branch uses the accounts of its parents.
async fn chart_account(
    tx: &mut Transaction,
    company: i64,
    spec: &ChartAccountSpec,
) -> Result<Option<ChartAccount>> {
    let rows = tx
        .query(
            "SELECT a.id::int8, a.active, a.account_type = $3, ARRAY( \
                 SELECT n.key FROM jsonb_each_text(a.name) n WHERE n.value = $4 \
                   AND (n.key = 'en_US' OR EXISTS ( \
                     SELECT 1 FROM res_lang g WHERE g.code = n.key AND g.active))) \
             FROM res_company c \
             JOIN account_account_code m \
               ON m.company_id = split_part(c.parent_path, '/', 1)::int8 AND m.code = $2 \
             JOIN account_account a ON a.id = m.account_id \
             JOIN account_account_res_company_rel r ON r.account_account_id = a.id \
             JOIN res_company owner ON owner.id = r.res_company_id \
             WHERE c.id = $1 AND c.parent_path LIKE owner.parent_path || '%' LIMIT 1",
            &[&company, &spec.code, &spec.account_type, &spec.name],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    Ok(Some(ChartAccount {
        id: row.try_get(0).map_err(db_err)?,
        active: row.try_get(1).map_err(db_err)?,
        same_type: row.try_get(2).map_err(db_err)?,
        languages: row.try_get(3).map_err(db_err)?,
    }))
}

/// Invoices and payments use the only receivable and payable account of a company, so a company
/// that already has its own must not get a second one.
async fn has_own_partner_account(
    tx: &mut Transaction,
    company: i64,
    account_type: &str,
) -> Result<bool> {
    if !matches!(account_type, "asset_receivable" | "liability_payable") {
        return Ok(false);
    }
    let rows = tx
        .query(
            "SELECT 1 FROM res_company c JOIN res_company owner \
               ON c.parent_path LIKE owner.parent_path || '%' \
             JOIN account_account_res_company_rel r ON r.res_company_id = owner.id \
             JOIN account_account a ON a.id = r.account_account_id \
             WHERE c.id = $1 AND a.account_type = $2 AND a.active LIMIT 1",
            &[&company, &account_type],
        )
        .await?;
    Ok(!rows.is_empty())
}

/// Replace the chart `old` of a company by `new`: each account keeps its place in the company
/// settings, journals and drafts and only takes the code and name of its counterpart. An account
/// with another type or name than the template gave it belongs to the company and stays as it is.
/// Posted entries fix the chart, because their accounts would be renamed in closed reports.
async fn replace_chart(
    tx: &mut Transaction,
    accounts: &Records,
    company: i64,
    old: &str,
    new: &str,
) -> Result<()> {
    let mut chart = Vec::new();
    let mut renamed = Vec::new();
    let mut taken = Vec::new();
    for (from, to) in chart_template_accounts(old)?
        .iter()
        .zip(chart_template_accounts(new)?)
    {
        let Some(account) = chart_account(tx, company, from).await? else {
            continue;
        };
        if !account.same_type {
            continue;
        }
        chart.push(account.id);
        if account.languages.is_empty() {
            continue;
        }
        let used = tx
            .query(
                "SELECT 1 FROM account_account_code m JOIN res_company c \
                   ON m.company_id = split_part(c.parent_path, '/', 1)::int8 \
                 WHERE c.id = $1 AND m.code = $2",
                &[&company, &to.code],
            )
            .await?;
        if !used.is_empty() {
            taken.push(to.code);
        }
        renamed.push((account, to));
    }
    let posted = tx
        .query(
            "SELECT 1 FROM account_move_line l JOIN account_move m ON m.id = l.move_id \
             WHERE l.account_id = ANY($1::int8[]) AND m.state = 'posted' LIMIT 1",
            &[&chart],
        )
        .await?;
    let label = chart_setup(old).0;
    if !posted.is_empty() {
        return Err(Error::user(format!(
            "Posted entries already use the {label}, so it can no longer be replaced. Choose it \
             again, and change single accounts under Accounting > Configuration > Chart of \
             Accounts."
        )));
    }
    if !taken.is_empty() {
        return Err(Error::user(format!(
            "The {label} cannot be replaced: other accounts already have the codes {}. Give those \
             accounts another code first.",
            taken.join(", ")
        )));
    }
    for (account, to) in renamed {
        let name = account
            .languages
            .into_iter()
            .map(|language| (language, to.name.into()))
            .collect();
        accounts
            .browse([account.id])?
            .write(
                tx,
                RawVals::new()
                    .set_cell("code", Cell::Str(to.code.into()))
                    .set_cell(
                        "name",
                        Cell::Json(Arc::new(serde_json::Value::Object(name))),
                    ),
            )
            .await?;
    }
    tx.flush().await?;
    // a branch that took over this chart follows it
    tx.execute(
        "UPDATE res_company b SET chart_template = $3, chart_template_selection = $3 \
         FROM res_company c WHERE c.id = $1 AND b.id <> c.id \
           AND b.parent_path LIKE c.parent_path || '%' AND b.chart_template = $2",
        &[&company, &old, &new],
    )
    .await?;
    Ok(())
}

#[extend(ResCompany, addon = "account")]
pub struct CompanyChartTemplateAction {}

#[methods(ResCompany, addon = "account")]
impl CompanyChartTemplateAction {
    /// Activate the selected Chart of Accounts template for this company: create the missing
    /// accounts, the first journal of each type and a tax group, and set the default accounts and
    /// the exchange difference journal that are still empty. A second activation of the same
    /// template only adds what is missing; another template replaces a chart without posted
    /// entries. A branch uses the chart and the journals of its parents.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_activate_chart_template(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let records = this.as_records().clone();
        records.check_access(tx, Operation::Write).await?;
        let env = records.env().clone();
        if !env.su() && !tx.has_group(&env, "account.group_account_manager").await? {
            return Err(Error::access(
                "Only accounting managers can activate a chart of accounts template.",
            ));
        }
        let company_id = records.ensure_one()?.int()?;
        tx.savepoint(async move |tx| {
            tx.flush().await?;
            let row = tx
                .query(
                    "SELECT chart_template_selection, chart_template, ( \
                         SELECT p.chart_template FROM res_company p WHERE p.id <> c.id \
                           AND c.parent_path LIKE p.parent_path || '%' \
                           AND NULLIF(p.chart_template, '') IS NOT NULL \
                         ORDER BY length(p.parent_path) DESC LIMIT 1) \
                     FROM res_company c WHERE id = $1 FOR UPDATE",
                    &[&company_id],
                )
                .await?;
            let Some(crow) = row.first() else {
                return Err(Error::missing("Company not found."));
            };
            let read = |column: usize| -> Result<Option<String>> {
                let key: Option<String> = crow.try_get(column).map_err(db_err)?;
                Ok(key.filter(|key| !key.trim().is_empty()))
            };
            let (selected, existing, inherited) = (read(0)?, read(1)?, read(2)?);
            let template_key = match &inherited {
                Some(parent) => existing.clone().unwrap_or_else(|| parent.clone()),
                None => selected
                    .or_else(|| existing.clone())
                    .unwrap_or_else(|| "generic_coa".to_owned()),
            };
            let specs = chart_template_accounts(&template_key)?;
            let (label, journals, tax_group) = chart_setup(&template_key);

            let company_env = env.with_company(company_id)?;
            let account_model = company_env.records("account.account")?;

            let other = tx
                .query(
                    "SELECT b.name, b.chart_template FROM res_company b \
                     JOIN res_company c ON c.id = $1 \
                     WHERE b.id <> c.id AND b.parent_path LIKE c.parent_path || '%' \
                       AND NULLIF(b.chart_template, '') IS NOT NULL \
                       AND b.chart_template <> $2 AND b.chart_template IS DISTINCT FROM $3 \
                     ORDER BY b.id LIMIT 1",
                    &[&company_id, &template_key, &existing],
                )
                .await?;
            if let Some(row) = other.first() {
                let branch: String = row.try_get(0).map_err(db_err)?;
                let chart: String = row.try_get(1).map_err(db_err)?;
                return Err(Error::user(format!(
                    "The branch {branch} already uses the {}, and a company shares one chart \
                     with its branches: the {label} cannot be activated here.",
                    chart_setup(&chart).0
                )));
            }
            if let Some(old) = existing.as_deref().filter(|old| *old != template_key) {
                replace_chart(tx, &account_model, company_id, old, &template_key).await?;
            }

            let mut by_code = BTreeMap::new();
            let mut role_targets: Vec<(&'static str, i64)> = Vec::new();
            for spec in specs {
                let account_id = if let Some(account) = chart_account(tx, company_id, spec).await? {
                    // journals and defaults refuse an archived account or another type
                    if !(account.active && account.same_type) {
                        continue;
                    }
                    account.id
                } else if inherited.is_some()
                    || has_own_partner_account(tx, company_id, spec.account_type).await?
                {
                    // Only the chart owner can add a new template account. A branch would
                    // reserve its code for the whole tree without sharing the account.
                    continue;
                } else {
                    let mut vals = RawVals::new();
                    vals.insert("code".into(), Cell::Str(spec.code.into()));
                    vals.insert("name".into(), Cell::Str(spec.name.into()));
                    vals.insert("account_type".into(), Cell::Str(spec.account_type.into()));
                    vals.insert("reconcile".into(), Cell::Bool(spec.reconcile));
                    let created = account_model.create(tx, vec![vals]).await?;
                    created
                        .ids()
                        .into_iter()
                        .next()
                        .ok_or_else(|| Error::invariant("Created account returned no id."))?
                };
                by_code.insert(spec.code, account_id);
                if let Some(role_col) = spec.company_role {
                    role_targets.push((role_col, account_id));
                }
            }

            // Populate unset company default accounts from the activated template.
            for (role_col, account_id) in role_targets {
                let sql = format!(
                    "UPDATE res_company SET {role_col} = $2 \
                     WHERE id = $1 AND {role_col} IS NULL"
                );
                tx.execute(&sql, &[&company_id, &account_id]).await?;
            }
            tx.invalidate_model("res.company", None).await?;

            // The first journal of each type, unless the company or a parent has one, and the
            // default income and expense accounts, unless such a journal has its own account:
            // the company default would take its place.
            let journal_model = company_env.records("account.journal")?;
            for (journal_type, name, code) in journals {
                let account = code.and_then(|code| by_code.get(code).copied());
                let row = tx
                    .query(
                        "SELECT count(j.id), count(j.default_account_id) FROM account_journal j \
                         JOIN res_company owner ON owner.id = j.company_id \
                         JOIN res_company c ON c.id = $1 \
                         WHERE j.type = $2 AND c.parent_path LIKE owner.parent_path || '%'",
                        &[&company_id, journal_type],
                    )
                    .await?;
                let count = |column: usize| -> Result<i64> {
                    row.first()
                        .ok_or_else(|| Error::invariant("A count returned no row."))?
                        .try_get(column)
                        .map_err(db_err)
                };
                let role = match *journal_type {
                    "sale" => Some(DefaultRole::Income),
                    "purchase" => Some(DefaultRole::Expense),
                    _ => None,
                };
                if let (Some(role), Some(_), 0) = (role, account, count(1)?) {
                    CompanyDefault::new(company_id, role)?
                        .install_if_absent_as(tx, &company_env, account)
                        .await?;
                }
                if count(0)? == 0 {
                    let vals = RawVals::new()
                        .set_cell("name", Cell::Str((*name).into()))
                        .set_cell("type", Cell::Str((*journal_type).into()))
                        .set_cell("company_id", Cell::Id(company_id))
                        .set_cell("default_account_id", account.map_or(Cell::Null, Cell::Id));
                    journal_model.create(tx, vec![vals]).await?;
                }
            }
            // A tax cannot be saved without a group; one without a country fits every tax.
            let groups = tx
                .query(
                    "SELECT 1 FROM account_tax_group g \
                     JOIN res_company owner ON owner.id = g.company_id \
                     JOIN res_company c ON c.id = $1 \
                     WHERE c.parent_path LIKE owner.parent_path || '%' LIMIT 1",
                    &[&company_id],
                )
                .await?;
            if groups.is_empty() {
                let vals = RawVals::new()
                    .set_cell("name", Cell::Str(tax_group.into()))
                    .set_cell("company_id", Cell::Id(company_id))
                    .set_cell("country_id", Cell::Null);
                company_env
                    .records("account.tax.group")?
                    .create(tx, vec![vals])
                    .await?;
            }
            tx.flush().await?;

            // Wire unset payment method line outstanding accounts on the company's bank/cash
            // journals using the company's transfer account so payments can be registered right
            // after chart activation.
            tx.execute(
                "UPDATE account_payment_method_line l \
                 SET payment_account_id = c.transfer_account_id \
                 FROM account_journal j, res_company c \
                 WHERE j.id = l.journal_id AND j.company_id = $1 \
                   AND j.type IN ('bank', 'cash') \
                   AND c.id = $1 AND c.transfer_account_id IS NOT NULL \
                   AND l.payment_account_id IS NULL",
                &[&company_id],
            )
            .await?;
            tx.invalidate_model("account.payment.method.line", Some(&["payment_account_id"]))
                .await?;

            // Populate the exchange difference journal if unset, from the company or a parent.
            tx.execute(
                "UPDATE res_company SET currency_exchange_journal_id = ( \
                     SELECT j.id FROM account_journal j \
                     JOIN res_company owner ON owner.id = j.company_id \
                     JOIN res_company c ON c.id = $1 \
                     WHERE c.parent_path LIKE owner.parent_path || '%' AND j.type = 'general' \
                       AND j.active AND j.journal_group_id IS NULL \
                     ORDER BY length(owner.parent_path) DESC, j.sequence, j.id LIMIT 1) \
                 WHERE id = $1 AND currency_exchange_journal_id IS NULL",
                &[&company_id],
            )
            .await?;

            tx.execute(
                "UPDATE res_company SET chart_template = $2, chart_template_selection = $2 \
                 WHERE id = $1",
                &[&company_id, &template_key],
            )
            .await?;
            tx.invalidate_model("res.company", None).await?;
            Ok(())
        })
        .await
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    #[test]
    fn chart_templates_have_unique_codes_and_core_accounts() {
        for key in ["generic_coa", "id_sak"] {
            let specs = chart_template_accounts(key).expect("template exists");
            let codes: BTreeSet<&str> = specs.iter().map(|s| s.code).collect();
            assert_eq!(codes.len(), specs.len(), "{key} has duplicate codes");
            assert!(specs.iter().any(|s| s.account_type == "asset_receivable"));
            assert!(specs.iter().any(|s| s.account_type == "liability_payable"));
            assert!(specs.iter().any(|s| s.account_type == "income"));
            assert!(specs.iter().any(|s| s.account_type == "expense"));
            assert!(
                specs
                    .iter()
                    .any(|s| s.company_role == Some("income_currency_exchange_account_id"))
            );
            assert!(
                specs
                    .iter()
                    .any(|s| s.company_role == Some("expense_currency_exchange_account_id"))
            );
        }
        assert!(chart_template_accounts("unknown_pack").is_err());
    }
}
