// SPDX-License-Identifier: MIT OR Apache-2.0
//! Several credits of one line round one by one, so together they can miss the original by a cent.
//! The credit that completes the line takes exactly what the earlier ones left. The last refund of an
//! order advance likewise takes what the deductions on posted invoices left.

use super::*;

/// What the posted credits left of an original line.
pub(super) struct Rest {
    pub(super) net: Decimal,
    /// By repartition line of the credit.
    pub(super) taxes: BTreeMap<i64, Decimal>,
}

/// Tax amounts by tax and place in its distribution, which invoices and credit notes share.
type Shares = BTreeMap<(i64, usize), Decimal>;

/// A posted item, as far as the credits of it need it.
struct Item {
    refund: bool,
    currency: i64,
    taxes: Vec<i64>,
    values: Values,
    net: Decimal,
    /// `None` when nothing tells how the stored tax was split.
    shares: Option<Shares>,
}

fn db(error: impl std::fmt::Display) -> Error {
    Error::db(format!("Could not read the earlier credits: {error}"))
}

fn less(value: Decimal, other: Decimal) -> Result<Decimal> {
    value
        .checked_sub(other)
        .ok_or_else(|| Error::validation("An invoice total exceeds the range of amounts."))
}

/// The rest of the original for each credit line that completes it.
// shortcut: credits posted together do not see each other, so the last one can miss a cent and is
// refused; post it again on its own. Read the batch in order when that is reported.
pub(super) async fn load(
    tx: &mut Transaction,
    env: &Env,
    invoices: &[Invoice],
    lines: &[Line],
    taxes: &BTreeMap<i64, (TaxDef, Arc<str>)>,
    repartitions: &[Repartition],
    increments: &BTreeMap<i64, Increment>,
) -> Result<BTreeMap<i64, Rest>> {
    let credits: BTreeMap<i64, &Invoice> = invoices
        .iter()
        .filter(|i| is_refund(&i.move_type) || i.reversal_account.is_some())
        .filter(|i| !i.price_only_credit && i.issued_tax.is_none())
        .map(|i| (i.id, i))
        .collect();
    let own: BTreeMap<i64, &Line> = lines
        .iter()
        .filter(|l| l.kind.as_ref() == "product" && credits.contains_key(&l.move_id))
        .map(|l| (l.id, l))
        .collect();
    let mut rests = BTreeMap::new();
    if own.is_empty() {
        return Ok(rests);
    }
    let rows = tx
        .query(
            "SELECT l.id::int8, o.id::int8, o.move_id::int8, \
                    o.analytic_reversal_line_id IS NOT NULL, \
                    ARRAY(SELECT p.id::int8 FROM account_move_line p \
                          WHERE p.analytic_reversal_line_id = o.id AND p.display_type = 'product' \
                            AND p.parent_state = 'posted') \
             FROM account_move_line l \
             JOIN account_move_line o ON o.id = l.analytic_reversal_line_id \
             WHERE l.id = ANY($1::int8[]) AND l.parent_state = 'draft'",
            &[&own.keys().copied().collect::<Vec<_>>()],
        )
        .await?;
    if rows.is_empty() {
        return Ok(rests);
    }
    let documents = rows
        .iter()
        .map(|row| row.try_get(2).map_err(db))
        .collect::<Result<BTreeSet<i64>>>()?;
    let documents = env.records("account.move")?.browse(documents)?;
    let advances = crate::moves::credit::advances(tx, &documents).await?;
    // The original of each credit line, the posted credits of it, and what shares its advance. The
    // first credit of an ordinary item repeats its calculation; only an item that took a rest
    // itself does not.
    let mut sources = BTreeMap::<i64, (i64, Vec<i64>, Vec<i64>)>::new();
    let mut ids = BTreeSet::new();
    for row in &rows {
        let original = row.try_get(1).map_err(db)?;
        let earlier: Vec<i64> = row.try_get(4).map_err(db)?;
        let shared = advances
            .get(&original)
            .map_or_else(Vec::new, |open| open.others.clone());
        if !earlier.is_empty() || !shared.is_empty() || row.try_get(3).map_err(db)? {
            ids.insert(original);
            ids.extend(earlier.iter().chain(&shared).copied());
            sources.insert(row.try_get(0).map_err(db)?, (original, earlier, shared));
        }
    }
    let items = load_items(tx, &ids, taxes, repartitions, increments).await?;
    for (id, (original, earlier, shared)) in sources {
        let (Some(line), Some(original)) = (own.get(&id), items.get(&original)) else {
            continue;
        };
        let Some(credit) = credits.get(&line.move_id) else {
            continue;
        };
        let mut same = line.taxes.clone();
        same.sort_unstable();
        if same != original.taxes || credit.currency != original.currency {
            continue;
        }
        let (Some((units, net, shares)), Some((_, open_net, open_shares))) = (
            left(original, &earlier, &items)?,
            left(original, &shared, &items)?,
        ) else {
            continue;
        };
        let open = total(open_net, sum(&open_shares)?)?.abs();
        let (net, shares) = if open <= total(net, sum(&shares)?)?.abs() {
            (open_net, open_shares)
        } else {
            (net, shares)
        };
        // An order advance has one unit, credited by value: any later credit may complete it.
        if line.quantity.abs() < units || line.quantity.is_zero() {
            continue;
        }
        let refund = is_refund(&credit.move_type);
        let values = Values {
            price_only: false,
            quantity: line.quantity,
            price_unit: line.price_unit,
            discount: line.discount,
        };
        let count = earlier.len().max(shared.len());
        let whole = count == 0;
        if whole && values != original.values {
            continue;
        }
        let increment = increment(increments, credit.currency)?;
        let (own_net, own_shares) =
            computed(&values, &line.taxes, refund, taxes, repartitions, increment)?;
        // Every document can be off by one increment; another price is the user's own amount.
        let near = increment
            .as_decimal()
            .checked_mul(Decimal::from(count + 1))
            .ok_or_else(|| Error::validation("An invoice total exceeds the range of amounts."))?;
        let close = |a: Decimal, b: Decimal| Ok::<_, Error>(whole || less(a, b)?.abs() <= near);
        if !close(own_net, net)?
            || net.is_sign_negative() != own_net.is_sign_negative()
            || own_shares.keys().ne(shares.keys())
        {
            continue;
        }
        let mut taxes = BTreeMap::new();
        for ((key, own), rest) in own_shares.iter().zip(shares.values()) {
            if !close(*own, *rest)? {
                break;
            }
            let rep = side(repartitions, key.0, refund).nth(key.1);
            taxes.extend(rep.map(|rep| (rep.id, *rest)));
        }
        if taxes.len() == shares.len() {
            rests.insert(id, Rest { net, taxes });
        }
    }
    Ok(rests)
}

