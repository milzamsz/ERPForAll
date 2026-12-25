// SPDX-License-Identifier: MIT OR Apache-2.0
//! Gross order advances. Keep tax, currency and payment arithmetic here. The order
//! addons supply their own source relations and create the ordinary invoice or bill.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RoundingTable};
use erp_sdk::money::Increment;
use erp_sdk::prelude::*;
use erp_sdk::{BigInt, Command, FieldOp, Operation};

use crate::invoice::payment_request::{self, Ask};
use crate::moves::AccountMove;
use crate::tax::compute::{self, AmountType, BaseLine, TaxDef, TaxKind};

fn decode(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading order advances failed.").with_source(error)
}

fn range() -> Error {
    Error::validation("The advance amount exceeds the supported range.")
}

fn ratio(value: Decimal, weight: Decimal, total: Decimal) -> Result<Decimal> {
    value
        .checked_mul(weight)
        .and_then(|v| v.checked_div(total))
        .ok_or_else(range)
}

fn round(inc: &Increment, value: Decimal) -> Result<Decimal> {
    Ok(inc.quantize(value, CURRENCY_ROUNDING_MODE)?)
}

/// Read a gross amount in the document's own currency.
pub async fn total(tx: &mut Transaction, document: &Records) -> Result<Decimal> {
    match document.cell(tx, "amount_total").await? {
        Cell::Decimal(value) => Ok(value),
        _ => Err(Error::validation("The document requires a total.")),
    }
}

/// Currency rounding belongs to the order, even when the company currency differs.
pub async fn rounding(tx: &mut Transaction, order: &Records) -> Result<Increment> {
    let Cell::Id(id) = order.cell(tx, "currency_id").await? else {
        return Err(Error::validation("The order requires a currency."));
    };
    let id = RecId::from_real(id).ok_or_else(|| Error::invariant("Missing order currency."))?;
    let table = RoundingTable::load(order.env(), tx, &[id]).await?;
    Ok(table.get(id)?.increment().clone())
}

/// Check the configured account both when setting it and at use.
pub async fn validate_account(
    tx: &mut Transaction,
    account: &Records,
    customer: bool,
) -> Result<()> {
    account.check_access(tx, Operation::Read).await?;
    let kind = account.cell(tx, "account_type").await?;
    let valid = if customer {
        kind == Cell::Str("liability_current".into())
    } else {
        matches!(kind, Cell::Str(k) if matches!(k.as_ref(), "asset_current" | "asset_prepayments"))
    };
    if !valid || account.cell(tx, "active").await? != Cell::Bool(true) {
        return Err(Error::validation(if customer {
            "Choose an active current liability account for customer deposits."
        } else {
            "Choose an active current asset or prepayment account for vendor advances."
        }));
    }
    Ok(())
}

/// A private receipt for the exact gross amount admitted under the order lock.
/// Editing a draft cannot increase a deposit or move it to a different order.
#[model(
    name = "account.advance.request",
    description = "Authorized Order Advance",
    rec_name = "move_id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [
        ("_document", "UNIQUE (move_id)", "A document can reserve only one advance.")
    ],
)]
struct AdvanceRequest {
    #[field(
        many2one,
        comodel = "account.move",
        required = true,
        ondelete = "cascade"
    )]
    move_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict"
    )]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.currency",
        required = true,
        ondelete = "restrict"
    )]
    currency_id: Option<RecId>,
    #[field(bigint, required = true)]
    source_order: Option<BigInt>,
    #[field(boolean, default = false)]
    customer: bool,
    #[field(monetary, currency_field = "currency_id", required = true)]
    gross: Decimal,
}

impl Policy {
    /// Record only the internal association. No financial document or user data
    /// is ever created under elevated rights.
    pub async fn reserve(
        &self,
        tx: &mut Transaction,
        order: &Records,
        document: i64,
        gross: Decimal,
    ) -> Result<()> {
        // The order is locked. A temporarily reduced or unlinked draft must not free
        // any part of its original authorization for a second request.
        let changed = tx
            .query(
                &format!(
                    "SELECT 1 FROM account_advance_request r JOIN account_move m ON m.id=r.move_id
                     WHERE r.source_order=$1 AND r.customer=$2 AND m.state='draft'
                       AND r.gross IS DISTINCT FROM (
                         SELECT SUM(l.price_total) FROM ({}) k
                         JOIN account_move_line l ON l.id=k.item_id
                         WHERE l.move_id=r.move_id AND k.order_id=r.source_order)
                     LIMIT 1",
                    self.links
                ),
                &[&order.int()?, &self.customer],
            )
            .await?;
        if !changed.is_empty() {
            return Err(Error::user(
                "Restore or cancel the edited advance before requesting another one.",
            ));
        }
        let vals = RawVals::new()
            .set_cell("move_id", Cell::Id(document))
            .set_cell("company_id", order.cell(tx, "company_id").await?)
            .set_cell("currency_id", order.cell(tx, "currency_id").await?)
            .set_cell("customer", Cell::Bool(self.customer))
            .set_cell("source_order", Cell::BigInt(BigInt::from_i64(order.int()?)))
            .set_cell("gross", Cell::Decimal(gross));
        tx.env()
            .sudo(true)
            .without_default_overrides()
            .records("account.advance.request")?
            .create(tx, vec![vals])
            .await?;
        tx.flush().await?;
        Ok(())
    }
}

/// Order-specific SQL projections, supplied by the owning addon. No user text is SQL.
pub struct Policy {
    /// Selects customer versus vendor account and document type.
    pub customer: bool,
    /// Rows (id, price_total, tax_ids) of regular lines for order $1.
    pub lines: &'static str,
    /// Rows (order_id, item_id, source_id, unit_id) of advance items only.
    pub links: &'static str,
    /// Rows (order_id, item_id) of what an order delivers, excluding advance items.
    pub goods: &'static str,
    /// Rows (tax_ids, gross, draft) of what order $1 already invoiced outside document $2,
    /// excluding advance items. `draft` is the document while it is not posted.
    pub billed: &'static str,
}

/// What an item draws from: one tax combination of one advance.
#[derive(Default, Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
    /// The document of the advance. `None` on an order whose deductions do not name one.
    advance: Option<i64>,
    source: Option<i64>,
    unit: Option<i64>,
    account: i64,
    taxes: Vec<i64>,
}

/// A single commercial line with a price in its taxes' native inclusion convention.
pub struct Portion {
    key: Key,
    price: Decimal,
}

impl Portion {
    /// Build a tracking order line or an accounting item with exactly the same tax set.
    pub fn priced(&self, vals: RawVals) -> RawVals {
        vals.set_cell("price_unit", Cell::Decimal(self.price))
            .set_commands(
                "tax_ids",
                [Command::set(
                    self.key.taxes.iter().copied().filter_map(RecId::from_real),
                )],
            )
    }

    /// Positive for the deposit or credit note, negative on a regular document.
    pub fn item(&self, description: &str, deduct: bool) -> RawVals {
        let quantity = if deduct { -Decimal::ONE } else { Decimal::ONE };
        let mut item = self
            .priced(RawVals::new())
            .set_cell("name", Cell::Str(description.into()))
            .set_cell("account_id", Cell::Id(self.key.account))
            .set_cell("quantity", Cell::Decimal(quantity));
        if let Some(source) = self.key.source {
            item.insert("sale_line_id".into(), Cell::Id(source));
        }
        if let Some(unit) = self.key.unit {
            item.insert("product_uom_id".into(), Cell::Id(unit));
        }
        if let Some(advance) = self.key.advance {
            item.insert("advance_move_id".into(), Cell::Id(advance));
        }
        item
    }
}

/// What is left of a [`Key`].
struct Pool {
    key: Key,
    /// Including tax.
    open: Decimal,
    /// Before tax.
    base: Decimal,
}

/// Advance balances in the original currency. Active draft deductions reserve the
/// amounts they use. Only posted, reconciled documents contribute to paid.
#[derive(Default)]
pub struct Balance {
    /// Invoices less credit notes.
    pub invoiced: Decimal,
    // A cancellable refund reserves funds for deductions but cannot free the order limit.
    pending_refunds: Decimal,
    /// Settled amounts, counting a document only once across all tax groups.
    pub paid: Decimal,
    /// Gross deductions less reversed deductions.
    pub deducted: Decimal,
    /// What payment requests still ask for: it counts for the order limit, and nothing else.
    pub requested: Decimal,
    /// In the order they are used: posted advances first, the oldest before the others.
    pools: Vec<Pool>,
}

impl Balance {
    /// Gross available for further deductions.
    pub fn open(&self) -> Decimal {
        self.invoiced - self.deducted
    }

    /// Compute the amount once at order-currency precision. Confirming excess is
    /// independent of the sign and zero checks.
    pub fn request(
        &self,
        inc: &Increment,
        order: Decimal,
        percentage: Option<Decimal>,
        fixed: Decimal,
        confirmed: bool,
    ) -> Result<Decimal> {
        if order <= Decimal::ZERO {
            return Err(Error::user("An advance requires a positive order total."));
        }
        let amount = match percentage {
            Some(rate) => ratio(order, rate, Decimal::from(100))?,
            None => fixed,
        };
        let amount = round(inc, amount)?;
        if amount <= Decimal::ZERO {
            return Err(Error::user("Enter an advance greater than zero."));
        }
        let committed = self
            .invoiced
            .checked_add(self.pending_refunds)
            .and_then(|sum| sum.checked_add(self.requested))
            .ok_or_else(range)?;
        if !confirmed && committed.checked_add(amount).ok_or_else(range)? > order {
            return Err(Error::user(
                "Total advances exceed the order. Confirm the excess or reduce the amount.",
            ));
        }
        Ok(amount)
    }
}

/// What a document deducts by default for goods of one tax combination worth `goods`: the share of
/// the open advance that those goods have in what is still to invoice. All of it on the last one,
/// which is also one that leaves no more of the order than `rounding`.
fn share(
    inc: &Increment,
    rounding: Decimal,
    open: Decimal,
    order: Decimal,
    prior: Decimal,
    goods: Decimal,
) -> Result<Decimal> {
    let limit = open.min(goods).max(Decimal::ZERO);
    let billed = prior
        .checked_add(goods)
        .and_then(|billed| billed.checked_add(rounding))
        .ok_or_else(range)?;
    if limit.is_zero() || order <= billed {
        return Ok(limit);
    }
    let part = ratio(open, goods, order.checked_sub(prior).ok_or_else(range)?)?;
    Ok(round(inc, part)?.min(limit))
}

async fn readable(tx: &mut Transaction, records: &Records, fields: &[&str]) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    records.check_access(tx, Operation::Read).await?;
    for field in fields {
        if !tx
            .has_field_access(records.env(), records.spec().name, field, FieldOp::Read)
            .await?
        {
            return Err(Error::access(
                "Reading the advance requires its source fields.",
            ));
        }
    }
    Ok(())
}

