// SPDX-License-Identifier: MIT OR Apache-2.0
//! Prepare quotes from open demand. Only the buyer's selection, vendor and quantity
//! are inputs. Re-read the approved terms and remaining quantities under the request lock.
use crate::order::strip_default_context;
use crate::request::{form_action, lock_in_states};
use crate::request_exposure::{self, Demand};
use erp_sdk::money::Increment;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{Command, Operation, SearchOptions};
use std::collections::{BTreeMap, BTreeSet};

#[model(name = "purchase.request.rfq", description = "Create Requests for Quotation", kind = "transient", company_access = parent(edge = "request_id"))]
pub struct RequestRfq {
    #[field(
        many2one,
        comodel = "purchase.request",
        required = true,
        ondelete = "cascade",
        string = "Purchase Request"
    )]
    pub request_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        ondelete = "set null",
        string = "Vendor"
    )]
    pub vendor_id: Option<RecId>,
    #[field(
        one2many,
        comodel = "purchase.request.rfq.line",
        inverse_name = "wizard_id",
        string = "Items to Quote"
    )]
    pub line_ids: Vec<RecId>,
}

#[model(name = "purchase.request.rfq.line", description = "Item to Quote", kind = "transient", company_access = parent(edge = "wizard_id"))]
pub struct RequestRfqLine {
    #[field(
        many2one,
        comodel = "purchase.request.rfq",
        required = true,
        ondelete = "cascade"
    )]
    pub wizard_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "purchase.request.line",
        required = true,
        ondelete = "cascade",
        string = "Requested Item"
    )]
    pub request_line_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        related = "request_line_id.product_id",
        string = "Product"
    )]
    pub product_id: Option<RecId>,
    #[field(boolean, default = true, string = "Quote")]
    pub selected: bool,
    #[field(
        many2one,
        comodel = "res.partner",
        ondelete = "set null",
        string = "Vendor"
    )]
    pub vendor_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "uom.uom",
        required = true,
        ondelete = "cascade",
        string = "Unit"
    )]
    pub uom_id: Option<RecId>,
    #[field(
        float,
        digits = "Product Unit",
        required = true,
        string = "Remaining Qty"
    )]
    pub remaining_qty: Decimal,
    #[field(float, digits = "Product Unit", string = "Qty to Quote")]
    pub product_qty: Decimal,
}

async fn precision(tx: &mut Transaction, env: &Env) -> Result<Increment> {
    Ok(Increment::from_places(
        erp_addon_base::decimal_precision::precision_get(env, tx, "Product Unit").await?,
    )?)
}

pub(super) async fn open(tx: &mut Transaction, request: &Records) -> Result<Value> {
    let id = request.ensure_one()?.int()?;
    lock_in_states(tx, request, &["approved"]).await?;
    let company = request.related(tx, "company_id").await?.int()?;
    let env = strip_default_context(request.env()).with_company(company)?;
    let ids = request_exposure::lines_for_requests(tx, &[id]).await?;
    let sources = request_exposure::load_demand(tx, &env, &ids, &[], &[]).await?;
    let fallback = request.cell(tx, "vendor_id").await?;
    let lines = env.records("purchase.request.line")?.browse(ids)?;
    let vendors: BTreeMap<_, _> = lines
        .ids()
        .into_iter()
        .zip(lines.cells(tx, "vendor_id").await?)
        .collect();
    let precision = precision(tx, &env).await?;
    let mut entries = Vec::new();
    for source in sources.iter().filter(|s| !s.remaining.is_zero()) {
        let line = source.reservation.source_id;
        let vendor = match &vendors[&line] {
            Cell::Null => fallback.clone(),
            vendor => vendor.clone(),
        };
        let (unit, remaining, _) = source.quote_terms(tx, &env, &precision).await?;
        entries.push(
            RawVals::new()
                .set_cell("request_line_id", Cell::Id(line))
                .set_cell("selected", Cell::Bool(true))
                .set_cell("vendor_id", vendor)
                .set_cell("uom_id", Cell::Id(unit))
                .set_cell("remaining_qty", Cell::Decimal(remaining))
                .set_cell("product_qty", Cell::Decimal(remaining)),
        );
    }
    if entries.is_empty() {
        return Err(Error::user(
            "This request has no remaining quantity to quote.",
        ));
    }
    let wizard = env
        .records("purchase.request.rfq")?
        .create(
            tx,
            vec![RawVals::new().set_cell("request_id", Cell::Id(id))],
        )
        .await?;
    // Only this action can populate the fixed set of rows. All values were
    // derived from readable demand above. Elevation keeps the buyer as creator.
    let wizard_id = wizard.int()?;
    for entry in &mut entries {
        entry.insert("wizard_id".into(), Cell::Id(wizard_id));
    }
    env.sudo(true)
        .records("purchase.request.rfq.line")?
        .create(tx, entries)
        .await?;
    Ok(Value::Json(Arc::new(json!({
        "type":"ir.actions.act_window", "name":"Create RFQs", "target":"new",
        "res_model":"purchase.request.rfq", "res_id":wizard_id, "views":[[false,"form"]]
    }))))
}

