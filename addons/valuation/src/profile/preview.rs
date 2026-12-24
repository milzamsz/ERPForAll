// SPDX-License-Identifier: MIT OR Apache-2.0
//! Read-only resolution preview. Enter a book to preview an unpublished configuration.
use super::resolve::{Book, db, evaluate};
use erp_sdk::{Operation, prelude::*};
#[model(name="stock.posting.preview",kind="transient",description="Inventory posting preview",transient_max_age_seconds=3600,company_access=direct(field="company_id",branch="exact",empty="deny"))]
struct PostingPreview {
    #[field(many2one, comodel = "stock.posting.book", required = true)]
    book_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "book_id.company_id",
        store = true
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        required = true,
        string = "Variant"
    )]
    product_id: Option<RecId>,
    #[field(many2one, comodel = "stock.warehouse", string = "Warehouse")]
    site_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.location",
        string = "Inventory loss location"
    )]
    loss_location_id: Option<RecId>,
    #[field(date, required = true, string = "Accounting date")]
    accounting_date: Option<Date>,
    #[field(selection,selection=[("receipt","Receipt"),("delivery","Delivery"),("customer_return","Customer return"),("vendor_return","Vendor return"),("inventory_gain","Inventory gain"),("inventory_loss","Inventory loss"),("opening","Opening balance"),("standard_revaluation","Standard revaluation"),("period_close","Period close"),("transit","Transfer"),("nrv","NRV"),("landed_cost","Landed cost"),("production_receipt","Production receipt"),("production_issue","Production issue")],default="receipt",required=true)]
    event: Option<Arc<str>>,
    #[field(
        float,
        digits = 0,
        default = 100,
        string = "Illustrative amount in book currency"
    )]
    sample_value: Decimal,
    #[field(text, compute = "_compute_result", string = "Effective configuration")]
    result: Option<Arc<str>>,
}

#[methods(PostingPreview, addon = "valuation")]
impl PostingPreview {
    #[compute(depends=["book_id","product_id","site_id","loss_location_id","accounting_date","event","sample_value"])]
    async fn _compute_result(
        this: &RecordSet<PostingPreview>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PostingPreview>,
    ) -> Result<()> {
        let books = this.mapped(tx, PostingPreview::BOOK_ID).await?;
        let products = this.mapped(tx, PostingPreview::PRODUCT_ID).await?;
        let locations = this.mapped(tx, PostingPreview::LOSS_LOCATION_ID).await?;
        let sites = this.mapped(tx, PostingPreview::SITE_ID).await?;
        let dates = this.mapped(tx, PostingPreview::ACCOUNTING_DATE).await?;
        let events = this.mapped(tx, PostingPreview::EVENT).await?;
        let amounts = this.mapped(tx, PostingPreview::SAMPLE_VALUE).await?;
        for i in 0..this.as_records().len() {
            let (Some(book), Some(product), Some(date), Some(event)) =
                (books[i], products[i], dates[i], events[i].as_deref())
            else {
                out.set(i, PostingPreview::RESULT, None)?;
                continue;
            };
            let book = book.get();
            let product = product.get();
            this.env()
                .records("stock.posting.book")?
                .browse([book])?
                .check_access(tx, Operation::Read)
                .await?;
            this.env()
                .records("product.product")?
                .browse([product])?
                .check_access(tx, Operation::Read)
                .await?;
            let location = locations[i].map(RecId::get);
            if let Some(id) = location {
                this.env()
                    .records("stock.location")?
                    .browse([id])?
                    .check_access(tx, Operation::Read)
                    .await?;
            }
            let site = sites[i].map(RecId::get);
            if let Some(site) = site {
                this.env()
                    .records("stock.warehouse")?
                    .browse([site])?
                    .check_access(tx, Operation::Read)
                    .await?;
            }
            let rows=tx.query("SELECT cost_scope='site',purpose<>'primary',post_async,company_id::bigint FROM stock_posting_book WHERE id=$1 AND effective_from <= $2 AND (effective_to IS NULL OR effective_to >= $2)",&[&book,&date]).await?;
            let text = if let [row] = rows.as_slice() {
                let p = evaluate(
                    tx,
                    Book {
                        id: book,
                        per_site: row.try_get(0).map_err(db)?,
                        management: row.try_get(1).map_err(db)?,
                        post_async: row.try_get(2).map_err(db)?,
                    },
                    product,
                    site,
                    date,
                    event,
                    location,
                )
                .await?;
                describe(
                    &this.env().with_company(row.try_get(3).map_err(db)?)?,
                    tx,
                    &p,
                    event,
                    amounts[i],
                )
                .await?
            } else {
                "No effective configuration for this date.".to_owned()
            };
            out.set(i, PostingPreview::RESULT, Some(text.into()))?;
        }
        Ok(())
    }
}

