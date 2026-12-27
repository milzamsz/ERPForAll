// SPDX-License-Identifier: MIT OR Apache-2.0
//! A physical kit is one SKU. Its posted transfer records the components, their lots and unit
//! costs and the resulting finished product. Reversals always use those posted facts.
use std::collections::BTreeMap;

use erp_addon_product::ProductProduct;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{Operation, ValueMap};

use crate::{QuantFilter, available_quantity};

#[derive(Default)]
pub(crate) struct AssemblyLines(pub BTreeMap<i64, (Option<i64>, i64)>);

/// A warehouse document first assembled in its own warehouse or disassembled against the
/// original assembly. Every transaction posts exactly one stock transfer.
#[model(name="stock.bundle.order", description="Bundle Assembly", rec_name="name", order="id desc",
    check_company_auto=true, company_access=direct(field="company_id",branch="exact",empty="deny"),
    constraints=[
        ("_positive","CHECK (quantity BETWEEN 1 AND 1000000)","Enter a whole number of bundles between 1 and 1,000,000."),
        ("_reversal_limit","CHECK (disassembled_qty BETWEEN 0 AND quantity)","Cannot disassemble more than the original assembly."),
        ("_picking","UNIQUE(picking_id)","A transfer belongs to one bundle order.")
    ])]
pub struct BundleOrder {
    /// Stable source document reference.
    #[field(char, readonly = true, copy = false, required = true, default = "New")]
    pub name: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        ondelete = "restrict",
        index = true
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.warehouse",
        required = true,
        check_company = true,
        ondelete = "restrict"
    )]
    pub warehouse_id: Option<RecId>,
    /// Defaults to warehouse stock. A selected bin must be within that stock subtree.
    #[field(
        many2one,
        comodel = "stock.location",
        check_company = true,
        ondelete = "restrict",
        string = "Assembly Bin"
    )]
    pub location_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        required = true,
        check_company = true,
        ondelete = "restrict",
        string = "Finished Bundle"
    )]
    pub product_id: Option<RecId>,
    #[field(integer, required = true, default = 1, string = "Number of Bundles")]
    pub quantity: i32,
    #[field(
        many2one,
        comodel = "stock.bundle.order",
        check_company = true,
        ondelete = "restrict",
        index = true,
        copy = false,
        string = "Disassemble From"
    )]
    pub original_id: Option<RecId>,
    /// Select one lot per lot-tracked item or as many individual serial numbers as consumed.
    #[field(
        many2many,
        comodel = "stock.lot",
        relation = "stock_bundle_order_lot_rel",
        column1 = "order_id",
        column2 = "lot_id",
        copy = false,
        string = "Component and Bundle Lots / Serials"
    )]
    pub lot_ids: Vec<RecId>,
    #[field(
        integer,
        readonly = true,
        copy = false,
        default = 0,
        string = "Already Disassembled"
    )]
    pub disassembled_qty: i32,
    #[field(
        many2one,
        comodel = "stock.picking",
        ondelete = "restrict",
        readonly = true,
        copy = false,
        check_company = true,
        string = "Stock Transfer"
    )]
    pub picking_id: Option<RecId>,
    /// Company currency frozen at posting for the two sides of this operation.
    #[field(
        many2one,
        comodel = "res.currency",
        readonly = true,
        copy = false,
        ondelete = "restrict"
    )]
    pub currency_id: Option<RecId>,
    /// Value reclassified between the finished SKU and components, in company currency.
    #[field(
        monetary,
        currency_field = "currency_id",
        readonly = true,
        copy = false,
        default = 0,
        groups = "stock.group_stock_manager",
        string = "Stock Value Transferred"
    )]
    pub stock_value: Decimal,
    #[field(selection,selection=[("draft","Draft"),("done","Posted")],default="draft",required=true,readonly=true,copy=false,string="Status")]
    pub state: Option<Arc<str>>,
}

/// SKU identity fence across companies. Only the posting service inserts it, once per SKU.
#[model(name="stock.bundle.recipe",description="Assembled SKU Composition",log_access=false, company_access=parent(edge="product_id"),
    constraints=[("_sku","UNIQUE(product_id)","A finished SKU identifies one composition.")])]
pub struct BundleRecipe {
    #[field(
        many2one,
        comodel = "product.product",
        required = true,
        ondelete = "restrict"
    )]
    pub product_id: Option<RecId>,
    #[field(text, required = true)]
    pub composition: Option<Arc<str>>,
}

fn frozen_recipe() -> Error {
    Error::user("The first posted assembly fixes this SKU's composition permanently.")
}