impl Policy {
    /// Rows (order_id, item_id, source_id, unit_id, advance_id, legacy) of the advance items of the
    /// orders in the array `orders`, an SQL expression. A credit note draws from the advance of the
    /// item it reverses. `legacy` marks an order with a posted deduction that names no advance:
    /// its advances stay one balance at their average.
    fn items(&self, orders: &str) -> String {
        format!(
            "SELECT p.order_id, p.item_id, p.source_id, p.unit_id,
                    CASE WHEN p.legacy THEN NULL ELSE p.advance_id END AS advance_id, p.legacy
             FROM (
                SELECT x.*, BOOL_OR(x.posted AND x.advance_id IS NULL)
                            OVER (PARTITION BY x.order_id) AS legacy
                FROM (
                    SELECT k.order_id, k.item_id, k.source_id, k.unit_id, m.state='posted' AS posted,
                           CASE WHEN l.analytic_reversal_line_id IS NULL AND l.price_total>0
                                     AND m.move_type IN ('out_invoice','in_invoice') THEN m.id
                                WHEN o.id IS NULL THEN l.advance_move_id
                                ELSE COALESCE(o.advance_move_id, CASE
                                    WHEN o.analytic_reversal_line_id IS NULL AND o.price_total>0
                                         AND om.move_type IN ('out_invoice','in_invoice')
                                    THEN om.id END)
                           END AS advance_id
                    FROM ({}) k JOIN account_move_line l ON l.id=k.item_id
                    JOIN account_move m ON m.id=l.move_id
                    LEFT JOIN account_move_line o ON o.id=l.analytic_reversal_line_id
                    LEFT JOIN account_move om ON om.id=o.move_id
                    WHERE k.order_id=ANY({orders})
                ) x
             ) p",
            self.links
        )
    }

    /// New advances always use an explicit company default.
    pub async fn account(&self, tx: &mut Transaction, env: &Env, company: i64) -> Result<i64> {
        let company = env.records("res.company")?.browse([company])?;
        let field = if self.customer {
            "customer_deposit_account_id"
        } else {
            "vendor_advance_account_id"
        };
        let Cell::Id(id) = company.cell(tx, field).await? else {
            return Err(Error::user(
                "Configure the company's advance account in Accounting before registering a deposit.",
            ));
        };
        let account = env.records("account.account")?.browse([id])?;
        validate_account(tx, &account, self.customer).await?;
        Ok(id)
    }

    /// Compute the live balance from linked commercial items, never from quantities
    /// or company-currency ledger balances. A reversal reverses the original role.
    pub async fn balance(
        &self,
        tx: &mut Transaction,
        env: &Env,
        order: i64,
        posted_only: bool,
    ) -> Result<Balance> {
        tx.flush().await?;
        let sql = format!(
            "SELECT m.id, l.id, k.source_id, k.unit_id, l.account_id,
                    ARRAY(SELECT r.account_tax_id::bigint FROM account_move_line_account_tax_rel r
                          WHERE r.account_move_line_id=l.id ORDER BY 1),
                    l.price_total, m.move_type IN ('out_refund','in_refund'),
                    CASE WHEN m.state='posted' THEN m.amount_total-m.amount_residual END,
                    m.state='draft', k.advance_id, l.price_subtotal
             FROM ({}) k JOIN account_move_line l ON l.id=k.item_id
             JOIN account_move m ON m.id=l.move_id
             LEFT JOIN account_move a ON a.id=k.advance_id
             WHERE m.state='posted' OR (NOT $2 AND m.state='draft'
                 AND (m.payment_request_id IS NULL OR m.request_undo_date IS NOT NULL))
             ORDER BY COALESCE(a.state='posted',true) DESC,
                      COALESCE(a.request_payment_date,
                               CASE WHEN a.payment_request_id IS NOT NULL THEN a.invoice_date END,
                               a.date),
                      a.name, a.id, m.id, l.id",
            self.items("ARRAY[$1::bigint]")
        );
        let rows = tx.query(&sql, &[&order, &posted_only]).await?;
        let mut balance = Balance::default();
        if !posted_only {
            // the drafts of a request count for what was prepared, not for their lines
            for (_, left) in payment_request::asked(tx, self.customer, order)
                .await?
                .into_iter()
                .flatten()
            {
                balance.requested = balance.requested.checked_add(left).ok_or_else(range)?;
            }
        }
        let mut moves = BTreeSet::new();
        let mut items = Vec::new();
        let mut counted = BTreeSet::new();
        for row in rows {
            let document: i64 = row.try_get(0).map_err(decode)?;
            moves.insert(document);
            items.push(row.try_get::<_, i64>(1).map_err(decode)?);
            let key = Key {
                advance: row.try_get(10).map_err(decode)?,
                source: row.try_get(2).map_err(decode)?,
                unit: row.try_get(3).map_err(decode)?,
                account: row.try_get(4).map_err(decode)?,
                taxes: row.try_get(5).map_err(decode)?,
            };
            let gross: Decimal = row.try_get(6).map_err(decode)?;
            let refund: bool = row.try_get(7).map_err(decode)?;
            let signed = if refund { -gross } else { gross };
            if gross > Decimal::ZERO {
                balance.invoiced = balance.invoiced.checked_add(signed).ok_or_else(range)?;
                if refund && row.try_get::<_, bool>(9).map_err(decode)? {
                    balance.pending_refunds = balance
                        .pending_refunds
                        .checked_add(gross)
                        .ok_or_else(range)?;
                }
                if counted.insert(document)
                    && let Some(paid) = row.try_get::<_, Option<Decimal>>(8).map_err(decode)?
                {
                    balance.paid = balance
                        .paid
                        .checked_add(if refund { -paid } else { paid })
                        .ok_or_else(range)?;
                }
            } else {
                balance.deducted = balance.deducted.checked_sub(signed).ok_or_else(range)?;
            }
            let base: Decimal = row.try_get(11).map_err(decode)?;
            let base = if refund { -base } else { base };
            match balance.pools.iter_mut().find(|pool| pool.key == key) {
                Some(pool) => {
                    pool.open = pool.open.checked_add(signed).ok_or_else(range)?;
                    pool.base = pool.base.checked_add(base).ok_or_else(range)?;
                }
                None => balance.pools.push(Pool {
                    key,
                    open: signed,
                    base,
                }),
            }
        }
        readable(
            tx,
            &env.records("account.move")?.browse(moves)?,
            &["amount_total", "amount_residual", "state", "move_type"],
        )
        .await?;
        readable(
            tx,
            &env.records("account.move.line")?.browse(items)?,
            &["price_total", "account_id", "tax_ids"],
        )
        .await?;
        Ok(balance)
    }

    /// One share per distinct tax combination, weighted by gross order value.
    pub async fn deposit(
        &self,
        tx: &mut Transaction,
        env: &Env,
        order: i64,
        account: i64,
        inc: &Increment,
        gross: Decimal,
    ) -> Result<Vec<Portion>> {
        let (weights, ids) = self.ordered(tx, order).await?;
        let model = if self.customer {
            "sale.order.line"
        } else {
            "purchase.order.line"
        };
        readable(
            tx,
            &env.records(model)?.browse(ids)?,
            &["price_total", "tax_ids"],
        )
        .await?;
        let shares = allocate(&weights.values().copied().collect::<Vec<_>>(), gross, inc)?;
        let parts = weights
            .into_keys()
            .zip(shares)
            .map(|(taxes, share)| {
                let key = Key {
                    account,
                    taxes,
                    ..Key::default()
                };
                (key, share, None)
            })
            .collect();
        portions(tx, env, inc, parts).await
    }

    /// The gross value of the goods of `order` per tax combination, and the lines read.
    async fn ordered(
        &self,
        tx: &mut Transaction,
        order: i64,
    ) -> Result<(BTreeMap<Vec<i64>, Decimal>, Vec<i64>)> {
        let mut amounts = BTreeMap::<Vec<i64>, Decimal>::new();
        let mut ids = Vec::new();
        for row in tx.query(self.lines, &[&order]).await? {
            ids.push(row.try_get::<_, i64>(0).map_err(decode)?);
            add(
                &mut amounts,
                row.try_get(2).map_err(decode)?,
                &row.try_get::<_, String>(1).map_err(decode)?,
            )?;
        }
        Ok((amounts, ids))
    }

    /// What `document` can deduct per tax combination, as (taxes, limit, default): an advance
    /// covers only goods with its own taxes, up to their value.
    async fn due(
        &self,
        tx: &mut Transaction,
        inc: &Increment,
        order: i64,
        document: i64,
        pools: &[Pool],
    ) -> Result<Vec<(Vec<i64>, Decimal, Decimal)>> {
        let (ordered, _) = self.ordered(tx, order).await?;
        let (mut prior, mut goods) = (BTreeMap::new(), BTreeMap::new());
        // each invoice rounds its own taxes, so the last one can miss the total of the order by a
        // few cents. An order with payment requests has no other goods left for that rest.
        let asked = payment_request::asked(tx, self.customer, order)
            .await?
            .is_some();
        let mut lines = BTreeMap::<Vec<i64>, i64>::new();
        for row in tx.query(self.billed, &[&order, &document]).await? {
            *lines.entry(row.try_get(0).map_err(decode)?).or_default() += 1;
            add(
                &mut prior,
                row.try_get(0).map_err(decode)?,
                &row.try_get::<_, String>(1).map_err(decode)?,
            )?;
        }
        for row in tx.query(&self.delivered(), &[&vec![document]]).await? {
            if row.try_get::<_, i64>(3).map_err(decode)? != order {
                continue;
            }
            add(
                &mut goods,
                row.try_get(1).map_err(decode)?,
                &row.try_get::<_, String>(2).map_err(decode)?,
            )?;
        }
        let mut open = BTreeMap::<Vec<i64>, Decimal>::new();
        for pool in pools {
            let entry = open.entry(pool.key.taxes.clone()).or_default();
            *entry = entry.checked_add(pool.open).ok_or_else(range)?;
        }
        let amount = |amounts: &BTreeMap<Vec<i64>, Decimal>, taxes: &Vec<i64>| {
            amounts.get(taxes).copied().unwrap_or_default()
        };
        open.into_iter()
            .map(|(taxes, open)| {
                let goods = amount(&goods, &taxes);
                let limit = open.min(goods).max(Decimal::ZERO);
                let (ordered, prior) = (amount(&ordered, &taxes), amount(&prior, &taxes));
                let rounding = if asked {
                    let lines = lines.get(&taxes).copied().unwrap_or_default() + 1;
                    inc.as_decimal()
                        .checked_mul(Decimal::from(lines))
                        .ok_or_else(range)?
                } else {
                    Decimal::ZERO
                };
                let default = share(inc, rounding, open, ordered, prior, goods)?;
                Ok((taxes, limit, default))
            })
            .collect()
    }

    /// Rows (move_id, tax_ids, gross, order_id) of what the documents $1 deliver for each order.
    fn delivered(&self) -> String {
        format!(
            "SELECT i.move_id, i.taxes, SUM(i.price_total)::text, i.order_id FROM (
                SELECT l.move_id, l.price_total, g.order_id,
                       ARRAY(SELECT r.account_tax_id::bigint FROM account_move_line_account_tax_rel r
                             WHERE r.account_move_line_id=l.id ORDER BY 1) AS taxes
                FROM ({}) g JOIN account_move_line l ON l.id=g.item_id
                WHERE l.move_id=ANY($1::bigint[]) AND l.display_type='product'
             ) i GROUP BY i.move_id, i.taxes, i.order_id",
            self.goods
        )
    }

    /// Apply available amounts to a regular invoice, or return the whole open
    /// balance for a cancellation credit note.
    async fn apply(
        &self,
        tx: &mut Transaction,
        order: &Records,
        invoice: Option<&Records>,
        requested: Option<Decimal>,
    ) -> Result<(Decimal, Vec<Command>)> {
        let id = order.ensure_one()?.int()?;
        let env = order.env();
        let balance = self.balance(tx, env, id, false).await?;
        if balance.pools.iter().any(|pool| pool.open < Decimal::ZERO) {
            return Err(Error::user(
                "Correct the over-applied advance before continuing.",
            ));
        }
        if balance.open().is_zero() && requested.unwrap_or_default().is_zero() {
            return Ok((Decimal::ZERO, Vec::new()));
        }
        let inc = rounding(tx, order).await?;
        let mut parts = Vec::new();
        if let Some(document) = invoice {
            let document = document.ensure_one()?.int()?;
            let due = self.due(tx, &inc, id, document, &balance.pools).await?;
            for (taxes, amount) in split(&inc, due, requested)? {
                draw(&balance.pools, &taxes, amount, &mut parts)?;
            }
        } else {
            for pool in balance.pools {
                let left = Some([pool.open, pool.base]);
                parts.push((pool.key, pool.open, left));
            }
        }
        let gross = parts.iter().try_fold(Decimal::ZERO, |sum, (_, part, _)| {
            sum.checked_add(*part).ok_or_else(range)
        })?;
        if gross.is_zero() {
            return Ok((gross, Vec::new()));
        }
        let commands = portions(tx, env, &inc, parts)
            .await?
            .into_iter()
            .map(|part| Command::create(part.item("Advance applied", invoice.is_some())))
            .collect();
        Ok((gross, commands))
    }

    /// Append only after ordinary source lines and their native totals exist.
    pub async fn deduct(
        &self,
        tx: &mut Transaction,
        order: &Records,
        document: &Records,
        requested: Option<Decimal>,
    ) -> Result<usize> {
        let (gross, items) = self.apply(tx, order, Some(document), requested).await?;
        let count = items.len();
        if count > 0 {
            let expected = total(tx, document)
                .await?
                .checked_sub(gross)
                .ok_or_else(range)?;
            document
                .write(tx, RawVals::new().set_commands("invoice_line_ids", items))
                .await?;
            check_total(tx, document, expected).await?;
        }
        Ok(count)
    }
}

