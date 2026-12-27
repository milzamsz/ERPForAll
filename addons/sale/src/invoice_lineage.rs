// SPDX-License-Identifier: MIT OR Apache-2.0
//! One commercial source per customer invoice item. Accounting owns every document state.

use std::collections::{BTreeMap, BTreeSet};

use erp_addon_account::invoice::advance::AdvanceItems;
use erp_addon_account::moves::{AccountMove, AccountMoveLine, INVOICED_UNITS_SQL};
use erp_addon_account::tax::{AccountTax, used_by};
use erp_sdk::BigInt;
use erp_sdk::prelude::*;
use erp_sdk::{FieldOp, Operation};

use crate::{SaleOrder, SaleOrderLine};

#[model(name="sale.invoice.item", description="Sales Invoice Line Link", rec_name="sale_line_id",
    company_access = parent(edge = "sale_line_id"),
    constraints=[("_invoice_item", "UNIQUE (invoice_item_id)", "An invoice item has only one sales order line.")])]
struct InvoiceItemLink {
    /// Catalog slot captured with the source of a component invoice item.
    #[field(bigint, copy = false)]
    bundle_slot: Option<BigInt>,
    /// Exact generated invoice installment. A reversal inherits the same commercial terms.
    #[field(float, digits = "Product Price", copy = false)]
    bundle_price: Decimal,
    #[field(float, digits = "Product Unit", copy = false)]
    bundle_quantity: Decimal,
    #[field(
        many2one,
        comodel = "sale.order.line",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    sale_line_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "account.move.line",
        required = true,
        ondelete = "restrict"
    )]
    invoice_item_id: Option<RecId>,
}

#[extend(AccountMoveLine, addon = "sale")]
struct SalesInvoiceItem {
    /// Immutable source package slot on an allocated invoice item.
    #[field(
        bigint,
        compute = "_compute_sale_line",
        inverse = "_inverse_sale_bundle_slot",
        compute_sudo = false,
        copy = false,
        groups = "sales_team.group_sale_salesman,account.group_account_user",
        string = "Sales package slot"
    )]
    sale_bundle_slot: Option<BigInt>,

    /// Sales owns the association. Accounting stores no additional columns.
    #[field(
        many2one,
        comodel = "sale.order.line",
        compute = "_compute_sale_line",
        inverse = "_inverse_sale_line",
        compute_sudo = false,
        copy = false,
        groups = "sales_team.group_sale_salesman,account.group_account_user",
        string = "Sales Order Line"
    )]
    sale_line_id: Option<RecId>,
}

#[extend(AccountMove, addon = "sale")]
struct SalesInvoiceHeader {}

#[extend(AccountTax, addon = "sale")]
struct OrderTax {}

#[methods(AccountTax, addon = "sale")]
impl OrderTax {
    /// The tax of an order line is in use before anything is invoiced.
    #[method(override)]
    async fn _is_used(
        this: &RecordSet<AccountTax>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<Vec<bool>> {
        let taxes = this.as_records();
        let used: Vec<bool> = sup.call(tx, taxes, ()).await?;
        let ordered = used_by(
            taxes,
            tx,
            "EXISTS (SELECT 1 FROM account_tax_sale_order_line_rel r WHERE r.account_tax_id=t.id)",
        )
        .await?;
        Ok(used.into_iter().zip(ordered).map(|(a, b)| a || b).collect())
    }
}

const INCOMPATIBLE: &str = "A sales invoice line must match the confirmed order's billing partner, company and currency. Product items require the same product and unit. Sections and notes require the same layout type.";

fn decode(err: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading the sales invoice association failed.").with_source(err)
}

async fn authorize_sources(tx: &mut Transaction, records: &Records, initial: bool) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    // Accounting may attach a new item to a readable, confirmed sales line.
    // Moving or dropping an existing association still requires Sales write access.
    let op = if initial
        && (records.env().su()
            || tx
                .has_group(records.env(), "account.group_account_user")
                .await?)
    {
        Operation::Read
    } else {
        Operation::Write
    };
    records.check_access(tx, op).await?;
    readable_fields(
        tx,
        records,
        &["order_id", "product_id", "product_uom_id", "display_type"],
    )
    .await?;
    let orders = records.related(tx, "order_id").await?;
    orders.check_access(tx, Operation::Read).await?;
    readable_fields(
        tx,
        &orders,
        &["state", "partner_invoice_id", "company_id", "currency_id"],
    )
    .await?;
    Ok(())
}

pub(super) async fn readable_fields(
    tx: &mut Transaction,
    records: &Records,
    fields: &[&str],
) -> Result<()> {
    for field in fields {
        if !tx
            .has_field_access(records.env(), records.spec().name, field, FieldOp::Read)
            .await?
        {
            return Err(Error::access(
                "Reading the invoice source requires access to its matching fields.",
            ));
        }
    }
    Ok(())
}

