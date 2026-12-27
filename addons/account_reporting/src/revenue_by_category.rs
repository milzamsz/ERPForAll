// SPDX-License-Identifier: MIT OR Apache-2.0
//! Posted customer invoice revenue, grouped by the currently readable product category.
use std::collections::{BTreeMap, BTreeSet};

use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{Operation, PrincipalKind};

erp_sdk::model_ref!(Invoice = "account.move");

#[extend(Invoice, addon = "account_reporting")]
struct InvoiceCategoryReport {}

erp_sdk::assistant_skill!(erp_sdk::ai::skills::AssistantSkill {
    name: "account_reporting.category_revenue",
    phrases: &[
        "omzet per kategori",
        "omset per kategori",
        "pendapatan per kategori",
        "revenue by category",
        "revenue by product category",
        "turnover by category",
        "turnover by product category"
    ],
    read_models: &["account.move", "account.move.line", "account.account"],
    tools: &["find_actions", "run_action"],
    instruction: include_str!("../skills/category_revenue/SKILL.md"),
});

#[derive(Debug, Eq, Ord, PartialEq, PartialOrd)]
enum Bucket {
    Category(i64, String),
    Uncategorized,
    NoProduct,
}

impl Bucket {
    fn label(&self) -> (&str, &str) {
        match self {
            Self::Category(_, name) => ("category", name),
            Self::Uncategorized => ("uncategorized", "Tanpa kategori"),
            Self::NoProduct => ("no_product", "Tanpa produk"),
        }
    }
}

#[derive(Default)]
struct Amount {
    lines: i64,
    net: Decimal,
}

impl Amount {
    fn add(&mut self, lines: i64, net: Decimal) -> Result<()> {
        let overflow = || Error::validation("Revenue exceeds the supported numeric range.");
        self.lines = self.lines.checked_add(lines).ok_or_else(overflow)?;
        self.net = self.net.checked_add(net).ok_or_else(overflow)?;
        Ok(())
    }
}

fn optional_date(value: &str) -> Result<Option<Date>> {
    if value.is_empty() {
        return Ok(None);
    }
    Date::parse_odoo(value)
        .filter(|d| d.to_string() == value && value.len() == 10)
        .map(Some)
        .ok_or_else(|| Error::validation("Supply inclusive calendar dates in YYYY-MM-DD format."))
}

fn invoice_domain(company: i64, from: Option<Date>, through: Option<Date>) -> Result<Domain> {
    if from.zip(through).is_some_and(|(lo, hi)| lo > hi) {
        return Err(Error::validation(
            "The invoice period ends before it starts.",
        ));
    }
    let mut domain = Domain::field("company_id")?.eq(company)
        & Domain::field("state")?.eq("posted")
        & (Domain::field("move_type")?.eq("out_invoice")
            | Domain::field("move_type")?.eq("out_refund")
            | Domain::field("move_type")?.eq("out_receipt"));
    let bill = Domain::field("invoice_date")?;
    let posting = Domain::field("date")?;
    if let Some(lo) = from {
        let date = lo.to_string();
        domain = domain & (bill.ge(date.as_str()) | (bill.eq(false) & posting.ge(date.as_str())));
    }
    if let Some(hi) = through {
        let date = hi.to_string();
        domain = domain & (bill.le(date.as_str()) | (bill.eq(false) & posting.le(date.as_str())));
    }
    Ok(domain)
}

/// Distinguish an explicitly empty foreign key from a record/field the reader cannot see.
/// Only batch-read cells from recordsets intersected with the current reader's own rules.
async fn readable_cells(
    tx: &mut Transaction,
    env: &Env,
    model: &str,
    ids: BTreeSet<i64>,
    field: &str,
) -> Result<BTreeMap<i64, Cell>> {
    let mut cells = BTreeMap::new();
    if ids.is_empty()
        || !tx
            .has_field_access(env, model, field, FieldOp::Read)
            .await?
    {
        return Ok(cells);
    }
    let ids: Vec<_> = ids.into_iter().collect();
    let model = env.records(model)?;
    for chunk in ids.chunks(512) {
        let allowed = model
            .browse(chunk.iter().copied())?
            .filtered_access(tx, Operation::Read)
            .await?;
        if !allowed.is_empty() {
            cells.extend(
                allowed
                    .ids()
                    .into_iter()
                    .zip(allowed.cells(tx, field).await?),
            );
        }
    }
    Ok(cells)
}