impl Policy {
    /// Stores a payment request over `gross` for `order`, which the caller has locked, instead of an
    /// invoice or bill. Each tax combination has the share it would have on the document.
    pub async fn request(
        &self,
        tx: &mut Transaction,
        order: &Records,
        inc: &Increment,
        gross: Decimal,
        description: &str,
        due: Option<Date>,
    ) -> Result<i64> {
        let id = order.ensure_one()?.int()?;
        let env = order.env();
        let (weights, _) = self.ordered(tx, id).await?;
        let shares = allocate(&weights.values().copied().collect::<Vec<_>>(), gross, inc)?;
        let ids: BTreeSet<_> = weights.keys().flatten().copied().collect();
        let (defs, _, _) = super::sync::load_taxes(tx, env, &ids).await?;
        let mut asks = Vec::new();
        for (taxes, total) in weights.into_keys().zip(shares) {
            if total.is_zero() {
                continue;
            }
            let defs = definitions(&defs, &taxes)?;
            let untaxed = untaxed(&prices(total, None, &defs, inc)?, &defs, inc)?;
            asks.push(Ask {
                taxes,
                total,
                untaxed,
            });
        }
        let request =
            payment_request::create(tx, order, self.customer, asks, description, due).await?;
        self.check_room(tx, order).await?;
        Ok(request)
    }

    /// The lines of a document over `gross` of `request`: every tax combination gives the same share
    /// of what it has left, and the last document takes all of it.
    pub async fn requested(
        &self,
        tx: &mut Transaction,
        env: &Env,
        request: i64,
        account: i64,
        inc: &Increment,
        gross: Decimal,
    ) -> Result<Vec<Portion>> {
        let mut left = Vec::new();
        for share in payment_request::shares(tx, &[request])
            .await?
            .into_values()
            .flatten()
        {
            left.push((share.taxes.clone(), share.left()?));
        }
        let weights: Vec<Decimal> = left.iter().map(|(_, left)| left[0]).collect();
        let whole = weights.iter().try_fold(Decimal::ZERO, |sum, weight| {
            sum.checked_add(*weight).ok_or_else(range)
        })?;
        if gross <= Decimal::ZERO || gross > whole || round(inc, gross)? != gross {
            return Err(Error::user(
                "Enter an amount above zero, and not more than what is left on the payment request.",
            ));
        }
        let shares = allocate(&weights, gross, inc)?;
        // a cancelled part can leave a rest that no document has: its tax would not add up
        let ids: BTreeSet<_> = left
            .iter()
            .flat_map(|(taxes, _)| taxes.iter().copied())
            .collect();
        let (defs, _, _) = super::sync::load_taxes(tx, env, &ids).await?;
        for ((taxes, left), share) in left.iter().zip(&shares) {
            if *share == left[0]
                && !share.is_zero()
                && !bases(*share, &definitions(&defs, taxes)?, inc)?.contains(&left[1])
            {
                return Err(unusable_rest());
            }
        }
        let parts = left
            .into_iter()
            .zip(shares)
            .map(|((taxes, left), share)| {
                let key = Key {
                    account,
                    taxes,
                    ..Key::default()
                };
                (key, share, Some(left))
            })
            .collect();
        portions(tx, env, inc, parts).await
    }

    /// Refuses more advances than the goods that are still to bill, per tax combination: what
    /// payment requests ask for and what is prepared or paid could never be deducted otherwise.
    /// Orders without a payment request keep their own limit. A draft of goods counts when it is
    /// posted: it starts with all that is left to bill, and the user takes out what is not billed
    /// yet.
    pub async fn check_room(&self, tx: &mut Transaction, order: &Records) -> Result<()> {
        let id = order.ensure_one()?.int()?;
        self.room(tx, id, &[]).await
    }

    async fn room(&self, tx: &mut Transaction, id: i64, documents: &[i64]) -> Result<()> {
        let Some(asked) = payment_request::asked(tx, self.customer, id).await? else {
            return Ok(());
        };
        tx.flush().await?;
        // Drafts can still change, so only what is posted counts, and the `documents` that are being
        // posted. A draft advance without a request reserves its amount; a draft refund frees
        // nothing. The drafts of requests are in `asked`.
        let open = tx
            .query(
                &format!(
                    "SELECT i.taxes, SUM(i.amount) FROM (
                        SELECT ARRAY(SELECT r.account_tax_id::bigint
                                     FROM account_move_line_account_tax_rel r
                                     WHERE r.account_move_line_id=l.id ORDER BY 1) AS taxes,
                               CASE WHEN m.move_type IN ('out_refund','in_refund')
                                    THEN -l.price_total ELSE l.price_total END AS amount
                        FROM ({}) k JOIN account_move_line l ON l.id=k.item_id
                        JOIN account_move m ON m.id=l.move_id
                        WHERE k.order_id=$1 AND (m.state='posted' OR (
                            m.state='draft' AND m.payment_request_id IS NULL
                            AND (m.id=ANY($2::bigint[]) OR (l.price_total>0
                                 AND m.move_type IN ('out_invoice','in_invoice')))))
                     ) i GROUP BY 1",
                    self.links
                ),
                &[&id, &documents],
            )
            .await?;
        let mut used = BTreeMap::<Vec<i64>, Decimal>::new();
        for row in &open {
            used.insert(
                row.try_get(0).map_err(decode)?,
                row.try_get(1).map_err(decode)?,
            );
        }
        for (taxes, amount) in asked {
            let sum = used.entry(taxes).or_default();
            *sum = sum.checked_add(amount).ok_or_else(range)?;
        }
        let (mut goods, _) = self.ordered(tx, id).await?;
        for row in &tx.query(self.billed, &[&id, &0_i64]).await? {
            let draft: Option<i64> = row.try_get(2).map_err(decode)?;
            if draft.is_some_and(|draft| !documents.contains(&draft)) {
                continue;
            }
            let gross: Decimal = row
                .try_get::<_, String>(1)
                .map_err(decode)?
                .parse()
                .map_err(decode)?;
            let left = goods.entry(row.try_get(0).map_err(decode)?).or_default();
            *left = left.checked_sub(gross).ok_or_else(range)?;
        }
        for (taxes, amount) in used {
            let left = goods
                .get(&taxes)
                .copied()
                .unwrap_or_default()
                .max(Decimal::ZERO);
            if amount > left {
                return Err(Error::user(format!(
                    "The advances and payment requests of this order come to {}, but goods for only {} with the same taxes are left to bill. Cancel or reduce the payment request, or deduct more of the paid advance.",
                    amount.normalize(),
                    left.normalize()
                )));
            }
        }
        Ok(())
    }

    /// [`check_room`](Self::check_room) for the orders whose goods the invoices or bills among
    /// `moves` deliver, or whose advances they make.
    async fn check_rooms(
        &self,
        tx: &mut Transaction,
        table: &str,
        invoice: &str,
        moves: &[i64],
    ) -> Result<()> {
        // the same new version of the order as below, against a request made at the same time
        let orders = tx
            .query(
                &format!(
                    "UPDATE {table} o SET write_date=o.write_date WHERE o.id IN (
                        SELECT g.order_id FROM ({} UNION ALL SELECT k.order_id, k.item_id FROM ({}) k) g
                        JOIN account_move_line l ON l.id=g.item_id
                        JOIN account_move m ON m.id=l.move_id
                        JOIN account_payment_request r ON r.source_order=g.order_id
                        WHERE m.id=ANY($1) AND m.move_type='{invoice}' AND r.customer=$2)
                     RETURNING o.id",
                    self.goods, self.links
                ),
                &[&moves, &self.customer],
            )
            .await?;
        for row in orders {
            self.room(tx, row.try_get(0).map_err(decode)?, moves)
                .await?;
        }
        Ok(())
    }
}

/// Adds `gross`, an exact decimal, to the amount of `taxes`.
fn add(amounts: &mut BTreeMap<Vec<i64>, Decimal>, taxes: Vec<i64>, gross: &str) -> Result<()> {
    let gross: Decimal = gross.parse().map_err(decode)?;
    let entry = amounts.entry(taxes).or_default();
    *entry = entry.checked_add(gross).ok_or_else(range)?;
    Ok(())
}

/// The deduction per tax combination: the defaults, or `requested` in proportion to the limits.
fn split(
    inc: &Increment,
    due: Vec<(Vec<i64>, Decimal, Decimal)>,
    requested: Option<Decimal>,
) -> Result<Vec<(Vec<i64>, Decimal)>> {
    let Some(value) = requested else {
        return Ok(due
            .into_iter()
            .map(|(taxes, _, default)| (taxes, default))
            .collect());
    };
    let limits: Vec<Decimal> = due.iter().map(|(_, limit, _)| *limit).collect();
    let limit = limits.iter().try_fold(Decimal::ZERO, |sum, limit| {
        sum.checked_add(*limit).ok_or_else(range)
    })?;
    if value < Decimal::ZERO || value > limit || round(inc, value)? != value {
        return Err(Error::user(
            "Use a deduction between zero and the smaller of the open advance and the goods with the same taxes, in the order currency.",
        ));
    }
    if value.is_zero() {
        return Ok(Vec::new());
    }
    let shares = allocate(&limits, value, inc)?;
    Ok(due
        .into_iter()
        .zip(shares)
        .map(|((taxes, _, _), share)| (taxes, share))
        .collect())
}

/// A part of an advance to deduct or refund: its amount including tax, and what is left of the
/// advance, including and before tax.
type Part = (Key, Decimal, Option<[Decimal; 2]>);

/// Takes `amount` from the pools with `taxes`, in their order.
fn draw(pools: &[Pool], taxes: &[i64], amount: Decimal, parts: &mut Vec<Part>) -> Result<()> {
    let mut left = amount;
    for pool in pools.iter().filter(|pool| pool.key.taxes == taxes) {
        let part = left.min(pool.open);
        if part <= Decimal::ZERO {
            continue;
        }
        parts.push((pool.key.clone(), part, Some([pool.open, pool.base])));
        left = left.checked_sub(part).ok_or_else(range)?;
    }
    if left.is_zero() {
        Ok(())
    } else {
        Err(Error::invariant("A deduction exceeds the open advances."))
    }
}