#[methods(AccountMoveLine, addon = "sale")]
impl SalesInvoiceItem {
    #[compute(depends=["move_id"], depends_context=["uid", "allowed_company_ids"])]
    async fn _compute_sale_line(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountMoveLine>,
    ) -> Result<()> {
        let mut sources = BTreeMap::new();
        let mut slots = BTreeMap::new();
        let rows = tx.query(
            "SELECT invoice_item_id::int8, sale_line_id::int8, bundle_slot FROM sale_invoice_item WHERE invoice_item_id=ANY($1)",
            &[&this.ids()],
        ).await?;
        for row in rows {
            let invoice: i64 = row.try_get(0).map_err(decode)?;
            let sale: i64 = row.try_get(1).map_err(decode)?;
            sources.insert(invoice, sale);
            slots.insert(invoice, row.try_get::<_, Option<i64>>(2).map_err(decode)?);
        }
        let orders = this
            .env()
            .records("sale.order.line")?
            .browse(sources.values().copied())?;
        if !orders.is_empty() {
            orders.check_access(tx, Operation::Read).await?;
        }
        for (index, id) in this.rec_ids().iter().enumerate() {
            let source = id
                .as_real()
                .or(id.origin())
                .and_then(|v| sources.get(&v.get()))
                .and_then(|v| RecId::from_real(*v));
            out.set(index, SalesInvoiceItem::SALE_LINE_ID, source)?;
            let slot = id
                .as_real()
                .or(id.origin())
                .and_then(|v| slots.get(&v.get()).copied().flatten())
                .map(BigInt::from_i64);
            out.set(index, SalesInvoiceItem::SALE_BUNDLE_SLOT, slot)?;
        }
        Ok(())
    }

    /// Reconnect the commercial association without altering a posted accounting line.
    #[method]
    async fn _adopt_original_sale_sources(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
        original: BTreeMap<i64, i64>,
    ) -> Result<()> {
        if !this.env().su() {
            return Err(Error::access(
                "Original invoice associations require the migration service.",
            ));
        }
        let items = this.as_records();
        let desired = items
            .ids()
            .into_iter()
            .map(|id| {
                original
                    .get(&id)
                    .copied()
                    .and_then(RecId::from_real)
                    .map(|line| (Some(line), None))
                    .ok_or_else(|| Error::validation("Missing original sales line."))
            })
            .collect::<Result<Vec<_>>>()?;
        if original.len() != desired.len()
            || !tx
                .query(
                    "SELECT 1 FROM sale_invoice_item WHERE invoice_item_id=ANY($1) LIMIT 1",
                    &[&items.ids()],
                )
                .await?
                .is_empty()
        {
            return Err(Error::validation(
                "An original invoice item is ambiguous or already assigned.",
            ));
        }
        assign_sources(tx, items, desired).await?;
        tx.invalidate_records(items, Some(&["sale_line_id", "sale_bundle_slot"]))
            .await
    }

    #[method]
    async fn _inverse_sale_bundle_slot(
        _this: &RecordSet<AccountMoveLine>,
        _tx: &mut Transaction,
    ) -> Result<()> {
        Err(Error::validation(
            "A package invoice item keeps the original sales component.",
        ))
    }

    #[method]
    async fn _inverse_sale_line(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        this.as_records().check_access(tx, Operation::Write).await?;
        let desired = this.mapped(tx, SalesInvoiceItem::SALE_LINE_ID).await?;
        tx.savepoint(async |tx| {
            assign_sources(
                tx,
                this.as_records(),
                desired.into_iter().map(|id| (id, None)).collect(),
            )
            .await
        })
        .await
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        if this.env().context().contains("default_sale_line_id")
            || this.env().context().contains("default_sale_bundle_slot")
            || vals_list.iter().any(|v| {
                v.contains("sale_bundle_slot")
                    && !matches!(v.get("sale_line_id"), Some(Cell::Id(_)))
            })
        {
            return Err(Error::validation(
                "Choose the sales source on the invoice item itself.",
            ));
        }
        if !vals_list.iter().any(|vals| vals.contains("sale_line_id")) {
            return sup.call(tx, this.as_records(), (vals_list,)).await;
        }
        if !tx
            .has_field_access(
                this.env(),
                "account.move.line",
                "sale_line_id",
                FieldOp::Write,
            )
            .await?
        {
            return Err(Error::access(
                "The sales source of an invoice item is restricted.",
            ));
        }
        // Non-stored inverse values can already have been evicted during a nested invoice create.
        // Capture the caller's explicit source just as Accounting does for company account codes.
        let desired = vals_list
            .iter_mut()
            .map(|vals| {
                let source = match vals.remove("sale_line_id") {
                    None | Some(Cell::Null) => None,
                    Some(Cell::Id(id)) if id > 0 => RecId::from_real(id),
                    _ => {
                        return Err(Error::validation(
                            "Choose an existing sales order line as the invoice source.",
                        ));
                    }
                };
                let slot = match vals.remove("sale_bundle_slot") {
                    None | Some(Cell::Null) => None,
                    Some(Cell::BigInt(slot)) if slot.get() > 0 => Some(slot),
                    _ => return Err(Error::validation("Choose a valid sales package slot.")),
                };
                Ok((source, slot))
            })
            .collect::<Result<Vec<_>>>()?;
        tx.savepoint(async |tx| {
            let items: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
            assign_sources(tx, &items, desired).await?;
            tx.invalidate_records(&items, Some(&["sale_line_id", "sale_bundle_slot"]))
                .await?;
            Ok(items)
        })
        .await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("sale_bundle_slot") {
            return Err(Error::validation(
                "A package invoice item keeps the original sales component.",
            ));
        }
        // Check the persisted component allocation after accounting's write, inside
        // the same savepoint. A deferred price recomputation must not leave an
        // incompatible draft behind, even when posting has not happened yet.
        if [
            "price_unit",
            "quantity",
            "discount",
            "tax_ids",
            "product_id",
            "product_uom_id",
        ]
        .iter()
        .any(|field| vals.contains(field))
        {
            let ids = this.ids();
            return tx
                .savepoint(async |tx| {
                    sup.call(tx, this.as_records(), (vals,)).await?;
                    tx.flush().await?;
                    check_links(tx, ids, "l.id").await
                })
                .await;
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        this.as_records()
            .check_access(tx, Operation::Unlink)
            .await?;
        tx.savepoint(async |tx| {
            remove_links(tx, this.as_records(), false).await?;
            sup.call(tx, this.as_records(), ()).await
        })
        .await
    }

    #[constrains(
        "sale_bundle_slot",
        "quantity",
        "price_unit",
        "discount",
        "tax_ids",
        "sale_line_id",
        "product_id",
        "product_uom_id",
        "display_type",
        "move_id"
    )]
    async fn _check_sales_item(
        this: &RecordSet<AccountMoveLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        check_links(tx, this.ids(), "l.id").await
    }
}

