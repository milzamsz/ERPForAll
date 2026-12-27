// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

pub(super) fn layered(method: costing::Method) -> bool {
    matches!(method, costing::Method::Fifo | costing::Method::Specific)
}

#[derive(Clone, Copy, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct Unit {
    pub company: i64,
    pub product: i64,
    pub book: i64,
    pub site: Option<i64>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct Balance {
    pub qty: Decimal,
    pub value: Decimal,
    pub asset: Option<i64>,
}

const KEEP: &str = "Restore its category, or ask an accounting manager for a posting rule of the product that keeps the present account and method.";

/// The stock on hand has another cost method than the configuration of its product.
pub(crate) async fn changed_method(
    tx: &mut Transaction,
    product: i64,
    held: &str,
    now: &str,
) -> Result<Error> {
    let rows = tx.query("SELECT t.name->>'en_US' FROM product_product p JOIN product_template t ON t.id=p.product_tmpl_id WHERE p.id=$1",&[&product]).await?;
    let name: &str = rows
        .first()
        .ok_or_else(|| Error::missing("This product no longer exists."))?
        .try_get(0)
        .map_err(decode)?;
    let next = if crate::profile::supported_pair(held, now) {
        "Carry its balance over in Cost Method Transitions first."
    } else {
        KEEP
    };
    let [held, now] = [held, now].map(|method| method.replace('_', " "));
    Ok(Error::validation(format!(
        "The stock on hand of {name} is valued with the {held} method, but its category or posting rule now sets the {now} method. {next}"
    )))
}

/// The stock on hand is kept on another account than the configuration of its product names.
pub(crate) async fn changed_account(
    tx: &mut Transaction,
    product: i64,
    held: Option<i64>,
    now: i64,
) -> Result<Error> {
    let rows = tx.query("SELECT t.name->>'en_US',held.name->>'en_US',present.name->>'en_US' FROM product_product p JOIN product_template t ON t.id=p.product_tmpl_id JOIN account_account held ON held.id=$2 JOIN account_account present ON present.id=$3 WHERE p.id=$1",&[&product,&held,&now]).await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::missing("The product or its stock account no longer exists."))?;
    let name = |index: usize| row.try_get::<_, &str>(index).map_err(decode);
    Ok(Error::validation(format!(
        "The stock on hand of {} is kept on account {}, but its category or posting rule now sets account {}. {KEEP}",
        name(0)?,
        name(1)?,
        name(2)?
    )))
}

impl Balance {
    /// What the units on hand cost. A late period close can leave a negative difference with a
    /// periodic average until the next close takes it up; the goods leave at no cost until then.
    pub fn cost(self) -> Decimal {
        self.value.max(Decimal::ZERO)
    }

    fn is_empty(self) -> bool {
        self.qty.is_zero() && self.value.is_zero()
    }
}