/// Tax repartition, precision and document synchronization must agree with
/// the requested gross amount. The caller rolls back the entire wizard on error.
pub async fn check_total(
    tx: &mut Transaction,
    document: &Records,
    expected: Decimal,
) -> Result<()> {
    tx.flush().await?;
    if total(tx, document).await? != expected {
        return Err(Error::validation(
            "The accounting tax split does not produce the requested gross advance. Review the taxes and currency rounding.",
        ));
    }
    Ok(())
}

/// Allocate cumulative rounded boundaries so the last share absorbs only the
/// rounding residual. A zero-weight group never receives a residual.
fn allocate(weights: &[Decimal], gross: Decimal, inc: &Increment) -> Result<Vec<Decimal>> {
    let sum = weights.iter().try_fold(Decimal::ZERO, |sum, &value| {
        sum.checked_add(value).ok_or_else(range)
    })?;
    if sum <= Decimal::ZERO || weights.iter().any(|v| *v < Decimal::ZERO) {
        return Err(Error::user(
            "An advance needs positive order value and no negative tax group.",
        ));
    }
    let mut boundary = Decimal::ZERO;
    let mut previous = Decimal::ZERO;
    let mut shares = Vec::new();
    for weight in weights {
        boundary = boundary.checked_add(*weight).ok_or_else(range)?;
        let next = if boundary == sum {
            gross
        } else {
            round(inc, ratio(gross, boundary, sum)?)?
        };
        shares.push(next.checked_sub(previous).ok_or_else(range)?);
        previous = next;
    }
    Ok(shares)
}

async fn portions(
    tx: &mut Transaction,
    env: &Env,
    inc: &Increment,
    parts: Vec<Part>,
) -> Result<Vec<Portion>> {
    let ids: BTreeSet<_> = parts
        .iter()
        .flat_map(|(key, _, _)| key.taxes.iter().copied())
        .collect();
    readable(
        tx,
        &env.records("account.tax")?.browse(ids.iter().copied())?,
        &["amount", "amount_type", "price_include"],
    )
    .await?;
    let (taxes, _, _) = super::sync::load_taxes(tx, env, &ids).await?;
    let mut output = Vec::new();
    for (key, share, left) in parts {
        if share.is_zero() {
            continue;
        }
        let defs = definitions(&taxes, &key.taxes)?;
        for price in prices(share, left, &defs, inc)? {
            output.push(Portion {
                key: key.clone(),
                price,
            });
        }
    }
    Ok(output)
}

fn line(price: Decimal, taxes: &[TaxDef], inc: &Increment) -> Result<compute::LineTaxes> {
    compute::compute(&BaseLine {
        price_unit: price,
        quantity: Decimal::ONE,
        discount: Decimal::ZERO,
        taxes,
        increment: inc,
    })
}

/// The prices whose tax makes them `gross`: one, or two when the rounding of an excluded tax skips
/// that amount. The second one is a small item with the same taxes, never an untaxed adjustment.
fn splits(gross: Decimal, taxes: &[TaxDef], inc: &Increment) -> Result<Vec<Vec<Decimal>>> {
    let solve = |target: Decimal| -> Result<Option<Decimal>> {
        let mut price = target;
        for _ in 0..8 {
            let result = line(price, taxes, inc)?.total_included;
            if result == target {
                return Ok(Some(price));
            }
            if result <= Decimal::ZERO {
                break;
            }
            let candidate = round(inc, ratio(price, target, result)?)?;
            if candidate == price {
                break;
            }
            price = candidate;
        }
        Ok(None)
    };
    let mut found: Vec<_> = solve(gross)?.map(|price| vec![price]).into_iter().collect();
    for n in 1..=16 {
        let small = inc
            .as_decimal()
            .checked_mul(Decimal::from(n))
            .ok_or_else(range)?;
        if small >= gross {
            break;
        }
        if let Some(a) = solve(small)?
            && let Some(b) = solve(gross - small)?
        {
            found.push(vec![b, a]);
        }
    }
    Ok(found)
}

fn definitions(taxes: &BTreeMap<i64, (TaxDef, Arc<str>)>, ids: &[i64]) -> Result<Vec<TaxDef>> {
    ids.iter()
        .map(|id| {
            taxes
                .get(id)
                .map(|(def, _)| def.clone())
                .ok_or_else(|| Error::validation("A source tax is missing."))
        })
        .collect()
}

/// The amount before tax of a split.
fn untaxed(prices: &[Decimal], taxes: &[TaxDef], inc: &Increment) -> Result<Decimal> {
    prices.iter().try_fold(Decimal::ZERO, |sum, price| {
        sum.checked_add(line(*price, taxes, inc)?.total_excluded)
            .ok_or_else(range)
    })
}

/// The amounts before tax that `gross` can have.
fn bases(gross: Decimal, taxes: &[TaxDef], inc: &Increment) -> Result<BTreeSet<Decimal>> {
    splits(gross, taxes, inc)?
        .iter()
        .map(|split| untaxed(split, taxes, inc))
        .collect()
}

fn unusable_rest() -> Error {
    Error::user(
        "The tax rounding of this deduction leaves a rest of the advance that cannot be used later. Change the deduction by one unit of the smallest amount.",
    )
}

/// Invert the same rounded computation used by invoice synchronization. `left` is what the advance
/// has before this part, including and before tax: the last part uses up both, and an earlier one
/// leaves a rest that a last part can use up.
fn prices(
    gross: Decimal,
    left: Option<[Decimal; 2]>,
    taxes: &[TaxDef],
    inc: &Increment,
) -> Result<Vec<Decimal>> {
    if taxes
        .iter()
        .any(|t| matches!(t.kind, TaxKind::Simple(AmountType::Fixed)))
    {
        return Err(Error::user(
            "A fixed tax per unit cannot be apportioned to a monetary advance.",
        ));
    }
    let mut found = splits(gross, taxes, inc)?;
    if found.is_empty() {
        return Err(Error::validation(
            "This advance cannot be represented with these taxes at the order currency precision.",
        ));
    }
    let Some([open, before]) = left else {
        return Ok(found.swap_remove(0));
    };
    let rest = open.checked_sub(gross).ok_or_else(range)?;
    let usable = if rest.is_zero() {
        BTreeSet::from([Decimal::ZERO])
    } else {
        bases(rest, taxes, inc)?
    };
    for split in &found {
        let after = before
            .checked_sub(untaxed(split, taxes, inc)?)
            .ok_or_else(range)?;
        if usable.contains(&after) {
            return Ok(split.clone());
        }
    }
    if rest.is_zero() {
        // an amount that was edited by hand before: posting names the problem
        return Ok(found.swap_remove(0));
    }
    Err(unusable_rest())
}

/// Create through the native document model. Posting, approvals, reconciliation
/// and conversion at the document date remain Accounting's responsibility. A document that is `paid`
/// on a known day takes that day and is due at once.
pub async fn document(
    tx: &mut Transaction,
    order: &Records,
    kind: &str,
    items: Vec<Command>,
    expected: Decimal,
    paid: Option<Date>,
) -> Result<i64> {
    let Cell::Id(company) = order.cell(tx, "company_id").await? else {
        return Err(Error::validation("The order requires a company."));
    };
    let env = order
        .env()
        .with_context_replaced(erp_sdk::Context::new().with_company_id(company));
    let customer = kind.starts_with("out_");
    let partner = if customer {
        "partner_invoice_id"
    } else {
        "partner_id"
    };
    for field in [partner, "currency_id", "payment_term_id"] {
        order
            .related(tx, field)
            .await?
            .check_access(tx, Operation::Read)
            .await?;
    }
    let name = order.cell(tx, "name").await?;
    let mut vals = RawVals::new()
        .set_cell("company_id", Cell::Id(company))
        .set_cell("move_type", Cell::Str(kind.into()))
        .set_cell("partner_id", order.cell(tx, partner).await?)
        .set_cell("currency_id", order.cell(tx, "currency_id").await?)
        .set_cell("ref", name.clone())
        .set_cell("invoice_origin", name)
        .set_commands("invoice_line_ids", items);
    if let Some(paid) = paid {
        vals.insert("invoice_date".into(), Cell::Date(paid));
        vals.insert("date".into(), Cell::Date(paid));
        vals.insert("invoice_payment_term_id".into(), Cell::Null);
    } else {
        let today = erp_addon_base::company_calendar::business_date(tx, company).await?;
        vals.insert("invoice_date".into(), Cell::Date(today));
    }
    if paid.is_none()
        && let term @ Cell::Id(_) = order.cell(tx, "payment_term_id").await?
    {
        vals.insert("invoice_payment_term_id".into(), term);
    }
    if customer && let user @ Cell::Id(_) = order.cell(tx, "user_id").await? {
        vals.insert("invoice_user_id".into(), user);
    }
    let created = env.records("account.move")?.create(tx, vec![vals]).await?;
    created.check_access(tx, Operation::Read).await?;
    check_total(tx, &created, expected).await?;
    created.ensure_one()?.int()
}

impl Policy {
    /// Called after cancelling pending drafts, within the order cancellation
    /// savepoint. The explicit disposition never authorizes another operation.
    pub async fn cancel(
        &self,
        tx: &mut Transaction,
        order: &Records,
    ) -> Result<Option<(i64, usize)>> {
        let disposition = order.env().context().get("advance_disposition");
        let id = order.ensure_one()?.int()?;
        payment_request::close_order(tx, self.customer, id).await?;
        let balance = self.balance(tx, order.env(), id, true).await?;
        if balance.open().is_zero() {
            return Ok(None);
        }
        match disposition {
            Some(Value::Str(choice)) if choice.as_ref() == "keep" => Ok(None),
            Some(Value::Str(choice)) if choice.as_ref() == "refund" => {
                let (gross, items) = self.apply(tx, order, None, None).await?;
                let count = items.len();
                let kind = if self.customer {
                    "out_refund"
                } else {
                    "in_refund"
                };
                let id = document(tx, order, kind, items, gross, None).await?;
                Ok(Some((id, count)))
            }
            _ => Err(Error::user(
                "This order has an open advance. Choose Cancel and refund or Cancel and keep advance.",
            )),
        }
    }

