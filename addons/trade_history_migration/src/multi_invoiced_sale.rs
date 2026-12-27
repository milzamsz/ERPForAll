// SPDX-License-Identifier: MIT OR Apache-2.0
//! A partially delivered sale keeps its one original done transfer and every posted
//! customer invoice. Each original delivery move and invoice item is attributed exactly once.
//! Nothing is posted, moved or journalled: the verified origin links are the only writes.

use super::originals::{OriginalIds, alias, exact_ids};
use super::{integer, text};
use erp_sdk::prelude::*;
use erp_sdk::{Operation, Value, ValueMap};
use std::collections::{BTreeMap, BTreeSet};

const DELIVERY_SQL: &str = include_str!("multi_delivery.sql");
const INVOICE_SQL: &str = include_str!("multi_invoice.sql");

fn positive(text: &str, field: &str) -> Result<Decimal> {
    Decimal::from_str_exact(text)
        .ok()
        .filter(|value| *value > Decimal::ZERO)
        .ok_or_else(|| Error::validation(format!("Expected a positive exact decimal for {field}.")))
}

fn nonnegative(text: &str, field: &str) -> Result<Decimal> {
    Decimal::from_str_exact(text)
        .ok()
        .filter(|value| *value >= Decimal::ZERO)
        .ok_or_else(|| {
            Error::validation(format!("Expected a nonnegative exact decimal for {field}."))
        })
}

fn entries<'a>(data: &'a ValueMap, field: &str) -> Result<Vec<&'a ValueMap>> {
    let Some(Value::List(items)) = data.get(field) else {
        return Err(Error::validation(format!(
            "Historical sale requires the {field} list."
        )));
    };
    items
        .iter()
        .map(|item| match item {
            Value::Map(map) => Ok(&**map),
            _ => Err(Error::validation(format!(
                "Every {field} entry must be an object."
            ))),
        })
        .collect()
}

fn qualified(entry: &ValueMap) -> Result<String> {
    Ok(alias(text(entry, "external_id")?)?.to_owned())
}

fn target(entry: &ValueMap, field: &str) -> Result<i64> {
    match entry.get(field) {
        Some(Value::Int(id)) if *id > 0 => Ok(*id),
        _ => Err(Error::validation(format!(
            "Historical sale requires a positive {field}."
        ))),
    }
}

/// Resolve one import identity and require it to match the verified target in the evidence.
fn resolve(ids: &OriginalIds, entry: &ValueMap, model: &str, field: &str) -> Result<i64> {
    let id = ids.get(model, &qualified(entry)?)?;
    if target(entry, field)? != id {
        return Err(Error::validation(format!(
            "An original {model} identity differs from its verified target."
        )));
    }
    Ok(id)
}

struct InvoiceItem {
    id: i64,
    invoice: i64,
    quantity: Decimal,
}

struct Line {
    sale: i64,
    policy: Option<String>,
    ordered: Decimal,
    delivered: Decimal,
    invoiced: Decimal,
    moves: Vec<(i64, Decimal)>,
    items: Vec<InvoiceItem>,
}

struct Plan {
    transfer: i64,
    invoices: Vec<(i64, Date)>,
    lines: Vec<Line>,
}