impl Unit {
    pub fn new(company: i64, product: i64, site: Option<i64>, p: &PostingProfile) -> Result<Self> {
        if p.per_site && site.is_none() {
            return Err(Error::validation(
                "Identify the warehouse for a site-valued movement or adjustment.",
            ));
        }
        Ok(Self {
            company,
            product,
            book: p.book_id,
            site: if p.per_site { site } else { None },
        })
    }
    /// The present balance for an entry on `date`, or for one that belongs before later entries.
    pub async fn balance(
        self,
        tx: &mut Transaction,
        date: Option<Date>,
        method: &str,
    ) -> Result<Balance> {
        let rows=tx.query("SELECT quantity,value,last_date,method,asset_account_id FROM stock_cost_pool WHERE company_id=$1 AND book_id=$2 AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4 FOR UPDATE",&[&self.company,&self.book,&self.product,&self.site]).await?;
        let Some(r) = rows.first() else {
            return Ok(Balance::default());
        };
        let qty: Decimal = r.try_get(0).map_err(decode)?;
        let previous: Date = r.try_get(2).map_err(decode)?;
        if date.is_some_and(|date| previous > date) {
            return Err(Error::validation(
                "This valuation unit already has later postings. Use an adjustment in an open period.",
            ));
        }
        let old: String = r.try_get(3).map_err(decode)?;
        let balance = Balance {
            qty,
            value: r.try_get(1).map_err(decode)?,
            asset: r.try_get(4).map_err(decode)?,
        };
        if old != method && !balance.is_empty() {
            return Err(changed_method(tx, self.product, &old, method).await?);
        }
        Ok(balance)
    }
    /// Page through live receipts only until the requested quantity can be priced.
    pub async fn layers(
        self,
        tx: &mut Transaction,
        qty: Decimal,
        lot: Option<i64>,
    ) -> Result<Vec<costing::Layer>> {
        let mut layers = Vec::new();
        let mut required = qty;
        let mut after = 0i64;
        while required > Decimal::ZERO {
            let rows=tx.query("SELECT source_id, quantity,value FROM stock_cost_open_layer WHERE company_id=$1 AND book_id=$2 AND product_id=$3 AND cost_site_id IS NOT DISTINCT FROM $4 AND ($5::bigint IS NULL OR lot_id=$5) AND quantity>0 AND source_id>$6 ORDER BY source_id LIMIT 128",&[&self.company,&self.book,&self.product,&self.site,&lot,&after]).await?;
            if rows.is_empty() {
                break;
            }
            for r in rows {
                after = r.try_get(0).map_err(decode)?;
                let quantity = r.try_get(1).map_err(decode)?;
                layers.push(costing::Layer {
                    source_id: after,
                    quantity,
                    value: r.try_get(2).map_err(decode)?,
                });
                required = required
                    .checked_sub(required.min(quantity))
                    .ok_or_else(arithmetic)?;
                if required.is_zero() {
                    break;
                }
            }
        }
        Ok(layers)
    }
}

pub(super) async fn currency(tx: &mut Transaction, company: i64) -> Result<(i64, Decimal)> {
    let rows=tx.query("SELECT c.currency_id,r.rounding FROM res_company c JOIN res_currency r ON r.id=c.currency_id WHERE c.id=$1",&[&company]).await?;
    let r = rows
        .first()
        .ok_or_else(|| Error::validation("Configure the inventory company's currency."))?;
    Ok((r.try_get(0).map_err(decode)?, r.try_get(1).map_err(decode)?))
}