/// The units, the net amount and the tax that the items `others` left of `original`; `None` once an
/// item does not compare.
fn left(
    original: &Item,
    others: &[i64],
    items: &BTreeMap<i64, Item>,
) -> Result<Option<(Decimal, Decimal, Shares)>> {
    let Some(mut rest) = original.shares.clone() else {
        return Ok(None);
    };
    let (mut units, mut net) = (original.values.quantity.abs(), original.net);
    for id in others {
        let Some((item, shares)) = items
            .get(id)
            .filter(|item| item.currency == original.currency && item.taxes == original.taxes)
            .and_then(|item| Some((item, item.shares.as_ref()?)))
        else {
            return Ok(None);
        };
        units = less(units, item.values.quantity.abs())?;
        let sign = if item.refund == original.refund {
            Decimal::ONE
        } else {
            -Decimal::ONE
        };
        net = total(net, sign * item.net)?;
        for (key, part) in shares {
            let slot = rest.entry(*key).or_default();
            *slot = total(*slot, sign * *part)?;
        }
    }
    Ok(Some((units, net, rest)))
}

/// The posted items `ids` with the split of their tax. A credit can have taken a rest, which its
/// calculation does not repeat: the tax items of its document then tell the split.
async fn load_items(
    tx: &mut Transaction,
    ids: &BTreeSet<i64>,
    taxes: &BTreeMap<i64, (TaxDef, Arc<str>)>,
    repartitions: &[Repartition],
    increments: &BTreeMap<i64, Increment>,
) -> Result<BTreeMap<i64, Item>> {
    let mut items = BTreeMap::new();
    if ids.is_empty() {
        return Ok(items);
    }
    let rows = tx
        .query(
            "WITH picked AS MATERIALIZED ( \
                 SELECT id, move_id, analytic_reversal_line_id IS NOT NULL AS credit \
                 FROM account_move_line WHERE id = ANY($1::int8[])) \
             SELECT p.id::int8, p.move_id::int8, m.move_type::text, m.currency_id::int8, \
                    m.price_only_credit, COALESCE(p.quantity, 0), COALESCE(p.price_unit, 0), \
                    COALESCE(p.discount, 0), COALESCE(p.price_subtotal, 0), \
                    COALESCE(p.price_total, 0), \
                    ARRAY(SELECT r.account_tax_id::int8 FROM account_move_line_account_tax_rel r \
                          WHERE r.account_move_line_id = p.id ORDER BY 1), \
                    p.display_type = 'tax', p.tax_repartition_line_id::int8, \
                    COALESCE(p.amount_currency, 0), \
                    p.move_id IN (SELECT move_id FROM picked WHERE credit) \
             FROM account_move_line p JOIN account_move m ON m.id = p.move_id \
             WHERE p.id IN (SELECT id FROM picked UNION \
                            SELECT s.id FROM picked k JOIN account_move_line s ON s.move_id = k.move_id \
                            WHERE k.credit AND s.display_type IN ('product', 'tax')) \
             ORDER BY p.id",
            &[&ids.iter().copied().collect::<Vec<_>>()],
        )
        .await?;
    // By document and share: what the tax items have beyond the calculated tax of the lines.
    let mut gaps = BTreeMap::<i64, Shares>::new();
    // The document of each line of a credit, with the tax that its calculation does not give.
    let mut open = Vec::new();
    let mut unknown = BTreeSet::new();
    for row in &rows {
        let document: i64 = row.try_get(1).map_err(db)?;
        let kind: &str = row.try_get(2).map_err(db)?;
        if row.try_get(11).map_err(db)? {
            let id: Option<i64> = row.try_get(12).map_err(db)?;
            if let Some(rep) = repartitions.iter().find(|rep| Some(rep.id) == id)
                && let Some(place) =
                    side(repartitions, rep.tax, rep.refund).position(|other| other.id == rep.id)
            {
                let amount: Decimal = row.try_get(13).map_err(db)?;
                let gap = gaps.entry(document).or_default();
                let gap = gap.entry((rep.tax, place)).or_default();
                *gap = total(*gap, direction_sign(kind) * amount)?;
            }
            continue;
        }
        let currency: i64 = row.try_get(3).map_err(db)?;
        let own: Vec<i64> = row.try_get(10).map_err(db)?;
        let known = own.iter().filter(|tax| taxes.contains_key(tax)).count();
        let Some(increment) = increments.get(&currency).filter(|_| known == own.len()) else {
            // Another line of the document shares some of the taxes.
            if known > 0 {
                unknown.insert(document);
            }
            continue;
        };
        let id: i64 = row.try_get(0).map_err(db)?;
        let refund = is_refund(kind);
        let values = Values {
            price_only: row.try_get(4).map_err(db)?,
            quantity: row.try_get(5).map_err(db)?,
            price_unit: row.try_get(6).map_err(db)?,
            discount: row.try_get(7).map_err(db)?,
        };
        let net: Decimal = row.try_get(8).map_err(db)?;
        let (own_net, shares) = computed(&values, &own, refund, taxes, repartitions, increment)?;
        let tax = less(row.try_get(9).map_err(db)?, net)?;
        let need = less(tax, sum(&shares)?)?;
        let credit = row.try_get(14).map_err(db)?;
        if credit {
            let gaps = gaps.entry(document).or_default();
            for (key, part) in &shares {
                let gap = gaps.entry(*key).or_default();
                *gap = less(*gap, *part)?;
            }
            open.push((id, document, need));
        }
        items.insert(
            id,
            Item {
                refund,
                currency,
                taxes: own,
                values,
                net,
                shares: (credit || (own_net == net && need.is_zero())).then_some(shares),
            },
        );
    }
    for (id, document, need) in &mut open {
        if let (Some(gaps), Some(shares)) = (
            gaps.get_mut(document),
            items.get_mut(id).and_then(|item| item.shares.as_mut()),
        ) {
            settle(shares, need, gaps)?;
        }
    }
    for (id, document, need) in open {
        if let (Some(gaps), Some(item)) = (gaps.get(&document), items.get_mut(&id))
            && (!need.is_zero()
                || unknown.contains(&document)
                || item.taxes.iter().any(|tax| {
                    gaps.range((*tax, 0)..=(*tax, usize::MAX))
                        .any(|(_, gap)| !gap.is_zero())
                }))
        {
            item.shares = None;
        }
    }
    Ok(items)
}

