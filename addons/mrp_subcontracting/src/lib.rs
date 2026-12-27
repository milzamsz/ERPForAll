// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_sdk::{prelude::*, serde_json::json};

erp_sdk::addon!(
    name = "mrp_subcontracting",
    exact_only = true,
    depends = ["base", "mrp", "purchase_stock"]
);
use erp_sdk::Operation;
erp_sdk::model_ref!(Bom = "mrp.bom");
erp_sdk::model_ref!(Routing = "mrp.routing.operation");
erp_sdk::model_ref!(Work = "mrp.workorder");
erp_sdk::model_ref!(Production = "mrp.production");
erp_sdk::model_ref!(Event = "mrp.event");
erp_sdk::model_ref!(MoveLine = "stock.move.line");

fn db(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Reading outside processing evidence.").with_source(e)
}
fn form(model: &str, title: &str, id: i64) -> Value {
    Value::Json(Arc::new(
        json!({"type":"ir.actions.act_window","name":title,"res_model":model,"res_id":id,"views":[[false,"form"]],"target":"current"}),
    ))
}

#[extend(Routing, addon = "mrp_subcontracting")]
struct VendorRouting {
    #[field(
        many2one,
        comodel = "res.partner",
        ondelete = "restrict",
        string = "Outside processing vendor"
    )]
    mrp_vendor_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        string = "Purchased service"
    )]
    mrp_service_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "restrict",
        string = "Item returned by vendor"
    )]
    mrp_vendor_output_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.location",
        ondelete = "restrict",
        string = "Company-owned bin at vendor"
    )]
    mrp_custody_id: Option<RecId>,
}
#[extend(Work, addon = "mrp_subcontracting")]
struct VendorWork {
    #[field(
        many2one,
        comodel = "res.partner",
        related = "operation_id.mrp_vendor_id",
        readonly = true,
        string = "Vendor"
    )]
    mrp_vendor_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "purchase.order.line",
        ondelete = "restrict",
        copy = false,
        readonly = true,
        string = "Outside processing service line"
    )]
    mrp_service_line_id: Option<RecId>,
    #[field(
        one2many,
        comodel = "mrp.vendor.transfer",
        inverse_name = "workorder_id",
        readonly = true,
        string = "Vendor movements"
    )]
    mrp_vendor_transfer_ids: Vec<RecId>,
    #[field(
        float,
        digits = 0,
        copy = false,
        readonly = true,
        string = "Quantity accepted as final"
    )]
    mrp_vendor_short_qty: Decimal,
    #[field(
        text,
        copy = false,
        readonly = true,
        string = "Reason for the vendor shortage"
    )]
    mrp_vendor_short_reason: Option<Arc<str>>,
    #[field(
        selection,
        selection = [
            ("draft", "Draft"),
            ("released", "Released"),
            ("progress", "In progress"),
            ("produced", "Produced"),
            ("closed", "Closed"),
            ("cancel", "Cancelled")
        ],
        related = "production_id.state",
        readonly = true,
        string = "Production order status"
    )]
    mrp_order_state: Option<Arc<str>>,
}
#[model(name="mrp.vendor.transfer",description="Outside processing transfer",rec_name="product_id",order="id desc",company_access=direct(field="company_id",branch="exact",empty="deny",parent="workorder_id"),constraints=[("_positive","CHECK(quantity>0)","The transfer quantity must be positive.")])]
struct Transfer {
    #[field(
        many2one,
        comodel = "mrp.workorder",
        ondelete = "restrict",
        index = true,
        required
    )]
    workorder_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.company",
        related = "workorder_id.company_id",
        store = true,
        readonly = true
    )]
    company_id: Option<RecId>,
    #[field(selection,selection=[("supply","Send material or WIP"),("accept","Receive accepted output"),("reject","Receive rejected output in quarantine"),("return","Return accepted goods to vendor")],required,default="supply")]
    kind: Option<Arc<str>>,
    #[field(many2one, comodel = "product.product", required, ondelete = "restrict")]
    product_id: Option<RecId>,
    #[field(float, digits = 0, required, default = 1)]
    quantity: Decimal,
    #[field(
        many2one,
        comodel = "stock.location",
        ondelete = "restrict",
        string = "Quarantine bin"
    )]
    quarantine_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.picking",
        ondelete = "restrict",
        readonly = true,
        copy = false
    )]
    picking_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.move",
        ondelete = "restrict",
        readonly = true,
        copy = false
    )]
    move_id: Option<RecId>,
}

