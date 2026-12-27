// SPDX-License-Identifier: MIT OR Apache-2.0
//! Pivot and graph views call the grouped ORM endpoint outside the dynamic report runtime.
//!
//! The four monetary measures of the invoice pivot and graph are company-currency amounts of the
//! posted documents in each group, so a group never adds document amounts of different
//! currencies. The shipped grouped read still gives the groups and the counts. It also returns,
//! for each group, the ids of its moves (`id:array_agg`); those ids select the journal items and
//! open items that give the company totals, which replace the monetary cells.
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use erp_sdk::domain::{DomainKind, Operator, Value as Operand};
use erp_sdk::serde_json::json;
use erp_sdk::{Load, Super, prelude::*, web::FormattedReadGroupingSets};

erp_sdk::model_ref!(Invoice = "account.move");

/// The monetary measures, replaced with company-currency amounts.
const MONETARY: [&str; 4] = [
    "amount_untaxed:sum",
    "amount_tax:sum",
    "amount_total:sum",
    "amount_residual:sum",
];

/// The aggregate that returns the move ids of each group, as an array (the key the grouped read
/// returns it under).
const MOVE_IDS: &str = "id:array_agg";

/// Company-currency totals of one document (or one group of documents).
#[derive(Default, Clone, Copy)]
struct Totals {
    untaxed: Decimal,
    tax: Decimal,
    /// What taxes at a rate of their own leave at the rate of the document; part of the total alone.
    exchange: Decimal,
    residual: Decimal,
}

impl Totals {
    fn add(&mut self, other: Totals) -> Result<()> {
        self.untaxed = checked(self.untaxed, other.untaxed)?;
        self.tax = checked(self.tax, other.tax)?;
        self.exchange = checked(self.exchange, other.exchange)?;
        self.residual = checked(self.residual, other.residual)?;
        Ok(())
    }

    /// The cells in the order of [`MONETARY`]: untaxed, tax, total (these and the exchange item)
    /// and residual.
    fn cells(self) -> Result<[Decimal; 4]> {
        Ok([
            self.untaxed,
            self.tax,
            checked(checked(self.untaxed, self.tax)?, self.exchange)?,
            self.residual,
        ])
    }
}

fn checked(a: Decimal, b: Decimal) -> Result<Decimal> {
    a.checked_add(b)
        .ok_or_else(|| Error::validation("A pivot total exceeds the range of amounts."))
}

fn record_id(value: &GroupValue) -> Result<i64> {
    match value {
        GroupValue::Int(id) => Ok(*id),
        other => other
            .record_id()
            .map(|id| id.get())
            .ok_or_else(|| Error::invariant(format!("a record id is {other:?}"))),
    }
}

fn amount(value: &GroupValue) -> Result<Decimal> {
    match value {
        GroupValue::Null | GroupValue::False => Ok(Decimal::ZERO),
        GroupValue::Decimal(d) => Ok(*d),
        GroupValue::Int(n) => Ok(Decimal::from(*n)),
        other => Err(Error::invariant(format!("an amount is {other:?}"))),
    }
}

fn int_field(row: &Value, field: &str) -> Result<i64> {
    let dict = row
        .dict()
        .ok_or_else(|| Error::internal("a row is not a batch handle."))?;
    match dict.get(field)? {
        Value::Int(n) => Ok(n),
        other => Err(Error::internal(format!(
            "{field} is not an integer: {other:?}"
        ))),
    }
}

fn decimal_field(row: &Value, field: &str) -> Result<Decimal> {
    let dict = row
        .dict()
        .ok_or_else(|| Error::internal("a row is not a batch handle."))?;
    match dict.get(field)? {
        Value::Decimal(d) => Ok(d),
        Value::Int(n) => Ok(Decimal::from(n)),
        Value::False => Ok(Decimal::ZERO),
        other => Err(Error::internal(format!(
            "{field} is not an amount: {other:?}"
        ))),
    }
}

/// The IDs belong to the row itself, including for a subtotal or the grand total.
fn move_ids(row: &Value) -> Result<impl Iterator<Item = Result<i64>> + '_> {
    let Value::Map(map) = row else {
        return Err(Error::invariant("A grouped row is not a dictionary."));
    };
    let Some(Value::List(ids)) = map.get(MOVE_IDS) else {
        return Err(Error::invariant(
            "A grouped row is missing its invoice IDs.",
        ));
    };
    Ok(ids.iter().map(|id| match id {
        Value::Int(id) => Ok(*id),
        _ => Err(Error::invariant("An invoice ID is not an integer.")),
    }))
}