#[methods(BundleRecipe, addon = "stock")]
impl BundleRecipe {
    #[method(override)]
    async fn create(
        _this: &RecordSet<BundleRecipe>,
        _tx: &mut Transaction,
        _rows: Vec<RawVals>,
        _sup: Super,
    ) -> Result<Records> {
        Err(frozen_recipe())
    }
    #[method(override)]
    async fn write(
        _this: &RecordSet<BundleRecipe>,
        _tx: &mut Transaction,
        _vals: RawVals,
        _sup: Super,
    ) -> Result<()> {
        Err(frozen_recipe())
    }
    #[method(override)]
    async fn unlink(
        _this: &RecordSet<BundleRecipe>,
        _tx: &mut Transaction,
        _sup: Super,
    ) -> Result<()> {
        Err(frozen_recipe())
    }
    #[method(override)]
    async fn copy(
        _this: &RecordSet<BundleRecipe>,
        _tx: &mut Transaction,
        _default: Option<ValueMap>,
        _sup: Super,
    ) -> Result<Records> {
        Err(frozen_recipe())
    }
    #[method(override)]
    async fn upsert(
        _this: &RecordSet<BundleRecipe>,
        _tx: &mut Transaction,
        _call: erp_sdk::UpsertCall,
        _sup: Super,
    ) -> Result<erp_sdk::UpsertResult> {
        Err(frozen_recipe())
    }
}

type Recipe = BTreeMap<(i64, i64), Decimal>;

fn db(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Cannot read the bundle assembly ledger.").with_source(error)
}

fn overflow() -> Error {
    Error::validation("The bundle quantity or value exceeds the supported range.")
}

fn compose(doc: &Json) -> Result<Recipe> {
    if doc["mode"] != "stock" {
        return Err(Error::validation(
            "Select a ready-stock bundle for assembly.",
        ));
    }
    let mut parts = Recipe::new();
    for s in doc["slots"]
        .as_array()
        .filter(|r| !r.is_empty())
        .ok_or_else(|| Error::validation("Add components to the bundle first."))?
    {
        let product = s["default_product_id"]
            .as_i64()
            .ok_or_else(|| Error::validation("Choose a component product."))?;
        let unit = s["uom_id"]
            .as_i64()
            .ok_or_else(|| Error::validation("Set the component inventory unit."))?;
        let qty = s["qty"]
            .as_str()
            .and_then(|v| Decimal::from_str_exact(v).ok())
            .filter(|v| *v > Decimal::ZERO)
            .ok_or_else(|| Error::validation("Enter a positive component quantity."))?;
        let n = parts.entry((product, unit)).or_default();
        *n = n.checked_add(qty).ok_or_else(overflow)?;
    }
    Ok(parts)
}

fn identity(recipe: &Recipe, unit: i64) -> String {
    json!([
        unit,
        recipe
            .iter()
            .map(|((product, unit), qty)| json!([product, unit, qty.normalize().to_string()]))
            .collect::<Vec<_>>()
    ])
    .to_string()
}

async fn check_definition(p: &Records, tx: &mut Transaction, definition: &str) -> Result<()> {
    let rows = tx
        .query(
            "SELECT composition FROM stock_bundle_recipe WHERE product_id=$1",
            &[&p.int()?],
        )
        .await?;
    if let Some(row) = rows.first() {
        let expected: String = row.try_get(0).map_err(db)?;
        let doc: Json = erp_sdk::serde_json::from_str(definition).map_err(db)?;
        let changed = doc["mode"] != "stock"
            || identity(&compose(&doc)?, p.related(tx, "uom_id").await?.int()?) != expected;
        if changed {
            return Err(new_sku());
        }
    }
    Ok(())
}

pub(crate) const FROZEN_SKU: &str = "This SKU already identifies an assembled bundle. Use a different SKU for a different physical composition.";

fn new_sku() -> Error {
    Error::user(FROZEN_SKU)
}

#[extend(ProductProduct, addon = "stock")]
struct FrozenPhysicalRecipe {}