fn related_ids(cells: &BTreeMap<i64, Cell>) -> Result<BTreeSet<i64>> {
    cells
        .values()
        .filter_map(|v| match v {
            Cell::Id(id) => Some(Ok(*id)),
            Cell::Null => None,
            _ => Some(Err(Error::invariant("Invalid invoice reporting relation."))),
        })
        .collect()
}

struct Categories {
    templates: BTreeMap<i64, Cell>,
    categories: BTreeMap<i64, Cell>,
    names: BTreeMap<i64, Cell>,
}

impl Categories {
    async fn read(tx: &mut Transaction, env: &Env, products: BTreeSet<i64>) -> Result<Self> {
        let templates =
            readable_cells(tx, env, "product.product", products, "product_tmpl_id").await?;
        let categories = readable_cells(
            tx,
            env,
            "product.template",
            related_ids(&templates)?,
            "categ_id",
        )
        .await?;
        let names = readable_cells(
            tx,
            env,
            "product.category",
            related_ids(&categories)?,
            "name",
        )
        .await?;
        Ok(Self {
            templates,
            categories,
            names,
        })
    }

    fn bucket(&self, product: Option<i64>) -> Result<Option<Bucket>> {
        let Some(product) = product else {
            return Ok(Some(Bucket::NoProduct));
        };
        let Some(template) = self.templates.get(&product) else {
            return Ok(None);
        };
        let Cell::Id(template) = template else {
            return Err(Error::invariant("Product has no template."));
        };
        match self.categories.get(template) {
            None => Ok(None),
            Some(Cell::Null) => Ok(Some(Bucket::Uncategorized)),
            Some(Cell::Id(category)) => match self.names.get(category) {
                None => Ok(None),
                Some(Cell::Str(name)) if !name.is_empty() => {
                    Ok(Some(Bucket::Category(*category, name.to_string())))
                }
                _ => Err(Error::invariant("Product category has no name.")),
            },
            _ => Err(Error::invariant("Invalid product category.")),
        }
    }
}

#[derive(Default)]
struct Report {
    rows: BTreeMap<Bucket, Amount>,
    partial: bool,
    first: Option<Date>,
    last: Option<Date>,
}

impl Report {
    fn observe_dates(&mut self, invoice: Cell, posting: Cell) -> Result<()> {
        let day = match (invoice, posting) {
            (Cell::Date(d), _) | (Cell::Null, Cell::Date(d)) => d,
            _ => return Err(Error::invariant("A posted invoice has no accounting date.")),
        };
        self.first = Some(self.first.map_or(day, |d| d.min(day)));
        self.last = Some(self.last.map_or(day, |d| d.max(day)));
        Ok(())
    }

    fn accumulate(&mut self, bucket: Option<Bucket>, count: i64, balance: Decimal) -> Result<()> {
        if let Some(bucket) = bucket {
            // Revenue is a credit on customer invoices and a debit on customer credit notes.
            let net = Decimal::ZERO
                .checked_sub(balance)
                .ok_or_else(|| Error::validation("Revenue exceeds the supported numeric range."))?;
            self.rows.entry(bucket).or_default().add(count, net)?;
        } else {
            self.partial = true;
        }
        Ok(())
    }

    fn json(
        self,
        company: i64,
        currency: &str,
        from: Option<Date>,
        through: Option<Date>,
    ) -> Result<Value> {
        let mut total = Amount::default();
        let mut rows = Vec::<Json>::new();
        for (bucket, amount) in self.rows {
            total.add(amount.lines, amount.net)?;
            let (kind, label) = bucket.label();
            rows.push(json!({"kind":kind,"label":label,"line_count":amount.lines,"amount":amount.net.to_string()}));
        }
        Ok(Value::Json(Arc::new(
            json!({"company_id":company,"currency":currency,
            "from_date":from.or(self.first).map(|d| d.to_string()),
            "through_date":through.or(self.last).map(|d| d.to_string()),
            "partial":self.partial,"rows":rows,"line_count":total.lines,"total":total.net.to_string()}),
        )))
    }
}