/// The sign of each move as an invoice reads: `direction_sign`, -1 for a customer invoice or a
/// vendor credit note.
async fn move_signs(
    env: &Env,
    tx: &mut Transaction,
    moves: &[i64],
) -> Result<BTreeMap<i64, Decimal>> {
    let rows = env
        .records("account.move")?
        .browse(moves.iter().copied())?
        .read_rows(tx, &["id", "move_type", "company_currency_id"], Load::Raw)
        .await?;
    if rows.len() != moves.len() {
        return Err(Error::validation(
            "Cannot read all invoices in this selection.",
        ));
    }
    let mut out = BTreeMap::new();
    let mut currency = None;
    for i in rows.indices() {
        let company_currency = rows
            .i64(i, "company_currency_id")?
            .ok_or_else(|| Error::validation("An invoice company has no currency."))?;
        if currency
            .replace(company_currency)
            .is_some_and(|c| c != company_currency)
        {
            return Err(Error::validation(
                "Select companies with the same currency to total monetary columns.",
            ));
        }
        let id = rows
            .i64(i, "id")?
            .ok_or_else(|| Error::invariant("An invoice has no ID."))?;
        let move_type = rows
            .str(i, "move_type")?
            .ok_or_else(|| Error::invariant("An invoice has no type."))?;
        out.insert(id, erp_addon_account::invoice::direction_sign(move_type));
    }
    Ok(out)
}

/// Company-currency totals of every move in `moves`. Untaxed and tax are the sums of the posted
/// product and tax journal items' balances, signed as the invoice reads; the total adds the exchange
/// item of taxes at a rate of their own. The residual is the sum
/// of the company residual of each posted `payment_term` item, the lines the ledger's receivable
/// and the follow-up read as due: zero when the item is fully reconciled
/// (`full_reconcile_id` set), else `COALESCE(open_item.amount_residual, balance)`, the rule of
/// `account.followup` and `journal/dashboard/installments`. A move with no posted items has zero
/// totals.
async fn move_totals(
    env: &Env,
    tx: &mut Transaction,
    moves: &[i64],
    residual: bool,
) -> Result<BTreeMap<i64, Totals>> {
    let mut out: BTreeMap<i64, Totals> = moves.iter().map(|m| (*m, Totals::default())).collect();
    if moves.is_empty() {
        return Ok(out);
    }
    let signs = move_signs(env, tx, moves).await?;
    let items = env
        .records("account.move.line")?
        ._read_group(
            tx,
            ReadGroup::new(Domain::from_json(&json!([
                ["move_id", "in", moves],
                ["parent_state", "=", "posted"],
                ["display_type", "in", ["product", "tax", "tax_exchange"]]
            ]))?)
            .groupby(["move_id", "display_type"])
            .aggregates(["balance:sum"]),
        )
        .await?;
    for row in items.rows() {
        let [move_id, display, balance] = row.as_slice() else {
            return Err(Error::invariant("unexpected journal item grouping"));
        };
        let move_id = record_id(move_id)?;
        let sign = *signs
            .get(&move_id)
            .ok_or_else(|| Error::invariant(format!("move {move_id} has no sign")))?;
        let signed = sign * amount(balance)?;
        let total = out
            .get_mut(&move_id)
            .ok_or_else(|| Error::invariant(format!("move {move_id} was not requested")))?;
        match display {
            GroupValue::Str(kind) if kind.as_ref() == "product" => {
                total.untaxed = checked(total.untaxed, signed)?;
            }
            GroupValue::Str(kind) if kind.as_ref() == "tax" => {
                total.tax = checked(total.tax, signed)?;
            }
            GroupValue::Str(kind) if kind.as_ref() == "tax_exchange" => {
                total.exchange = checked(total.exchange, signed)?;
            }
            other => return Err(Error::invariant(format!("a display type is {other:?}"))),
        }
    }
    if !residual {
        return Ok(out);
    }
    let lines = env
        .records("account.move.line")?
        .search(
            tx,
            &Domain::from_json(&json!([
                ["move_id", "in", moves],
                ["parent_state", "=", "posted"],
                ["display_type", "=", "payment_term"]
            ]))?,
        )
        .await?
        .read_rows(
            tx,
            &["id", "move_id", "balance", "full_reconcile_id"],
            Load::Raw,
        )
        .await?;
    let open = env
        .records("account.open.item")?
        ._read_group(
            tx,
            ReadGroup::new(Domain::from_json(&json!([[
                "line_id.move_id",
                "in",
                moves
            ]]))?)
            .groupby(["line_id"])
            .aggregates(["amount_residual:sum"]),
        )
        .await?;
    let mut open_residual = BTreeMap::new();
    for row in open.rows() {
        let [line, residual] = row.as_slice() else {
            return Err(Error::invariant("unexpected open item grouping"));
        };
        open_residual.insert(record_id(line)?, amount(residual)?);
    }
    for row in lines.iter().map(Value::Row) {
        let line = int_field(&row, "id")?;
        let move_id = int_field(&row, "move_id")?;
        let settled = match row.dict().map(|d| d.get("full_reconcile_id")) {
            Some(Ok(Value::False)) => false,
            Some(Ok(Value::Int(_))) => true,
            _ => {
                return Err(Error::internal(
                    "a journal item has no reconciliation field.",
                ));
            }
        };
        let residual = if settled {
            Decimal::ZERO
        } else if let Some(residual) = open_residual.get(&line) {
            *residual
        } else {
            decimal_field(&row, "balance")?
        };
        let total = out
            .get_mut(&move_id)
            .ok_or_else(|| Error::invariant(format!("move {move_id} was not requested")))?;
        total.residual = checked(total.residual, residual)?;
    }
    // The header `amount_residual` is the absolute remaining amount (`reconcile/apply.rs`), so
    // the residual is the absolute value of each move's sum, whatever the move type.
    for total in out.values_mut() {
        total.residual = total.residual.abs();
    }
    Ok(out)
}