#[methods(ProductProduct, addon = "stock")]
impl FrozenPhysicalRecipe {
    #[method(override)]
    async fn _bundle_definition_v1(
        this: &RecordSet<ProductProduct>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<String> {
        let definition: String = sup.call(tx, this.as_records(), ()).await?;
        check_definition(this.as_records(), tx, &definition).await?;
        Ok(definition)
    }
}

pub(crate) async fn guard_return(tx: &mut Transaction, ids: &[i64]) -> Result<()> {
    if !ids.is_empty()
        && !tx
            .query(
                "SELECT id FROM stock_bundle_order WHERE picking_id=ANY($1) LIMIT 1",
                &[&ids],
            )
            .await?
            .is_empty()
    {
        return Err(Error::user(
            "Use Disassemble on the original bundle assembly to reverse its stock and value together.",
        ));
    }
    Ok(())
}

const MANAGED: [&str; 6] = [
    "state",
    "name",
    "picking_id",
    "disassembled_qty",
    "stock_value",
    "currency_id",
];

async fn lock_drafts(records: &Records, tx: &mut Transaction) -> Result<()> {
    tx.flush().await?;
    let rows = tx
        .query(
            "SELECT state FROM stock_bundle_order WHERE id=ANY($1) ORDER BY id FOR UPDATE",
            &[&records.ids()],
        )
        .await?;
    for row in rows {
        if row.try_get::<_, String>(0).map_err(db)? != "draft" {
            return Err(Error::user("Posted bundle orders are immutable."));
        }
    }
    Ok(())
}

#[methods(BundleOrder, addon = "stock")]
impl BundleOrder {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<BundleOrder>,
        tx: &mut Transaction,
        fields: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut defaults: ValueMap = sup.call(tx, this.as_records(), (fields.clone(),)).await?;
        if fields.iter().any(|f| f == "company_id")
            && !defaults.contains_key("company_id")
            && let Some(id) = this.env().company_id()?
        {
            defaults.insert("company_id".into(), Value::Int(id));
        }
        Ok(defaults)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<BundleOrder>,
        tx: &mut Transaction,
        mut rows: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut rows {
            if vals.contains("picking_id") && !matches!(vals.get("picking_id"), Some(Cell::Null))
                || matches!(vals.get("state"),Some(v) if *v!=Cell::Str("draft".into()))
                || matches!(vals.get("disassembled_qty"),Some(v) if *v!=Cell::Int(0))
            {
                return Err(Error::validation(
                    "A bundle operation must start as a draft.",
                ));
            }
            if matches!(vals.get("stock_value"), Some(value) if *value != Cell::Decimal(Decimal::ZERO) && *value != Cell::Null)
                || matches!(vals.get("currency_id"),Some(value) if *value!=Cell::Null)
            {
                return Err(Error::validation(
                    "The posting service records transferred stock value and currency.",
                ));
            }
            vals.remove("stock_value");
            vals.insert("currency_id".into(), Cell::Null);
            vals.insert("state".into(), Cell::Str("draft".into()));
            vals.insert("picking_id".into(), Cell::Null);
            vals.insert("disassembled_qty".into(), Cell::Int(0));
            vals.insert("name".into(), Cell::Str("New".into()));
            if !vals.contains("company_id")
                && let Some(id) = this.env().company_id()?
            {
                vals.insert("company_id".into(), Cell::Id(id));
            }
        }
        let orders: Records = sup.call(tx, this.as_records(), (rows,)).await?;
        tx.flush().await?;
        tx.execute(
            "UPDATE stock_bundle_order SET name='KIT/'||id::text,stock_value=0 WHERE id=ANY($1)",
            &[&orders.ids()],
        )
        .await?;
        orders
            .modified_external(tx, &["name", "stock_value"])
            .await?;
        Ok(orders)
    }
    #[method(override)]
    async fn write(
        this: &RecordSet<BundleOrder>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        this.as_records().check_access(tx, Operation::Write).await?;
        if MANAGED.iter().any(|f| vals.contains(f)) {
            return Err(Error::validation(
                "Only posting may set the bundle operation status or stock transfer.",
            ));
        }
        let lots_changed = vals.contains("lot_ids");
        let orders = this.as_records();
        lock_drafts(orders, tx).await?;
        let () = sup.call(tx, orders, (vals,)).await?;
        if lots_changed {
            // A relation-only edit may touch just the join table. Publish a new parent tuple
            // so posting from an older repeatable-read snapshot retries instead of using old lots.
            tx.execute(
                "UPDATE stock_bundle_order SET write_date=now() AT TIME ZONE 'UTC',write_uid=$2 WHERE id=ANY($1)",
                &[&orders.ids(),&orders.env().uid()],
            ).await?;
            tx.invalidate_records(orders, Some(&["write_uid"])).await?;
            orders.modified_external(tx, &["write_date"]).await?;
        }
        Ok(())
    }
    #[method(override)]
    async fn unlink(this: &RecordSet<BundleOrder>, tx: &mut Transaction, sup: Super) -> Result<()> {
        this.as_records()
            .check_access(tx, Operation::Unlink)
            .await?;
        lock_drafts(this.as_records(), tx).await?;
        sup.call(tx, this.as_records(), ()).await
    }
    #[method(override)]
    async fn upsert(
        this: &RecordSet<BundleOrder>,
        tx: &mut Transaction,
        _call: erp_sdk::UpsertCall,
        _sup: Super,
    ) -> Result<erp_sdk::UpsertResult> {
        this.as_records()
            .check_access(tx, Operation::Create)
            .await?;
        this.as_records().check_access(tx, Operation::Write).await?;
        Err(Error::validation(
            "Create or post bundle documents individually.",
        ))
    }
    /// Start a reversal against the original assembly, with its remaining quantity.
    #[method]
    #[rpc(effect=read)]
    pub async fn action_disassemble(
        this: &RecordSet<BundleOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let o = this.ensure_one()?.as_records();
        o.check_access(tx, Operation::Read).await?;
        if o.cell(tx, "state").await? != Cell::Str("done".into())
            || o.cell(tx, "original_id").await? != Cell::Null
        {
            return Err(Error::user("Select a posted assembly."));
        }
        let qty = integer(o, tx, "quantity").await? - integer(o, tx, "disassembled_qty").await?;
        if qty == 0 {
            return Err(Error::user("The entire assembly was already disassembled."));
        }
        Ok(Value::Json(Arc::new(
            json!({"type":"ir.actions.act_window","name":"Disassemble Bundle","res_model":"stock.bundle.order","views":[[false,"form"]],"target":"current","context":{
                "default_original_id":o.int()?,"default_product_id":o.related(tx,"product_id").await?.int()?,
                "default_warehouse_id":o.related(tx,"warehouse_id").await?.int()?,
                "default_location_id":o.related(tx,"location_id").await?.int()?, "default_company_id":o.related(tx,"company_id").await?.int()?,"default_quantity":qty
            }}),
        )))
    }
    /// A valuation bridge checks its cost policy before admitting any physical movement.
    #[method]
    async fn _check_bundle_value(
        _this: &RecordSet<BundleOrder>,
        _tx: &mut Transaction,
        _products: Vec<i64>,
        _signed_quantities: Vec<Decimal>,
    ) -> Result<()> {
        Ok(())
    }

