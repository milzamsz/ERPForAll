// SPDX-License-Identifier: MIT OR Apache-2.0
//! Gross order advances. Keep tax, currency and payment arithmetic here. The order
//! addons supply their own source relations and create the ordinary invoice or bill.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_base::money::{CURRENCY_ROUNDING_MODE, RoundingTable};
use erp_sdk::money::Increment;
use erp_sdk::prelude::*;
use erp_sdk::{BigInt, Command, FieldOp, Operation};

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
        check_taxes(tx, order.env(), &[document]).await
    }
}

/// Tax on the advance account itself cannot keep the booked value of a foreign advance.
async fn check_taxes(tx: &mut Transaction, env: &Env, documents: &[i64]) -> Result<()> {
    let used = tx
        .query(
            "SELECT DISTINCT t.account_tax_id::bigint, l.account_id
             FROM account_advance_request r JOIN account_move m ON m.id=r.move_id
             JOIN res_company c ON c.id=m.company_id AND c.currency_id<>m.currency_id
             JOIN account_move_line l ON l.move_id=m.id
             JOIN account_move_line_account_tax_rel t ON t.account_move_line_id=l.id
             WHERE r.move_id=ANY($1)",
            &[&documents],
        )
        .await?
        .iter()
        .map(|row| {
            Ok((
                row.try_get(0).map_err(decode)?,
                row.try_get(1).map_err(decode)?,
            ))
        })
        .collect::<Result<Vec<(i64, i64)>>>()?;
    let ids = used.iter().map(|(tax, _)| *tax).collect();
    let (taxes, parts, _) = super::sync::load_taxes(tx, env, &ids).await?;
    for part in parts {
        if !part.factor.is_zero()
            && used.iter().any(|(tax, account)| {
                *tax == part.tax && part.account.unwrap_or(*account) == *account
            })
            && let Some((tax, label)) = taxes.get(&part.tax)
            && !tax.amount.is_zero()
        {
            return Err(Error::user(format!(
                "Give the tax {label} its own account on its invoice and refund lines before using it on an advance in a foreign currency."
            )));
        }
    }
    Ok(())
}

/// Order-specific SQL projections, supplied by the owning addon. No user text is SQL.
pub struct Policy {
    /// Selects customer versus vendor account and document type.
    pub customer: bool,
    /// Rows (id, price_total, price_subtotal, tax_ids) of regular lines for order $1.
    pub lines: &'static str,
    /// Rows (order_id, item_id, source_id, unit_id) of advance items only. The source names the
    /// advance an item belongs to; an order's items without a source are one pool.
    pub links: &'static str,
    /// Rows (order_id, item_id, line_id) of invoice and bill items for regular lines.
    pub goods: &'static str,
}

/// What is open for a credit of an item. An item that registers an advance shares it with the
/// posted deductions and refunds; any other item has only itself.
pub struct Open {
    pub(crate) others: Vec<i64>,
    pub(crate) gross: Decimal,
    pub(crate) net: Decimal,
}

/// The items of documents that register, use or give back an order advance.
pub type AdvanceItems = BTreeMap<i64, Open>;

/// The advance that each new item draws from, in the order of the items.
pub type Sources = Vec<Option<i64>>;

#[derive(Default, Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
struct Key {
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
        if let Some(unit) = self.key.unit {
            item.insert("product_uom_id".into(), Cell::Id(unit));
        }
        item
    }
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
    /// Gross and untaxed amounts, oldest advance first: posted ones by accounting date, then drafts.
    remaining: Vec<(Key, Decimal, Decimal)>,
}

/// A part of an advance. The part that uses all that is left also has its untaxed amount, so
/// the rounding of the earlier parts does not stay on the advance account.
type Share = (Key, Decimal, Option<Decimal>);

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
            .ok_or_else(range)?;
        if !confirmed && committed.checked_add(amount).ok_or_else(range)? > order {
            return Err(Error::user(
                "Total advances exceed the order. Confirm the excess or reduce the amount.",
            ));
        }
        Ok(amount)
    }
}

/// One tax combination of an order, seen from the document being billed.
#[derive(Default)]
struct Group {
    /// Advance not deducted yet.
    open: Decimal,
    /// Goods on this document.
    goods: Decimal,
    /// Goods still to bill, including those on this document.
    left: Decimal,
}

fn sum(values: impl IntoIterator<Item = Decimal>) -> Result<Decimal> {
    values.into_iter().try_fold(Decimal::ZERO, |sum, value| {
        sum.checked_add(value).ok_or_else(range)
    })
}

