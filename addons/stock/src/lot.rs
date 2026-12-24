// SPDX-License-Identifier: MIT OR Apache-2.0
//! Lots and serial numbers (`stock.lot`), their availability on transfers and name scope rows.

use erp_sdk::prelude::*;

/// `stock.lot`: a lot or serial number of one product.
///
/// `(product, company, name)` is unique with `NULLS NOT DISTINCT`, so two lots without a company
/// clash too (4); a lot without a company clashing with any company's lot is the scope
/// row's rule ([`StockLotNameScope`]).
///
/// `(id, product_id)` is unique too (`stock_lot_id_product`): it is the target of the composite
/// foreign keys `(lot_id, product_id)` of [`crate::quant::StockQuant`] and
/// [`crate::quant::StockSerialPosition`], so a quant or serial position can only name a lot of its own
/// product, and a lot's product cannot change while one names it (S1). A raw
/// table constraint until declared composite foreign keys exist (slice B6).
#[model(
    name = "stock.lot",
    description = "Lot/Serial",
    order = "name, id",
    check_company_auto = true,
    company_access = direct(field = "company_id", branch = "exact", empty = "allow"),
    keys = [key(
        name = "_name_unique",
        fields = ["product_id", "company_id", "name"],
        message = "This lot or serial number already exists for the product in this company. Records without a company share one namespace."
    )],
    // target of the quant and serial position keys, created first because `lot.rs` sorts before
    // `quant.rs` in registry order; changing it needs a migration that drops those keys first
    constraints = [(
        "_id_product",
        "UNIQUE (id, product_id)",
        "A lot is unique with its product."
    )],
)]
pub struct StockLot {
    /// Lot or serial number.
    #[field(char, required = true, index = "trigram", string = "Lot/Serial Number")]
    pub name: Option<Arc<str>>,
    /// Internal reference, when it differs from the manufacturer's number.
    #[field(char, string = "Internal Reference")]
    pub r#ref: Option<Arc<str>>,
    /// Product the lot belongs to.
    #[field(
        many2one,
        comodel = "product.product",
        required = true,
        ondelete = "restrict",
        index = true,
        check_company = true
    )]
    pub product_id: Option<RecId>,
    /// Company of the lot; empty for a lot shared by every company.
    #[field(many2one, comodel = "res.company", index = true)]
    pub company_id: Option<RecId>,
    /// Description.
    #[field(html, string = "Description")]
    pub note: Option<Arc<str>>,
    /// Balances and movements used to select serial numbers in Detailed Operations.
    #[field(
        one2many,
        comodel = "stock.quant",
        inverse_name = "lot_id",
        readonly,
        copy = false
    )]
    pub quant_ids: Vec<RecId>,
    #[field(
        one2many,
        comodel = "stock.move.line",
        inverse_name = "lot_id",
        readonly,
        copy = false
    )]
    pub move_line_ids: Vec<RecId>,
}

/// Filter in SQL before the name search applies its limit. Both autocomplete and the full
/// picker use this method. Receipts and returns may select a serial without stock at source.
async fn transfer_lots(env: &Env, tx: &mut Transaction) -> Result<Domain> {
    let id = |key: &str| match env.context().get(key) {
        None | Some(Value::False | Value::Bool(false)) => Ok(None),
        Some(Value::Int(value)) if value > 0 => Ok(Some(value)),
        _ => Err(Error::validation(format!("Select {key} by its record id."))),
    };
    let Some(location) = id("lot_source_id")? else {
        return Ok(Domain::FALSE);
    };
    let company = id("default_company_id")?
        .or(env.company_id()?)
        .ok_or_else(|| Error::validation("Select the transfer company."))?;
    let scope = Domain::field("company_id")?.eq(company);
    let lots = scope.clone() | Domain::field("company_id")?.eq(false);
    let usage = env
        .records("stock.location")?
        .browse([location])?
        .cell(tx, "usage")
        .await?;
    if !matches!(usage, Cell::Str(s) if matches!(s.as_ref(), "internal" | "transit")) {
        return Ok(lots);
    }
    let source = scope & Domain::field("location_id")?.eq(location);
    let quants = Domain::field("quant_ids")?;
    let mut available = quants.any(source.clone() & Domain::field("available_quantity")?.ge(1));
    if let Some(picking) = id("default_picking_id")? {
        // A swap can reuse either serial already held by this transfer.
        let own = Domain::field("move_line_ids")?.any(
            source.clone()
                & Domain::field("picking_id")?.eq(picking)
                & Domain::field("active")?.eq(true)
                & Domain::field("membership")?.eq("open")
                & Domain::field("quantity_product_uom")?.ge(1),
        );
        available = available | (own & quants.any(source & Domain::field("quantity")?.ge(1)));
    }
    Ok(lots & (Domain::field("product_id.product_tmpl_id.tracking")?.ne("serial") | available))
}

#[methods(StockLot, addon = "stock")]
impl StockLot {
    #[method(override)]
    async fn web_name_search(
        this: &RecordSet<StockLot>,
        tx: &mut Transaction,
        mut args: erp_sdk::web::WebNameSearch,
        sup: Super,
    ) -> Result<Vec<Value>> {
        if this.env().context().get("lot_source_id").is_some() {
            args.domain = args.domain & transfer_lots(this.env(), tx).await?;
        }
        sup.call(tx, this.as_records(), (args,)).await
    }
}

/// `stock.lot.name.scope`: per product and lot name, how many lots without a company
/// (`global_count`) and with one (`company_count`) carry it (4). The check allows either
/// no shared lot, or one shared lot and no company lot. Rows are kept at zero counts and are written
/// only by the ordered statement of the lot write (amendment B4: no trigger).
#[model(
    name = "stock.lot.name.scope",
    description = "Lot Name Scope",
    log_access = false,
    keys = [key(
        name = "_key",
        fields = ["product_id", "name"],
        message = "A lot name has one scope row per product."
    )],
    constraints = [
        (
            "_rule",
            "CHECK (global_count = 0 OR (global_count = 1 AND company_count = 0))",
            "A lot without a company cannot share its product and name with another lot."
        ),
        (
            "_counts_nonneg",
            "CHECK (global_count >= 0 AND company_count >= 0)",
            "Lot name counts cannot be negative."
        ),
    ],
)]
pub struct StockLotNameScope {
    /// Product. A product with lots cannot be deleted, so only zero-count rows follow it.
    #[field(
        many2one,
        comodel = "product.product",
        required = true,
        ondelete = "cascade"
    )]
    pub product_id: Option<RecId>,
    /// Lot name.
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    /// Lots without a company carrying this name.
    #[field(integer, required = true, default = 0)]
    pub global_count: i32,
    /// Lots with a company carrying this name.
    #[field(integer, required = true, default = 0)]
    pub company_count: i32,
}

/// Share a write fence across counts and transfers of the same serial. An unchanged-value
/// update still advances its PostgreSQL row version, so a stale repeatable-read transaction
/// retries before accepting a second receipt in a different bin.
pub(crate) async fn fence_serial(tx: &mut Transaction, serial: i64) -> Result<()> {
    tx.execute("UPDATE stock_lot SET name=name WHERE id=$1", &[&serial])
        .await?;
    Ok(())
}