    /// A financial addon can replace the operational estimate with posted component cost.
    #[method]
    async fn _posted_bundle_value(
        _this: &RecordSet<BundleOrder>,
        _tx: &mut Transaction,
        estimate: Decimal,
    ) -> Result<Decimal> {
        Ok(estimate)
    }

    /// Both sides of the inventory transfer and the historical balance commit together.
    #[method]
    #[rpc(effect=write)]
    pub async fn action_post(this: &RecordSet<BundleOrder>, tx: &mut Transaction) -> Result<()> {
        let o = this
            .ensure_one()?
            .as_records()
            .with_env(this.env().without_default_overrides());
        o.check_access(tx, Operation::Write).await?;
        tx.savepoint(async move |tx| post(&o, tx).await).await
    }
}

async fn integer(rec: &Records, tx: &mut Transaction, name: &str) -> Result<i32> {
    match rec.cell(tx, name).await? {
        Cell::Int(n) => Ok(n),
        _ => Err(Error::invariant(format!("Invalid bundle {name}."))),
    }
}

#[derive(Clone)]
struct Movement {
    product: i64,
    unit: i64,
    /// Quantity per finished unit, in the product's inventory unit.
    quantity: Decimal,
    cost: Decimal,
    lot: Option<i64>,
    finished: bool,
}