    /// Synchronize the order version before reading posted balances. Deductions
    /// and credit notes may use only funding already posted or in this batch.
    pub async fn check_post(
        &self,
        tx: &mut Transaction,
        moves: &Records,
        reset: bool,
    ) -> Result<()> {
        let ids = moves.ids();
        if ids.is_empty() {
            return Ok(());
        }
        let (table, order_state, invoice, refund, partner) = if self.customer {
            (
                "sale_order",
                "sale",
                "out_invoice",
                "out_refund",
                "partner_invoice_id",
            )
        } else {
            (
                "purchase_order",
                "purchase",
                "in_invoice",
                "in_refund",
                "partner_id",
            )
        };
        if !reset {
            self.check_rooms(tx, table, invoice, &ids).await?;
        }
        let links = self.links;
        let invalid = tx
            .query(
                &format!(
                    "SELECT 1 FROM account_advance_request r JOIN account_move m ON m.id=r.move_id
             WHERE m.id=ANY($1) AND r.customer=$2
               AND (r.gross IS DISTINCT FROM m.amount_total OR m.move_type<>'{invoice}'
                    OR m.company_id IS DISTINCT FROM r.company_id
                    OR m.currency_id IS DISTINCT FROM r.currency_id
                    OR EXISTS (SELECT 1 FROM account_move_line i
                               WHERE i.move_id=m.id AND i.display_type='product'
                               AND (i.price_total<=0 OR NOT EXISTS (
                                   SELECT 1 FROM ({links}) k
                                   WHERE k.item_id=i.id AND k.order_id=r.source_order))))
             LIMIT 1"
                ),
                &[&ids, &self.customer],
            )
            .await?;
        if !invalid.is_empty() {
            return Err(Error::user(
                "Recreate the advance from its order to change the authorized amount.",
            ));
        }
        let locked = tx
            .query(
                &format!(
                    "UPDATE {table} SET write_date=write_date
             WHERE id IN (SELECT k.order_id FROM ({links}) k
                          JOIN account_move_line l ON l.id=k.item_id WHERE l.move_id=ANY($1))
             RETURNING id"
                ),
                &[&ids],
            )
            .await?;
        if locked.is_empty() {
            return Ok(());
        }
        if reset {
            return Err(Error::user(
                "Correct a posted order advance with a credit note.",
            ));
        }
        let orders = locked
            .iter()
            .map(|r| r.try_get::<_, i64>(0).map_err(decode))
            .collect::<Result<Vec<_>>>()?;
        self.check_restored_refund(tx, &ids).await?;
        self.check_choice(tx, &ids, &orders).await?;
        self.check_goods(tx, &ids, &orders).await?;
        self.check_proportion(tx, &ids, &orders).await?;
        self.check_credited_quantity(tx, &ids, &orders).await?;
        self.check_rest(tx, moves.env(), &ids, &orders).await?;
        let items = self.items("$2::bigint[]");
        let query = format!(
            "WITH items AS (
                SELECT k.order_id, k.source_id, k.advance_id, i.id, i.move_id, i.account_id, i.price_total, i.price_subtotal,
                       ARRAY(SELECT r.account_tax_id FROM account_move_line_account_tax_rel r
                             WHERE r.account_move_line_id=i.id ORDER BY 1) AS taxes,
                       m.move_type='{refund}' AS refund,
                       (m.move_type NOT IN ('{invoice}', '{refund}')
                        OR m.company_id IS DISTINCT FROM o.company_id
                        OR m.currency_id IS DISTINCT FROM o.currency_id
                        OR m.partner_id IS DISTINCT FROM o.{partner}
                        OR (o.state <> '{order_state}' AND NOT
                            (o.state='cancel' AND m.move_type='{refund}' AND i.price_total>0))
                        OR i.product_id IS NOT NULL OR i.display_type IS DISTINCT FROM 'product'
                        OR i.price_unit<=0 OR COALESCE(i.discount,0)<>0
                        OR (i.quantity NOT IN (-1,1) AND (i.analytic_reversal_line_id IS NULL
                            OR i.quantity=0 OR ABS(i.quantity)>1))
                        OR m.amount_total<0
                        OR (i.price_total>0 AND m.move_type='{invoice}'
                            AND i.analytic_reversal_line_id IS NULL AND NOT EXISTS (
                              SELECT 1 FROM account_advance_request req
                              WHERE req.move_id=m.id AND req.source_order=o.id))
                        OR (i.price_total>0 AND EXISTS (
                            SELECT 1 FROM account_move_line sibling
                            WHERE sibling.move_id=m.id AND sibling.display_type='product'
                            AND NOT EXISTS (SELECT 1 FROM ({links}) same
                                            WHERE same.item_id=sibling.id AND same.order_id=o.id)
                        ))) AS invalid
                FROM ({items}) k JOIN account_move_line i ON i.id=k.item_id
                JOIN account_move m ON m.id=i.move_id JOIN {table} o ON o.id=k.order_id
                WHERE m.state='posted' OR m.id=ANY($1)
             )
             SELECT 1 FROM items GROUP BY order_id, source_id, account_id, taxes, advance_id
             HAVING BOOL_OR(invalid AND move_id=ANY($1))
                OR SUM(CASE WHEN refund THEN -price_total ELSE price_total END)<0
                OR (SUM(CASE WHEN refund THEN -price_total ELSE price_total END)=0
                    AND SUM(CASE WHEN refund THEN -price_subtotal ELSE price_subtotal END)<>0)
                OR SUM(CASE WHEN refund THEN -LEAST(price_total,0) ELSE LEAST(price_total,0) END)>0
             LIMIT 1"
        );
        if !tx.query(&query, &[&ids, &orders]).await?.is_empty() {
            return Err(Error::validation(
                "An advance must match its order. Check the posted balance and tax rounding on partial deductions or refunds.",
            ));
        }
        let accounts = tx
            .query(
                &format!(
            "SELECT DISTINCT i.account_id, m.company_id, m.move_type='{invoice}' AND i.price_total>0
             FROM ({links}) k JOIN account_move_line i ON i.id=k.item_id
             JOIN account_move m ON m.id=i.move_id WHERE m.id=ANY($1)"
        ),
                &[&ids],
            )
            .await?;
        for row in accounts {
            let id: i64 = row.try_get(0).map_err(decode)?;
            let company: i64 = row.try_get(1).map_err(decode)?;
            let original: bool = row.try_get(2).map_err(decode)?;
            if original && self.account(tx, moves.env(), company).await? != id {
                return Err(Error::validation("Use the configured advance account."));
            }
            let account = moves.env().records("account.account")?.browse([id])?;
            validate_account(tx, &account, self.customer).await?;
        }
        tx.execute(
            &format!(
                "UPDATE account_move_line l
                 SET order_advance=true, advance_move_id=NULLIF(k.advance_id,l.move_id)
                 FROM ({items}) k WHERE k.item_id=l.id AND l.move_id=ANY($1)"
            ),
            &[&ids, &orders],
        )
        .await?;
        tx.invalidate_model(
            "account.move.line",
            Some(&["order_advance", "advance_move_id"]),
        )
        .await?;
        check_tax_accounts(tx, &ids).await?;
        self.exchange(tx, moves.env(), &ids, &orders).await
    }
}

/// A deduction of a credit note: the document it goes back to, its order and taxes.
type Given = (i64, i64, i64, Vec<i64>);

impl Policy {
    /// The refund of a foreign advance realised its rate difference. Reversing it would bring the
    /// advance back at the rate of that day, under the name of the old one.
    async fn check_restored_refund(&self, tx: &mut Transaction, moves: &[i64]) -> Result<()> {
        let restored = tx
            .query(
                &format!(
                    "SELECT 1 FROM ({}) k JOIN account_move_line l ON l.id=k.item_id
                     JOIN account_move m ON m.id=l.move_id
                     JOIN res_company c ON c.id=m.company_id
                     WHERE l.move_id=ANY($1) AND l.price_total>0
                       AND l.analytic_reversal_line_id IS NOT NULL
                       AND m.move_type IN ('out_invoice','in_invoice')
                       AND m.currency_id<>c.currency_id LIMIT 1",
                    self.links
                ),
                &[&moves],
            )
            .await?;
        if restored.is_empty() {
            return Ok(());
        }
        Err(Error::user(
            "The refund of a foreign advance cannot be reversed. Create a new advance from the order.",
        ))
    }