/// Give a line the tax that it `need`s from what the tax items of its document have beyond the
/// calculation, or a mere shift between its shares.
fn settle(shares: &mut Shares, need: &mut Decimal, gaps: &mut Shares) -> Result<()> {
    for (key, part) in shares.iter_mut() {
        let gap = gaps.entry(*key).or_default();
        let step = if need.is_sign_negative() {
            (*gap).max(*need).min(Decimal::ZERO)
        } else {
            (*gap).min(*need).max(Decimal::ZERO)
        };
        *part = total(*part, step)?;
        *gap = less(*gap, step)?;
        *need = less(*need, step)?;
    }
    let shift: Shares = shares
        .keys()
        .filter_map(|key| Some((*key, *gaps.get(key)?)))
        .collect();
    if need.is_zero() && sum(&shift)?.is_zero() {
        for (key, step) in shift {
            if let Some(part) = shares.get_mut(&key) {
                *part = total(*part, step)?;
            }
            gaps.insert(key, Decimal::ZERO);
        }
    }
    Ok(())
}

fn increment(increments: &BTreeMap<i64, Increment>, currency: i64) -> Result<&Increment> {
    increments
        .get(&currency)
        .ok_or_else(|| Error::invariant("an invoice currency has no loaded rounding"))
}

#[derive(PartialEq)]
struct Values {
    price_only: bool,
    quantity: Decimal,
    price_unit: Decimal,
    discount: Decimal,
}