/// Parse the complete evidence and resolve every identity together through one lookup.
async fn plan(tx: &mut Transaction, data: &ValueMap, open: bool) -> Result<Plan> {
    let transfers = entries(data, "transfers")?;
    let [transfer] = transfers.as_slice() else {
        return Err(Error::validation(
            "A historical sale restores exactly one original delivery transfer.",
        ));
    };
    let invoices = entries(data, "invoices")?;
    if open && invoices.is_empty() {
        return Err(Error::validation(
            "An open sale requires at least one original posted invoice.",
        ));
    }
    if !open && invoices.len() < 2 {
        return Err(Error::validation(
            "A closed sale restores at least two original posted invoices.",
        ));
    }
    let raw_lines = entries(data, "lines")?;
    if raw_lines.is_empty() {
        return Err(Error::validation(
            "A historical sale requires at least one line.",
        ));
    }

    let mut names = vec![qualified(transfer)?];
    for invoice in &invoices {
        names.push(qualified(invoice)?);
    }
    for line in &raw_lines {
        names.push(qualified(line)?);
        for mv in entries(line, "moves")? {
            names.push(qualified(mv)?);
        }
        for item in entries(line, "invoice_items")? {
            names.push(qualified(item)?);
        }
    }
    let ids = OriginalIds::load(tx, &names).await?;

    let mut invoice_rows = Vec::with_capacity(invoices.len());
    for invoice in &invoices {
        let id = resolve(&ids, invoice, "account.move", "move_id")?;
        let date = text(invoice, "invoice_date")?;
        let date = Date::parse_odoo(date)
            .filter(|d| d.to_string() == date && *d <= Date::today())
            .ok_or_else(|| {
                Error::validation("Expected each original invoice date in YYYY-MM-DD format.")
            })?;
        invoice_rows.push((id, date));
    }

    let mut lines = Vec::with_capacity(raw_lines.len());
    for raw in &raw_lines {
        let mut moves = Vec::new();
        for mv in entries(raw, "moves")? {
            let id = resolve(&ids, mv, "stock.move", "move_id")?;
            moves.push((
                id,
                positive(text(mv, "quantity")?, "delivery move quantity")?,
            ));
        }
        let mut items = Vec::new();
        for item in entries(raw, "invoice_items")? {
            // Only invoice headers named in the evidence were loaded above.
            let parent = alias(text(item, "invoice_external_id")?)?;
            items.push(InvoiceItem {
                id: resolve(&ids, item, "account.move.line", "item_id")?,
                invoice: ids.get("account.move", parent)?,
                quantity: positive(text(item, "quantity")?, "invoice item quantity")?,
            });
        }
        let policy = if open {
            match raw.get("invoice_policy") {
                Some(Value::Str(policy)) if matches!(policy.as_ref(), "order" | "delivery") => {
                    Some(policy.to_string())
                }
                _ => return Err(super::goods_refusal()),
            }
        } else {
            None
        };
        lines.push(Line {
            policy,
            sale: resolve(&ids, raw, "sale.order.line", "sale_line_id")?,
            ordered: positive(text(raw, "ordered")?, "ordered quantity")?,
            delivered: nonnegative(text(raw, "delivered")?, "delivered quantity")?,
            invoiced: nonnegative(text(raw, "invoiced")?, "invoiced quantity")?,
            moves,
            items,
        });
    }
    Ok(Plan {
        transfer: resolve(&ids, transfer, "stock.picking", "picking_id")?,
        invoices: invoice_rows,
        lines,
    })
}