    /// Each deduction or refund among `moves` names a posted advance of its order, with its taxes
    /// and account. Advances in the same batch count as posted.
    async fn check_choice(
        &self,
        tx: &mut Transaction,
        moves: &[i64],
        orders: &[i64],
    ) -> Result<()> {
        let rows = tx
            .query(
                &format!(
                    "WITH items AS (
                        SELECT k.*, l.move_id, l.account_id, l.price_total,
                               m.state='posted' OR m.id=ANY($1) AS funded,
                               ARRAY(SELECT r.account_tax_id FROM account_move_line_account_tax_rel r
                                     WHERE r.account_move_line_id=l.id ORDER BY 1) AS taxes
                        FROM ({}) k JOIN account_move_line l ON l.id=k.item_id
                        JOIN account_move m ON m.id=l.move_id)
                     SELECT i.advance_id IS NULL FROM items i
                     WHERE i.move_id=ANY($1) AND NOT i.legacy AND NOT EXISTS (
                        SELECT 1 FROM items a WHERE a.move_id=i.advance_id AND a.price_total>0
                          AND a.funded AND a.order_id=i.order_id AND a.account_id=i.account_id
                          AND a.source_id IS NOT DISTINCT FROM i.source_id AND a.taxes=i.taxes)
                     ORDER BY 1 DESC LIMIT 1",
                    self.items("$2::bigint[]")
                ),
                &[&moves, &orders],
            )
            .await?;
        let Some(row) = rows.first() else {
            return Ok(());
        };
        Err(Error::user(if row.try_get(0).map_err(decode)? {
            "Choose the advance that each deduction uses."
        } else {
            "The chosen advance is not a posted advance of this order with the same taxes."
        }))
    }

    /// An advance covers goods of its order with its own taxes, up to their value. A credit note
    /// gives back an advance only for such goods.
    async fn check_goods(&self, tx: &mut Transaction, moves: &[i64], orders: &[i64]) -> Result<()> {
        let mut goods = BTreeMap::<(i64, Vec<i64>, i64), Decimal>::new();
        for row in tx.query(&self.delivered(), &[&moves]).await? {
            let gross: String = row.try_get(2).map_err(decode)?;
            goods.insert(
                (
                    row.try_get(0).map_err(decode)?,
                    row.try_get(1).map_err(decode)?,
                    row.try_get(3).map_err(decode)?,
                ),
                gross.parse().map_err(decode)?,
            );
        }
        let rows = tx
            .query(
                &format!(
                    "SELECT x.move_id, x.taxes, x.order_id, -SUM(x.price_total) FROM (
                        SELECT l.move_id, l.price_total, k.order_id, ARRAY(
                            SELECT r.account_tax_id::bigint FROM account_move_line_account_tax_rel r
                            WHERE r.account_move_line_id=l.id ORDER BY 1) AS taxes
                        FROM ({}) k JOIN account_move_line l ON l.id=k.item_id
                        WHERE l.move_id=ANY($1) AND l.price_total<0 AND NOT k.legacy
                     ) x GROUP BY x.move_id, x.taxes, x.order_id",
                    self.items("$2::bigint[]")
                ),
                &[&moves, &orders],
            )
            .await?;
        for row in rows {
            let key = (
                row.try_get(0).map_err(decode)?,
                row.try_get(1).map_err(decode)?,
                row.try_get(2).map_err(decode)?,
            );
            let deducted: Decimal = row.try_get(3).map_err(decode)?;
            if deducted > goods.get(&key).copied().unwrap_or_default() {
                return Err(Error::user(
                    "An advance covers only goods of its order with the same taxes, up to their value. Change the deduction or the goods.",
                ));
            }
        }
        Ok(())
    }

    /// What a deduction or refund leaves of an advance can be used up later: some price has that rest
    /// as its amount before and including tax. A draft can be edited after its deduction was
    /// proposed, so posting checks it.
    async fn check_rest(
        &self,
        tx: &mut Transaction,
        env: &Env,
        moves: &[i64],
        orders: &[i64],
    ) -> Result<()> {
        let rows = tx
            .query(
                &format!(
                    "SELECT x.taxes, SUM(x.gross), SUM(x.base), MAX(x.rounding) FROM (
                        SELECT k.order_id, k.advance_id, k.source_id, l.account_id, cur.rounding,
                               ARRAY(SELECT r.account_tax_id::bigint
                                     FROM account_move_line_account_tax_rel r
                                     WHERE r.account_move_line_id=l.id ORDER BY 1) AS taxes,
                               l.price_total*s.sign AS gross, l.price_subtotal*s.sign AS base,
                               l.move_id=ANY($1) AND l.price_total*s.sign<0 AS taken
                        FROM ({}) k JOIN account_move_line l ON l.id=k.item_id
                        JOIN account_move m ON m.id=l.move_id
                        JOIN res_currency cur ON cur.id=m.currency_id
                        CROSS JOIN LATERAL (SELECT CASE WHEN m.move_type IN ('out_refund','in_refund')
                                                   THEN -1 ELSE 1 END AS sign) s
                        WHERE NOT k.legacy AND (m.state='posted' OR m.id=ANY($1))
                     ) x GROUP BY x.order_id, x.advance_id, x.source_id, x.account_id, x.taxes
                     HAVING BOOL_OR(x.taken) AND SUM(x.gross)>0",
                    self.items("$2::bigint[]")
                ),
                &[&moves, &orders],
            )
            .await?;
        let mut rests = Vec::with_capacity(rows.len());
        for row in rows {
            rests.push((
                row.try_get::<_, Vec<i64>>(0).map_err(decode)?,
                row.try_get::<_, Decimal>(1).map_err(decode)?,
                row.try_get::<_, Decimal>(2).map_err(decode)?,
                Increment::new(row.try_get(3).map_err(decode)?)?,
            ));
        }
        let ids: BTreeSet<_> = rests
            .iter()
            .flat_map(|rest| rest.0.iter().copied())
            .collect();
        let (taxes, _, _) = super::sync::load_taxes(tx, env, &ids).await?;
        for (combination, gross, base, inc) in rests {
            let defs = definitions(&taxes, &combination)?;
            if !bases(gross, &defs, &inc)?.contains(&base) {
                return Err(unusable_rest());
            }
        }
        Ok(())
    }

    /// A credit note counts the quantity of a deduction. One with the whole quantity at a lower price
    /// would leave a value that no later credit note can give back.
    async fn check_credited_quantity(
        &self,
        tx: &mut Transaction,
        moves: &[i64],
        orders: &[i64],
    ) -> Result<()> {
        let stranded = tx
            .query(
                &format!(
                    "SELECT 1 FROM ({}) k JOIN account_move_line l ON l.id=k.item_id
                     JOIN account_move_line o ON o.id=l.analytic_reversal_line_id AND o.price_total<0
                     JOIN account_move_line e ON e.analytic_reversal_line_id=o.id
                          AND (e.parent_state='posted' OR e.move_id=ANY($1))
                     WHERE l.move_id=ANY($1) AND NOT k.legacy
                     GROUP BY l.id, o.id
                     HAVING ABS(SUM(e.quantity))>=ABS(o.quantity)
                        AND ABS(SUM(e.price_total))<ABS(o.price_total) LIMIT 1",
                    self.items("$2::bigint[]")
                ),
                &[&moves, &orders],
            )
            .await?;
        if stranded.is_empty() {
            return Ok(());
        }
        Err(Error::user(
            "To give back a part of an advance, reduce the quantity of its deduction, not only the price. The rest could not be credited later.",
        ))
    }

    /// A credit note in a foreign currency gives back every advance its invoice used for goods with
    /// the same taxes, each by the same share: nobody can tell which goods an advance covered.
    async fn check_proportion(
        &self,
        tx: &mut Transaction,
        moves: &[i64],
        orders: &[i64],
    ) -> Result<()> {
        let rows = tx
            .query(
                &format!(
                    "WITH items AS (
                        SELECT k.order_id, k.advance_id, l.id, l.move_id, l.price_total,
                               l.analytic_reversal_line_id AS origin
                        FROM ({}) k JOIN account_move_line l ON l.id=k.item_id
                        WHERE NOT k.legacy AND l.price_total<0),
                     credited AS (
                        SELECT i.move_id, o.move_id AS origin_id, o.order_id, o.id, i.price_total
                        FROM items i JOIN items o ON o.id=i.origin WHERE i.move_id=ANY($1))
                     SELECT d.move_id, d.origin_id, d.order_id,
                            ARRAY(SELECT r.account_tax_id::bigint
                                  FROM account_move_line_account_tax_rel r
                                  WHERE r.account_move_line_id=o.id ORDER BY 1),
                            o.price_total,
                            COALESCE((SELECT SUM(c.price_total) FROM credited c
                                      WHERE c.move_id=d.move_id AND c.id=o.id),0),
                            cur.rounding, o.advance_id,
                            COALESCE((SELECT SUM(e.price_total) FROM account_move_line e
                                      WHERE e.analytic_reversal_line_id=o.id AND e.move_id<>d.move_id
                                        AND (e.parent_state='posted'
                                             OR (e.move_id=ANY($1) AND e.move_id<d.move_id))),0)
                     FROM (SELECT DISTINCT move_id, origin_id, order_id FROM credited) d
                     JOIN items o ON o.move_id=d.origin_id AND o.order_id=d.order_id
                     JOIN account_move m ON m.id=d.move_id
                     JOIN res_company c ON c.id=m.company_id
                     JOIN res_currency cur ON cur.id=m.currency_id
                     WHERE m.currency_id<>c.currency_id",
                    self.items("$2::bigint[]")
                ),
                &[&moves, &orders],
            )
            .await?;
        let mut groups = BTreeMap::<Given, (Decimal, BTreeMap<i64, [Decimal; 3]>)>::new();
        for row in rows {
            let key = (
                row.try_get(0).map_err(decode)?,
                row.try_get(1).map_err(decode)?,
                row.try_get(2).map_err(decode)?,
                row.try_get(3).map_err(decode)?,
            );
            let (unit, parts) = groups.entry(key).or_default();
            *unit = row.try_get(6).map_err(decode)?;
            // an advance can have a second item for a cent of tax
            let part = parts.entry(row.try_get(7).map_err(decode)?).or_default();
            for (sum, column) in part.iter_mut().zip([4, 5, 8]) {
                *sum = sum
                    .checked_add(row.try_get(column).map_err(decode)?)
                    .ok_or_else(range)?;
            }
        }
        let equal = |(unit, parts): &(Decimal, BTreeMap<i64, [Decimal; 3]>)| {
            proportional(&parts.values().copied().collect::<Vec<_>>(), *unit)
        };
        if groups.values().all(equal) {
            return Ok(());
        }
        Err(Error::user(
            "This invoice used several advances for goods with the same taxes. Credit the same share of each of their deductions.",
        ))
    }

    /// Checks a choice on the draft lines `items` right away; posting checks it again.
    ///
    /// # Errors
    ///
    /// `UserError` for an advance of another order, account or tax combination.
    pub async fn check_chosen(&self, tx: &mut Transaction, items: &[i64]) -> Result<()> {
        let links = self.links;
        let misfit = tx
            .query(
                &format!(
                    "WITH items AS (
                        SELECT k.order_id, l.id, l.move_id, l.account_id, l.price_total,
                               l.advance_move_id, l.analytic_reversal_line_id, l.parent_state,
                               ARRAY(SELECT r.account_tax_id FROM account_move_line_account_tax_rel r
                                     WHERE r.account_move_line_id=l.id ORDER BY 1) AS taxes
                        FROM ({links}) k JOIN account_move_line l ON l.id=k.item_id
                        WHERE k.order_id IN (SELECT c.order_id FROM ({links}) c
                                             WHERE c.item_id=ANY($1)))
                     SELECT 1 FROM items i
                     WHERE i.id=ANY($1) AND i.advance_move_id IS NOT NULL AND NOT EXISTS (
                        SELECT 1 FROM items a WHERE a.move_id=i.advance_move_id AND a.price_total>0
                          AND a.parent_state IN ('draft','posted')
                          AND a.analytic_reversal_line_id IS NULL AND a.order_id=i.order_id
                          AND a.account_id=i.account_id AND a.taxes=i.taxes)
                     LIMIT 1"
                ),
                &[&items],
            )
            .await?;
        if !misfit.is_empty() {
            return Err(Error::user(
                "Choose an advance of this order with the same taxes.",
            ));
        }
        let changed = tx
            .query(
                &format!(
                    "SELECT 1 FROM ({links}) k JOIN account_move_line l ON l.id=k.item_id
                     JOIN account_move_line o ON o.id=l.analytic_reversal_line_id
                     WHERE l.id=ANY($1) AND o.order_advance
                       AND l.advance_move_id IS DISTINCT FROM COALESCE(o.advance_move_id, CASE
                           WHEN o.price_total>0 AND o.analytic_reversal_line_id IS NULL
                           THEN o.move_id END) LIMIT 1"
                ),
                &[&items],
            )
            .await?;
        if changed.is_empty() {
            return Ok(());
        }
        Err(Error::user(
            "A credit note gives back the advance of the document it credits.",
        ))
    }
}

/// Whether each part has given back the same share of its original, up to the rounding of base and
/// tax. `parts` holds the original, credited and earlier amounts: the share counts all credit notes
/// so far, so their rounding does not add up, and the last one takes what is left.
fn proportional(parts: &[[Decimal; 3]], unit: Decimal) -> bool {
    let original: Decimal = parts.iter().map(|part| part[0]).sum();
    let credited: Decimal = parts.iter().map(|part| part[1] + part[2]).sum();
    let slack = unit * Decimal::from(3);
    parts.iter().all(|[part, now, earlier]| {
        ratio(credited, *part, original)
            .is_ok_and(|expected| (now + earlier - expected).abs() <= slack)
    })
}

/// The first payment of the foreign advances $1 on another day than their accounting date.
const PAYMENT_DATES: &str = include_str!("advance_payment_dates.sql");

/// Notes on the advances among `moves` in a foreign currency the first payment on another day than
/// their accounting date. The advance keeps the rate of its document, so such a payment had
/// another rate.
pub(crate) async fn refresh_payment_dates(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    let changed = tx.execute(PAYMENT_DATES, &[&moves]).await?;
    if changed > 0 {
        let records = tx
            .env()
            .records("account.move")?
            .browse(moves.iter().copied())?;
        tx.invalidate_records(&records, Some(&["advance_paid_date"]))
            .await?;
    }
    Ok(())
}

#[methods(AccountMove, addon = "account")]
impl AccountMove {
    /// Order addons may validate and prepare their linked items on the locked batch.
    #[method]
    async fn _prepare_order_advances(
        _this: &RecordSet<AccountMove>,
        _tx: &mut Transaction,
        _reset: bool,
    ) -> Result<()> {
        Ok(())
    }

    /// Only an installed source can identify a bill paid entirely by its deposits.
    #[method]
    async fn _advance_covers_bill(
        _this: &RecordSet<AccountMove>,
        _tx: &mut Transaction,
    ) -> Result<bool> {
        Ok(false)
    }
}

/// Refuse a tax that shares the account of the advance in a foreign currency. A tax without an
/// account of its own is booked there, and its rate difference would never be cleared.
async fn check_tax_accounts(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    let shared = tx
        .query(
            "SELECT 1 FROM account_move_line x JOIN account_move m ON m.id=x.move_id
             JOIN res_company c ON c.id=m.company_id
             WHERE x.move_id=ANY($1) AND x.display_type='tax' AND m.currency_id<>c.currency_id
               AND EXISTS (SELECT 1 FROM account_move_line l WHERE l.move_id=x.move_id
                           AND l.account_id=x.account_id AND l.order_advance) LIMIT 1",
            &[&moves],
        )
        .await?;
    if !shared.is_empty() {
        return Err(Error::user(
            "A tax of this advance has no account of its own, so a rate difference would stay on the advance account. Set the account of the tax first.",
        ));
    }
    Ok(())
}

/// Carry the outstanding amount and its historical company-currency value together.
/// The last application consumes the exact residual, including earlier rounding.
fn variance(
    open: Decimal,
    carrying: Decimal,
    applied: Decimal,
    current: Decimal,
    inc: &Increment,
) -> Result<Decimal> {
    if open.is_zero() || applied.abs() > open.abs() {
        return Err(Error::validation(
            "The foreign advance exceeds the available balance.",
        ));
    }
    let historical = if applied == -open {
        -carrying
    } else {
        round(inc, ratio(carrying, applied, open)?)?
    };
    historical.checked_sub(current).ok_or_else(range)
}

/// The part of a document that takes the rate difference of the advance it deducts.
struct Carrier {
    id: i64,
    weight: Decimal,
}