#[methods(AccountMove, addon = "sale")]
impl SalesInvoiceHeader {
    #[method(override)]
    async fn _prepare_order_advances(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        reset: bool,
        sup: Super,
    ) -> Result<()> {
        sup.call(tx, this.as_records(), (reset,)).await?;
        crate::downpayment::POLICY
            .check_post(tx, this.as_records(), reset)
            .await
    }

    #[method(override)]
    async fn _order_advance_items(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<AdvanceItems> {
        let mut items: AdvanceItems = sup.call(tx, this.as_records(), ()).await?;
        items.extend(
            crate::downpayment::POLICY
                .items(tx, this.as_records())
                .await?,
        );
        Ok(items)
    }

    #[method(override)]
    async fn unlink(this: &RecordSet<AccountMove>, tx: &mut Transaction, sup: Super) -> Result<()> {
        this.check_access(tx, Operation::Unlink).await?;
        tx.savepoint(async |tx| {
            remove_links(tx, this.as_records(), true).await?;
            sup.call(tx, this.as_records(), ()).await
        })
        .await
    }

    /// Posting refuses an invoice or credit note whose sales order is not confirmed (cancelled or
    /// back in quotation): what it invoices would no longer match an order. The orders are
    /// share-locked, so a cancel of one of them at the same time waits for the posting or fails.
    /// Nothing about the order is named: the poster may not read it.
    #[method(override)]
    #[rpc(effect = write, assistant = offer)]
    async fn action_post(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let moves = this.as_records();
        if !moves.is_empty() {
            moves.check_access(tx, Operation::Write).await?;
            tx.flush().await?;
            let rows = tx
                .query(
                    "SELECT o.state::text FROM sale_order o WHERE o.id IN ( \
                         SELECT s.order_id FROM sale_invoice_item k \
                         JOIN sale_order_line s ON s.id = k.sale_line_id \
                         JOIN account_move_line l ON l.id = k.invoice_item_id \
                         WHERE l.move_id = ANY($1) AND NOT COALESCE(s.is_downpayment,false)) ORDER BY o.id FOR SHARE",
                    &[&moves.ids()],
                )
                .await?;
            for row in rows {
                let state: Option<String> = row.try_get(0).map_err(decode)?;
                if state.as_deref() != Some("sale") {
                    return Err(Error::user(
                        "This invoice comes from a sales order that is cancelled or back in quotation, so it cannot be posted. Confirm the order again, or remove its lines from the invoice.",
                    ));
                }
            }
        }
        check_links(tx, moves.ids(), "m.id").await?;
        validate_package_posting(tx, &moves.ids()).await?;
        sup.call(tx, moves, ()).await
    }

    /// Propagate sales order line links onto reversed customer credit notes / invoices so
    /// `qty_invoiced`, `qty_to_invoice`, and `invoice_status` remain accurate.
    #[method(override)]
    async fn _after_reverse_move(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        source_move_id: i64,
        line_pairs: Value,
        sup: Super,
    ) -> Result<()> {
        sup.call(tx, this.as_records(), (source_move_id, line_pairs.clone()))
            .await?;
        let mut pairs: Vec<(i64, i64)> = Vec::new();
        if let Value::List(entries) = &line_pairs {
            for entry in entries.iter() {
                if let Value::List(pair) = entry
                    && pair.len() == 2
                    && let (Value::Int(src), Value::Int(rev)) = (&pair[0], &pair[1])
                {
                    pairs.push((*src, *rev));
                }
            }
        }
        if pairs.is_empty() {
            return Ok(());
        }
        let src_ids: Vec<i64> = pairs.iter().map(|(s, _)| *s).collect();
        let rows = tx
            .query(
                "SELECT k.invoice_item_id::int8, k.sale_line_id::int8, s.order_id::int8, k.bundle_slot,k.bundle_price,k.bundle_quantity \
                 FROM sale_invoice_item k \
                 JOIN sale_order_line s ON s.id = k.sale_line_id \
                 WHERE k.invoice_item_id = ANY($1::int8[])",
                &[&src_ids],
            )
            .await?;
        if rows.is_empty() {
            return Ok(());
        }
        let rev_by_src: BTreeMap<i64, i64> = pairs.into_iter().collect();
        let mut new_links = Vec::new();
        let mut rev_line_ids = Vec::new();
        let mut sale_line_ids = BTreeSet::new();
        let mut order_ids = BTreeSet::new();
        for row in rows {
            let src_line_id: i64 = row.try_get(0).map_err(decode)?;
            let sale_line_id: i64 = row.try_get(1).map_err(decode)?;
            let order_id: i64 = row.try_get(2).map_err(decode)?;
            if let Some(&rev_line_id) = rev_by_src.get(&src_line_id) {
                let slot = row
                    .try_get::<_, Option<i64>>(3)
                    .map_err(decode)?
                    .map(|slot| Cell::BigInt(BigInt::from_i64(slot)))
                    .unwrap_or(Cell::Null);
                rev_line_ids.push(rev_line_id);
                sale_line_ids.insert(sale_line_id);
                order_ids.insert(order_id);
                let price = row
                    .try_get::<_, Option<Decimal>>(4)
                    .map_err(decode)?
                    .map(Cell::Decimal)
                    .unwrap_or(Cell::Null);
                let qty = row
                    .try_get::<_, Option<Decimal>>(5)
                    .map_err(decode)?
                    .map(Cell::Decimal)
                    .unwrap_or(Cell::Null);
                new_links.push(
                    RawVals::new()
                        .set_cell("bundle_price", price)
                        .set_cell("bundle_quantity", qty)
                        .set_cell("bundle_slot", slot)
                        .set_cell("invoice_item_id", Cell::Id(rev_line_id))
                        .set_cell("sale_line_id", Cell::Id(sale_line_id)),
                );
            }
        }
        if !new_links.is_empty() {
            let links = this.env().sudo(true).records("sale.invoice.item")?;
            links.create(tx, new_links).await?;
            tx.flush().await?;
            check_links(tx, rev_line_ids.clone(), "l.id").await?;
            let items = this
                .env()
                .records("account.move.line")?
                .browse(rev_line_ids)?;
            tx.invalidate_records(&items, Some(&["sale_line_id", "sale_bundle_slot"]))
                .await?;
            tx.invalidate_records(this.as_records(), Some(&["sale_order_count"]))
                .await?;
            let sol = this
                .env()
                .records("sale.order.line")?
                .browse(sale_line_ids)?;
            tx.invalidate_records(
                &sol,
                Some(&["qty_invoiced", "qty_to_invoice", "invoice_status"]),
            )
            .await?;
            let orders = this.env().records("sale.order")?.browse(order_ids)?;
            tx.invalidate_records(&orders, Some(&["invoice_status", "invoice_count"]))
                .await?;
        }
        Ok(())
    }

    #[constrains("partner_id", "currency_id", "company_id", "move_type")]
    async fn _check_sales_items(this: &RecordSet<AccountMove>, tx: &mut Transaction) -> Result<()> {
        check_links(tx, this.ids(), "m.id").await
    }
}

/// Drop the "Sales Orders" count of the invoices of `items` after their links changed.
async fn invalidate_order_count(tx: &mut Transaction, items: &Records) -> Result<()> {
    let invoices = items.related(tx, "move_id").await?;
    tx.invalidate_records(&invoices, Some(&["sale_order_count"]))
        .await
}

async fn remove_links(tx: &mut Transaction, owner: &Records, header: bool) -> Result<()> {
    let sql = if header {
        "SELECT link.id::int8 FROM sale_invoice_item link JOIN account_move_line l ON l.id = link.invoice_item_id WHERE l.move_id=ANY($1)"
    } else {
        "SELECT id::int8 FROM sale_invoice_item WHERE invoice_item_id=ANY($1)"
    };
    let ids = tx
        .query(sql, &[&owner.ids()])
        .await?
        .iter()
        .map(|row| row.try_get::<_, i64>(0).map_err(decode))
        .collect::<Result<Vec<_>>>()?;
    if !ids.is_empty() {
        owner
            .env()
            .sudo(true)
            .records("sale.invoice.item")?
            .browse(ids)?
            .unlink(tx)
            .await?;
        if !header {
            invalidate_order_count(tx, owner).await?;
        }
    }
    Ok(())
}

#[methods(SaleOrderLine, addon = "sale")]
impl SaleOrderLine {
    #[constrains("order_id", "product_id", "product_uom_id", "display_type")]
    async fn _check_invoice_item_identity(
        this: &RecordSet<SaleOrderLine>,
        tx: &mut Transaction,
    ) -> Result<()> {
        check_links(tx, this.ids(), "s.id").await
    }
}

#[methods(SaleOrder, addon = "sale")]
impl SaleOrder {
    #[constrains("company_id", "partner_invoice_id", "currency_id")]
    async fn _check_invoice_billing_identity(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
    ) -> Result<()> {
        // The writable computed address can still be dirty when the constraint runs.
        // The SQL comparison must see the proposed address, not the previous customer.
        let orders = this.as_records();
        let address = orders
            .spec()
            .field_id("partner_invoice_id")
            .ok_or_else(|| Error::programming("Sales invoicing requires an invoice address."))?;
        tx.flush_fields(orders.model_id(), &[address]).await?;
        check_links(tx, this.ids(), "o.id").await
    }
}

async fn assign_sources(
    tx: &mut Transaction,
    items: &Records,
    desired: Vec<(Option<RecId>, Option<BigInt>)>,
) -> Result<()> {
    let mut affected: BTreeSet<RecId> = desired.iter().filter_map(|(id, _)| *id).collect();
    let mut previous = BTreeMap::new();
    let previous_links = tx.query(
        "SELECT id::int8, invoice_item_id::int8, sale_line_id::int8, bundle_slot FROM sale_invoice_item WHERE invoice_item_id=ANY($1)",
        &[&items.ids()],
    ).await?;
    for row in previous_links {
        let link: i64 = row.try_get(0).map_err(decode)?;
        let invoice: i64 = row.try_get(1).map_err(decode)?;
        let sale: i64 = row.try_get(2).map_err(decode)?;
        affected.insert(
            RecId::from_real(sale)
                .ok_or_else(|| Error::invariant("Invalid stored invoice source."))?,
        );
        previous.insert(
            invoice,
            (
                link,
                sale,
                row.try_get::<_, Option<i64>>(3).map_err(decode)?,
            ),
        );
    }
    let sales = items.env().records("sale.order.line")?.browse_ids(affected);
    authorize_sources(tx, &sales, previous.is_empty()).await?;
    sales.lock_for_update(tx, false).await?;
    let target_orders = items
        .env()
        .records("sale.order.line")?
        .browse_ids(desired.iter().filter_map(|(id, _)| *id))
        .related(tx, "order_id")
        .await?;
    if target_orders
        .cells(tx, "state")
        .await?
        .iter()
        .any(|c| !matches!(c, Cell::Str(state) if state.as_ref() == "sale"))
    {
        return Err(Error::validation(
            "Choose a product line from a confirmed sales order.",
        ));
    }
    // Only the validated association is elevated. Invoice and sales operations retain
    // the requesting principal and neither document can be created through this model.
    let links = items.env().sudo(true).records("sale.invoice.item")?;
    let mut allocated = BTreeSet::new();
    for (invoice, (target, slot)) in items.ids().into_iter().zip(desired) {
        let target = target.and_then(RecId::as_real).map(|r| r.get());
        let old = previous.get(&invoice).copied();
        if old.map(|(_, s, _)| s) == target {
            continue;
        }
        if let Some((link, _, previous_slot)) = old {
            if previous_slot.is_some() {
                return Err(Error::validation(
                    "Keep the original sales source on a package component.",
                ));
            }
            links.browse([link])?.unlink(tx).await?;
        }
        if let Some(sale) = target {
            let mut vals = RawVals::new()
                .set_cell("invoice_item_id", Cell::Id(invoice))
                .set_cell("sale_line_id", Cell::Id(sale));
            if let Some(slot) = slot {
                let item = items.browse([invoice])?;
                let (price, qty) = accepted_installment(tx, &item).await?;
                allocated.insert((sale, slot.get()));
                vals = vals
                    .set_cell("bundle_slot", Cell::BigInt(slot))
                    .set_cell("bundle_price", Cell::Decimal(price))
                    .set_cell("bundle_quantity", Cell::Decimal(qty));
            }
            links.create(tx, vec![vals]).await?;
        }
    }
    for (sale, slot) in allocated {
        check_allocation(tx, &sales.browse([sale])?, slot).await?;
    }
    invalidate_order_count(tx, items).await?;
    check_links(tx, items.ids(), "l.id").await
}

/// An account user may post a derived draft without reading the quotation. Lock and validate
/// only the commercial lines referenced by this posting before considering prior posted items.
async fn validate_package_posting(tx: &mut Transaction, moves: &[i64]) -> Result<()> {
    let affected = tx
        .query(
            "SELECT s.id FROM sale_order_line s
          WHERE s.bundle_snapshot IS NOT NULL AND s.id IN (
             SELECT k.sale_line_id FROM sale_invoice_item k
             JOIN account_move_line i ON i.id=k.invoice_item_id WHERE i.move_id=ANY($1))
          ORDER BY s.id FOR UPDATE",
            &[&moves],
        )
        .await?;
    let ids = affected
        .iter()
        .map(|r| r.try_get(0).map_err(decode))
        .collect::<Result<Vec<i64>>>()?;
    if ids.is_empty() {
        return Ok(());
    }
    // A row lock by itself does not advance snapshots in REPEATABLE READ. Two
    // accountants posting competing credits must conflict on a shared MVCC version.
    tx.execute(
        "UPDATE sale_order_line SET write_date=write_date WHERE id=ANY($1)",
        &[&ids],
    )
    .await?;
    let violations = tx.query(
        "WITH exposure AS (
            SELECT s.id, s.product_uom_qty AS ordered, COALESCE((part->>'qty')::numeric,1) AS per,
                   k.bundle_slot, s.bundle_snapshot->>'returns' AS policy,
                   SUM(CASE m.move_type WHEN 'out_refund' THEN -i.quantity ELSE i.quantity END) AS qty,
                   SUM(CASE m.move_type WHEN 'out_refund' THEN -i.price_total ELSE i.price_total END) AS amount
              FROM sale_invoice_item k
              JOIN account_move_line i ON i.id=k.invoice_item_id
              JOIN account_move m ON m.id=i.move_id
              JOIN sale_order_line s ON s.id=k.sale_line_id
              LEFT JOIN LATERAL jsonb_array_elements(s.bundle_snapshot->'parts') part
                     ON (part->>'slot')::bigint=k.bundle_slot
             WHERE k.sale_line_id=ANY($1) AND m.move_type IN ('out_invoice','out_refund')
               AND (m.state='posted' OR m.id=ANY($2))
             GROUP BY s.id,k.bundle_slot,part
         ) SELECT 1 FROM exposure WHERE qty<0 OR qty>ordered*per OR amount<0
         UNION ALL
           SELECT 1 FROM exposure WHERE policy='whole' GROUP BY id
           HAVING MIN(qty/per)<>MAX(qty/per) OR bool_or(MOD(qty,per)<>0)
              OR count(*)<>(SELECT CASE WHEN s.bundle_snapshot->>'mode'='pick'
                         THEN jsonb_array_length(s.bundle_snapshot->'parts') ELSE 1 END
                         FROM sale_order_line s WHERE s.id=exposure.id)
         LIMIT 1", &[&ids,&moves],
    ).await?;
    if !violations.is_empty() {
        return Err(Error::validation(
            "Package invoice and credit quantities must respect the original composition, return policy and remaining invoiced balance.",
        ));
    }
    Ok(())
}