fn side(
    repartitions: &[Repartition],
    tax: i64,
    refund: bool,
) -> impl Iterator<Item = &Repartition> {
    repartitions
        .iter()
        .filter(move |r| r.tax == tax && r.refund == refund)
}

fn sum(shares: &Shares) -> Result<Decimal> {
    shares
        .values()
        .try_fold(Decimal::ZERO, |sum, part| total(sum, *part))
}

/// The net amount and the tax by position in the distribution, as the sync books them.
fn computed(
    values: &Values,
    own: &[i64],
    refund: bool,
    taxes: &BTreeMap<i64, (TaxDef, Arc<str>)>,
    repartitions: &[Repartition],
    increment: &Increment,
) -> Result<(Decimal, Shares)> {
    let defs: Vec<TaxDef> = own
        .iter()
        .filter_map(|tax| taxes.get(tax).map(|(def, _)| def.clone()))
        .collect();
    let result = compute_line(
        values.price_only,
        BaseLine {
            price_unit: values.price_unit,
            quantity: values.quantity,
            discount: values.discount,
            taxes: &defs,
            increment,
        },
    )?;
    let mut shares = Shares::new();
    for tax in &result.taxes {
        let parts = distribute(
            tax.amount,
            side(repartitions, tax.tax_id, refund),
            increment,
        )?;
        for (position, (_, part)) in parts.into_iter().enumerate() {
            shares.insert((tax.tax_id, position), part);
        }
    }
    Ok((result.total_excluded, shares))
}