/// Reject partial, duplicated or inconsistent attribution before any record is touched.
fn check_shape(plan: &Plan, open: bool) -> Result<()> {
    let periods: BTreeSet<String> = plan
        .invoices
        .iter()
        .map(|(_, date)| date.to_string()[..7].to_owned())
        .collect();
    if !open && periods.len() < 2 {
        return Err(Error::validation(
            "The original invoices must fall in at least two accounting periods.",
        ));
    }
    let mut sales = BTreeSet::new();
    let mut moves = BTreeSet::new();
    let mut items = BTreeSet::new();
    let mut invoices = BTreeSet::new();
    for (id, _) in &plan.invoices {
        if !invoices.insert(*id) {
            return Err(Error::validation(
                "An original invoice may be listed only once.",
            ));
        }
    }
    let mut covered = BTreeSet::new();
    let mut shipped = false;
    let mut outstanding = false;
    for line in &plan.lines {
        if !sales.insert(line.sale) {
            return Err(Error::validation("A sale line is listed twice."));
        }
        if open && (line.delivered.is_zero() || line.delivered != line.invoiced) {
            return Err(Error::validation(
                "Each line of an open sale must have the same positive delivered and invoiced quantity.",
            ));
        }
        if line.delivered > line.ordered || line.invoiced > line.ordered {
            return Err(Error::validation(
                "A line's delivered or invoiced quantity exceeds its ordered quantity.",
            ));
        }
        if line.moves.len() > 1 {
            return Err(Error::validation(
                "A sales line can hold only one original delivery move.",
            ));
        }
        if line.items.is_empty() {
            return Err(Error::validation(
                "Every line requires its posted invoice items.",
            ));
        }
        let delivered = line.moves.first().map_or(Decimal::ZERO, |(_, qty)| *qty);
        if delivered != line.delivered {
            return Err(Error::validation(
                "A line's delivery moves do not total its delivered quantity.",
            ));
        }
        let invoiced = line.items.iter().try_fold(Decimal::ZERO, |total, item| {
            total.checked_add(item.quantity).ok_or_else(|| {
                Error::validation("The invoiced quantity exceeds the decimal range.")
            })
        })?;
        if invoiced != line.invoiced {
            return Err(Error::validation(
                "A line's invoice items do not total its invoiced quantity.",
            ));
        }
        for (id, _) in &line.moves {
            if !moves.insert(*id) {
                return Err(Error::validation(
                    "An original delivery move may be attributed only once.",
                ));
            }
        }
        for item in &line.items {
            covered.insert(item.invoice);
            if !items.insert(item.id) {
                return Err(Error::validation(
                    "An original invoice item may be attributed only once.",
                ));
            }
        }
        // Different lines may use different units. Do not sum across them.
        shipped |= line.delivered > Decimal::ZERO;
        outstanding |= line.delivered < line.ordered;
    }
    if covered != invoices {
        return Err(Error::validation(
            "Every original invoice needs at least one attributed item.",
        ));
    }
    if !shipped || !outstanding {
        return Err(Error::validation(
            "Only a partially delivered order can be restored here.",
        ));
    }
    Ok(())
}

/// Compare the ordered, recomputed delivered and invoiced quantities of every line with the evidence.
async fn check_quantities(tx: &mut Transaction, lines: &Records, plan: &Plan) -> Result<()> {
    let expected: BTreeMap<i64, &Line> = plan.lines.iter().map(|l| (l.sale, l)).collect();
    let ordered = lines.cells(tx, "product_uom_qty").await?;
    let delivered = lines.cells(tx, "qty_delivered").await?;
    let invoiced = lines.cells(tx, "qty_invoiced").await?;
    for (((id, ordered), delivered), invoiced) in lines
        .ids()
        .into_iter()
        .zip(ordered)
        .zip(delivered)
        .zip(invoiced)
    {
        let line = expected[&id];
        if ordered != Cell::Decimal(line.ordered)
            || delivered != Cell::Decimal(line.delivered)
            || invoiced != Cell::Decimal(line.invoiced)
        {
            return Err(Error::validation(
                "Ordered, delivered or invoiced quantities differ from the evidence.",
            ));
        }
    }
    Ok(())
}