/// The proposed charge of one component line. Accounting cannot change the quantity, price, taxes
/// or discount of the generated installment after the source has been attached. Actual reversals
/// copy the accepted values from the original source link.
async fn accepted_installment(tx: &mut Transaction, item: &Records) -> Result<(Decimal, Decimal)> {
    let num = crate::amounts::number;
    let qty = num(&item.cell(tx, "quantity").await?, "invoice quantity")?;
    let price = num(&item.cell(tx, "price_unit").await?, "invoice unit price")?;
    let discount = num(&item.cell(tx, "discount").await?, "invoice discount")?;
    if qty.is_zero() || !discount.is_zero() {
        return Err(Error::validation(INCOMPATIBLE));
    }
    Ok((price, qty))
}

/// Everything billed for a component must be its share of the package price for that quantity.
/// One quantity can take two lines, so the lines are compared together, once they are linked.
async fn check_allocation(tx: &mut Transaction, source: &Records, slot: i64) -> Result<()> {
    let Some(data) = crate::bundle::snapshot(&source.cell(tx, "bundle_snapshot").await?)? else {
        return Err(Error::validation(INCOMPATIBLE));
    };
    let index = data
        .parts
        .iter()
        .position(|p| p.slot == slot)
        .filter(|_| data.mode == "pick")
        .ok_or_else(|| Error::validation(INCOMPATIBLE))?;
    let num = crate::amounts::number;
    let price = num(&source.cell(tx, "price_unit").await?, "price")?;
    let discount = num(&source.cell(tx, "discount").await?, "discount")?;
    let ordered = num(&source.cell(tx, "product_uom_qty").await?, "quantity")?;
    let share = crate::bundle::unit_prices(&data, price, discount, ordered, data.rounding)?[index];
    tx.flush().await?;
    let (billed, amount) = component_balances(tx, source.int()?, data.rounding)
        .await?
        .remove(&slot)
        .unwrap_or_default();
    let missing =
        crate::bundle::installment_amount(share, billed, amount, Decimal::ZERO, data.rounding)?;
    if !missing.is_zero() {
        return Err(Error::validation(
            "Use the allocated package component price from the sales order.",
        ));
    }
    Ok(())
}