fn weigh(carriers: &[Carrier]) -> Result<Decimal> {
    carriers.iter().try_fold(Decimal::ZERO, |sum, c| {
        sum.checked_add(c.weight).ok_or_else(range)
    })
}

/// Spread `delta` over `carriers` by weight. The last one takes the rounding remainder.
fn spread(delta: Decimal, carriers: &[Carrier], inc: &Increment) -> Result<Vec<(i64, Decimal)>> {
    let total = weigh(carriers)?;
    let mut parts = Vec::with_capacity(carriers.len());
    let (mut seen, mut given) = (Decimal::ZERO, Decimal::ZERO);
    for (index, carrier) in carriers.iter().enumerate() {
        seen = seen.checked_add(carrier.weight).ok_or_else(range)?;
        let boundary = if index + 1 == carriers.len() {
            delta
        } else {
            round(inc, ratio(delta, seen, total)?)?
        };
        parts.push((carrier.id, boundary.checked_sub(given).ok_or_else(range)?));
        given = boundary;
    }
    Ok(parts)
}

/// The items of `document` that take `delta`, a rate difference of the advance of `order`: what it
/// delivers for that order with the `taxes` of the advance, by untaxed amount. An unedited reversal keeps the original value of its item (`bill_ledger`), so the
/// payable or receivable takes the share of that item. `None` when the document delivers nothing for
/// the order.
async fn carried(
    tx: &mut Transaction,
    (goods_of, taxes): (&str, Option<&[i64]>),
    order: i64,
    document: i64,
    delta: Decimal,
    inc: &Increment,
) -> Result<Option<Vec<(i64, Decimal)>>> {
    let kept = crate::moves::bill_ledger::original_amounts(tx, &[document]).await?;
    let rows = tx
        .query(
            &format!(
                "WITH goods AS (SELECT g.item_id FROM ({goods_of}) g
                     JOIN account_move_line i ON i.id=g.item_id
                     WHERE i.move_id=$1 AND g.order_id=$2)
                 SELECT id, display_type='product', amount_currency, balance FROM account_move_line l
                 WHERE move_id=$1 AND order_advance IS NOT TRUE
                   AND (display_type='payment_term' OR (display_type='product'
                       AND amount_currency<>0 AND id IN (SELECT item_id FROM goods)
                       AND ($3::bigint[] IS NULL OR $3=ARRAY(
                           SELECT r.account_tax_id::bigint FROM account_move_line_account_tax_rel r
                           WHERE r.account_move_line_id=l.id ORDER BY 1))))
                 ORDER BY id"
            ),
            &[&document, &order, &taxes],
        )
        .await?;
    let (mut goods, mut terms) = (Vec::new(), Vec::new());
    let mut fixed = BTreeSet::new();
    for row in rows {
        let id: i64 = row.try_get(0).map_err(decode)?;
        let weight: Decimal = row.try_get(2).map_err(decode)?;
        let balance: Decimal = row.try_get(3).map_err(decode)?;
        if !row.try_get::<_, bool>(1).map_err(decode)? {
            terms.push(Carrier { id, weight });
            continue;
        }
        if kept
            .get(&id)
            .is_some_and(|k| k.same_item && k.document == weight && k.balance == balance)
        {
            fixed.insert(id);
        }
        goods.push(Carrier { id, weight });
    }
    if goods.is_empty() {
        return Ok(None);
    }
    let mut rest = delta;
    let mut parts = Vec::new();
    if !weigh(&goods)?.is_zero() {
        for (id, part) in spread(delta, &goods, inc)? {
            if !fixed.contains(&id) {
                rest = rest.checked_sub(part).ok_or_else(range)?;
                parts.push((id, part));
            }
        }
    }
    if rest.is_zero() {
        return Ok(Some(parts));
    }
    if terms.is_empty() {
        return Ok(None);
    }
    // An advance that covers the whole document leaves a settlement item without a foreign amount.
    if weigh(&terms)?.is_zero() {
        terms.truncate(1);
    }
    parts.extend(spread(rest, &terms, inc)?);
    Ok(Some(parts))
}