/// Attribute the complete original delivery and invoice set without confirming or reserving again.
pub(super) async fn adopt(
    tx: &mut Transaction,
    order: &Records,
    lines: &Records,
    data: &ValueMap,
) -> Result<i64> {
    let source_state = text(data, "state")?;
    let open = source_state == "sale";
    let plan = plan(tx, data, open).await?;
    check_shape(&plan, open)?;
    let env = order.env();
    if order.spec().field("delivery_count").is_none() {
        return Err(Error::validation(
            "Install Sales Inventory before restoring an order with stock-based fulfillment.",
        ));
    }
    let company = integer(data, "company_id")?;
    let digest = text(data, "digest")?;
    let key = text(data, "external_id")?;
    let order_id = order.ensure_one()?.int()?;

    // Every record the verification reads or writes is access-checked and locked before the raw
    // validation queries run, so they observe a stable set.
    let sales: Vec<i64> = plan.lines.iter().map(|l| l.sale).collect();
    exact_ids(lines, sales.iter().copied())?;
    lines.check_access(tx, Operation::Write).await?;
    lines.lock_for_update(tx, false).await?;
    if open {
        let policies: BTreeMap<_, _> = lines
            .ids()
            .into_iter()
            .zip(lines.cells(tx, "invoice_policy").await?)
            .collect();
        if plan.lines.iter().any(|l| !matches!(&policies[&l.sale],Cell::Str(current) if Some(current.as_ref())==l.policy.as_deref())) {
            return Err(Error::validation("The staged invoicing policy differs from the original open sale."));
        }
        if order.cell(tx,"invoicing_closed").await?==Cell::Bool(true)
            || !tx.query("SELECT 1 FROM ir_approval_request WHERE target_model='sale.order' AND document_id=$1 LIMIT 1",&[&order_id]).await?.is_empty(){
            return Err(Error::validation("An open sale needs open invoicing and no local approval history."));
        }
    }
    let picking = env.records("stock.picking")?.browse([plan.transfer])?;
    picking.check_access(tx, Operation::Write).await?;
    picking.lock_for_update(tx, false).await?;
    let picking_moves = picking.related(tx, "move_ids").await?;
    let moves: Vec<(i64, i64, Decimal)> = plan
        .lines
        .iter()
        .flat_map(|l| l.moves.iter().map(move |(m, q)| (l.sale, *m, *q)))
        .collect();
    exact_ids(&picking_moves, moves.iter().map(|(_, m, _)| *m))?;
    picking_moves.check_access(tx, Operation::Write).await?;
    picking_moves.lock_for_update(tx, false).await?;

    let items: Vec<(&InvoiceItem, i64)> = plan
        .lines
        .iter()
        .flat_map(|line| line.items.iter().map(move |item| (item, line.sale)))
        .collect();
    let item_ids: Vec<i64> = items.iter().map(|(item, _)| item.id).collect();
    let invoice_ids: Vec<i64> = plan.invoices.iter().map(|(m, _)| *m).collect();
    let invoice_records = env
        .records("account.move")?
        .browse(invoice_ids.iter().copied())?;
    invoice_records.check_access(tx, Operation::Write).await?;
    invoice_records.lock_for_update(tx, false).await?;
    let item_records = env
        .records("account.move.line")?
        .browse(item_ids.iter().copied())?;
    item_records.check_access(tx, Operation::Write).await?;
    item_records.lock_for_update(tx, false).await?;
    tx.flush().await?;
    // Every product line of each attributed invoice must appear in the evidence, and every
    // invoice must carry at least one attributed item.
    let product_lines: i64 = tx
        .query(
            "SELECT COUNT(*) FROM account_move_line WHERE move_id=ANY($1) AND display_type='product'",
            &[&invoice_ids],
        )
        .await?[0]
        .get(0);
    if usize::try_from(product_lines).ok() != Some(items.len()) {
        return Err(Error::validation(
            "The original invoices hold product lines that the evidence does not attribute.",
        ));
    }
    let dates = invoice_records.cells(tx, "invoice_date").await?;
    let expected_dates: BTreeMap<i64, Date> = plan.invoices.iter().copied().collect();
    for (id, date) in invoice_records.ids().into_iter().zip(dates) {
        if date != Cell::Date(expected_dates[&id]) {
            return Err(Error::validation(
                "An original invoice date differs from the evidence.",
            ));
        }
    }

    let move_sales: Vec<i64> = moves.iter().map(|(s, _, _)| *s).collect();
    let move_ids: Vec<i64> = moves.iter().map(|(_, m, _)| *m).collect();
    let move_qty: Vec<String> = moves.iter().map(|(_, _, q)| q.to_string()).collect();
    let verified = tx
        .query(
            DELIVERY_SQL,
            &[
                &order_id,
                &plan.transfer,
                &company,
                &move_sales,
                &move_ids,
                &move_qty,
            ],
        )
        .await?;
    let witnessed: BTreeSet<i64> = verified.iter().map(|row| row.get(0)).collect();
    if verified.len() != moves.len()
        || witnessed != move_sales.iter().copied().collect::<BTreeSet<_>>()
    {
        return Err(Error::validation(
            "The original delivery move, destination, unit or quantity does not match.",
        ));
    }

    let item_sales: Vec<i64> = items.iter().map(|(_, s)| *s).collect();
    let item_qty: Vec<String> = items
        .iter()
        .map(|(item, _)| item.quantity.to_string())
        .collect();
    let parents: Vec<i64> = items.iter().map(|(item, _)| item.invoice).collect();
    let verified_items = tx
        .query(
            INVOICE_SQL,
            &[
                &order_id,
                &item_ids,
                &item_sales,
                &item_qty,
                &parents,
                &open,
            ],
        )
        .await?;
    let witnessed_items: BTreeSet<i64> = verified_items.iter().map(|row| row.get(0)).collect();
    if witnessed_items != item_ids.iter().copied().collect::<BTreeSet<_>>() {
        return Err(Error::validation(
            "An original invoice item differs from its sales line.",
        ));
    }

    // Another outgoing transfer for this order would carry stock this evidence does not attribute.
    let other_transfers = tx
        .query(
            "SELECT 1 FROM stock_picking p JOIN sale_order o ON o.id=$1
             WHERE p.origin=o.name AND p.company_id=$2 AND p.id<>$3 LIMIT 1",
            &[&order_id, &company, &plan.transfer],
        )
        .await?;
    if !other_transfers.is_empty() {
        return Err(Error::validation(
            "Restoring several original transfers for one sale is not supported.",
        ));
    }

    let receipts = env.sudo(true).records("trade.history.receipt")?;
    let existing = receipts
        .search(
            tx,
            &(Domain::field("company_id")?.eq(company)
                & Domain::field("order_model")?.eq("sale.order")
                & Domain::field("name")?.eq(key)),
        )
        .await?;
    let header_links = tx
        .query(
            "SELECT order_id::bigint, picking_id::bigint FROM sale_stock_delivery_link
             WHERE order_id=$1 OR picking_id=$2",
            &[&order_id, &plan.transfer],
        )
        .await?;
    let move_links = tx
        .query(
            "SELECT sale_line_id::bigint, move_id::bigint FROM sale_stock_delivery_move_link
             WHERE sale_line_id=ANY($1) OR move_id=ANY($2)",
            &[&sales, &move_ids],
        )
        .await?;
    let item_links = tx
        .query(
            "SELECT invoice_item_id::bigint, sale_line_id::bigint FROM sale_invoice_item
             WHERE invoice_item_id=ANY($1) OR sale_line_id=ANY($2)",
            &[&item_ids, &sales],
        )
        .await?;
    let expected_move_links: BTreeSet<(i64, i64)> =
        moves.iter().map(|(s, m, _)| (*s, *m)).collect();
    let found_move_links: BTreeSet<(i64, i64)> = move_links
        .iter()
        .map(|r| (r.get::<_, i64>(0), r.get::<_, i64>(1)))
        .collect();
    let expected_item_links: BTreeSet<(i64, i64)> =
        items.iter().map(|(item, sale)| (item.id, *sale)).collect();
    let found_item_links: BTreeSet<(i64, i64)> = item_links
        .iter()
        .map(|r| (r.get::<_, i64>(0), r.get::<_, i64>(1)))
        .collect();
    let header_linked = header_links.len() == 1
        && (
            header_links[0].get::<_, i64>(0),
            header_links[0].get::<_, i64>(1),
        ) == (order_id, plan.transfer);

    if !existing.is_empty() {
        if existing.cell(tx, "order_record_id").await? != Cell::Id(order_id)
            || existing.cell(tx, "source_digest").await? != Cell::Str(digest.into())
            || existing.cell(tx, "source_state").await? != Cell::Str(source_state.into())
            || existing.cell(tx, "invoice_id").await? != Cell::Null
            || order.cell(tx, "state").await? != Cell::Str("sale".into())
            || order.cell(tx, "locked").await? != Cell::Bool(!open)
            || found_move_links != expected_move_links
            || found_item_links != expected_item_links
            || !header_linked
        {
            return Err(Error::validation(
                "The restored sale, its delivery or invoice links have changed.",
            ));
        }
        check_quantities(tx, lines, &plan).await?;
        return existing.ensure_one()?.int();
    }
    if !header_links.is_empty() || !move_links.is_empty() || !item_links.is_empty() {
        return Err(Error::validation(
            "The original transfer or invoice items are already assigned to another sale.",
        ));
    }
    for field in ["picking_ids", "invoice_ids"] {
        if order.spec().field(field).is_some() && !order.related(tx, field).await?.is_empty() {
            return Err(Error::validation(
                "This draft already has downstream documents.",
            ));
        }
    }
    if order.cell(tx, "state").await? != Cell::Str("draft".into())
        || order.cell(tx, "locked").await? == Cell::Bool(true)
    {
        return Err(Error::validation(
            "Expected an unused draft sale with no downstream documents.",
        ));
    }
    for field in ["qty_delivered", "qty_invoiced"] {
        if lines
            .cells(tx, field)
            .await?
            .iter()
            .any(|q| *q != Cell::Decimal(Decimal::ZERO))
        {
            return Err(Error::validation(
                "A staged sale must not have delivered or invoiced quantities.",
            ));
        }
    }

    // Only this authenticated cutover operation may restore the source state. The links below
    // are written through Sales' own association models, never onto posted accounting records.
    order
        .write_base(
            tx,
            RawVals::new()
                .set_cell("state", Cell::Str("sale".into()))
                .set_cell("locked", Cell::Bool(!open)),
        )
        .await?;
    let internal = env.sudo(true);
    internal
        .records("sale.stock.delivery.link")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("order_id", Cell::Id(order_id))
                    .set_cell("picking_id", Cell::Id(plan.transfer)),
            ],
        )
        .await?;
    internal
        .records("sale.stock.delivery.move.link")?
        .create(
            tx,
            moves
                .iter()
                .map(|(sale, mv, _)| {
                    RawVals::new()
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("sale_line_id", Cell::Id(*sale))
                        .set_cell("move_id", Cell::Id(*mv))
                })
                .collect(),
        )
        .await?;
    internal
        .records("sale.invoice.item")?
        .create(
            tx,
            items
                .iter()
                .map(|(item, sale)| {
                    RawVals::new()
                        .set_cell("invoice_item_id", Cell::Id(item.id))
                        .set_cell("sale_line_id", Cell::Id(*sale))
                })
                .collect(),
        )
        .await?;
    lines
        .browse(move_sales)?
        .write_base(
            tx,
            RawVals::new().set_cell("qty_delivered_method", Cell::Str("stock_move".into())),
        )
        .await?;
    tx.flush().await?;
    tx.invalidate_records(
        lines,
        Some(&[
            "qty_delivered",
            "qty_invoiced",
            "qty_to_invoice",
            "invoice_status",
        ]),
    )
    .await?;
    // These inverse fields read the association tables, not columns on the
    // original documents. Discard any values cached before linking.
    tx.invalidate_records(&item_records, Some(&["sale_line_id", "sale_bundle_slot"]))
        .await?;
    tx.invalidate_records(&invoice_records, Some(&["sale_order_count"]))
        .await?;
    tx.invalidate_records(&picking, Some(&["sale_order_id", "sale_order_count"]))
        .await?;
    tx.invalidate_records(
        order,
        Some(&[
            "direct_delivery_id",
            "delivery_count",
            "invoice_count",
            "delivery_missing",
        ]),
    )
    .await?;
    check_quantities(tx, lines, &plan).await?;

    let receipt = receipts
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(key.into()))
                    .set_cell("source_digest", Cell::Str(digest.into()))
                    .set_cell("order_model", Cell::Str("sale.order".into()))
                    .set_cell("order_record_id", Cell::Id(order_id))
                    .set_cell("source_state", Cell::Str(source_state.into()))
                    .set_cell("company_id", Cell::Id(company)),
            ],
        )
        .await?;
    receipt.ensure_one()?.int()
}