async fn describe(
    env: &Env,
    tx: &mut Transaction,
    p: &super::PostingProfile,
    event: &str,
    sample: Decimal,
) -> Result<String> {
    let mappings = [
        ("journal", Some(p.journal_id)),
        ("asset", Some(p.asset_id)),
        ("grni", Some(p.grni_id)),
        ("cogs", Some(p.cogs_id)),
        ("delivered_interim", p.delivered_interim_id),
        ("adjustment", Some(p.adjustment_id)),
        ("variance", p.variance_id),
        ("nrv_expense", p.nrv_expense_id),
        ("nrv_allowance", p.nrv_allowance_id),
        ("opening", p.opening_id),
        ("wip", p.wip_id),
        ("landed_cost", p.landed_cost_id),
        ("analytic", p.analytic_account_id),
    ];
    let accounts = mappings[1..]
        .iter()
        .filter_map(|(role, id)| (*role != "analytic").then_some(*id).flatten())
        .collect::<Vec<_>>();
    let rules = p
        .sources
        .iter()
        .filter_map(|(_, id)| *id)
        .collect::<Vec<_>>();
    let mut labels = std::collections::BTreeMap::new();
    for (kind, model, ids) in [
        ("account", "account.account", accounts),
        ("journal", "account.journal", vec![p.journal_id]),
        ("rule", "stock.posting.rule", rules),
        (
            "analytic",
            "account.analytic.account",
            p.analytic_account_id.into_iter().collect(),
        ),
    ] {
        let records = env.records(model)?.browse(ids)?;
        let names = records.cells(tx, "display_name").await?;
        for (id, name) in records.ids().into_iter().zip(names) {
            let Cell::Str(name) = name else {
                return Err(Error::invariant("Missing inventory posting display name."));
            };
            labels.insert((kind, id), name.to_string());
        }
    }
    let mut lines = vec![format!("Cost method: {}", p.method)];
    let roles = match (event, p.delivered_interim_id) {
        ("delivery", Some(_)) => {
            lines.push(
                "For sales order deliveries. Unlinked deliveries use cost of goods sold.".into(),
            );
            Some(("delivered_interim", "asset"))
        }
        _ => example_roles(event),
    };
    if let Some((debit, credit)) = roles {
        if sample <= Decimal::ZERO {
            return Err(Error::validation(
                "Enter a positive amount for the illustrative posting.",
            ));
        }
        let label = |role: &str| -> String {
            if role == "payable" {
                return "Vendor payable (from bill)".to_owned();
            }
            mappings
                .iter()
                .find(|(key, _)| *key == role)
                .and_then(|(_, id)| *id)
                .and_then(|id| labels.get(&("account", id)))
                .cloned()
                .unwrap_or_else(|| format!("Configure {role} account"))
        };
        let company = env
            .company_id()?
            .ok_or_else(|| Error::validation("Select a company for inventory posting."))?;
        let row=tx.query("SELECT c.name,c.rounding FROM res_currency c JOIN res_company co ON co.currency_id=c.id WHERE co.id=$1",&[&company]).await?;
        let currency: &str = row[0].try_get(0).map_err(db)?;
        let increment: Decimal = row[0].try_get(1).map_err(db)?;
        let amount = erp_sdk::money::Increment::new(increment)?
            .quantize(sample, erp_sdk::money::RoundingMode::HalfAwayFromZero)?;
        lines.extend([
            format!("Illustrative posting · {currency} {amount}"),
            format!("Debit  {}", label(debit)),
            format!("Credit  {}", label(credit)),
        ]);
        if matches!(event, "vendor_return" | "customer_return") {
            lines.push(
                "A linked return uses the accounts, cost and dimensions of its original movement."
                    .to_owned(),
            );
        } else if event == "receipt" && p.method == "standard" {
            lines.push("Example assumes actual and standard cost agree. A purchase price difference uses the variance account.".to_owned());
        }
    }
    for (role, id) in mappings {
        if let Some(id) = id {
            let kind = match role {
                "journal" | "analytic" => role,
                _ => "account",
            };
            let label = labels
                .get(&(kind, id))
                .ok_or_else(|| Error::invariant("Missing inventory account label."))?;
            let origin = p
                .sources
                .iter()
                .find(|(r, _)| *r == role)
                .and_then(|(_, src)| *src)
                .and_then(|src| labels.get(&("rule", src)))
                .map(String::as_str)
                .unwrap_or("Book default");
            lines.push(format!("{role}: {label} ({origin})"));
        }
    }
    Ok(lines.join("\n"))
}

/// Illustration for an ordinary positive amount, without tax, price variance or impairment.
/// Transfers, closing and repricing derive their legs from both sides of the real transaction.
fn example_roles(event: &str) -> Option<(&'static str, &'static str)> {
    Some(match event {
        "receipt" => ("asset", "grni"),
        "delivery" => ("cogs", "asset"),
        "customer_return" => ("asset", "cogs"),
        "vendor_return" => ("grni", "asset"),
        "inventory_gain" => ("asset", "adjustment"),
        "inventory_loss" => ("adjustment", "asset"),
        "opening" => ("asset", "opening"),
        "production_receipt" => ("asset", "wip"),
        "production_issue" => ("wip", "asset"),
        "nrv" => ("nrv_expense", "nrv_allowance"),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::example_roles;
    #[test]
    fn preview_pairs_reverse_the_original_flow_and_keep_receipt_and_bill_separate() {
        for (sale, ret) in [
            ("receipt", "vendor_return"),
            ("delivery", "customer_return"),
        ] {
            let (debit, credit) = example_roles(sale).unwrap();
            assert_eq!(example_roles(ret), Some((credit, debit)));
        }
        assert_eq!(example_roles("vendor_bill"), None);
        assert_eq!(example_roles("transit"), None);
    }
}