async fn compile_moves(
    o: &Records,
    tx: &mut Transaction,
    qty: i32,
    product: &Records,
) -> Result<Vec<Movement>> {
    let wire: String = product.call(tx, "_bundle_definition_v1", ()).await?;
    let recipe = compose(&erp_sdk::serde_json::from_str(&wire).map_err(db)?)?;
    let pid = product.int()?;
    let unit = product.related(tx, "uom_id").await?.int()?;
    let definition = identity(&recipe, unit);
    let pinned = tx
        .query(
            "WITH saved AS MATERIALIZED (
                 SELECT id,composition FROM stock_bundle_recipe WHERE product_id=$1
             ), inserted AS (
                 INSERT INTO stock_bundle_recipe(product_id,composition)
                 SELECT $1,$2 WHERE NOT EXISTS (SELECT 1 FROM saved)
                 ON CONFLICT (product_id) DO UPDATE SET composition=EXCLUDED.composition
                 WHERE stock_bundle_recipe.composition=EXCLUDED.composition RETURNING id
             ) SELECT false FROM saved WHERE composition=$2 UNION ALL SELECT true FROM inserted",
            &[&pid, &definition],
        )
        .await?;
    let [pinned] = pinned.as_slice() else {
        return Err(new_sku());
    };
    if pinned.try_get::<_, bool>(0).map_err(db)? {
        // Publish new tuple versions once, when a SKU first acquires an identity. A competing
        // catalog edit from a stale repeatable-read snapshot then retries against the fence.
        let template = product.related(tx, "product_tmpl_id").await?.int()?;
        let touched = tx.execute(
            "UPDATE product_template SET write_date=write_date WHERE id=$1 AND is_prepacked_bundle AND is_storable AND type='consu' AND uom_id=$2",
            &[&template, &unit],
        ).await?;
        let variant = tx.execute(
            "UPDATE product_product SET write_date=write_date WHERE id=$1 AND product_tmpl_id=$2",
            &[&pid,&template],
        ).await?;
        if touched != 1 || variant != 1 {
            return Err(new_sku());
        }
    }

    let mut lots = BTreeMap::<i64, Vec<i64>>::new();
    let selected = o
        .with_env(o.env().sudo(true))
        .with_context([("active_test", Value::Bool(false))])
        .related(tx, "lot_ids")
        .await?
        .with_env(o.env().clone());
    selected.check_access(tx, Operation::Read).await?;
    if !selected.is_empty() {
        crate::features::require(
            o.env(),
            tx,
            crate::features::LOTS,
            "Company-wide lot tracking",
        )
        .await?;
    }
    for lot in selected.iter() {
        if matches!(lot.cell(tx,"company_id").await?,Cell::Id(c) if Some(c)!=o.env().company_id()?)
        {
            return Err(Error::validation(
                "Bundle lots must be shared or belong to the operation company.",
            ));
        }
        lots.entry(lot.related(tx, "product_id").await?.int()?)
            .or_default()
            .push(lot.int()?);
    }

    let mut movements = Vec::new();
    let mut finished_cost = Decimal::ZERO;
    let mut tracked_components = false;
    for ((item, unit), n) in recipe.into_iter().chain([((pid, unit), Decimal::ONE)]) {
        let finished = item == pid;
        let p = o.env().records("product.product")?.browse([item])?;
        let t = p.related(tx, "product_tmpl_id").await?;
        if t.cell(tx, "is_storable").await? != Cell::Bool(true) {
            return Err(Error::validation(
                "Every item in a physical assembly must track inventory.",
            ));
        }
        let costs: Vec<Decimal> = p.call(tx, "_get_standard_price", ()).await?;
        let [current_cost] = costs.as_slice() else {
            return Err(Error::invariant("Missing bundle stock unit cost."));
        };
        let cost = if finished {
            finished_cost
        } else {
            *current_cost
        };
        if cost < Decimal::ZERO {
            return Err(Error::validation(
                "The bundle component cost must be nonnegative.",
            ));
        }
        if !finished {
            finished_cost = finished_cost
                .checked_add(cost.checked_mul(n).ok_or_else(overflow)?)
                .ok_or_else(overflow)?;
        }
        let Cell::Str(tracking) = t.cell(tx, "tracking").await? else {
            return Err(Error::invariant("Missing product tracking policy."));
        };
        if finished {
            validate_finished_tracking(tracked_components, &tracking)?;
        } else {
            tracked_components |= &*tracking != "none";
        }
        let ids = lots.remove(&item).unwrap_or_default();
        let rows = tracked_parts(&tracking, qty, n, &ids)?;
        for (lot, quantity) in rows {
            movements.push(Movement {
                product: item,
                unit,
                quantity,
                cost,
                lot,
                finished,
            });
        }
    }
    if !lots.is_empty() {
        return Err(Error::validation(
            "Remove lots or serials for products outside this bundle.",
        ));
    }
    Ok(movements)
}

fn validate_finished_tracking(tracked_components: bool, tracking: &str) -> Result<()> {
    if tracked_components && tracking != "serial" {
        return Err(Error::validation(
            "Use serial tracking on the finished SKU when its components carry lots or serial numbers, so an unpacked unit restores its own components.",
        ));
    }
    Ok(())
}

fn tracked_parts(
    tracking: &str,
    qty: i32,
    per_kit: Decimal,
    ids: &[i64],
) -> Result<Vec<(Option<i64>, Decimal)>> {
    match tracking {
        "none" if ids.is_empty() => Ok(vec![(None, per_kit)]),
        "lot" if ids.len() == 1 && qty == 1 => Ok(vec![(Some(ids[0]), per_kit)]),
        "serial" if qty == 1 && per_kit == Decimal::from(ids.len() as u64) => {
            Ok(ids.iter().map(|id| (Some(*id), Decimal::ONE)).collect())
        }
        _ => Err(Error::validation(
            "For lot/serial tracking, post one bundle per order. Select one lot per lot-tracked product and one serial per physical unit. Leave untracked products without lots.",
        )),
    }
}