// Only the posted invoice pivot and graph are covered by htap_invoice_groups.
// Leave other account.move groupings and custom filters on the ordinary route.
fn covered(args: &FormattedReadGroupingSets) -> bool {
    let DomainKind::And(terms) = args.domain.kind() else {
        return false;
    };
    if terms.len() != 2 {
        return false;
    }
    let mut posted = false;
    let mut invoices = false;
    for term in terms {
        let DomainKind::Condition(c) = term.kind() else {
            return false;
        };
        match (c.field_expr(), c.operator(), c.value()) {
            ("state", Operator::Eq, Operand::Str(state)) => posted = state == "posted",
            ("move_type", Operator::In, Operand::List(types)) => {
                invoices = !types.is_empty() && types.iter().all(|t| {
                    matches!(t, Operand::Str(name) if erp_addon_account::invoice::is_invoice(name))
                });
            }
            _ => return false,
        }
    }
    posted
        && invoices
        && args
            .grouping_sets
            .iter()
            .flatten()
            .all(|column| matches!(column.as_str(), "move_type" | "partner_id"))
        && args.aggregates.iter().all(|measure| {
            matches!(
                measure.as_str(),
                "amount_untaxed:sum"
                    | "amount_tax:sum"
                    | "amount_total:sum"
                    | "amount_residual:sum"
                    | "__count"
            )
        })
}

/// Whether the company-currency override applies to the request. It needs two top-level AND
/// terms: `state = posted` (every selected document is posted) and a `move_type` restriction to
/// invoice types only (`in` a list of invoice types, or `=` one of them). Posted entries and
/// payments have no product, tax or payment-term items, so they stay on the shipped read. Any
/// other request (a draft pivot, a missing or wider `move_type`) is returned untouched, with no
/// extra reads and no projection use, which the HTAP route pins. Extra filters are allowed.
fn company_scope(args: &FormattedReadGroupingSets) -> bool {
    let DomainKind::And(terms) = args.domain.kind() else {
        return false;
    };
    let mut posted = false;
    let mut invoices = false;
    for term in terms {
        let DomainKind::Condition(c) = term.kind() else {
            continue;
        };
        match (c.field_expr(), c.operator(), c.value()) {
            ("state", Operator::Eq, Operand::Str(state)) if state == "posted" => posted = true,
            ("move_type", Operator::Eq, Operand::Str(name)) => {
                invoices |= erp_addon_account::invoice::is_invoice(name);
            }
            ("move_type", Operator::In, Operand::List(types)) => {
                invoices |= !types.is_empty()
                    && types.iter().all(|t| {
                        matches!(t, Operand::Str(name) if erp_addon_account::invoice::is_invoice(name))
                    });
            }
            _ => {}
        }
    }
    posted && invoices
}