/// What the reversal `line` must be booked at: the value the reversed deduction released, in
/// proportion. The reversal of the last part takes the remainder. `None` when it reverses nothing.
/// `batch` holds what this posting already gave back of each deduction.
async fn restored(
    tx: &mut Transaction,
    line: i64,
    inc: &Increment,
    batch: &mut BTreeMap<i64, (Decimal, Decimal)>,
) -> Result<Option<Decimal>> {
    let rows = tx
        .query(
            "SELECT o.amount_currency, o.balance, l.amount_currency,
                    COALESCE((SELECT SUM(r.amount_currency) FROM account_move_line r
                              WHERE r.analytic_reversal_line_id=o.id AND r.parent_state='posted'),0),
                    COALESCE((SELECT SUM(r.balance) FROM account_move_line r
                              WHERE r.analytic_reversal_line_id=o.id AND r.parent_state='posted'),0),
                    o.id
             FROM account_move_line l JOIN account_move_line o ON o.id=l.analytic_reversal_line_id
             WHERE l.id=$1 AND o.parent_state='posted' AND o.order_advance
               AND o.currency_id=l.currency_id AND o.account_id=l.account_id AND o.amount_currency<>0",
            &[&line],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let value = |index| row.try_get::<_, Decimal>(index).map_err(decode);
    let (document, booked, amount) = (value(0)?, value(1)?, value(2)?);
    let (earlier, given) = (value(3)?, value(4)?);
    let now = batch.entry(row.try_get(5).map_err(decode)?).or_default();
    let left = [earlier, now.0]
        .into_iter()
        .try_fold(document, |sum, v| sum.checked_add(v).ok_or_else(range))?;
    let back = if amount == -left {
        -[given, now.1]
            .into_iter()
            .try_fold(booked, |sum, v| sum.checked_add(v).ok_or_else(range))?
    } else {
        round(inc, ratio(booked, amount, document)?)?
    };
    now.0 = now.0.checked_add(amount).ok_or_else(range)?;
    now.1 = now.1.checked_add(back).ok_or_else(range)?;
    Ok(Some(back))
}

impl Policy {
    /// Keep each advance at the rate it was booked at. An invoice or bill releases it at that value,
    /// and the goods or services it covers take the same value. A credit note gives both back. No
    /// foreign amount or tax changes, and the document stays balanced. Only a refund of the advance
    /// itself has nothing to cover: its difference is realised, as an exchange gain or loss.
    async fn exchange(
        &self,
        tx: &mut Transaction,
        env: &Env,
        ids: &[i64],
        orders: &[i64],
    ) -> Result<()> {
        let query = format!(
            "SELECT k.order_id, l.account_id, l.id, l.amount_currency, l.balance,
                    COALESCE((SELECT SUM(a.balance) FROM account_move_line a
                              WHERE a.advance_exchange_source_id=l.id
                                AND a.account_id=l.account_id),0),
                    m.state='posted',
                    (m.move_type IN ('out_invoice','in_invoice'))=(l.price_total>0),
                    cur.rounding, c.income_currency_exchange_account_id,
                    c.expense_currency_exchange_account_id, l.price_total<0, l.move_id,
                    k.advance_id, CASE WHEN k.advance_id IS NOT NULL THEN k.source_id END,
                    CASE WHEN k.advance_id IS NULL THEN ARRAY[]::bigint[] ELSE ARRAY(
                        SELECT r.account_tax_id::bigint FROM account_move_line_account_tax_rel r
                        WHERE r.account_move_line_id=l.id ORDER BY 1) END
             FROM ({}) k JOIN account_move_line l ON l.id=k.item_id
             JOIN account_move m ON m.id=l.move_id
             JOIN res_company c ON c.id=m.company_id
             JOIN res_currency cur ON cur.id=c.currency_id
             WHERE m.currency_id<>c.currency_id AND (m.state='posted' OR m.id=ANY($1))
             ORDER BY 1, 2, 7 DESC, 8 DESC, l.id",
            self.items("$2::bigint[]")
        );
        // per advance and tax combination; an order from before that has one balance
        let mut running = BTreeMap::<(i64, Key), (Decimal, Decimal)>::new();
        let mut given_back = BTreeMap::new();
        let mut changed = false;
        for row in tx.query(&query, &[&ids, &orders]).await? {
            let order: i64 = row.try_get(0).map_err(decode)?;
            let account: i64 = row.try_get(1).map_err(decode)?;
            let source: i64 = row.try_get(2).map_err(decode)?;
            let amount: Decimal = row.try_get(3).map_err(decode)?;
            let balance: Decimal = row.try_get(4).map_err(decode)?;
            let prior: Decimal = row.try_get(5).map_err(decode)?;
            let posted: bool = row.try_get(6).map_err(decode)?;
            let funding: bool = row.try_get(7).map_err(decode)?;
            let delivery: bool = row.try_get(11).map_err(decode)?;
            let inc = Increment::new(row.try_get(8).map_err(decode)?)?;
            let key = Key {
                advance: row.try_get(13).map_err(decode)?,
                source: row.try_get(14).map_err(decode)?,
                unit: None,
                account,
                taxes: row.try_get(15).map_err(decode)?,
            };
            let taxes = key.advance.is_some().then(|| key.taxes.clone());
            let (open, carrying) = running.entry((order, key)).or_default();
            let adjustment = if posted {
                prior
            } else if !funding {
                variance(*open, *carrying, amount, balance, &inc)?
            } else if delivery {
                match restored(tx, source, &inc, &mut given_back).await? {
                    Some(value) => value.checked_sub(balance).ok_or_else(range)?,
                    None => Decimal::ZERO,
                }
            } else {
                Decimal::ZERO
            };
            *open = open.checked_add(amount).ok_or_else(range)?;
            *carrying = carrying
                .checked_add(balance)
                .and_then(|v| v.checked_add(adjustment))
                .ok_or_else(range)?;
            if posted || adjustment.is_zero() {
                continue;
            }
            changed = true;
            if delivery {
                let document: i64 = row.try_get(12).map_err(decode)?;
                if let Some(mut parts) = carried(
                    tx,
                    (self.goods, taxes.as_deref()),
                    order,
                    document,
                    -adjustment,
                    &inc,
                )
                .await?
                {
                    parts.push((source, adjustment));
                    revalue(tx, &parts).await?;
                    continue;
                }
            }
            let gain = adjustment > Decimal::ZERO;
            let other = row
                .try_get::<_, Option<i64>>(if gain { 9 } else { 10 })
                .map_err(decode)?
                .ok_or_else(|| {
                    Error::user("Configure the company's exchange gain and loss accounts.")
                })?;
            realise(tx, env, source, adjustment, other).await?;
        }
        if changed {
            tx.invalidate_model("account.move.line", None).await?;
            tx.invalidate_model("account.move", Some(&["line_ids", "posting_line_ids"]))
                .await?;
        }
        Ok(())
    }
}

/// Change the company value of draft items. Their foreign amounts stay.
async fn revalue(tx: &mut Transaction, parts: &[(i64, Decimal)]) -> Result<()> {
    let (items, deltas): (Vec<i64>, Vec<Decimal>) = parts.iter().copied().unzip();
    let written = tx
        .execute(
            "UPDATE account_move_line l SET balance=l.balance+v.delta
             FROM unnest($1::bigint[],$2::numeric[]) v(id,delta)
             WHERE l.id=v.id AND l.parent_state='draft'",
            &[&items, &deltas],
        )
        .await?;
    if usize::try_from(written).ok() != Some(parts.len()) {
        return Err(Error::conflict("The advance changed while posting."));
    }
    Ok(())
}

/// Book the difference of a refunded advance as a balanced pair on the refund.
async fn realise(
    tx: &mut Transaction,
    env: &Env,
    source: i64,
    adjustment: Decimal,
    other: i64,
) -> Result<()> {
    let target = env.records("account.account")?.browse([other])?;
    target.check_access(tx, Operation::Read).await?;
    let group = if adjustment > Decimal::ZERO {
        "income"
    } else {
        "expense"
    };
    if target.cell(tx, "internal_group").await? != Cell::Str(group.into())
        || target.cell(tx, "active").await? != Cell::Bool(true)
    {
        return Err(Error::validation(
            "Choose an active exchange gain or loss account.",
        ));
    }
    let uid = env.uid();
    let written = tx
        .execute(
            "INSERT INTO account_move_line (move_id,company_id,journal_id,date,parent_state,
                account_id,partner_id,name,sequence,display_type,currency_id,amount_currency,
                balance,is_storno,quantity,advance_exchange_source_id,order_advance,
                create_uid,write_uid,create_date,write_date)
             SELECT l.move_id,l.company_id,l.journal_id,l.date,l.parent_state,
                x.account,l.partner_id,'Advance exchange difference',l.sequence,
                'advance_exchange',l.currency_id,0,x.value,false,0,l.id,x.account=l.account_id,$4,$4,
                now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC'
             FROM account_move_line l
             CROSS JOIN LATERAL (VALUES (l.account_id,$2::numeric),
                                         ($3::bigint,-$2::numeric)) x(account,value)
             WHERE l.id=$1 AND l.parent_state='draft'",
            &[&source, &adjustment, &other, &uid],
        )
        .await?;
    if written != 2 {
        return Err(Error::conflict("The advance changed while posting."));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exchange_adjustments_clear_the_historical_cost_in_both_directions() {
        let inc = Increment::unit();
        for sign in [Decimal::ONE, -Decimal::ONE] {
            let open = sign * Decimal::from(100);
            let carrying = sign * Decimal::from(1500);
            let applied = -sign * Decimal::from(25);
            let current = -sign * Decimal::from(400);
            let adjustment = variance(open, carrying, applied, current, &inc).unwrap();
            assert_eq!(adjustment, sign * Decimal::from(25));
            let remaining = carrying + current + adjustment;
            let final_value = -sign * Decimal::from(1200);
            let last = variance(
                open + applied,
                remaining,
                -(open + applied),
                final_value,
                &inc,
            )
            .unwrap();
            assert_eq!(remaining + final_value + last, Decimal::ZERO);
        }
    }

    #[test]
    fn a_rate_difference_is_spread_without_losing_a_unit() {
        let inc = Increment::unit();
        let parts = |weights: &[i64], delta: i64| -> Vec<Decimal> {
            let carriers: Vec<_> = weights
                .iter()
                .map(|weight| Carrier {
                    id: *weight,
                    weight: Decimal::from(*weight),
                })
                .collect();
            let parts = spread(Decimal::from(delta), &carriers, &inc).unwrap();
            parts.into_iter().map(|(_, part)| part).collect()
        };
        assert_eq!(parts(&[60, 40], -15000), [-9000, -6000].map(Decimal::from));
        assert_eq!(parts(&[1, 1, 1], 100), [33, 34, 33].map(Decimal::from));
        // a discount line takes its negative share
        assert_eq!(parts(&[110, -10], 100), [110, -10].map(Decimal::from));
    }

    fn vat(included: bool) -> TaxDef {
        TaxDef {
            id: 1,
            sequence: 1,
            amount: Decimal::from(11),
            kind: TaxKind::Simple(AmountType::Percent),
            price_include: included,
            include_base_amount: false,
            is_base_affected: true,
        }
    }

    #[test]
    fn thirty_percent_and_fixed_are_gross_in_both_price_conventions() {
        let inc = Increment::unit();
        let order = Decimal::from(111_000_000);
        let amount = Decimal::from(33_300_000);
        for rate in [None, Some(Decimal::from(30))] {
            let gross = Balance::default()
                .request(&inc, order, rate, amount, false)
                .unwrap();
            for included in [false, true] {
                let tax = [vat(included)];
                let parts = prices(gross, None, &tax, &inc).unwrap();
                assert_eq!(parts.len(), 1);
                let advance = line(parts[0], &tax, &inc).unwrap();
                assert_eq!(advance.total_excluded, Decimal::from(30_000_000));
                assert_eq!(advance.total_included, amount);
                let deduction = line(-parts[0], &tax, &inc).unwrap();
                let goods = line(
                    if included {
                        order
                    } else {
                        Decimal::from(100_000_000)
                    },
                    &tax,
                    &inc,
                )
                .unwrap();
                assert_eq!(
                    goods.total_included + deduction.total_included,
                    Decimal::from(77_700_000)
                );
                assert_eq!(
                    advance.total_included + goods.total_included + deduction.total_included,
                    order
                );
                assert_eq!(advance.taxes[0].amount, Decimal::from(3_300_000));
                assert_eq!(
                    goods.taxes[0].amount + deduction.taxes[0].amount,
                    Decimal::from(7_700_000)
                );
            }
        }
    }

    #[test]
    fn mixed_exempt_and_taxed_shares_conserve_every_cent() {
        let inc = Increment::from_places(2).unwrap();
        let gross = Decimal::new(10001, 2);
        let split = allocate(&[Decimal::ONE, Decimal::ONE], gross, &inc).unwrap();
        assert_eq!(split, vec![Decimal::new(5001, 2), Decimal::from(50)]);
        assert_eq!(prices(split[0], None, &[], &inc).unwrap(), [split[0]]);
        let tax = [vat(false)];
        for cents in 1..=250 {
            let target = Decimal::new(cents, 2);
            let sum: Decimal = prices(target, None, &tax, &inc)
                .unwrap()
                .into_iter()
                .map(|price| line(price, &tax, &inc).unwrap().total_included)
                .sum();
            assert_eq!(sum, target);
        }
    }

    #[test]
    fn draft_refunds_do_not_release_the_advance_limit() {
        let inc = Increment::unit();
        let order = Decimal::from(100);
        let balance = Balance {
            pending_refunds: order,
            ..Balance::default()
        };
        assert!(balance.request(&inc, order, None, order, false).is_err());
        assert!(balance.request(&inc, order, None, order, true).is_ok());
        assert_eq!(balance.open(), Decimal::ZERO);
    }

    #[test]
    fn two_advances_partial_billing_and_explicit_limits() {
        let inc = Increment::unit();
        let order = Decimal::from(200);
        let mut b = Balance {
            invoiced: Balance::default()
                .request(&inc, order, None, Decimal::from(60), false)
                .unwrap(),
            ..Balance::default()
        };
        let second = b
            .request(&inc, order, Some(Decimal::from(30)), Decimal::ZERO, false)
            .unwrap();
        b.invoiced += second;
        assert!(
            b.request(&inc, order, None, Decimal::from(81), false)
                .is_err()
        );
        assert!(
            b.request(&inc, order, None, Decimal::from(81), true)
                .is_ok()
        );
        let first = Decimal::from(50);
        b.deducted = share(&inc, Decimal::ZERO, b.open(), order, Decimal::ZERO, first).unwrap();
        assert_eq!(b.deducted, Decimal::from(30));
        assert_eq!(
            share(&inc, Decimal::ZERO, b.open(), order, first, order - first).unwrap(),
            Decimal::from(90)
        );
        b.invoiced -= Decimal::from(20);
        assert_eq!(b.open(), Decimal::from(70));
    }

    fn pool(advance: i64, taxes: &[i64], open: i64) -> Pool {
        Pool {
            key: Key {
                advance: Some(advance),
                account: 1,
                taxes: taxes.to_vec(),
                ..Key::default()
            },
            open: Decimal::from(open),
            base: Decimal::from(open),
        }
    }

    #[test]
    fn a_deduction_takes_the_first_advance_with_its_taxes() {
        let pools = [pool(9, &[], 30), pool(3, &[7], 20), pool(5, &[], 30)];
        let mut parts = Vec::new();
        draw(&pools, &[], Decimal::from(45), &mut parts).unwrap();
        let used: Vec<_> = parts
            .iter()
            .map(|(key, part, left)| (key.advance, *part, left.map(|[open, _]| open)))
            .collect();
        assert_eq!(
            used,
            [
                (Some(9), Decimal::from(30), Some(Decimal::from(30))),
                (Some(5), Decimal::from(15), Some(Decimal::from(30)))
            ]
        );
        assert!(draw(&pools, &[7], Decimal::from(21), &mut Vec::new()).is_err());
    }

    #[test]
    fn a_chosen_amount_stays_within_the_limit_of_each_tax_combination() {
        let inc = Increment::unit();
        let due = || {
            vec![
                (vec![], Decimal::from(30), Decimal::from(9)),
                (vec![7], Decimal::from(10), Decimal::from(3)),
            ]
        };
        let amounts = |requested: Option<i64>| -> Vec<Decimal> {
            let parts = split(&inc, due(), requested.map(Decimal::from)).unwrap();
            parts.into_iter().map(|(_, part)| part).collect()
        };
        assert_eq!(amounts(None), [9, 3].map(Decimal::from));
        assert_eq!(amounts(Some(40)), [30, 10].map(Decimal::from));
        assert_eq!(amounts(Some(20)), [15, 5].map(Decimal::from));
        assert!(amounts(Some(0)).is_empty());
        for wrong in [-1, 41] {
            assert!(split(&inc, due(), Some(Decimal::from(wrong))).is_err());
        }
    }

    #[test]
    fn a_credit_note_gives_back_equal_shares() {
        let amount = |value: &str| -> Decimal { value.parse().unwrap() };
        let unit = amount("0.01");
        let parts = |rows: [[&str; 3]; 2]| rows.map(|row| row.map(amount));
        let equal = |rows| proportional(&parts(rows), unit);
        assert!(equal([["-30", "-10", "0"], ["-15", "-5", "0"]]));
        assert!(equal([["-33.33", "-11.10", "0"], ["-15", "-5.01", "0"]]));
        assert!(!equal([["-30", "-15", "0"], ["-15", "0", "0"]]));
        assert!(!equal([["-30", "0", "0"], ["-15", "-15", "0"]]));
        // the last one takes what the rounding of the others left
        assert!(equal([
            ["-30", "-9.94", "-20.06"],
            ["-15", "-5.06", "-9.94"]
        ]));
        // and before that their rounding does not add up
        assert!(equal([["-30", "-10.03", "0"], ["-15", "-4.97", "0"]]));
        assert!(!equal([
            ["-30", "-10.03", "-10.03"],
            ["-15", "-4.97", "-4.97"]
        ]));
    }

    /// Whatever part of an advance is deducted first, the rest uses up its tax and its base, so
    /// nothing stays on the account of the advance.
    #[test]
    fn a_partial_deduction_leaves_a_rest_that_can_be_deducted() {
        let inc = Increment::from_places(2).unwrap();
        for percentage in [10, 11] {
            let tax = [TaxDef {
                amount: Decimal::from(percentage),
                ..vat(false)
            }];
            let base = |prices: &[Decimal]| -> Decimal {
                prices
                    .iter()
                    .map(|price| line(*price, &tax, &inc).unwrap().total_excluded)
                    .sum()
            };
            for cents in [1106, 10000, 3330] {
                let whole = Decimal::new(cents, 2);
                let all = base(&prices(whole, None, &tax, &inc).unwrap());
                for part in (1..cents).step_by(7) {
                    let part = Decimal::new(part, 2);
                    let first = prices(part, Some([whole, all]), &tax, &inc).unwrap();
                    let left = [whole - part, all - base(&first)];
                    let last = prices(whole - part, Some(left), &tax, &inc).unwrap();
                    assert_eq!(base(&last), left[1], "{percentage}%: {part} of {whole}");
                }
            }
        }
    }
}