async fn reverse_moves(
    o: &Records,
    tx: &mut Transaction,
    qty: i32,
    source: &Records,
) -> Result<Vec<Movement>> {
    source.check_access(tx, Operation::Write).await?;
    let company = o.related(tx, "company_id").await?.int()?;
    let product = o.related(tx, "product_id").await?.int()?;
    if !o.related(tx, "lot_ids").await?.is_empty() {
        return Err(Error::validation(
            "A disassembly uses the lots of its original assembly.",
        ));
    }
    let rows = tx.query(
        "UPDATE stock_bundle_order
           SET disassembled_qty=disassembled_qty+$4, write_uid=$5, write_date=now() AT TIME ZONE 'UTC'
         WHERE id=$1 AND company_id=$2 AND product_id=$3 AND original_id IS NULL
           AND state='done' AND quantity-disassembled_qty >= $4
         RETURNING picking_id,quantity",
        &[&source.int()?, &company, &product, &qty, &o.env().uid()],
    ).await?;
    let [r] = rows.as_slice() else {
        return Err(Error::user(
            "Choose a posted assembly of this company and SKU with enough units remaining.",
        ));
    };
    let transfer: i64 = r.try_get(0).map_err(db)?;
    let source_qty: i32 = r.try_get(1).map_err(db)?;
    tx.invalidate_records(source, Some(&["write_uid"])).await?;
    source
        .modified_external(tx, &["disassembled_qty", "write_date"])
        .await?;
    let source_picking = o.env().records("stock.picking")?.browse([transfer])?;
    source_picking.check_access(tx, Operation::Read).await?;
    let rows = tx.query(
        "SELECT m.product_id,m.uom_id,l.lot_id,l.quantity_product_uom,m.price_unit,m.id,l.id
         FROM stock_move m JOIN stock_move_line l ON l.move_id=m.id AND l.membership='done' AND l.active
         WHERE m.picking_id=$1 AND m.company_id=$2 AND m.state='done' ORDER BY m.id,l.id",
        &[&transfer,&company]).await?;
    for (model, index) in [("stock.move", 5), ("stock.move.line", 6)] {
        let ids = rows
            .iter()
            .map(|r| r.try_get::<_, i64>(index).map_err(db))
            .collect::<Result<Vec<_>>>()?;
        o.env()
            .records(model)?
            .browse(ids)?
            .check_access(tx, Operation::Read)
            .await?;
    }
    let mut moves = Vec::with_capacity(rows.len());
    for row in rows {
        let id: i64 = row.try_get(0).map_err(db)?;
        let total: Decimal = row.try_get(3).map_err(db)?;
        let quantity = total
            .checked_div(Decimal::from(source_qty))
            .ok_or_else(overflow)?;
        moves.push(Movement {
            product: id,
            unit: row.try_get(1).map_err(db)?,
            lot: row.try_get(2).map_err(db)?,
            quantity,
            cost: row.try_get(4).map_err(db)?,
            finished: id == product,
        });
    }
    if moves.is_empty() {
        return Err(Error::invariant(
            "The original bundle transfer has no completed movements.",
        ));
    }
    Ok(moves)
}