#[methods(Invoice, addon = "account_reporting")]
impl Invoice {
    #[method(override)]
    async fn formatted_read_grouping_sets(
        this: &RecordSet<Invoice>,
        tx: &mut Transaction,
        args: FormattedReadGroupingSets,
        sup: Super,
    ) -> Result<Vec<Vec<Value>>> {
        // Routing stays as shipped: a covered request reads the projection whatever it asks for.
        // Only the company-currency override depends on the monetary aggregates and the scope.
        let monetary = args
            .aggregates
            .iter()
            .any(|m| MONETARY.contains(&m.as_str()));
        let company = company_scope(&args)
            && (monetary
                || args.order.as_deref().is_some_and(|order| {
                    order.split(',').any(|part| amount_order(part).is_some())
                }));
        if covered(&args) {
            return erp_addon_reporting::storage::read(this.env(), tx, async |tx| {
                if company {
                    company_sets(this.env(), tx, &args, sup, this).await
                } else {
                    sup.call(tx, this.as_records(), (args,)).await
                }
            })
            .await;
        }
        if company {
            return company_sets(this.env(), tx, &args, sup, this).await;
        }
        sup.call(tx, this.as_records(), (args,)).await
    }
}

/// Only the leading amount terms need a second sort. The ORM validates all terms,
/// including direction and NULL positioning. A computed monetary value is never NULL.
fn amount_order(part: &str) -> Option<(usize, bool)> {
    let mut words = part.split_whitespace();
    let name = words.next()?;
    let index = MONETARY.iter().position(|m| *m == name)?;
    Some((
        index,
        words.next().is_some_and(|d| d.eq_ignore_ascii_case("desc")),
    ))
}

async fn company_sets(
    env: &Env,
    tx: &mut Transaction,
    args: &FormattedReadGroupingSets,
    sup: Super<(FormattedReadGroupingSets,), Vec<Vec<Value>>>,
    this: &RecordSet<Invoice>,
) -> Result<Vec<Vec<Value>>> {
    let mut widened = args.clone();
    let requested_ids = args
        .aggregates
        .iter()
        .any(|a| matches!(a.as_str(), MOVE_IDS | "id:recordset"));
    if !requested_ids {
        widened.aggregates.push(MOVE_IDS.to_owned());
    }
    let mut order = Vec::new();
    if let Some(spec) = &args.order {
        let mut terms: Vec<_> = spec.split(',').collect();
        for (i, part) in terms.iter().enumerate() {
            if let Some(key) = amount_order(part) {
                if i != order.len() {
                    return Err(Error::validation(
                        "Order by invoice amounts before other columns.",
                    ));
                }
                order.push(key);
            }
        }
        if !order.is_empty() {
            // Put native tie-breakers first in SQL. Stable sorting on the converted sums
            // below then preserves their order even when the original sums were different.
            terms.rotate_left(order.len());
            widened.order = Some(terms.join(","));
        }
    }
    let mut sets = sup.call(tx, this.as_records(), (widened,)).await?;
    if sets.len() != args.grouping_sets.len() {
        return Err(Error::invariant(
            "the grouped read returned another number of grouping sets",
        ));
    }
    let mut moves = BTreeSet::new();
    for row in sets.iter().flatten() {
        for id in move_ids(row)? {
            moves.insert(id?);
        }
    }
    let moves: Vec<i64> = moves.into_iter().collect();
    let residual = args.aggregates.iter().any(|m| m == "amount_residual:sum")
        || order
            .iter()
            .any(|(i, _)| MONETARY[*i] == "amount_residual:sum");
    let totals = move_totals(env, tx, &moves, residual).await?;
    for rows in &mut sets {
        let mut ordered = Vec::new();
        for row in rows.iter_mut() {
            let mut sum = Totals::default();
            for id in move_ids(row)? {
                let total = totals
                    .get(&id?)
                    .ok_or_else(|| Error::invariant("An invoice has no totals."))?;
                sum.add(*total)?;
            }
            let Value::Map(map) = &mut *row else {
                return Err(Error::invariant("a grouped row is not a dictionary"));
            };
            let map = Arc::make_mut(map);
            if !requested_ids {
                map.shift_remove(MOVE_IDS);
            }
            let cells = sum.cells()?;
            for (name, value) in MONETARY.iter().zip(cells) {
                if args.aggregates.iter().any(|a| a == name) {
                    map.insert((*name).to_owned(), Value::Decimal(value));
                }
            }
            if !order.is_empty() {
                ordered.push((cells, row.clone()));
            }
        }
        if !order.is_empty() {
            for &(index, descending) in order.iter().rev() {
                ordered.sort_by(|(a, _), (b, _)| {
                    let cmp = a[index].cmp(&b[index]);
                    if descending { cmp.reverse() } else { cmp }
                });
            }
            *rows = ordered.into_iter().map(|(_, row)| row).collect();
        }
    }
    Ok(sets)
}