#[derive(Clone, Copy)]
pub(super) struct Source {
    pub line: Option<i64>,
    pub serial: Option<i64>,
    pub movement: Option<i64>,
    pub adjustment: Option<i64>,
    pub lot: Option<i64>,
    pub site: Option<i64>,
    pub purchase_line: Option<i64>,
}
#[derive(Clone, Copy)]
pub(super) struct Foreign {
    pub currency: i64,
    pub amount: Decimal,
    pub rate: Decimal,
    pub rounding: Decimal,
}
pub(super) struct Posting<'a> {
    pub unit: Unit,
    pub source: Source,
    pub date: Date,
    pub event: &'a str,
    pub method: &'a str,
    pub quantity: Decimal,
    pub value: Decimal,
    pub source_value: Decimal,
    pub currency: i64,
    pub foreign: Option<Foreign>,
    pub journal: i64,
    pub asset: i64,
    pub analytic: Option<i64>,
    pub counterpart: Option<i64>,
    pub grni: i64,
    pub voucher: Option<i64>,
}
impl Posting<'_> {
    pub async fn publish(
        &mut self,
        env: &Env,
        tx: &mut Transaction,
        prior: Balance,
        p: &PostingProfile,
        label: &str,
        entries: &[(i64, Decimal)],
    ) -> Result<i64> {
        if self.analytic.is_some() && (p.post_async || p.management) {
            erp_addon_account::require_feature(tx, erp_addon_account::COST_CENTER_GROUP).await?;
        }
        self.voucher = if p.post_async || p.management {
            None
        } else {
            post_entry_with_dimension(
                env,
                tx,
                self.unit.company,
                self.journal,
                self.date,
                label,
                entries,
                self.analytic,
            )
            .await?
        };
        let id = self.append(tx, prior).await?;
        if !p.management
            && matches!(self.event, "receipt" | "vendor_return")
            && let Some(po) = self.source.purchase_line
        {
            crate::billing::touch_source(tx, self.unit.company, po).await?;
        }
        if p.post_async && !p.management && !balances_by_account(entries)?.is_empty() {
            crate::publication::enqueue(
                env,
                tx,
                id,
                self.unit.company,
                self.journal,
                self.date,
                label,
                entries,
                self.analytic,
            )
            .await?;
        }
        Ok(id)
    }

    pub async fn append(&self, tx: &mut Transaction, prior: Balance) -> Result<i64> {
        let u = self.unit;
        let s = self.source;
        if !prior.is_empty() && prior.asset != Some(self.asset) {
            return Err(changed_account(tx, u.product, prior.asset, self.asset).await?);
        }
        let qty = prior
            .qty
            .checked_add(self.quantity)
            .ok_or_else(arithmetic)?;
        let value = prior.value.checked_add(self.value).ok_or_else(arithmetic)?;
        // The difference of a late close waits in a periodic average for the next close.
        let covered = self.method == "periodic_average"
            || (value >= Decimal::ZERO && (!qty.is_zero() || value.is_zero()));
        if qty < Decimal::ZERO || !covered {
            return Err(Error::validation(
                "The valuation would leave a negative or unallocated stock balance. Reconcile the opening stock and cost layers.",
            ));
        }
        let row = tx
            .query(
                include_str!("insert_distribution.sql"),
                &[
                    &u.company,
                    &u.book,
                    &u.product,
                    &s.site,
                    &u.site,
                    &s.movement,
                    &s.line,
                    &s.serial,
                    &s.lot,
                    &s.adjustment,
                    &self.date,
                    &self.event,
                    &self.method,
                    &self.quantity,
                    &self.value,
                    &self.source_value,
                    &self.currency,
                    &self.journal,
                    &self.asset,
                    &self.counterpart,
                    &self.grni,
                    &s.purchase_line,
                    &self.voucher,
                    &self.analytic,
                    &self.foreign.map(|f| f.currency),
                    &self.foreign.map(|f| f.amount),
                    &self.foreign.map(|f| f.rate),
                    &self.foreign.map(|f| f.rounding),
                ],
            )
            .await?;
        tx.execute("INSERT INTO stock_cost_pool(company_id,book_id,product_id,cost_site_id,quantity,value,last_date,method,asset_account_id) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT (company_id,book_id,product_id,cost_site_id) DO UPDATE SET quantity=excluded.quantity,value=excluded.value,last_date=greatest(stock_cost_pool.last_date,excluded.last_date),method=excluded.method,asset_account_id=excluded.asset_account_id",
           &[&u.company,&u.book,&u.product,&u.site,&qty,&value,&self.date,&self.method,&self.asset]).await?;
        // The pool is maintained in SQL, outside the catalog's computed dependencies.
        tx.invalidate_model("product.product", Some(&["inventory_cost"]))
            .await?;
        tx.invalidate_model("product.template", Some(&["standard_price"]))
            .await?;
        row.first()
            .ok_or_else(|| Error::invariant("Inventory posting has no source ID."))?
            .try_get(0)
            .map_err(decode)
    }
    pub async fn allocation(
        &self,
        tx: &mut Transaction,
        current: i64,
        part: &costing::Layer,
        kind: &str,
    ) -> Result<()> {
        tx.execute("INSERT INTO stock_cost_allocation(company_id,product_id,distribution_id,source_id,kind,quantity,value) VALUES($1,$2,$3,$4,$5,$6,$7)",&[&self.unit.company,&self.unit.product,&current,&part.source_id,&kind,&part.quantity,&part.value]).await?;
        Ok(())
    }
    pub async fn consume(
        &self,
        tx: &mut Transaction,
        current: i64,
        part: &costing::Layer,
    ) -> Result<()> {
        if tx.execute("UPDATE stock_cost_open_layer SET quantity=quantity-$2,value=value-$3 WHERE source_id=$1 AND quantity>=$2 AND value>=$3",&[&part.source_id,&part.quantity,&part.value]).await?!=1 {
            return Err(Error::validation("The selected inventory cost layer no longer has the required quantity or value."));
        }
        self.allocation(tx, current, part, "consumption").await
    }
    pub async fn open_layer(&self, tx: &mut Transaction, id: i64) -> Result<()> {
        let u = self.unit;
        tx.execute("INSERT INTO stock_cost_open_layer(company_id,book_id,product_id,cost_site_id,lot_id,source_id,quantity,value) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",&[&u.company,&u.book,&u.product,&u.site,&self.source.lot,&id,&self.quantity,&self.value]).await?;
        Ok(())
    }
}