/// What an outside operation needs whichever warehouse makes the order. `op` is the operation, `b` its bill.
const VENDOR_JOINS: &str = "LEFT JOIN res_partner vendor ON vendor.id=op.mrp_vendor_id LEFT JOIN stock_location custody ON custody.id=op.mrp_custody_id
          LEFT JOIN product_product s ON s.id=op.mrp_service_id LEFT JOIN product_template st ON st.id=s.product_tmpl_id
          LEFT JOIN product_product p ON p.id=op.mrp_vendor_output_id LEFT JOIN product_template mt ON mt.id=p.product_tmpl_id";
const VENDOR_FITS: &str = "COALESCE(vendor.id IS NOT NULL AND custody.usage='internal' AND custody.company_id=b.company_id AND st.type='service' AND mt.is_storable AND st.uom_id=mt.uom_id
          AND (st.company_id IS NULL OR st.company_id=b.company_id) AND (mt.company_id IS NULL OR mt.company_id=b.company_id) AND (vendor.company_id IS NULL OR vendor.company_id=b.company_id),false)";
fn unfit(operation: &str) -> Error {
    Error::validation(format!(
        "The outside operation {operation} is not complete. Choose the vendor, a purchased service in the unit of the returned item, the stored item that comes back, and an internal bin of this company for the goods at the vendor. The products and the vendor must belong to this company or be shared."
    ))
}