#[methods(Invoice, addon = "account_reporting")]
impl Invoice {
    /// Report net posted customer invoice revenue by product category for the active company in its currency, before tax and after credit notes. Only income accounts count. Customer deposits and their deductions are excluded. from_date and through_date are inclusive invoice dates (posting date if absent), YYYY-MM-DD or empty for all available dates. Unreadable category mappings are omitted from the subtotal and marked partial.
    #[method]
    #[rpc(effect = read, model, assistant = offer)]
    async fn revenue_by_product_category(
        this: &RecordSet<Invoice>,
        tx: &mut Transaction,
        from_date: String,
        through_date: String,
    ) -> Result<Value> {
        erp_addon_reporting::storage::read(this.env(), tx, async |tx| {
            category_revenue(this, tx, from_date, through_date).await
        })
        .await
    }
}

async fn category_revenue(
    this: &RecordSet<Invoice>,
    tx: &mut Transaction,
    from_date: String,
    through_date: String,
) -> Result<Value> {
    let from = optional_date(&from_date)?;
    let through = optional_date(&through_date)?;
    let env = this.env();
    if env.su()
        || env.principal().kind() != PrincipalKind::User
        || env.principal().actor().is_some()
        || env.principal().elevation() != env.sudo(false).principal().elevation()
        || !tx.has_group(env, "base.group_user").await?
    {
        return Err(Error::access(
            "This report requires a signed-in internal user.",
        ));
    }
    let company = env
        .company_id()?
        .ok_or_else(|| Error::validation("Select a company to report its invoice revenue."))?;
    let period = invoice_domain(company, from, through)?;
    let invoices = env.records("account.move")?;
    let lines = env.records("account.move.line")?;
    let accounts = env.records("account.account")?;
    for (records, fields) in [
        (
            &invoices,
            ["company_id", "state", "move_type", "invoice_date", "date"].as_slice(),
        ),
        (
            &lines,
            [
                "company_id",
                "move_id",
                "display_type",
                "balance",
                "account_id",
            ]
            .as_slice(),
        ),
        (&accounts, ["internal_group"].as_slice()),
    ] {
        if !records.has_access(tx, Operation::Read).await? {
            return Err(Error::access(
                "Read access to customer invoices and their lines is required.",
            ));
        }
        for field in fields {
            if !tx
                .has_field_access(env, records.model_name(), field, FieldOp::Read)
                .await?
            {
                return Err(Error::access(
                    "Read access to the financial measures and invoice filters is required.",
                ));
            }
        }
    }
    let company_record = env.records("res.company")?.browse([company])?;
    let Cell::Id(currency) = company_record.cell(tx, "currency_id").await? else {
        return Err(Error::invariant("Missing company currency."));
    };
    let Cell::Str(code) = env
        .records("res.currency")?
        .browse([currency])?
        .cell(tx, "name")
        .await?
    else {
        return Err(Error::invariant("Missing company currency code."));
    };
    let product_readable = tx
        .has_field_access(env, "account.move.line", "product_id", FieldOp::Read)
        .await?;
    let mut report = Report::default();
    let mut cursor = 0;
    loop {
        let page = invoices
            .search_with(
                tx,
                &(period.clone() & Domain::field("id")?.gt(cursor)),
                &SearchOptions::new().order("id asc").limit(512),
            )
            .await?;
        let ids = page.ids();
        let Some(&last) = ids.last() else {
            break;
        };
        cursor = last;
        for (invoice, posting) in page
            .cells(tx, "invoice_date")
            .await?
            .into_iter()
            .zip(page.cells(tx, "date").await?)
        {
            report.observe_dates(invoice, posting)?;
        }
        let domain = Domain::from_json(&json!([
            ["company_id", "=", company],
            ["move_id", "in", ids],
            ["display_type", "=", "product"],
            ["account_id.internal_group", "=", "income"]
        ]))?;
        if !product_readable {
            report.partial |= lines.search_count(tx, &domain, Some(1)).await? > 0;
            continue;
        }
        let grouped = lines
            ._read_group(
                tx,
                ReadGroup::new(domain)
                    .groupby(["product_id"])
                    .aggregates(["__count", "balance:sum"]),
            )
            .await?;
        let mut products = Vec::with_capacity(grouped.len());
        for row in grouped.rows() {
            let [
                GroupValue::Records(variant),
                GroupValue::Int(count),
                GroupValue::Decimal(balance),
            ] = row.as_slice()
            else {
                return Err(Error::invariant("Invalid product revenue group."));
            };
            products.push((
                variant.rec_ids().first().map(|id| id.get()),
                *count,
                *balance,
            ));
        }
        let dims = Categories::read(
            tx,
            env,
            products.iter().filter_map(|(id, _, _)| *id).collect(),
        )
        .await?;
        for (product, count, balance) in products {
            report.accumulate(dims.bucket(product)?, count, balance)?;
        }
    }
    report.json(company, &code, from, through)
}