async fn post(order: &Records, tx: &mut Transaction) -> Result<()> {
    tx.flush().await?;
    let state = tx
        .query(
            "SELECT state,company_id,original_id FROM stock_bundle_order WHERE id=$1 FOR UPDATE",
            &[&order.int()?],
        )
        .await?;
    let [row] = state.as_slice() else {
        return Err(Error::missing("Bundle operation not found."));
    };
    if row.try_get::<_, String>(0).map_err(db)? == "done" {
        return Ok(());
    }
    let company: i64 = row.try_get(1).map_err(db)?;
    let env = order.env().with_company(company)?;
    let o = order.with_env(env.clone());
    let product = o.related(tx, "product_id").await?;
    let warehouse = o.related(tx, "warehouse_id").await?;
    if warehouse.cell(tx, "company_id").await? != Cell::Id(company)
        || warehouse.cell(tx, "active").await? != Cell::Bool(true)
    {
        return Err(Error::validation(
            "Use an active warehouse belonging to the operation company.",
        ));
    }
    let root = warehouse.related(tx, "lot_stock_id").await?;
    let selected = o.related(tx, "location_id").await?;
    let location = if selected.is_empty() {
        root.clone()
    } else {
        selected
    };
    let Cell::Str(root_path) = root.cell(tx, "parent_path").await? else {
        return Err(Error::validation(
            "The warehouse stock location is missing its hierarchy.",
        ));
    };
    let Cell::Str(path) = location.cell(tx, "parent_path").await? else {
        return Err(Error::validation(
            "The assembly bin is missing its location hierarchy.",
        ));
    };
    if !path.starts_with(root_path.as_ref()) {
        return Err(Error::validation(
            "Choose an assembly bin within this warehouse's stock location.",
        ));
    }
    if location.cell(tx, "usage").await? != Cell::Str("internal".into())
        || location.cell(tx, "active").await? != Cell::Bool(true)
        || location.cell(tx, "company_id").await? != Cell::Id(company)
    {
        return Err(Error::validation(
            "Configure an active internal warehouse stock location.",
        ));
    }
    // In a single-location warehouse the stock addon hides its internal operation type
    // from the transfer menu. It still owns this warehouse's internal reference sequence.
    let op = warehouse
        .with_context([("active_test", Value::Bool(false))])
        .related(tx, "int_type_id")
        .await?;
    if op.is_empty()
        || op.cell(tx, "code").await? != Cell::Str("internal".into())
        || op.cell(tx, "company_id").await? != Cell::Id(company)
    {
        return Err(Error::validation(
            "Configure the warehouse's internal operation type.",
        ));
    }
    let xmlid = erp_sdk::script::XmlId::parse("stock.stock_location_kitting").map_err(db)?;
    let production = erp_sdk::script::env_ref(tx, &env, &xmlid, true)
        .await?
        .ok_or_else(|| Error::missing("The bundle assembly location is missing."))?;
    if production.model_name() != "stock.location"
        || production.cell(tx, "usage").await? != Cell::Str("production".into())
        || production.cell(tx, "active").await? != Cell::Bool(true)
        || matches!(production.cell(tx,"company_id").await?,Cell::Id(other) if other!=company)
    {
        return Err(Error::validation(
            "Restore the active virtual bundle production location.",
        ));
    }

    let qty = integer(&o, tx, "quantity").await?;
    let original: Option<i64> = row.try_get(2).map_err(db)?;
    let source = env.records("stock.bundle.order")?.browse(original)?;
    let reversing = !source.is_empty();
    let currency = o
        .related(tx, "company_id")
        .await?
        .related(tx, "currency_id")
        .await?
        .int()?;
    if reversing && source.cell(tx, "currency_id").await? != Cell::Id(currency) {
        return Err(Error::user(
            "The company currency changed after the original bundle assembly. Reverse it in its original currency.",
        ));
    }
    let movements = if reversing {
        reverse_moves(&o, tx, qty, &source).await?
    } else {
        compile_moves(&o, tx, qty, &product).await?
    };
    let mut unit_quantities = BTreeMap::<i64, Decimal>::new();
    for movement in &movements {
        let entry = unit_quantities.entry(movement.product).or_default();
        let delta = if movement.finished {
            movement.quantity
        } else {
            -movement.quantity
        };
        *entry = entry.checked_add(delta).ok_or_else(overflow)?;
    }
    let (products, quantities): (Vec<_>, Vec<_>) = unit_quantities.into_iter().unzip();
    o.call::<_, ()>(tx, "_check_bundle_value", (products, quantities))
        .await?;
    let transferred_value = movements
        .iter()
        .filter(|m| m.finished)
        .try_fold(Decimal::ZERO, |sum, m| {
            sum.checked_add(m.quantity.checked_mul(m.cost).ok_or_else(overflow)?)
                .ok_or_else(overflow)
        })?
        .checked_mul(Decimal::from(qty))
        .ok_or_else(overflow)?;
    let stock_location = location.int()?;
    let production_id = production.int()?;
    let common = RawVals::new()
        .set_cell("company_id", Cell::Id(company))
        .set_cell("picking_type_id", Cell::Id(op.int()?))
        .set_cell("origin", o.cell(tx, "name").await?);
    let now = Cell::DateTime(tx.now().unwrap_or_else(DateTime::now));
    let picking = crate::features::create_derived(
        &env.records("stock.picking")?,
        tx,
        vec![
            common
                .clone()
                .set_cell("location_id", Cell::Id(stock_location))
                .set_cell("location_dest_id", Cell::Id(production_id))
                .set_cell("scheduled_date", now.clone()),
        ],
    )
    .await?;
    // Link the draft in this savepoint so valuation admission recognizes both legs before it
    // takes stock locks. A refusal rolls the transfer and this link back together.
    o.write_base(
        tx,
        RawVals::new().set_cell("picking_id", Cell::Id(picking.int()?)),
    )
    .await?;
    tx.flush().await?;
    let mut rows = Vec::with_capacity(movements.len());
    for item in &movements {
        let p = env.records("product.product")?.browse([item.product])?;
        if p.related(tx, "uom_id").await?.int()? != item.unit
            || p.cell(tx, "is_storable").await? != Cell::Bool(true)
        {
            return Err(Error::validation(
                "The product no longer tracks stock in the unit recorded for this assembly.",
            ));
        }
        let take = item.finished == reversing;
        let quantity = item
            .quantity
            .checked_mul(Decimal::from(qty))
            .ok_or_else(overflow)?;
        if take {
            let filter = QuantFilter::new(company, item.product, stock_location)
                .strict(true)
                .tracked(item.lot.is_some())
                .lot_id(item.lot);
            if available_quantity(tx, &filter, false).await? < quantity {
                return Err(Error::user(format!(
                    "Not enough free stock of product {} at the warehouse stock location for this operation.",
                    item.product
                )));
            }
        }
        let (from, to) = if take {
            (stock_location, production_id)
        } else {
            (production_id, stock_location)
        };
        rows.push(
            common
                .clone()
                .set_cell("picking_id", Cell::Id(picking.int()?))
                .set_cell("product_id", Cell::Id(item.product))
                .set_cell("uom_id", Cell::Id(item.unit))
                .set_cell("product_uom_qty", Cell::Decimal(quantity))
                .set_cell("price_unit", Cell::Decimal(item.cost))
                .set_cell("location_id", Cell::Id(from))
                .set_cell("location_dest_id", Cell::Id(to))
                .set_cell("date", now.clone()),
        );
    }
    let stock_moves = env.records("stock.move")?.create(tx, rows).await?;
    if stock_moves.len() != movements.len() {
        return Err(Error::invariant("The bundle transfer lost a movement."));
    }
    let placements = stock_moves
        .ids()
        .into_iter()
        .zip(&movements)
        .map(|(id, m)| {
            let destination = if m.finished == reversing {
                production_id
            } else {
                stock_location
            };
            (id, (m.lot, destination))
        })
        .collect();
    let previous = std::mem::replace(&mut tx.extension::<AssemblyLines>().0, placements);
    let validation = picking
        .call::<(), ()>(tx, "_validate_automatic_transfer", ())
        .await;
    tx.extension::<AssemblyLines>().0 = previous;
    validation?;
    if picking.cell(tx, "state").await? != Cell::Str("done".into()) {
        return Err(Error::invariant("The bundle transfer was not completed."));
    }
    // Validation now holds the affected quant rows. Verify the physical inputs against their
    // final free balance even in a warehouse that normally permits negative stock.
    let short=tx.query(
        "SELECT q.product_id FROM stock_move_line l
         JOIN stock_quant q ON q.company_id=l.company_id AND q.product_id=l.product_id
           AND q.location_id=l.location_id AND q.lot_id IS NOT DISTINCT FROM l.lot_id
           AND q.package_id IS NOT DISTINCT FROM l.package_id AND q.owner_id IS NOT DISTINCT FROM l.owner_id
         WHERE l.picking_id=$1 AND l.location_id=$2 AND l.membership='done' AND l.active
           AND q.quantity<q.reserved_quantity LIMIT 1",
         &[&picking.int()?,&stock_location],
    ).await?;
    if !short.is_empty() {
        return Err(Error::user(
            "The available stock changed. Reserve sufficient stock for the bundle and retry.",
        ));
    }
    let transferred_value: Decimal = o
        .call(tx, "_posted_bundle_value", (transferred_value,))
        .await?;
    // ORM relation writes notify both ends of a changed edge. The value itself is
    // manager-readable but is maintained by posting for every authorized stock operator.
    o.write_base(
        tx,
        RawVals::new()
            .set_cell("state", Cell::Str("done".into()))
            .set_cell("currency_id", Cell::Id(currency))
            .set_cell("location_id", Cell::Id(stock_location)),
    )
    .await?;
    tx.flush().await?;
    tx.execute(
        "UPDATE stock_bundle_order SET stock_value=$2 WHERE id=$1",
        &[&o.int()?, &transferred_value],
    )
    .await?;
    o.modified_external(tx, &["stock_value"]).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn physical_identity_is_independent_of_slot_order_and_commercial_labels() -> Result<()> {
        let mut doc = json!({"mode":"stock","slots":[
            {"default_product_id":8,"uom_id":3,"qty":"2.50"},
            {"default_product_id":9,"uom_id":3,"qty":"1"},
            {"default_product_id":8,"uom_id":3,"qty":"0.50"}]});
        let a = identity(&compose(&doc)?, 3);
        doc["slots"] = json!([{"default_product_id":9,"uom_id":3,"qty":"1.0","name":"New label"},
            {"default_product_id":8,"uom_id":3,"qty":"3"}]);
        assert_eq!(a, identity(&compose(&doc)?, 3));
        doc["slots"][1]["qty"] = json!("2");
        assert_ne!(a, identity(&compose(&doc)?, 3));
        assert_ne!(a, identity(&compose(&doc)?, 4));
        doc["mode"] = json!("pick");
        assert!(compose(&doc).is_err());
        Ok(())
    }

    #[test]
    fn only_unambiguous_lot_and_serial_lineage_can_be_reversed() -> Result<()> {
        assert_eq!(
            tracked_parts("serial", 1, Decimal::from(2), &[7, 8])?,
            vec![(Some(7), Decimal::ONE), (Some(8), Decimal::ONE)]
        );
        validate_finished_tracking(true, "serial")?;
        validate_finished_tracking(false, "none")?;
        assert!(validate_finished_tracking(true, "lot").is_err());
        assert!(validate_finished_tracking(true, "none").is_err());
        assert!(tracked_parts("serial", 2, Decimal::ONE, &[7, 8]).is_err());
        assert!(tracked_parts("lot", 1, Decimal::ONE, &[]).is_err());
        assert!(tracked_parts("none", 1, Decimal::ONE, &[3]).is_err());
        Ok(())
    }
}