/// How much of each group's advance a document of `total` uses. An advance pays for goods with
/// its own taxes; only an entered amount can use one that has no such goods left.
fn deductions(
    inc: &Increment,
    total: Decimal,
    groups: &[Group],
    requested: Option<Decimal>,
) -> Result<Vec<Decimal>> {
    let total = total.max(Decimal::ZERO);
    let (mut shares, mut covered, mut stranded) = (Vec::new(), Vec::new(), Vec::new());
    for group in groups {
        let limit = group.open.min(group.goods).max(Decimal::ZERO);
        let last = group.left <= group.goods.max(Decimal::ZERO);
        shares.push(if last || limit.is_zero() {
            limit
        } else {
            round(inc, ratio(group.open, group.goods, group.left)?)?.min(limit)
        });
        stranded.push(if last {
            group.open - limit
        } else {
            Decimal::ZERO
        });
        covered.push(limit);
    }
    let own = sum(covered.iter().copied())?;
    let rest = sum(stranded.iter().copied())?;
    let Some(value) = requested else {
        let share = sum(shares.iter().copied())?;
        if share > total {
            return allocate(&shares, total, inc);
        }
        if rest > Decimal::ZERO && share < total {
            return Err(Error::user(format!(
                "{} of the advance has no goods with the same taxes left to bill. Credit that advance, or enter the amount to deduct here with Change proportional deduction.",
                rest.normalize()
            )));
        }
        return Ok(shares);
    };
    let limit = own.checked_add(rest).ok_or_else(range)?.min(total);
    if value < Decimal::ZERO || value > limit || round(inc, value)? != value {
        return Err(Error::user(format!(
            "Enter a deduction between 0 and {}, in the order currency. An advance covers goods with its own taxes while the order still has some to bill.",
            limit.normalize()
        )));
    }
    let first = value.min(own);
    let mut shares = allocate(&covered, first, inc)?;
    if value > first {
        for (share, extra) in shares
            .iter_mut()
            .zip(allocate(&stranded, value - first, inc)?)
        {
            *share = share.checked_add(extra).ok_or_else(range)?;
        }
    }
    Ok(shares)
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
                    m.state='draft', m.date, l.price_subtotal
             FROM ({}) k JOIN account_move_line l ON l.id=k.item_id
             JOIN account_move m ON m.id=l.move_id
             WHERE k.order_id=$1 AND (m.state='posted' OR (NOT $2 AND m.state='draft'))
             ORDER BY m.id, l.id",
            self.links
        );
        let rows = tx.query(&sql, &[&order, &posted_only]).await?;
        let mut balance = Balance::default();
        let mut moves = BTreeSet::new();
        let mut items = Vec::new();
        let mut counted = BTreeSet::new();
        type Age = (bool, Option<Date>, i64);
        let mut remaining = BTreeMap::<Key, (Option<Age>, Decimal, Decimal)>::new();
        for row in rows {
            let document: i64 = row.try_get(0).map_err(decode)?;
            let item: i64 = row.try_get(1).map_err(decode)?;
            moves.insert(document);
            items.push(item);
            let key = Key {
                source: row.try_get(2).map_err(decode)?,
                unit: row.try_get(3).map_err(decode)?,
                account: row.try_get(4).map_err(decode)?,
                taxes: row.try_get(5).map_err(decode)?,
            };
            let gross: Decimal = row.try_get(6).map_err(decode)?;
            let refund: bool = row.try_get(7).map_err(decode)?;
            let draft: bool = row.try_get(9).map_err(decode)?;
            let signed = if refund { -gross } else { gross };
            if gross > Decimal::ZERO {
                balance.invoiced = balance.invoiced.checked_add(signed).ok_or_else(range)?;
                if refund && draft {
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
            let net: Decimal = row.try_get(11).map_err(decode)?;
            let (since, amount, untaxed) = remaining.entry(key).or_default();
            *amount = amount.checked_add(signed).ok_or_else(range)?;
            *untaxed = untaxed
                .checked_add(if refund { -net } else { net })
                .ok_or_else(range)?;
            if gross > Decimal::ZERO && !refund {
                let age = (draft, row.try_get(10).map_err(decode)?, item);
                *since = Some(since.map_or(age, |known| known.min(age)));
            }
        }
        let mut remaining: Vec<_> = remaining.into_iter().collect();
        remaining.sort_by_key(|(_, (since, ..))| *since);
        balance.remaining = remaining
            .into_iter()
            .map(|(key, (_, amount, net))| (key, amount, net))
            .collect();
        readable(
            tx,
            &env.records("account.move")?.browse(moves)?,
            &["amount_total", "amount_residual", "state", "move_type"],
        )
        .await?;
        readable(
            tx,
            &env.records("account.move.line")?.browse(items)?,
            &["price_total", "price_subtotal", "account_id", "tax_ids"],
        )
        .await?;
        Ok(balance)
    }

    /// The gross amount, the untaxed amount and the taxes of each regular order line.
    async fn ordered(
        &self,
        tx: &mut Transaction,
        env: &Env,
        order: i64,
    ) -> Result<BTreeMap<i64, (Decimal, Decimal, Vec<i64>)>> {
        let mut lines = BTreeMap::new();
        for row in tx.query(self.lines, &[&order]).await? {
            lines.insert(
                row.try_get(0).map_err(decode)?,
                (
                    row.try_get(1).map_err(decode)?,
                    row.try_get(2).map_err(decode)?,
                    row.try_get(3).map_err(decode)?,
                ),
            );
        }
        let model = if self.customer {
            "sale.order.line"
        } else {
            "purchase.order.line"
        };
        readable(
            tx,
            &env.records(model)?.browse(lines.keys().copied())?,
            &["price_total", "price_subtotal", "tax_ids"],
        )
        .await?;
        Ok(lines)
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
        let mut weights = BTreeMap::<Key, Decimal>::new();
        for (amount, _, taxes) in self.ordered(tx, env, order).await?.into_values() {
            let key = Key {
                account,
                taxes,
                ..Key::default()
            };
            let entry = weights.entry(key).or_default();
            *entry = entry.checked_add(amount).ok_or_else(range)?;
        }
        // A discount with other taxes than the goods lowers the shares of all goods alike.
        if sum(weights.values().copied())? > Decimal::ZERO {
            weights.retain(|_, weight| *weight > Decimal::ZERO);
        }
        let shares = allocate(&weights.values().copied().collect::<Vec<_>>(), gross, inc)?;
        let shares = weights
            .into_keys()
            .zip(shares)
            .map(|(key, share)| (key, share, None))
            .collect();
        portions(tx, env, inc, shares).await
    }

    /// The part of each open advance item that a regular document uses.
    async fn used(
        &self,
        tx: &mut Transaction,
        order: &Records,
        document: &Records,
        remaining: Vec<(Key, Decimal, Decimal)>,
        inc: &Increment,
        requested: Option<Decimal>,
    ) -> Result<Vec<Share>> {
        let id = order.ensure_one()?.int()?;
        let lines = self.ordered(tx, order.env(), id).await?;
        let mut groups = BTreeMap::<Vec<i64>, Group>::new();
        for (amount, _, taxes) in lines.values() {
            let left = &mut groups.entry(taxes.clone()).or_default().left;
            *left = left.checked_add(*amount).ok_or_else(range)?;
        }
        for (key, amount, _) in &remaining {
            let open = &mut groups.entry(key.taxes.clone()).or_default().open;
            *open = open.checked_add(*amount).ok_or_else(range)?;
        }
        let billed = tx
            .query(
                &format!(
                    "SELECT k.line_id, m.id=$2, m.move_type IN ('out_refund','in_refund'),
                            COALESCE(i.price_total,0), COALESCE(i.price_subtotal,0),
                            ARRAY(SELECT r.account_tax_id::bigint
                                  FROM account_move_line_account_tax_rel r
                                  WHERE r.account_move_line_id=i.id ORDER BY 1)
                     FROM ({}) k JOIN account_move_line i ON i.id=k.item_id
                     JOIN account_move m ON m.id=i.move_id
                     WHERE k.order_id=$1 AND m.state IN ('draft','posted')
                       AND i.display_type='product'",
                    self.goods
                ),
                &[&id, &document.ensure_one()?.int()?],
            )
            .await?;
        for row in billed {
            let line: i64 = row.try_get(0).map_err(decode)?;
            let (gross, net, taxes) = lines
                .get(&line)
                .ok_or_else(|| Error::invariant("A billed item lost its order line."))?;
            let mut amount: Decimal = row.try_get(3).map_err(decode)?;
            // The advance was split by the taxes of the order, whatever a draft has now.
            if row.try_get::<_, Vec<i64>>(5).map_err(decode)? != *taxes && !net.is_zero() {
                amount = round(inc, ratio(row.try_get(4).map_err(decode)?, *gross, *net)?)?;
            }
            if row.try_get(2).map_err(decode)? {
                amount = -amount;
            }
            let group = groups.entry(taxes.clone()).or_default();
            if row.try_get(1).map_err(decode)? {
                group.goods = group.goods.checked_add(amount).ok_or_else(range)?;
            } else {
                group.left = group.left.checked_sub(amount).ok_or_else(range)?;
            }
        }
        let total = total(tx, document).await?;
        let (taxes, groups): (Vec<_>, Vec<_>) = groups.into_iter().unzip();
        let shares = deductions(inc, total, &groups, requested)?;
        let mut shares: BTreeMap<_, _> = taxes.into_iter().zip(shares).collect();
        let mut used = Vec::new();
        for (key, amount, net) in remaining {
            let share = shares.entry(key.taxes.clone()).or_default();
            let part = amount.min(*share);
            *share -= part;
            used.push((key, part, (part == amount).then_some(net)));
        }
        Ok(used)
    }

    /// Apply available amounts to a regular invoice, or return the whole open
    /// balance for a cancellation credit note.
    async fn apply(
        &self,
        tx: &mut Transaction,
        order: &Records,
        invoice: Option<&Records>,
        requested: Option<Decimal>,
    ) -> Result<(Decimal, Vec<Command>, Sources)> {
        let id = order.ensure_one()?.int()?;
        let env = order.env();
        let balance = self.balance(tx, env, id, false).await?;
        if balance.remaining.iter().any(|(_, v, _)| *v < Decimal::ZERO) {
            return Err(Error::user(
                "Correct the over-applied advance before continuing.",
            ));
        }
        if balance.open().is_zero() && requested.unwrap_or_default().is_zero() {
            return Ok((Decimal::ZERO, Vec::new(), Vec::new()));
        }
        let inc = rounding(tx, order).await?;
        let shares = if let Some(document) = invoice {
            self.used(tx, order, document, balance.remaining, &inc, requested)
                .await?
        } else {
            balance
                .remaining
                .into_iter()
                .map(|(key, gross, net)| (key, gross, Some(net)))
                .collect()
        };
        let gross = sum(shares.iter().map(|(_, value, _)| *value))?;
        let parts = portions(tx, env, &inc, shares).await?;
        let sources = parts.iter().map(|part| part.key.source).collect();
        let commands = parts
            .into_iter()
            .map(|part| {
                let mut item = part.item("Advance applied", invoice.is_some());
                if self.customer
                    && let Some(source) = part.key.source
                {
                    item.insert("sale_line_id".into(), Cell::Id(source));
                }
                Command::create(item)
            })
            .collect();
        Ok((gross, commands, sources))
    }

    /// Append only after ordinary source lines and their native totals exist.
    pub async fn deduct(
        &self,
        tx: &mut Transaction,
        order: &Records,
        document: &Records,
        requested: Option<Decimal>,
    ) -> Result<Sources> {
        let (gross, items, sources) = self.apply(tx, order, Some(document), requested).await?;
        if !items.is_empty() {
            let expected = total(tx, document)
                .await?
                .checked_sub(gross)
                .ok_or_else(range)?;
            document
                .write(tx, RawVals::new().set_commands("invoice_line_ids", items))
                .await?;
            check_total(tx, document, expected).await?;
        }
        Ok(sources)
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
    let sum = sum(weights.iter().copied())?;
    if gross.is_zero() && sum.is_zero() {
        return Ok(vec![Decimal::ZERO; weights.len()]);
    }
    if sum <= Decimal::ZERO || weights.iter().any(|v| *v < Decimal::ZERO) {
        return Err(Error::user(
            "An advance needs positive order value and no negative tax group.",
        ));
    }
    split(weights, gross, inc)
}

/// The same for signed weights with a total other than zero.
fn split(weights: &[Decimal], gross: Decimal, inc: &Increment) -> Result<Vec<Decimal>> {
    let sum = sum(weights.iter().copied())?;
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
    shares: Vec<Share>,
) -> Result<Vec<Portion>> {
    let ids: BTreeSet<_> = shares
        .iter()
        .flat_map(|(k, ..)| k.taxes.iter().copied())
        .collect();
    readable(
        tx,
        &env.records("account.tax")?.browse(ids.iter().copied())?,
        &["amount", "amount_type", "price_include"],
    )
    .await?;
    let (taxes, _, _) = super::sync::load_taxes(tx, env, &ids).await?;
    let mut output = Vec::new();
    for (key, share, net) in shares {
        if share.is_zero() {
            continue;
        }
        let defs = key
            .taxes
            .iter()
            .map(|id| {
                taxes
                    .get(id)
                    .map(|(def, _)| def.clone())
                    .ok_or_else(|| Error::validation("A source tax is missing."))
            })
            .collect::<Result<Vec<_>>>()?;
        for price in prices(share, net, &defs, inc)? {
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

/// Invert the same rounded computation used by invoice synchronization. With
/// excluded tax the gross sometimes skips a cent. In that case split off a
/// small second item with the same taxes, never an untaxed adjustment. The last part of an
/// advance also needs the exact untaxed amount `net`; small items then take the difference
/// that the rounded tax of the earlier parts left.
fn prices(
    gross: Decimal,
    net: Option<Decimal>,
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
    let one = solve(gross)?;
    if let Some(net) = net {
        if let Some(price) = one
            && line(price, taxes, inc)?.total_excluded == net
        {
            return Ok(vec![price]);
        }
        for (count, n) in (1..=8usize).flat_map(|count| (1..=16).map(move |n| (count, n))) {
            let small = inc.as_decimal() * Decimal::from(n);
            let part = line(small, taxes, inc)?;
            let times = Decimal::from(count);
            let rest = gross - part.total_included * times;
            let base = net - part.total_excluded * times;
            if rest <= Decimal::ZERO || base <= Decimal::ZERO {
                continue;
            }
            for price in [Some(base), Some(rest), solve(rest)?].into_iter().flatten() {
                let large = line(price, taxes, inc)?;
                if large.total_included == rest && large.total_excluded == base {
                    let mut prices = vec![price];
                    prices.resize(count + 1, small);
                    return Ok(prices);
                }
            }
        }
    }
    if let Some(price) = one {
        return Ok(vec![price]);
    }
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
            return Ok(vec![b, a]);
        }
    }
    Err(Error::validation(
        "This advance cannot be represented with these taxes at the order currency precision.",
    ))
}

/// Create through the native document model. Posting, approvals, reconciliation
/// and conversion at the document date remain Accounting's responsibility.
pub async fn document(
    tx: &mut Transaction,
    order: &Records,
    kind: &str,
    items: Vec<Command>,
    expected: Decimal,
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
        .set_cell("invoice_origin", name.clone())
        .set_cell(
            "invoice_date",
            Cell::Date(erp_addon_base::company_calendar::business_date(tx, company).await?),
        )
        .set_commands("invoice_line_ids", items);
    if let term @ Cell::Id(_) = order.cell(tx, "payment_term_id").await? {
        vals.insert("invoice_payment_term_id".into(), term);
    }
    // the reference of a vendor document is the number on the vendor's own invoice
    if customer {
        vals.insert("ref".into(), name);
        if let user @ Cell::Id(_) = order.cell(tx, "user_id").await? {
            vals.insert("invoice_user_id".into(), user);
        }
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
    ) -> Result<Option<(i64, Sources)>> {
        let disposition = order.env().context().get("advance_disposition");
        let id = order.ensure_one()?.int()?;
        let balance = self.balance(tx, order.env(), id, true).await?;
        if balance.open().is_zero() {
            return Ok(None);
        }
        match disposition {
            Some(Value::Str(choice)) if choice.as_ref() == "keep" => Ok(None),
            Some(Value::Str(choice)) if choice.as_ref() == "refund" => {
                let (gross, items, sources) = self.apply(tx, order, None, None).await?;
                let kind = if self.customer {
                    "out_refund"
                } else {
                    "in_refund"
                };
                let id = document(tx, order, kind, items, gross).await?;
                Ok(Some((id, sources)))
            }
            _ => Err(Error::user(
                "This order has an open advance. Choose Cancel and refund or Cancel and keep advance.",
            )),
        }
    }

    /// The advance items of `moves`.
    pub async fn items(&self, tx: &mut Transaction, moves: &Records) -> Result<AdvanceItems> {
        let links = self.links;
        tx.query(
            &format!(
                "SELECT k.item_id::bigint, COALESCE(o.others,'{{}}'),
                        COALESCE(l.price_total,0)+COALESCE(o.gross,0),
                        COALESCE(l.price_subtotal,0)+COALESCE(o.net,0)
                 FROM ({links}) k JOIN account_move_line l ON l.id=k.item_id
                 JOIN account_move m ON m.id=l.move_id
                 LEFT JOIN LATERAL (
                     SELECT array_agg(i.id::bigint) AS others,
                            SUM(CASE WHEN d.move_type IN ('out_refund','in_refund')
                                THEN -i.price_total ELSE i.price_total END) AS gross,
                            SUM(CASE WHEN d.move_type IN ('out_refund','in_refund')
                                THEN -i.price_subtotal ELSE i.price_subtotal END) AS net
                     FROM ({links}) s JOIN account_move_line i ON i.id=s.item_id
                     JOIN account_move d ON d.id=i.move_id
                     WHERE s.order_id=k.order_id AND s.source_id IS NOT DISTINCT FROM k.source_id
                       AND i.id<>l.id AND i.account_id=l.account_id AND d.state='posted'
                       AND ARRAY(SELECT r.account_tax_id FROM account_move_line_account_tax_rel r
                                 WHERE r.account_move_line_id=i.id ORDER BY 1)
                         = ARRAY(SELECT r.account_tax_id FROM account_move_line_account_tax_rel r
                                 WHERE r.account_move_line_id=l.id ORDER BY 1)
                       AND l.price_total>0 AND m.move_type IN ('out_invoice','in_invoice')
                 ) o ON true
                 WHERE l.move_id=ANY($1)"
            ),
            &[&moves.ids()],
        )
        .await?
        .iter()
        .map(|row| {
            Ok((
                row.try_get(0).map_err(decode)?,
                Open {
                    others: row.try_get(1).map_err(decode)?,
                    gross: row.try_get(2).map_err(decode)?,
                    net: row.try_get(3).map_err(decode)?,
                },
            ))
        })
        .collect()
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
        let query = format!(
            "WITH items AS (
                SELECT k.order_id, k.source_id, i.id, i.move_id, i.account_id, i.price_total, i.price_subtotal,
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
                        OR i.price_unit<=0 OR i.quantity NOT IN (-1,1) OR COALESCE(i.discount,0)<>0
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
                FROM ({links}) k JOIN account_move_line i ON i.id=k.item_id
                JOIN account_move m ON m.id=i.move_id JOIN {table} o ON o.id=k.order_id
                WHERE k.order_id=ANY($2) AND (m.state='posted' OR m.id=ANY($1))
             )
             SELECT SUM(CASE WHEN refund THEN -price_total ELSE price_total END)<0
             FROM items GROUP BY order_id, source_id, account_id, taxes
             HAVING BOOL_OR(invalid AND move_id=ANY($1))
                OR SUM(CASE WHEN refund THEN -price_total ELSE price_total END)<0
                OR (SUM(CASE WHEN refund THEN -price_total ELSE price_total END)=0
                    AND SUM(CASE WHEN refund THEN -price_subtotal ELSE price_subtotal END)<>0)
                OR SUM(CASE WHEN refund THEN -LEAST(price_total,0) ELSE LEAST(price_total,0) END)>0
             ORDER BY 1 DESC LIMIT 1"
        );
        if let Some(row) = tx.query(&query, &[&ids, &orders]).await?.first() {
            return Err(Error::validation(if row.try_get(0).map_err(decode)? {
                "The posted advance does not cover the amount that this document uses. Post the advance first. If it was deleted, cancelled, credited or already deducted, cancel this document and create it again from the order."
            } else {
                "An advance must match its order. Check the posted balance and tax rounding on partial deductions or refunds."
            }));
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
        check_taxes(tx, moves.env(), &ids).await?;
        self.release(tx, moves.env(), &ids, &orders).await
    }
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

    /// The items of these documents that register, use or give back an order advance.
    #[method]
    async fn _order_advance_items(
        _this: &RecordSet<AccountMove>,
        _tx: &mut Transaction,
    ) -> Result<AdvanceItems> {
        Ok(AdvanceItems::new())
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

/// The booked value that goes with a part of an open advance. The last part takes the exact rest.
fn released(open: Decimal, value: Decimal, part: Decimal, inc: &Increment) -> Result<Decimal> {
    if open.is_zero() || part.abs() > open.abs() {
        return Err(Error::validation(
            "The foreign advance exceeds the available balance.",
        ));
    }
    if part == -open {
        return Ok(-value);
    }
    round(inc, ratio(value, part, open)?)
}

/// A deduction, or its return by a credit note, whose company value differs from the document's.
struct Change {
    document: i64,
    order: i64,
    line: i64,
    taxes: Vec<i64>,
    amount: Decimal,
    value: Decimal,
    inc: Increment,
}

/// A journal item that can take the opposite of a change.
struct Item {
    id: i64,
    document: i64,
    order: Option<i64>,
    taxes: Vec<i64>,
    amount: Decimal,
    balance: Decimal,
    /// An unedited reversal keeps the value of its original.
    kept: bool,
}

impl Policy {
    /// Use foreign advances at their booked value: the goods they pay for keep the rate of the
    /// advance. Only an advance that is given back has an exchange result.
    async fn release(
        &self,
        tx: &mut Transaction,
        env: &Env,
        ids: &[i64],
        orders: &[i64],
    ) -> Result<()> {
        // Only the old rule booked an exchange result on a deduction. It valued the deductions at
        // the average of the order's advances, so such an order keeps the average.
        let query = format!(
            "SELECT k.order_id, l.account_id,
                    CASE WHEN NOT BOOL_OR(l.price_total<0
                        AND m.move_type IN ('out_invoice','in_invoice')
                        AND EXISTS (SELECT 1 FROM account_move_line a
                                    WHERE a.advance_exchange_source_id=l.id))
                        OVER (PARTITION BY k.order_id) THEN k.source_id END,
                    m.id, l.id, l.amount_currency, l.balance,
                    COALESCE((SELECT SUM(a.balance) FROM account_move_line a
                              WHERE a.advance_exchange_source_id=l.id
                                AND a.account_id=l.account_id),0),
                    m.state='posted', m.move_type IN ('out_refund','in_refund'), l.price_total>0,
                    l.analytic_reversal_line_id,
                    ARRAY(SELECT r.account_tax_id::bigint FROM account_move_line_account_tax_rel r
                          WHERE r.account_move_line_id=l.id ORDER BY 1),
                    cur.rounding, c.income_currency_exchange_account_id,
                    c.expense_currency_exchange_account_id
             FROM ({}) k JOIN account_move_line l ON l.id=k.item_id
             JOIN account_move m ON m.id=l.move_id
             JOIN res_company c ON c.id=m.company_id
             JOIN res_currency cur ON cur.id=c.currency_id
             WHERE k.order_id=ANY($2) AND m.currency_id<>c.currency_id
               AND (m.state='posted' OR m.id=ANY($1))
             ORDER BY k.order_id, m.state='posted' DESC,
                      (m.move_type IN ('out_invoice','in_invoice'))=(l.price_total>0) DESC,
                      m.id, l.id",
            self.links
        );
        // Open amount and booked value, per advance and for the whole order.
        let mut advances = BTreeMap::<(i64, i64, Option<i64>), (Decimal, Decimal)>::new();
        let mut totals = BTreeMap::<(i64, i64), (Decimal, Decimal)>::new();
        let mut deductions = BTreeMap::<i64, (Decimal, Decimal)>::new();
        let mut changes = Vec::new();
        for row in tx.query(&query, &[&ids, &orders]).await? {
            let order: i64 = row.try_get(0).map_err(decode)?;
            let account: i64 = row.try_get(1).map_err(decode)?;
            let line: i64 = row.try_get(4).map_err(decode)?;
            let amount: Decimal = row.try_get(5).map_err(decode)?;
            let balance: Decimal = row.try_get(6).map_err(decode)?;
            let exchange: Decimal = row.try_get(7).map_err(decode)?;
            let posted: bool = row.try_get(8).map_err(decode)?;
            let refund: bool = row.try_get(9).map_err(decode)?;
            let positive: bool = row.try_get(10).map_err(decode)?;
            let original: Option<i64> = row.try_get(11).map_err(decode)?;
            let inc = Increment::new(row.try_get(13).map_err(decode)?)?;
            let advance = advances
                .entry((order, account, row.try_get(2).map_err(decode)?))
                .or_default();
            let whole = totals.entry((order, account)).or_default();
            let value = if posted {
                if !refund && !positive && exchange.is_zero() {
                    deductions.insert(line, (amount, balance));
                }
                balance.checked_add(exchange).ok_or_else(range)?
            } else if refund == positive {
                let value = released(advance.0, advance.1, amount, &inc)?;
                // The end of the order also clears what an advance credited at the average left.
                if amount == -whole.0 { -whole.1 } else { value }
            } else if let Some(&(used, value)) = original.and_then(|id| deductions.get(&id)) {
                released(used, value, amount, &inc)?
            } else {
                balance
            };
            for open in [advance, whole] {
                open.0 = open.0.checked_add(amount).ok_or_else(range)?;
                open.1 = open.1.checked_add(value).ok_or_else(range)?;
            }
            let value = value.checked_sub(balance).ok_or_else(range)?;
            if posted || value.is_zero() {
                continue;
            }
            if positive {
                let account = row
                    .try_get(if value > Decimal::ZERO { 14 } else { 15 })
                    .map_err(decode)?;
                exchange_result(tx, env, line, value, account).await?;
            } else {
                changes.push(Change {
                    document: row.try_get(3).map_err(decode)?,
                    order,
                    line,
                    taxes: row.try_get(12).map_err(decode)?,
                    amount,
                    value,
                    inc,
                });
            }
        }
        self.cover(tx, changes).await
    }

    /// Give the goods of the same order the opposite change, so the document stays balanced and
    /// its tax and amount due stay the same.
    async fn cover(&self, tx: &mut Transaction, changes: Vec<Change>) -> Result<()> {
        if changes.is_empty() {
            return Ok(());
        }
        let documents: BTreeSet<_> = changes.iter().map(|c| c.document).collect();
        let documents: Vec<_> = documents.into_iter().collect();
        let originals = crate::moves::bill_ledger::original_amounts(tx, &documents).await?;
        let query = format!(
            "SELECT DISTINCT l.id, l.move_id, k.order_id,
                    ARRAY(SELECT r.account_tax_id::bigint FROM account_move_line_account_tax_rel r
                          WHERE r.account_move_line_id=l.id ORDER BY 1),
                    l.amount_currency, l.balance, abs(l.amount_currency)
             FROM account_move_line l LEFT JOIN ({}) k ON k.item_id=l.id
             WHERE l.move_id=ANY($1) AND (l.display_type='payment_term'
                OR (l.display_type='product' AND k.order_id IS NOT NULL))
             ORDER BY 7, 1",
            self.goods
        );
        let mut items = Vec::new();
        for row in tx.query(&query, &[&documents]).await? {
            let id = row.try_get(0).map_err(decode)?;
            let amount = row.try_get(4).map_err(decode)?;
            items.push(Item {
                id,
                document: row.try_get(1).map_err(decode)?,
                order: row.try_get(2).map_err(decode)?,
                taxes: row.try_get(3).map_err(decode)?,
                amount,
                balance: row.try_get(5).map_err(decode)?,
                kept: originals
                    .get(&id)
                    .is_some_and(|o| o.same_item && o.document == amount),
            });
        }
        let values = spread(&changes, &items)?;
        let (lines, values): (Vec<_>, Vec<_>) = values.into_iter().unzip();
        let written = tx
            .execute(
                "UPDATE account_move_line l SET balance=l.balance+x.value
                 FROM unnest($1::bigint[],$2::numeric[]) x(id,value)
                 WHERE l.id=x.id AND l.parent_state='draft'",
                &[&lines, &values],
            )
            .await?;
        if usize::try_from(written).ok() != Some(lines.len()) {
            return Err(Error::conflict("The advance changed while posting."));
        }
        tx.invalidate_model("account.move.line", None).await
    }
}

/// The change of each journal item: the deductions, the goods they pay for and, for what goods
/// cannot take, the receivable or payable.
fn spread(changes: &[Change], items: &[Item]) -> Result<BTreeMap<i64, Decimal>> {
    let mut values = BTreeMap::<i64, Decimal>::new();
    let mut groups = BTreeMap::<_, (Decimal, Decimal, &Increment)>::new();
    for change in changes {
        values.insert(change.line, change.value);
        let group = groups
            .entry((change.document, change.order, &change.taxes))
            .or_insert((Decimal::ZERO, Decimal::ZERO, &change.inc));
        group.0 = group.0.checked_add(change.amount).ok_or_else(range)?;
        group.1 = group.1.checked_sub(change.value).ok_or_else(range)?;
    }
    let mut rests = BTreeMap::<i64, (Decimal, &Increment)>::new();
    for ((document, order, taxes), (amount, value, inc)) in groups {
        let goods = |same: bool| -> Result<(Decimal, Vec<&Item>)> {
            let goods: Vec<_> = items
                .iter()
                .filter(|i| i.document == document && i.order == Some(order))
                .filter(|i| !same || i.taxes == *taxes)
                .collect();
            // Positive when the goods are on the other side of the deduction.
            let size = sum(goods.iter().map(|i| i.amount))?;
            let size = if amount > Decimal::ZERO { -size } else { size };
            Ok((size, goods))
        };
        let (mut size, mut targets) = goods(true)?;
        if size < amount.abs() {
            (size, targets) = goods(false)?;
        }
        let mut rest = value;
        if size > Decimal::ZERO {
            let amounts: Vec<_> = targets.iter().map(|i| i.amount).collect();
            for (item, share) in targets.into_iter().zip(split(&amounts, value, inc)?) {
                if item.kept {
                    continue;
                }
                let own = values.entry(item.id).or_default();
                let balance = item.balance.checked_add(*own).ok_or_else(range)?;
                // An item can lose its whole value, but it stays on its side.
                let share = if item.amount > Decimal::ZERO {
                    share.max(-balance)
                } else {
                    share.min(-balance)
                };
                *own = own.checked_add(share).ok_or_else(range)?;
                rest = rest.checked_sub(share).ok_or_else(range)?;
            }
        }
        let open = rests.entry(document).or_insert((Decimal::ZERO, inc));
        open.0 = open.0.checked_add(rest).ok_or_else(range)?;
    }
    for (document, (rest, inc)) in rests {
        if rest.is_zero() {
            continue;
        }
        let terms: Vec<_> = items
            .iter()
            .filter(|i| i.document == document && i.order.is_none())
            .collect();
        let Some(last) = terms.last() else {
            return Err(Error::user(
                "This document has no goods of its order that can take the value of the advance. Create it again from the order.",
            ));
        };
        let amounts: Vec<_> = terms.iter().map(|i| i.amount).collect();
        if sum(amounts.iter().copied())?.is_zero() {
            values.insert(last.id, rest);
            continue;
        }
        values.extend(terms.iter().map(|i| i.id).zip(split(&amounts, rest, inc)?));
    }
    Ok(values)
}

/// Book the exchange result of an advance that is given back as a balanced pair on its document.
async fn exchange_result(
    tx: &mut Transaction,
    env: &Env,
    line: i64,
    value: Decimal,
    account: Option<i64>,
) -> Result<()> {
    let account = account
        .ok_or_else(|| Error::user("Configure the company's exchange gain and loss accounts."))?;
    let target = env.records("account.account")?.browse([account])?;
    target.check_access(tx, Operation::Read).await?;
    let group = if value > Decimal::ZERO {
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
    let written = tx
        .execute(
            "INSERT INTO account_move_line (move_id,company_id,journal_id,date,parent_state,
                    account_id,partner_id,name,sequence,display_type,currency_id,amount_currency,
                    balance,is_storno,quantity,advance_exchange_source_id,
                    create_uid,write_uid,create_date,write_date)
                 SELECT l.move_id,l.company_id,l.journal_id,l.date,l.parent_state,
                    x.account,l.partner_id,'Advance exchange difference',l.sequence,
                    'advance_exchange',l.currency_id,0,x.value,false,0,l.id,$4,$4,
                    now() AT TIME ZONE 'UTC',now() AT TIME ZONE 'UTC'
                 FROM account_move_line l
                 CROSS JOIN LATERAL (VALUES (l.account_id,$2::numeric),
                                             ($3::bigint,-$2::numeric)) x(account,value)
                 WHERE l.id=$1 AND l.parent_state='draft'",
            &[&line, &value, &account, &env.uid()],
        )
        .await?;
    if written != 2 {
        return Err(Error::conflict("The advance changed while posting."));
    }
    tx.invalidate_model("account.move.line", None).await?;
    tx.invalidate_model("account.move", Some(&["line_ids", "posting_line_ids"]))
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_advance_is_released_at_its_booked_value_until_nothing_is_left() {
        let inc = Increment::unit();
        for sign in [Decimal::ONE, -Decimal::ONE] {
            let (mut open, mut value) = (sign * Decimal::from(3), sign * Decimal::from(1000));
            for expected in [333, 334, 333] {
                let part = released(open, value, -sign, &inc).unwrap();
                assert_eq!(part, -sign * Decimal::from(expected));
                open -= sign;
                value += part;
            }
            assert_eq!((open, value), (Decimal::ZERO, Decimal::ZERO));
            assert!(released(open, value, -sign, &inc).is_err());
        }
    }

    #[test]
    fn goods_take_the_opposite_of_the_change_and_the_payable_only_the_rest() {
        let item = |id, order, taxes: &[i64], amount: i64, kept| Item {
            id,
            document: 1,
            order,
            taxes: taxes.to_vec(),
            amount: Decimal::from(amount),
            balance: Decimal::from(amount * 10),
            kept,
        };
        let change = |amount: i64, value: i64| Change {
            document: 1,
            order: 1,
            line: 9,
            taxes: vec![1],
            amount: Decimal::from(amount),
            value: Decimal::from(value),
            inc: Increment::unit(),
        };
        let values = |change: Change, items: &[Item]| -> Vec<(i64, i64)> {
            let values = spread(&[change], items).unwrap();
            assert_eq!(sum(values.values().copied()).unwrap(), Decimal::ZERO);
            values
                .into_iter()
                .map(|(id, v)| (id, i64::try_from(v).unwrap()))
                .collect()
        };
        // goods with the same tax, the rounding rest on the largest, none of another order
        let items = [
            item(5, None, &[], -170, false),
            item(1, Some(1), &[1], 10, false),
            item(2, Some(1), &[1], 20, false),
            item(3, Some(1), &[], 40, false),
            item(4, Some(2), &[1], 100, false),
        ];
        assert_eq!(values(change(-30, 5), &items), [(1, -2), (2, -3), (9, 5)]);
        // too few goods with the same tax: all goods of the order
        assert_eq!(
            values(change(-35, 7), &items),
            [(1, -1), (2, -2), (3, -4), (9, 7)]
        );
        // an unedited reversal keeps its value, so the payable takes its share
        let items = [
            item(5, None, &[], -30, false),
            item(1, Some(1), &[1], 20, true),
            item(2, Some(1), &[1], 20, false),
        ];
        assert_eq!(values(change(-10, 6), &items), [(2, -3), (5, -3), (9, 6)]);
        // no item changes sides
        let items = [
            item(5, None, &[], -5, false),
            item(1, Some(1), &[1], 1, false),
        ];
        assert_eq!(values(change(-1, 15), &items), [(1, -10), (5, -5), (9, 15)]);
        assert!(spread(&[change(-1, 15)], &items[1..]).is_err());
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
    fn the_last_part_of_an_advance_takes_its_untaxed_rest_too() {
        let inc = Increment::from_places(2).unwrap();
        let tax = [vat(false)];
        let gross = Decimal::new(264_247_572, 2);
        let net = Decimal::new(238_060_875, 2);
        let lines: Vec<_> = prices(gross, Some(net), &tax, &inc)
            .unwrap()
            .into_iter()
            .map(|price| line(price, &tax, &inc).unwrap())
            .collect();
        let included: Decimal = lines.iter().map(|l| l.total_included).sum();
        let excluded: Decimal = lines.iter().map(|l| l.total_excluded).sum();
        assert_eq!((included, excluded), (gross, net));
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
        let deduct = |b: &Balance, prior, goods, requested| {
            let group = Group {
                open: b.open(),
                goods,
                left: order - prior,
            };
            Ok::<_, Error>(deductions(&inc, goods, &[group], requested)?[0])
        };
        assert!(deduct(&b, Decimal::ZERO, first, Some(first + Decimal::ONE)).is_err());
        assert_eq!(
            deduct(&b, Decimal::ZERO, first, Some(Decimal::ZERO)).unwrap(),
            Decimal::ZERO
        );
        b.deducted = deduct(&b, Decimal::ZERO, first, None).unwrap();
        assert_eq!(b.deducted, Decimal::from(30));
        assert_eq!(
            deduct(&b, first, order - first, None).unwrap(),
            Decimal::from(90)
        );
        b.invoiced -= Decimal::from(20);
        assert_eq!(b.open(), Decimal::from(70));
    }

    #[test]
    fn each_tax_group_covers_its_own_goods() {
        let inc = Increment::unit();
        let groups = |rows: &[[i64; 3]]| -> Vec<Group> {
            rows.iter()
                .map(|[open, goods, left]| Group {
                    open: Decimal::from(*open),
                    goods: Decimal::from(*goods),
                    left: Decimal::from(*left),
                })
                .collect()
        };
        let split = |rows: &[[i64; 3]], total: i64, requested: Option<i64>| {
            deductions(
                &inc,
                Decimal::from(total),
                &groups(rows),
                requested.map(Decimal::from),
            )
            .map(|shares| {
                shares
                    .iter()
                    .map(|v| i64::try_from(*v).unwrap())
                    .collect::<Vec<_>>()
            })
        };
        // the first group's goods come later
        assert_eq!(
            split(&[[33, 0, 33], [30, 30, 30]], 30, None).unwrap(),
            [0, 30]
        );
        assert_eq!(
            split(&[[40, 25, 100], [30, 30, 30]], 55, None).unwrap(),
            [10, 30]
        );
        assert!(split(&[[33, 0, 33], [30, 30, 30]], 30, Some(31)).is_err());
        // the first group has nothing left to bill
        assert!(split(&[[21, 0, 0], [19, 30, 30]], 30, None).is_err());
        assert_eq!(
            split(&[[21, 0, 0], [19, 30, 30]], 30, Some(25)).unwrap(),
            [6, 19]
        );
        assert!(split(&[[21, 0, 0], [19, 30, 30]], 30, Some(31)).is_err());
        assert_eq!(
            split(&[[21, 0, 0], [40, 30, 30]], 30, None).unwrap(),
            [0, 30]
        );
        // a discount with other taxes lowers what the document can take
        assert_eq!(
            split(&[[0, -10, -10], [30, 30, 30]], 20, None).unwrap(),
            [0, 20]
        );
        assert_eq!(split(&[[5, 0, 5], [0, 9, 9]], 9, Some(0)).unwrap(), [0, 0]);
        let half = Some(Decimal::new(5, 1));
        assert!(deductions(&inc, Decimal::TEN, &groups(&[[9, 10, 10]]), half).is_err());
    }
}