struct Setup {
    company: i64,
    vendor: i64,
    service: i64,
    product: i64,
    custody: i64,
    stock: i64,
    op_type: i64,
    quantity: Decimal,
    /// The smaller quantity a manager accepted as final, or zero.
    short: Decimal,
    po_line: Option<i64>,
}
impl Setup {
    fn complete(&self, accepted: Decimal) -> bool {
        accepted == self.quantity || (self.short > Decimal::ZERO && accepted == self.short)
    }
}
async fn setup(r: &Records, tx: &mut Transaction) -> Result<Setup> {
    let order = r.related(tx, "production_id").await?;
    tx.flush().await?;
    tx.query(
        "SELECT id FROM mrp_production WHERE id=$1 FOR UPDATE",
        &[&order.int()?],
    )
    .await?;
    let rows=tx.query(&format!("SELECT {VENDOR_FITS},op.name,COALESCE(custody.warehouse_id=o.warehouse_id AND custody.id<>o.stock_location_id,false),custody.name,wh.name,
          o.company_id,op.mrp_vendor_id,op.mrp_service_id,op.mrp_vendor_output_id,op.mrp_custody_id,o.stock_location_id,wh.int_type_id,
          COALESCE((SELECT SUM(mat.planned_qty) FROM mrp_material mat WHERE mat.workorder_id=w.id AND mat.role<>'component' AND mat.product_id=op.mrp_vendor_output_id),o.quantity),
          COALESCE(w.mrp_vendor_short_qty,0),w.mrp_service_line_id
          FROM mrp_workorder w JOIN mrp_production o ON o.id=w.production_id JOIN mrp_routing_operation op ON op.id=w.operation_id JOIN mrp_bom b ON b.id=op.bom_id
          JOIN stock_warehouse wh ON wh.id=o.warehouse_id {VENDOR_JOINS} WHERE w.id=$1 FOR UPDATE OF w"),&[&r.int()?]).await?;
    let row = &rows[0];
    let operation: &str = row.try_get(1).map_err(db)?;
    if !row.try_get::<_, bool>(0).map_err(db)? {
        return Err(unfit(operation));
    }
    if !row.try_get::<_, bool>(2).map_err(db)? {
        return Err(Error::validation(format!(
            "The bin {} of the outside operation {operation} must lie in the warehouse {} of the order and differ from its stock bin. Make the order in the warehouse of that bin, or publish a revision whose bin lies in this warehouse.",
            row.try_get::<_, &str>(3).map_err(db)?,
            row.try_get::<_, &str>(4).map_err(db)?
        )));
    }
    Ok(Setup {
        company: row.try_get(5).map_err(db)?,
        vendor: row.try_get(6).map_err(db)?,
        service: row.try_get(7).map_err(db)?,
        product: row.try_get(8).map_err(db)?,
        custody: row.try_get(9).map_err(db)?,
        stock: row.try_get(10).map_err(db)?,
        op_type: row
            .try_get::<_, Option<i64>>(11)
            .map_err(db)?
            .ok_or_else(|| Error::user("Configure the warehouse's internal transfer operation."))?,
        quantity: row.try_get(12).map_err(db)?,
        short: row.try_get(13).map_err(db)?,
        po_line: row.try_get(14).map_err(db)?,
    })
}
async fn confirmed(s: &Setup, tx: &mut Transaction) -> Result<i64> {
    let id = s
        .po_line
        .ok_or_else(|| Error::user("Create and confirm the service purchase order first."))?;
    let least = if s.short > Decimal::ZERO {
        s.short
    } else {
        s.quantity
    };
    let rows=tx.query("SELECT 1 FROM purchase_order_line l JOIN purchase_order o ON o.id=l.order_id WHERE l.id=$1 AND o.company_id=$2 AND o.partner_id=$3 AND l.product_id=$4 AND o.state IN ('purchase','done') AND l.product_uom_qty BETWEEN $5 AND $6 AND l.product_qty=l.product_uom_qty FOR SHARE OF l,o",&[&id,&s.company,&s.vendor,&s.service,&least,&s.quantity]).await?;
    if rows.is_empty() {
        return Err(Error::validation(format!(
            "Confirm the matching service PO for this vendor, service and unit with the quantity {}. If the vendor returned less for good, a manufacturing manager selects Accept Vendor Shortage first.",
            s.quantity.normalize()
        )));
    }
    Ok(id)
}
/// New vendor documents need an order that is still being made.
async fn open_order(work: &Records, tx: &mut Transaction) -> Result<Records> {
    let order = work.related(tx, "production_id").await?;
    let state = order.cell(tx, "state").await?;
    if ["closed", "cancel"]
        .map(|s| Cell::Str(s.into()))
        .contains(&state)
    {
        return Err(Error::validation(
            "The production order is closed or cancelled.",
        ));
    }
    Ok(order)
}
/// The outside operations of a production order.
async fn vendor_work(order: &Records, tx: &mut Transaction) -> Result<Vec<Records>> {
    let rows=tx.query("SELECT w.id FROM mrp_workorder w JOIN mrp_routing_operation op ON op.id=w.operation_id WHERE w.production_id=$1 AND op.mrp_vendor_id IS NOT NULL ORDER BY w.id",&[&order.int()?]).await?;
    let works = order.env().records("mrp.workorder")?;
    rows.iter()
        .map(|row| works.browse([row.try_get::<_, i64>(0).map_err(db)?]))
        .collect()
}
async fn vendor(r: &Records, tx: &mut Transaction) -> Result<bool> {
    Ok(!tx.query("SELECT 1 FROM mrp_workorder w JOIN mrp_routing_operation op ON op.id=w.operation_id WHERE w.id=$1 AND op.mrp_vendor_id IS NOT NULL",&[&r.int()?]).await?.is_empty())
}
#[methods(Work, addon = "mrp_subcontracting")]
impl VendorWork {
    #[method(override)]
    async fn _mrp_vendor_charge_source(
        this: &RecordSet<Work>,
        tx: &mut Transaction,
        line: i64,
        sup: Super,
    ) -> Result<bool> {
        let work = this.ensure_one()?.as_records();
        if !vendor(work, tx).await? {
            return sup.call(tx, work, (line,)).await;
        }
        let found=tx.query("SELECT 1 FROM mrp_workorder w
            JOIN purchase_order_line service ON service.id=w.mrp_service_line_id AND service.company_id=w.company_id
            JOIN purchase_direct_bill_line src ON src.purchase_line_id=service.id AND src.bill_line_id=$2
            JOIN account_move bill ON bill.id=src.bill_id AND bill.company_id=w.company_id
            WHERE w.id=$1 AND service.qty_received>0 AND bill.move_type='in_invoice' AND bill.state='posted'",
            &[&work.int()?,&line]).await?;
        Ok(!found.is_empty())
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_vendor_po(this: &RecordSet<Work>, tx: &mut Transaction) -> Result<Value> {
        let r = this.ensure_one()?.as_records();
        r.check_access(tx, Operation::Read).await?;
        let s = setup(r, tx).await?;
        if let Some(line) = s.po_line {
            let l = r.env().records("purchase.order.line")?.browse([line])?;
            l.check_access(tx, Operation::Read).await?;
            return Ok(form(
                "purchase.order",
                "Outside processing PO",
                l.related(tx, "order_id").await?.int()?,
            ));
        }
        let company_env = r
            .env()
            .with_company(s.company)?
            .with_context_replaced(erp_sdk::Context::new().with_company_id(s.company));
        r.check_access(tx, Operation::Write).await?;
        let origin = open_order(r, tx).await?.cell(tx, "name").await?;
        let doc = company_env
            .records("purchase.order")?
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("company_id", Cell::Id(s.company))
                        .set_cell("partner_id", Cell::Id(s.vendor))
                        .set_cell("origin", origin),
                ],
            )
            .await?;
        let vals = RawVals::new()
            .set_cell("order_id", Cell::Id(doc.int()?))
            .set_cell("product_id", Cell::Id(s.service))
            .set_cell("product_qty", Cell::Decimal(s.quantity));
        let line = company_env
            .records("purchase.order.line")?
            .create(tx, vec![vals])
            .await?;
        tx.execute(
            "UPDATE mrp_workorder SET mrp_service_line_id=$2 WHERE id=$1",
            &[&r.int()?, &line.int()?],
        )
        .await?;
        refresh(r, tx, &s, line.int()?).await?;
        tx.invalidate_records(r, None).await?;
        Ok(form("purchase.order", "Outside processing PO", doc.int()?))
    }
    #[method]
    #[rpc(effect=read)]
    async fn action_vendor_transfer(this: &RecordSet<Work>, tx: &mut Transaction) -> Result<Value> {
        let r = this.ensure_one()?.as_records();
        r.check_access(tx, Operation::Read).await?;
        if !vendor(r, tx).await? {
            return Err(Error::user("Select a supplier operation."));
        }
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.act_window","name":"Vendor movement","target":"new","res_model":"mrp.vendor.transfer","views":[[false,"form"]],"context":{"default_workorder_id":r.int()?}}),
        )))
    }
    /// End an outside operation that gets fewer good pieces back than planned.
    #[method]
    #[rpc(effect=write)]
    async fn action_accept_vendor_shortage(
        this: &RecordSet<Work>,
        tx: &mut Transaction,
        prompt_value: String,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        r.check_access(tx, Operation::Write).await?;
        if !tx.has_group(r.env(), "mrp.group_mrp_manager").await? {
            return Err(Error::access(
                "Only manufacturing managers can accept a vendor shortage.",
            ));
        }
        let reason = prompt_value.trim();
        if reason.is_empty() || reason.chars().count() > 2000 {
            return Err(Error::validation(
                "Enter the reason for the vendor shortage (up to 2000 characters).",
            ));
        }
        tx.savepoint(async |tx| {
            let mut s = setup(r, tx).await?;
            open_order(r, tx).await?;
            let line = s.po_line.ok_or_else(|| {
                Error::user("Create and confirm the service purchase order first.")
            })?;
            let accepted = refresh(r, tx, &s, line).await?;
            if accepted <= Decimal::ZERO || accepted >= s.quantity {
                return Err(Error::validation(format!(
                    "Accepted from vendor: {} of {}. A shortage needs a validated receipt of a smaller quantity.",
                    accepted.normalize(),
                    s.quantity.normalize()
                )));
            }
            s.short = accepted;
            confirmed(&s, tx).await?;
            tx.execute(
                "UPDATE mrp_workorder SET mrp_vendor_short_qty=$2,mrp_vendor_short_reason=$3,write_uid=$4,write_date=now() WHERE id=$1",
                &[&r.int()?, &accepted, &reason, &r.env().uid()],
            )
            .await?;
            r.modified_external(tx, &["mrp_vendor_short_qty", "mrp_vendor_short_reason"])
                .await
        })
        .await
    }
    #[method(override)]
    async fn _mrp_before_finish(
        this: &RecordSet<Work>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let _: () = sup.call(tx, r, ()).await?;
        if vendor(r, tx).await? {
            let s = setup(r, tx).await?;
            let line = confirmed(&s, tx).await?;
            let accepted = refresh(r, tx, &s, line).await?;
            if !s.complete(accepted) {
                return Err(Error::user(format!(
                    "Accepted from vendor: {} of {}. Validate the outstanding receipt. If the rest does not come, a manufacturing manager selects Accept Vendor Shortage.",
                    accepted.normalize(),
                    s.quantity.normalize()
                )));
            }
        }
        Ok(())
    }
}
#[extend(Event, addon = "mrp_subcontracting")]
struct CustodyEvents {}
#[methods(Event, addon = "mrp_subcontracting")]
impl CustodyEvents {
    #[method(override)]
    async fn _mrp_after_post(
        this: &RecordSet<Event>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let (): () = sup.call(tx, r, ()).await?;
        let work = r.related(tx, "workorder_id").await?;
        if !work.is_empty() && vendor(&work, tx).await? {
            let s = setup(&work, tx).await?;
            let line = confirmed(&s, tx).await?;
            refresh(&work, tx, &s, line).await?;
        }
        Ok(())
    }
    #[method(override)]
    async fn _mrp_stock_bin(
        this: &RecordSet<Event>,
        tx: &mut Transaction,
        default_bin: i64,
        sup: Super,
    ) -> Result<i64> {
        let r = this.ensure_one()?.as_records();
        let bin = sup.call(tx, r, (default_bin,)).await?;
        let work = r.related(tx, "workorder_id").await?;
        if work.is_empty() || !vendor(&work, tx).await? {
            return Ok(bin);
        }
        let s = setup(&work, tx).await?;
        confirmed(&s, tx).await?;
        Ok(s.custody)
    }
}
#[extend(Bom, addon = "mrp_subcontracting")]
struct VendorBom {}
#[methods(Bom, addon = "mrp_subcontracting")]
impl VendorBom {
    /// Publication locks the operations, so an incomplete one is refused before.
    #[method(override)]
    #[rpc(effect=write)]
    async fn action_publish(this: &RecordSet<Bom>, tx: &mut Transaction, sup: Super) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        tx.savepoint(async |tx| {
            let (): () = sup.call(tx, r, ()).await?;
            let rows=tx.query(&format!("SELECT op.name FROM mrp_routing_operation op JOIN mrp_bom b ON b.id=op.bom_id {VENDOR_JOINS}
                WHERE b.id=$1 AND op.mrp_vendor_id IS NOT NULL AND NOT {VENDOR_FITS} ORDER BY op.sequence,op.id LIMIT 1"),&[&r.int()?]).await?;
            match rows.first() {
                Some(row) => Err(unfit(row.try_get(0).map_err(db)?)),
                None => Ok(()),
            }
        })
        .await
    }
}
#[extend(Production, addon = "mrp_subcontracting")]
struct VendorOrder {}
#[methods(Production, addon = "mrp_subcontracting")]
impl VendorOrder {
    /// A bin that does not fit is found while the order is still a draft.
    #[method(override)]
    async fn _mrp_after_release(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let (): () = sup.call(tx, r, ()).await?;
        for work in vendor_work(r, tx).await? {
            setup(&work, tx).await?;
        }
        Ok(())
    }
    #[method(override)]
    async fn _mrp_before_cancel(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let (): () = sup.call(tx, r, ()).await?;
        let open=tx.query("SELECT p.name FROM mrp_workorder w JOIN purchase_order_line l ON l.id=w.mrp_service_line_id
            JOIN purchase_order p ON p.id=l.order_id WHERE w.production_id=$1 AND p.state<>'cancel' ORDER BY w.id LIMIT 1",&[&r.int()?]).await?;
        if let Some(row) = open.first() {
            return Err(Error::validation(format!(
                "Cancel the service purchase order {} before you cancel this production order.",
                row.try_get::<_, &str>(0).map_err(db)?
            )));
        }
        Ok(())
    }
    #[method(override)]
    async fn _mrp_before_close(
        this: &RecordSet<Production>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.ensure_one()?.as_records();
        let (): () = sup.call(tx, r, ()).await?;
        for work in vendor_work(r, tx).await? {
            let s = setup(&work, tx).await?;
            let line = confirmed(&s, tx).await?;
            let accepted = refresh(&work, tx, &s, line).await?;
            if !s.complete(accepted) {
                return Err(Error::validation(
                    "Resolve outstanding outside-processing receipts, or accept the vendor shortage on the operation, before closing production.",
                ));
            }
        }
        Ok(())
    }
}
#[methods(Transfer, addon = "mrp_subcontracting")]
impl Transfer {
    #[method(override)]
    async fn create(
        this: &RecordSet<Transfer>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut vals_list {
            for field in ["picking_id", "move_id"] {
                if vals.contains(field)
                    || this.env().context().contains(&format!("default_{field}"))
                {
                    return Err(Error::validation(
                        "The outside processing action owns its transfer and move links.",
                    ));
                }
                vals.insert(field.into(), Cell::Null);
            }
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }
    #[method]
    #[rpc(effect=write)]
    async fn action_vendor_transfer(
        this: &RecordSet<Transfer>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let r = this.ensure_one()?.as_records();
        r.check_access(tx, Operation::Read).await?;
        let work = r.related(tx, "workorder_id").await?;
        work.check_access(tx, Operation::Read).await?;
        let s = setup(&work, tx).await?;
        let old = tx
            .query(
                "SELECT picking_id FROM mrp_vendor_transfer WHERE id=$1 FOR UPDATE",
                &[&r.int()?],
            )
            .await?;
        if let Some(picking) = old[0].try_get::<_, Option<i64>>(0).map_err(db)? {
            r.env()
                .records("stock.picking")?
                .browse([picking])?
                .check_access(tx, Operation::Read)
                .await?;
            return Ok(form("stock.picking", "Vendor inventory transfer", picking));
        }
        let order = open_order(&work, tx).await?;
        confirmed(&s, tx).await?;
        let item = r.related(tx, "product_id").await?;
        let product = item.int()?;
        let Cell::Str(kind) = r.cell(tx, "kind").await? else {
            return Err(Error::user("Choose a vendor movement."));
        };
        let q = r.cell(tx, "quantity").await?;
        let (from, to) = match kind.as_ref() {
            "supply" => {
                if product!=s.product && tx.query("SELECT id FROM mrp_material WHERE production_id=$1 AND product_id=$2 AND role IN ('component','intermediate')",&[&order.int()?,&product]).await?.is_empty(){return Err(Error::user("Select the vendor subassembly or a material from this order."));}
                (s.stock, s.custody)
            }
            "accept" if product == s.product => (s.custody, s.stock),
            "return" if product == s.product => (s.stock, s.custody),
            "reject" if product == s.product => {
                let quarantine = r.related(tx, "quarantine_id").await?;
                if quarantine.is_empty()
                    || [s.stock, s.custody].contains(&quarantine.int()?)
                    || quarantine.related(tx, "company_id").await?.int()? != s.company
                    || quarantine.cell(tx, "usage").await? != Cell::Str("internal".into())
                {
                    return Err(Error::user("Choose a distinct company quarantine bin."));
                }
                (s.custody, quarantine.int()?)
            }
            _ => {
                return Err(Error::user(
                    "The item must match the outside operation's returned output.",
                ));
            }
        };
        let common = RawVals::new()
            .set_cell("company_id", Cell::Id(s.company))
            .set_cell("picking_type_id", Cell::Id(s.op_type))
            .set_cell("origin", order.cell(tx, "name").await?)
            .set_cell("location_id", Cell::Id(from))
            .set_cell("location_dest_id", Cell::Id(to));
        let doc = r
            .env()
            .records("stock.picking")?
            .create(
                tx,
                vec![common.clone().set_cell("partner_id", Cell::Id(s.vendor))],
            )
            .await?;
        let unit = item.cell(tx, "uom_id").await?;
        let movement = r
            .env()
            .records("stock.move")?
            .create(
                tx,
                vec![
                    common
                        .set_cell("product_id", Cell::Id(product))
                        .set_cell("uom_id", unit)
                        .set_cell("product_uom_qty", q)
                        .set_cell("picking_id", Cell::Id(doc.int()?)),
                ],
            )
            .await?;
        tx.execute(
            "UPDATE mrp_vendor_transfer SET picking_id=$2,move_id=$3 WHERE id=$1",
            &[&r.int()?, &doc.int()?, &movement.int()?],
        )
        .await?;
        tx.invalidate_records(r, None).await?;
        Ok(form(
            "stock.picking",
            "Vendor inventory transfer",
            doc.int()?,
        ))
    }
}

fn check_received(qty: Decimal, ordered: Decimal) -> Result<()> {
    if qty < Decimal::ZERO || qty > ordered {
        return Err(Error::validation(
            "Vendor returns and receipts must be within the processed order quantity.",
        ));
    }
    Ok(())
}
/// Follow native backorders and customer-initiated return chains to their original custody move.
async fn refresh(work: &Records, tx: &mut Transaction, s: &Setup, line: i64) -> Result<Decimal> {
    let sums=tx.query(
        "WITH RECURSIVE docs(id,kind,item,quarantine) AS (
            SELECT move_id,kind,product_id,quarantine_id FROM mrp_vendor_transfer
            WHERE workorder_id=$1 AND move_id IS NOT NULL
            UNION SELECT m.id,d.kind,d.item,d.quarantine FROM docs d JOIN stock_move m
            ON m.backorder_root_move_id=d.id OR m.origin_returned_move_id=d.id
        ), lines AS (
            SELECT d.kind,l.product_id,l.quantity_product_uom qty,l.location_id src,l.location_dest_id dst,
                   d.item,CASE WHEN d.kind='reject' THEN d.quarantine ELSE $3 END other
            FROM docs d JOIN stock_move_line l ON l.move_id=d.id WHERE l.membership='done' AND l.active
        ), movement AS (
            SELECT kind,product_id,CASE WHEN src=$2 THEN qty ELSE -qty END issued,
                   item=product_id AND ((src=$2 AND dst=other) OR (dst=$2 AND src=other)) valid
            FROM lines
        ), produced AS (
            SELECT COALESCE(SUM(CASE WHEN l.location_dest_id=$2 THEN l.quantity_product_uom
                     WHEN l.location_id=$2 THEN -l.quantity_product_uom ELSE 0 END),0) qty
            FROM mrp_event e JOIN stock_move_line l ON l.move_id=e.move_id
            WHERE e.workorder_id=$1 AND l.product_id=$4 AND l.membership='done' AND l.active)
        SELECT COALESCE(SUM(issued) FILTER (WHERE kind IN ('accept','return')),0),
               COALESCE(BOOL_AND(valid),true),
               (SELECT qty FROM produced)-COALESCE(SUM(issued) FILTER (WHERE product_id=$4),0)
        FROM movement",
        &[&work.int()?, &s.custody, &s.stock, &s.product],
    ).await?;
    if !sums[0].try_get::<_, bool>(1).map_err(db)? {
        return Err(Error::validation(
            "Use the recorded item, vendor custody, stock or quarantine bins for this operation's inventory movements.",
        ));
    }
    let quantity: Decimal = sums[0].try_get(0).map_err(db)?;
    check_received(quantity, s.quantity)?;
    if sums[0].try_get::<_, Decimal>(2).map_err(db)? < Decimal::ZERO {
        return Err(Error::validation(
            "This operation has not supplied or produced enough of the returned item at its vendor.",
        ));
    }
    tx.execute("UPDATE purchase_order_line SET qty_received=$2,qty_received_method='stock_moves' WHERE id=$1 AND (qty_received,qty_received_method) IS DISTINCT FROM ($2,'stock_moves')",&[&line,&quantity]).await?;
    work.env()
        .sudo(true)
        .records("purchase.order.line")?
        .browse([line])?
        .modified_external(tx, &["qty_received", "qty_received_method"])
        .await?;
    Ok(quantity)
}
#[extend(MoveLine, addon = "mrp_subcontracting")]
struct VendorCompletion {}
#[methods(MoveLine, addon = "mrp_subcontracting")]
impl VendorCompletion {
    #[method(override)]
    async fn _after_stock_completion(
        this: &RecordSet<MoveLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let r = this.as_records();
        let _: () = sup.call(tx, r, ()).await?;
        let rows=tx.query("WITH RECURSIVE parents(id) AS (SELECT move_id FROM stock_move_line WHERE id=ANY($1) UNION SELECT a FROM parents p JOIN stock_move m ON m.id=p.id CROSS JOIN LATERAL unnest(ARRAY[m.backorder_root_move_id,m.origin_returned_move_id]) AS ancestor(a) WHERE a IS NOT NULL)
            SELECT DISTINCT v.workorder_id FROM parents p JOIN mrp_vendor_transfer v ON v.move_id=p.id
            JOIN mrp_workorder w ON w.id=v.workorder_id JOIN mrp_production o ON o.id=w.production_id
            WHERE o.state<>'cancel' ORDER BY v.workorder_id",&[&r.ids()]).await?;
        // The goods of a cancelled order may still come back, but it buys no service any more.
        for row in rows {
            let work = r
                .env()
                .sudo(true)
                .records("mrp.workorder")?
                .browse([row.try_get::<_, i64>(0).map_err(db)?])?;
            let s = setup(&work, tx).await?;
            let line = confirmed(&s, tx).await?;
            let qty = refresh(&work, tx, &s, line).await?;
            if work
                .related(tx, "production_id")
                .await?
                .cell(tx, "state")
                .await?
                == Cell::Str("closed".into())
                && !s.complete(qty)
            {
                return Err(Error::validation(
                    "A closed production order's accepted service quantity cannot change.",
                ));
            }
        }
        Ok(())
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn partial_receipts_and_returns_preserve_service_limits() {
        assert!(check_received(3.into(), 10.into()).is_ok());
        assert!(check_received(0.into(), 10.into()).is_ok());
        assert!(check_received(11.into(), 10.into()).is_err());
        assert!(check_received((-1).into(), 10.into()).is_err());
    }
}