async fn check_links(tx: &mut Transaction, ids: Vec<i64>, owner: &'static str) -> Result<()> {
    // The changed owner is already authorized. Read only an incompatibility bit. Billing never receives the identity of another order.
    // A cancelled invoice or a fully reversed charge records the old address.
    // Never carry the exemption over to a new invoice, a relink or posting.
    let outstanding = if matches!(owner, "o.id" | "s.id") {
        "AND (m.state='draft' OR (m.state='posted' AND l.display_type='product' AND EXISTS (
            SELECT 1 FROM sale_invoice_item past
              JOIN account_move_line item ON item.id=past.invoice_item_id
              JOIN account_move doc ON doc.id=item.move_id
             WHERE past.sale_line_id=s.id AND doc.state='posted' AND doc.partner_id=m.partner_id
               AND COALESCE(item.analytic_reversal_line_id,item.id)=COALESCE(l.analytic_reversal_line_id,l.id)
            HAVING SUM(CASE doc.move_type WHEN 'out_refund' THEN -item.quantity ELSE item.quantity END)<>0
                OR SUM(CASE doc.move_type WHEN 'out_refund' THEN -item.price_subtotal ELSE item.price_subtotal END)<>0
                OR SUM(CASE doc.move_type WHEN 'out_refund' THEN -item.price_total ELSE item.price_total END)<>0
        )))"
    } else {
        ""
    };
    let query = format!("SELECT 1 FROM account_move_line l
        JOIN account_move m ON m.id = l.move_id
        JOIN sale_invoice_item link ON link.invoice_item_id=l.id JOIN sale_order_line s ON s.id=link.sale_line_id JOIN sale_order o ON o.id = s.order_id
        LEFT JOIN LATERAL jsonb_array_elements(s.bundle_snapshot->'parts') part ON (part->>'slot')::bigint=link.bundle_slot
        WHERE {owner} = ANY($1) AND (m.move_type NOT IN ('out_invoice','out_refund')
        OR (m.partner_id IS DISTINCT FROM o.partner_invoice_id {outstanding})
        OR m.company_id IS DISTINCT FROM o.company_id OR m.currency_id IS DISTINCT FROM o.currency_id
        OR CASE WHEN s.display_type IS NOT NULL THEN
                s.display_type NOT IN ('line_section','line_subsection','line_note')
                OR l.display_type IS DISTINCT FROM s.display_type OR link.bundle_slot IS NOT NULL
            ELSE l.display_type IS DISTINCT FROM 'product'
                OR CASE WHEN s.bundle_snapshot->>'mode'='pick' THEN part IS NULL OR link.bundle_quantity IS DISTINCT FROM l.quantity OR link.bundle_price IS DISTINCT FROM l.price_unit OR COALESCE(l.discount,0)<>0
                    OR (part->>'product')::bigint IS DISTINCT FROM l.product_id OR (part->>'unit')::bigint IS DISTINCT FROM l.product_uom_id
                    OR ARRAY(SELECT (v #>> '{{}}')::bigint FROM jsonb_array_elements(part->'taxes') v ORDER BY 1)
                    IS DISTINCT FROM ARRAY(SELECT r.account_tax_id::bigint FROM account_move_line_account_tax_rel r WHERE r.account_move_line_id=l.id ORDER BY 1)
                    ELSE link.bundle_slot IS NOT NULL OR s.product_id IS DISTINCT FROM l.product_id OR s.product_uom_id IS DISTINCT FROM l.product_uom_id END
            END) LIMIT 1");
    if !tx.query(&query, &[&ids]).await?.is_empty() {
        return Err(Error::validation(INCOMPATIBLE));
    }
    Ok(())
}

const INVOICE_ITEMS: &str = "
    SELECT k.sale_line_id AS line_id, i.id, i.analytic_reversal_line_id, i.quantity,
           m.state, m.move_type='out_refund' AS refund
      FROM sale_invoice_item k JOIN account_move_line i ON i.id=k.invoice_item_id
      JOIN account_move m ON m.id=i.move_id
     WHERE k.sale_line_id=ANY($1) AND i.display_type='product'
       AND m.move_type IN ('out_invoice','out_refund') AND m.state IN ('draft','posted')";

/// Package credits keep the original slot and installment price. Reserve the
/// same units for both the package count and the next installment's value.
pub(crate) async fn component_balances(
    tx: &mut Transaction,
    line: i64,
    rounding: Decimal,
) -> Result<BTreeMap<i64, (Decimal, Decimal)>> {
    let sql = format!(
        "WITH items AS ({INVOICE_ITEMS}), units AS ({INVOICED_UNITS_SQL})
         SELECT k.bundle_slot, SUM(u.quantity),
                SUM(ROUND(u.quantity * k.bundle_price / $2::numeric) * $2::numeric)
           FROM units u JOIN sale_invoice_item k ON k.invoice_item_id=u.item_id
          WHERE k.bundle_slot IS NOT NULL GROUP BY k.bundle_slot"
    );
    let rows = tx.query(&sql, &[&vec![line], &rounding]).await?;
    let mut balances = BTreeMap::new();
    for row in rows {
        let slot = row.try_get(0).map_err(decode)?;
        let billed = row.try_get(1).map_err(decode)?;
        let amount = row.try_get(2).map_err(decode)?;
        balances.insert(slot, (billed, amount));
    }
    Ok(balances)
}

/// Group only the requested sales lines. Sales may see its own invoiced quantity without
/// gaining any access to the journal, invoice header, price or payment data.
pub(crate) async fn quantities(
    this: &RecordSet<SaleOrderLine>,
    tx: &mut Transaction,
) -> Result<BTreeMap<RecId, Decimal>> {
    let ids = this.as_records().ids();
    // Stored sales quantities can recompute before the ORM writes an edited draft
    // invoice or credit quantity. The aggregate must see that edit.
    let items = this.env().records("account.move.line")?;
    let quantity = items.spec().field_id("quantity").ok_or_else(|| {
        Error::programming("Sales invoicing requires account.move.line.quantity.")
    })?;
    tx.flush_fields(items.model_id(), &[quantity]).await?;
    // The commercial unit is the package. Never add keyboards and mice as if both were packages.
    let sql = format!(
        "WITH items AS ({INVOICE_ITEMS}), units AS ({INVOICED_UNITS_SQL}),
         totals AS (
             SELECT u.line_id, k.bundle_slot, SUM(u.quantity) AS qty
             FROM units u JOIN sale_invoice_item k ON k.invoice_item_id=u.item_id
             GROUP BY u.line_id, k.bundle_slot
         )
         SELECT line_id::int8, qty::text FROM totals WHERE bundle_slot IS NULL
         UNION ALL
         SELECT s.id::int8, MIN(FLOOR(COALESCE(b.qty,0)/(part->>'qty')::numeric))::text
         FROM sale_order_line s CROSS JOIN LATERAL jsonb_array_elements(s.bundle_snapshot->'parts') part
         LEFT JOIN totals b ON b.line_id=s.id AND b.bundle_slot=(part->>'slot')::bigint
         WHERE s.id=ANY($1) AND s.bundle_snapshot->>'mode'='pick' GROUP BY s.id"
    );
    let rows = tx.query(&sql, &[&ids]).await?;
    let mut result = BTreeMap::new();
    for row in rows {
        let id: i64 = row.try_get(0).map_err(decode)?;
        let quantity: String = row.try_get(1).map_err(decode)?;
        let id =
            RecId::from_real(id).ok_or_else(|| Error::internal("Invalid persisted sales line."))?;
        let quantity = quantity.parse().map_err(|_| {
            Error::validation("The invoiced sales quantity exceeds the decimal range.")
        })?;
        result.insert(id, quantity);
    }
    Ok(result)
}

/// Rebuild stored balances from their original invoice items, including signed credits and
/// packages. Normal dependency propagation refreshes the remaining quantity and order status.
#[erp_sdk::migration(addon = "sale", version = "1.17.1", stage = post)]
async fn reconcile_invoiced_quantities(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    tx.flush().await?;
    let lines = tx.env().records("sale.order.line")?;
    let mut after = 0_i64;
    loop {
        let rows = tx
            .query(
                "SELECT s.id FROM sale_order_line s WHERE s.id > $1
             AND (COALESCE(s.qty_invoiced,0) <> 0 OR EXISTS (
               SELECT 1 FROM sale_invoice_item k WHERE k.sale_line_id=s.id))
             ORDER BY s.id LIMIT 512",
                &[&after],
            )
            .await?;
        let ids: Vec<i64> = rows
            .iter()
            .map(|row| row.try_get(0).map_err(decode))
            .collect::<Result<_>>()?;
        let Some(last) = ids.last() else { break };
        after = *last;
        let batch = RecordSet::<SaleOrderLine>::try_from(lines.browse(ids.iter().copied())?)?;
        let actual = quantities(&batch, tx).await?;
        let billed: Vec<Decimal> = batch
            .rec_ids()
            .iter()
            .map(|id| actual.get(id).copied().unwrap_or_default())
            .collect();
        let changed = tx
            .query(
                "UPDATE sale_order_line s SET qty_invoiced=v.qty
             FROM unnest($1::bigint[], $2::numeric[]) AS v(id,qty)
             WHERE s.id=v.id AND s.qty_invoiced IS DISTINCT FROM v.qty RETURNING s.id",
                &[&ids, &billed],
            )
            .await?;
        let repaired: Vec<i64> = changed
            .iter()
            .map(|row| row.try_get(0).map_err(decode))
            .collect::<Result<_>>()?;
        if !repaired.is_empty() {
            lines
                .browse(repaired)?
                .modified_external(tx, &["qty_invoiced"])
                .await?;
            tx.flush().await?;
        }
    }
    Ok(())
}

/// Discount lines are billed with the goods since 1.24: confirmed orders kept them back as
/// undelivered, or asked to bill them before any goods. A line that stays the same tells its order
/// nothing, so the status of the order is named too. An `end` step: the new columns of the line
/// exist only once every addon that adds to its table was updated.
#[erp_sdk::migration(addon = "sale", version = "1.24", stage = end)]
async fn bill_discounts_with_goods(
    tx: &mut Transaction,
    _from: &erp_sdk::migrations::SemverVersion,
) -> Result<()> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT l.id::int8 FROM sale_order_line l JOIN sale_order o ON o.id=l.order_id
             WHERE o.state='sale' AND l.display_type IS NULL AND l.product_id IS NULL
               AND l.price_unit < 0 AND NOT COALESCE(l.is_downpayment, false) ORDER BY l.id",
            &[],
        )
        .await?;
    let ids: Vec<i64> = rows
        .iter()
        .map(|row| row.try_get(0).map_err(decode))
        .collect::<Result<_>>()?;
    let lines = tx.env().records("sale.order.line")?;
    for batch in ids.chunks(512) {
        lines
            .browse(batch.iter().copied())?
            .modified_external(tx, &["price_unit", "invoice_status"])
            .await?;
        tx.flush().await?;
    }
    Ok(())
}