#[methods(RequestRfqLine, addon = "purchase")]
impl RequestRfqLine {
    #[method(override)]
    async fn write(
        this: &RecordSet<RequestRfqLine>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals
            .iter()
            .any(|(name, _)| !matches!(name, "selected" | "vendor_id" | "product_qty"))
            || vals.iter_commands().next().is_some()
        {
            return Err(Error::validation(
                "Only the selection, vendor and quantity can change on an item to quote.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }
}

#[methods(RequestRfq, addon = "purchase")]
impl RequestRfq {
    #[method(override)]
    async fn write(
        this: &RecordSet<RequestRfq>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("request_id")
            || vals.commands("line_ids").is_some_and(|commands| {
                commands
                    .iter()
                    .any(|command| !matches!(command, Command::Update(..)))
            })
        {
            return Err(Error::validation(
                "Keep the original request and items. Clear Quote to skip an item.",
            ));
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method]
    #[rpc(effect = write)]
    async fn action_confirm(this: &RecordSet<RequestRfq>, tx: &mut Transaction) -> Result<Value> {
        let wizard = this.ensure_one()?.as_records();
        wizard.check_access(tx, Operation::Write).await?;
        tx.savepoint(async |tx| {
            wizard.lock_for_update(tx, false).await?;
            let request = wizard.related(tx, "request_id").await?;
            lock_in_states(tx, &request, &["approved"]).await?;
            let company = request.related(tx, "company_id").await?.int()?;
            let currency = request.related(tx, "currency_id").await?.int()?;
            let Cell::Str(name) = request.cell(tx, "name").await? else {
                return Err(Error::invariant("The request has no reference."));
            };
            let env = strip_default_context(this.env()).with_company(company)?;
            let precision = precision(tx, &env).await?;
            let entries = wizard.related(tx, "line_ids").await?;
            entries.check_access(tx, Operation::Read).await?;
            entries.lock_for_update(tx, true).await?;
            let mut available: BTreeSet<_> = request_exposure::lines_for_requests(tx, &request.ids()).await?.into_iter().collect();
            let header = wizard.cell(tx, "vendor_id").await?;
            let mut groups = BTreeMap::<i64, BTreeMap<i64, (i64, Decimal)>>::new();
            for entry in entries.iter() {
                if entry.cell(tx, "selected").await? != Cell::Bool(true) {
                    continue;
                }
                let line = entry.related(tx, "request_line_id").await?.int()?;
                if !available.remove(&line) {
                    return Err(Error::validation("Select each item once and only from this purchase request."));
                }
                let vendor = match header {
                    Cell::Id(id) => id,
                    _ => match entry.cell(tx, "vendor_id").await? {
                        Cell::Id(id) => id,
                        _ => return Err(Error::validation("Choose a vendor in the header or for each selected item.")),
                    },
                };
                let Cell::Decimal(quantity) = entry.cell(tx, "product_qty").await? else {
                    return Err(Error::validation("Enter the quantity to quote."));
                };
                let unit = entry.related(tx, "uom_id").await?.int()?;
                groups.entry(vendor).or_default().insert(line, (unit, quantity));
            }
            if groups.is_empty() {
                return Err(Error::user("Select at least one item to quote."));
            }
            let mut orders = Vec::new();
            for (vendor, selections) in groups {
                let (order, existing) = quotation(tx, &env, vendor, company, currency, &name).await?;
                let ids: Vec<_> = selections.keys().copied().collect();
                // An existing quote for this vendor must still fit as a whole.
                // Draft alternatives with other suppliers remain independent.
                let quoted = existing.then_some(order);
                let sources = request_exposure::load_demand(tx, &env, &ids, quoted.as_slice(), &[]).await?;
                for source in sources {
                    let (unit, available, price) = source.quote_terms(tx, &env, &precision).await?;
                    let (chosen_unit, qty) = selections[&source.reservation.source_id];
                    if chosen_unit != unit || qty <= Decimal::ZERO || qty > available {
                        return Err(Error::validation("Use the quoted unit and a positive quantity within the remaining demand, including items on this vendor's RFQ."));
                    }
                    append_line(tx, &env, order, &source, unit, qty, price).await?;
                }
                orders.push(order);
            }
            wizard.unlink(tx).await?;
            if let [order] = orders.as_slice() {
                Ok(form_action("purchase.order", *order, "Request for Quotation"))
            } else {
                Ok(crate::window("Requests for Quotation", "purchase.order", Vec::new(), orders))
            }
        }).await
    }
}

async fn quotation(
    tx: &mut Transaction,
    env: &Env,
    vendor: i64,
    company: i64,
    currency: i64,
    name: &str,
) -> Result<(i64, bool)> {
    let partner = env.records("res.partner")?.browse([vendor])?;
    partner.check_access(tx, Operation::Read).await?;
    let orders = env.records("purchase.order")?;
    let domain = Domain::from_json(&json!([
        ["state", "in", ["draft", "sent"]],
        ["company_id", "=", company],
        ["currency_id", "=", currency],
        ["requisition_id", "=", false],
        ["rfq_group_key", "=", false],
        ["partner_id", "=", vendor]
    ]))?;
    let order = orders
        .search_with(tx, &domain, &SearchOptions::new().order("id desc").limit(1))
        .await?;
    if order.is_empty() {
        let created = orders
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("partner_id", Cell::Id(vendor))
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("currency_id", Cell::Id(currency))
                        .set_cell("origin", Cell::Str(name.into())),
                ],
            )
            .await?;
        return Ok((created.int()?, false));
    }
    order.check_access(tx, Operation::Write).await?;
    order.lock_for_update(tx, true).await?;
    tx.invalidate_records(&order, None).await?;
    if order.filtered_domain(tx, &domain).await?.is_empty() {
        return Err(Error::validation(
            "The vendor quotation changed. Open Create RFQ again.",
        ));
    }
    let origin = match order.cell(tx, "origin").await? {
        Cell::Str(s) if s.split(',').any(|part| part.trim() == name) => {
            return Ok((order.int()?, true));
        }
        Cell::Str(s) if !s.is_empty() => format!("{s}, {name}"),
        _ => name.to_owned(),
    };
    order
        .write(
            tx,
            RawVals::new().set_cell("origin", Cell::Str(origin.into())),
        )
        .await?;
    Ok((order.int()?, true))
}

async fn append_line(
    tx: &mut Transaction,
    env: &Env,
    order: i64,
    source: &Demand,
    unit: i64,
    quantity: Decimal,
    price: Decimal,
) -> Result<()> {
    // with the last price 0 the approved price stays when the order takes another quantity
    let mut vals = RawVals::new()
        .set_cell("order_id", Cell::Id(order))
        .set_cell("product_id", Cell::Id(source.product))
        .set_cell("uom_id", Cell::Id(unit))
        .set_cell("product_qty", Cell::Decimal(quantity))
        .set_cell("price_unit", Cell::Decimal(price))
        .set_cell("technical_price_unit", Cell::Decimal(Decimal::ZERO));
    let reservation = &source.reservation;
    if let Some(cc) = reservation.analytic_account_id {
        vals.insert("analytic_account_id".into(), Cell::Id(cc));
    }
    if let Some(distribution) = &reservation.analytic_distribution {
        vals.insert(
            "analytic_distribution".into(),
            Cell::Json(Arc::new(distribution.clone())),
        );
    }
    if let Some(asset) = reservation.asset_id {
        vals.insert("asset_id".into(), Cell::Id(asset));
    }
    let line = env
        .records("purchase.order.line")?
        .create(tx, vec![vals])
        .await?;
    link_source(tx, &line, reservation.source_id).await
}

/// Only a conversion or a copy of its items may assign the source request.
pub(super) async fn link_source(
    tx: &mut Transaction,
    line: &Records,
    request_line: i64,
) -> Result<()> {
    line.write_base(
        tx,
        RawVals::new().set_cell("request_line_id", Cell::Id(request_line)),
    )
    .await
}