#[cfg(test)]
#[allow(clippy::unwrap_used, reason = "Assertions over fixed test data.")]
mod tests {
    use super::*;
    fn id(n: i64) -> Cell {
        Cell::Id(n)
    }
    fn dates(s: &str) -> Option<Date> {
        optional_date(s).unwrap()
    }

    #[test]
    fn category_instructions_fit_the_assistant_catalog() {
        // One oversized declaration prevents every assistant turn from loading the catalog.
        let instruction = include_str!("../skills/category_revenue/SKILL.md");
        assert!(instruction.len() <= 900, "{} bytes", instruction.len());
    }

    #[test]
    fn a_missing_link_is_distinct_from_a_null_category_at_each_hop() {
        let dims = Categories {
            templates: BTreeMap::from([(10, id(11)), (20, id(21)), (30, id(31)), (40, id(41))]),
            categories: BTreeMap::from([(11, Cell::Null), (21, id(22)), (41, id(42))]),
            names: BTreeMap::from([(22, Cell::Str("Hardware".into()))]),
        };
        assert_eq!(dims.bucket(None).unwrap(), Some(Bucket::NoProduct));
        assert_eq!(dims.bucket(Some(10)).unwrap(), Some(Bucket::Uncategorized));
        assert_eq!(
            dims.bucket(Some(20)).unwrap(),
            Some(Bucket::Category(22, "Hardware".into()))
        );
        // Missing variant, invisible template, invisible category respectively.
        for product in [9, 30, 40] {
            assert_eq!(dims.bucket(Some(product)).unwrap(), None);
        }
    }

    #[test]
    fn invoice_credits_and_refund_debits_are_netted_without_hidden_amounts_or_currency_mixing() {
        let mut report = Report::default();
        let category = || Some(Bucket::Category(1, "Services".into()));
        report
            .accumulate(category(), 2, Decimal::from(-200))
            .unwrap();
        report.accumulate(category(), 1, Decimal::from(55)).unwrap();
        report
            .accumulate(Some(Bucket::Uncategorized), 1, Decimal::from(-8))
            .unwrap();
        report
            .accumulate(Some(Bucket::NoProduct), 2, Decimal::from(-7))
            .unwrap();
        report.accumulate(None, 13, Decimal::from(-5000)).unwrap();
        let Value::Json(data) = report.json(3, "IDR", None, None).unwrap() else {
            unreachable!()
        };
        assert_eq!(
            data["rows"],
            json!([
                {"kind":"category","label":"Services","line_count":3,"amount":"145"},
                {"kind":"uncategorized","label":"Tanpa kategori","line_count":1,"amount":"8"},
                {"kind":"no_product","label":"Tanpa produk","line_count":2,"amount":"7"}
            ])
        );
        assert_eq!(data["company_id"], 3);
        assert_eq!(data["currency"], "IDR");
        assert_eq!(data["line_count"], 6);
        assert_eq!(data["total"], "160");
        assert_eq!(data["partial"], true);
    }

    #[test]
    fn empty_results_use_requested_period_and_all_time_reports_observe_invoice_dates() {
        let since = dates("2026-09-01");
        let end = dates("2026-11-30");
        let Value::Json(empty) = Report::default().json(1, "USD", since, end).unwrap() else {
            unreachable!()
        };
        assert_eq!(empty["from_date"], "2026-09-01");
        assert_eq!(empty["through_date"], "2026-11-30");
        assert_eq!(empty["rows"], json!([]));
        assert_eq!(empty["total"], "0");
        assert_eq!(empty["partial"], false);
        assert!(invoice_domain(1, end, since).is_err());
        assert!(optional_date("2026-02-31").is_err());
        let mut report = Report::default();
        report
            .observe_dates(Cell::Date(since.unwrap()), Cell::Date(end.unwrap()))
            .unwrap();
        report
            .observe_dates(Cell::Null, Cell::Date(end.unwrap()))
            .unwrap();
        let Value::Json(actual) = report.json(1, "USD", None, None).unwrap() else {
            unreachable!()
        };
        assert_eq!(actual["from_date"], empty["from_date"]);
        assert_eq!(actual["through_date"], empty["through_date"]);
    }
}
