// SPDX-License-Identifier: MIT OR Apache-2.0
//! Storage placement shared by the operator preview, move-line suggestions and final validation.

use crate::move_lines::{DeferSettle, join_meeting_lines, write_completion_field};
use erp_sdk::prelude::*;
use std::collections::{BTreeMap, BTreeSet};

/// `stock.putaway.rule`: where goods arriving at a location are stored.
#[model(
    name = "stock.putaway.rule",
    description = "Putaway Rule",
    order = "sequence, product_id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct StockPutawayRule {
    /// Product the rule applies to; empty with an empty category means every product.
    #[field(
        many2one,
        comodel = "product.product",
        ondelete = "cascade",
        index = "btree_not_null",
        check_company = true,
        string = "Product"
    )]
    pub product_id: Option<RecId>,
    /// Product category the rule applies to.
    #[field(
        many2one,
        comodel = "product.category",
        ondelete = "cascade",
        index = "btree_not_null",
        string = "Product Category"
    )]
    pub category_id: Option<RecId>,
    /// Location the goods arrive in.
    #[field(
        many2one,
        comodel = "stock.location",
        required = true,
        ondelete = "cascade",
        index = true,
        check_company = true,
        string = "When product arrives in"
    )]
    pub location_in_id: Option<RecId>,
    /// Location the goods are stored in.
    #[field(
        many2one,
        comodel = "stock.location",
        required = true,
        ondelete = "cascade",
        check_company = true,
        string = "Store to sublocation"
    )]
    pub location_out_id: Option<RecId>,
    /// Priority: lower first.
    #[field(integer, default = 0, string = "Priority")]
    pub sequence: i32,
    /// Owning company.
    #[field(
        many2one,
        comodel = "res.company",
        required = true,
        index = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Package types the rule applies to; empty means any.
    #[field(
        many2many,
        comodel = "stock.package.type",
        relation = "stock_package_type_stock_putaway_rule_rel",
        column1 = "stock_putaway_rule_id",
        column2 = "stock_package_type_id",
        check_company = true,
        string = "Package Type"
    )]
    pub package_type_ids: Vec<RecId>,
    #[field(
        many2one,
        comodel = "stock.storage.category",
        ondelete = "cascade",
        check_company = true,
        string = "Storage Category"
    )]
    pub storage_category_id: Option<RecId>,
    /// Archived rules are ignored.
    #[field(boolean, default = true)]
    pub active: bool,
    /// How a sublocation is chosen below the target.
    #[field(
        selection,
        selection = [
            ("no", "No"),
            ("last_used", "Last Used"),
            ("closest_location", "Closest Location")
        ],
        default = "no"
    )]
    pub sublocation: Option<Arc<str>>,
}

fn db_err(e: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("A stock putaway rule or storage category could not be read.").with_source(e)
}

#[derive(Clone)]
struct Container {
    id: Option<i64>,
    kind: Option<i64>,
    tare: Decimal,
}

#[derive(Clone)]
pub(super) struct Load {
    product: i64,
    quantity: Decimal,
    unit_weight: Decimal,
    containers: Vec<Container>,
}

impl Load {
    pub(super) async fn read(
        tx: &mut Transaction,
        company: i64,
        product: i64,
        quantity: Decimal,
        package: Option<i64>,
        package_type: Option<i64>,
    ) -> Result<Self> {
        let row = tx
            .query(
                "SELECT COALESCE(pt.weight,0)
            FROM product_product p
            JOIN product_template pt ON pt.id=p.product_tmpl_id
            WHERE p.id=$1
            AND (pt.company_id IS NULL OR pt.company_id=$2)",
                &[&product, &company],
            )
            .await?;
        let unit_weight = row
            .first()
            .ok_or_else(|| Error::user("Choose a product in the placement company."))?
            .try_get(0)
            .map_err(db_err)?;
        let mut containers = Vec::new();
        if let Some(id) = package {
            for r in tx
                .query(
                    "SELECT a.id,t.id,COALESCE(t.base_weight,0),t.company_id
            FROM stock_package p
            JOIN stock_package a ON p.parent_path LIKE a.parent_path || '%'
            LEFT
            JOIN stock_package_type t ON t.id=a.package_type_id
            WHERE p.id=$1
            ORDER BY a.parent_path",
                    &[&id],
                )
                .await?
            {
                if r.try_get::<_, Option<i64>>(3)
                    .map_err(db_err)?
                    .is_some_and(|id| id != company)
                {
                    return Err(Error::validation(
                        "The handling unit contains a package type belonging to another company.",
                    ));
                }
                containers.push(Container {
                    id: Some(r.try_get(0).map_err(db_err)?),
                    kind: r.try_get(1).map_err(db_err)?,
                    tare: r.try_get(2).map_err(db_err)?,
                });
            }
        } else if let Some(kind) = package_type {
            let r=tx.query("SELECT COALESCE(base_weight,0) FROM stock_package_type WHERE id=$1 AND (company_id=$2 OR company_id IS NULL)",&[&kind,&company]).await?;
            let tare = r
                .first()
                .ok_or_else(|| Error::user("Choose a package type in the placement company."))?
                .try_get(0)
                .map_err(db_err)?;
            containers.push(Container {
                id: None,
                kind: Some(kind),
                tare,
            });
        }
        Ok(Self {
            product,
            quantity,
            unit_weight,
            containers,
        })
    }
}

#[derive(Default)]
struct Occupancy {
    products: BTreeMap<i64, Decimal>,
    containers: BTreeSet<i64>,
    by_type: BTreeMap<i64, usize>,
    weight: Decimal,
}

impl Occupancy {
    fn add_container(&mut self, p: &Container) {
        if p.id.is_none_or(|id| self.containers.insert(id)) {
            if let Some(kind) = p.kind {
                *self.by_type.entry(kind).or_default() += 1;
            }
            self.weight += p.tare;
        }
    }
    fn add(&mut self, load: &Load) {
        *self.products.entry(load.product).or_default() += load.quantity;
        self.weight += load.quantity * load.unit_weight;
        for p in &load.containers {
            self.add_container(p);
        }
    }
    async fn read(tx: &mut Transaction, company: i64, bin: i64) -> Result<Self> {
        let mut o = Self::default();
        for r in tx
            .query(
                "SELECT q.product_id,sum(q.quantity),sum(q.quantity*COALESCE(pt.weight,0))
            FROM stock_quant q
            JOIN product_product p ON p.id=q.product_id
            JOIN product_template pt ON pt.id=p.product_tmpl_id
            WHERE q.company_id=$1 AND q.location_id=$2 AND q.quantity>0
            GROUP BY q.product_id",
                &[&company, &bin],
            )
            .await?
        {
            o.products
                .insert(r.try_get(0).map_err(db_err)?, r.try_get(1).map_err(db_err)?);
            o.weight += r.try_get::<_, Decimal>(2).map_err(db_err)?;
        }
        for r in tx
            .query(
                "SELECT DISTINCT a.id,t.id,COALESCE(t.base_weight,0)
            FROM stock_quant q
            JOIN stock_package p ON p.id=q.package_id
            JOIN stock_package a ON p.parent_path LIKE a.parent_path || '%'
            LEFT
            JOIN stock_package_type t ON t.id=a.package_type_id
            WHERE q.company_id=$1 AND q.location_id=$2 AND q.quantity>0",
                &[&company, &bin],
            )
            .await?
        {
            o.add_container(&Container {
                id: Some(r.try_get(0).map_err(db_err)?),
                kind: r.try_get(1).map_err(db_err)?,
                tare: r.try_get(2).map_err(db_err)?,
            });
        }
        Ok(o)
    }
}

pub(super) type Planned = BTreeMap<(i64, i64), Vec<Load>>;

/// One sealed handling unit cannot be split between bins by two placement suggestions.
fn same_package_in_other_bin(planned: &Planned, company: i64, bin: i64, load: &Load) -> bool {
    planned.iter().any(|(&(owner, other), pending)| {
        owner == company
            && other != bin
            && pending.iter().any(|p| {
                p.containers.iter().any(|existing| {
                    existing.id.is_some()
                        && load
                            .containers
                            .iter()
                            .any(|incoming| incoming.id == existing.id)
                })
            })
    })
}

async fn accepts(
    tx: &mut Transaction,
    company: i64,
    bin: i64,
    load: &Load,
    planned: &Planned,
) -> Result<bool> {
    if same_package_in_other_bin(planned, company, bin, load) {
        return Ok(false);
    }
    let rows = tx
        .query(
            "SELECT sc.id,sc.allow_new_product,COALESCE(sc.max_weight,0)
            FROM stock_location l
            JOIN stock_storage_category sc ON sc.id=l.storage_category_id
            WHERE l.id=$1
            AND (sc.company_id=$2 OR sc.company_id IS NULL)",
            &[&bin, &company],
        )
        .await?;
    let Some(r) = rows.first() else {
        return Ok(true);
    };
    let category: i64 = r.try_get(0).map_err(db_err)?;
    let policy: String = r.try_get(1).map_err(db_err)?;
    let max_weight: Decimal = r.try_get(2).map_err(db_err)?;
    let mut occupancy = Occupancy::read(tx, company, bin).await?;
    for pending in planned.get(&(company, bin)).into_iter().flatten() {
        occupancy.add(pending);
    }
    let package_already_here = load
        .containers
        .iter()
        .any(|p| p.id.is_some_and(|id| occupancy.containers.contains(&id)));
    match policy.as_str() {
        "empty" if !occupancy.products.is_empty() && !package_already_here => return Ok(false),
        "same" if occupancy.products.keys().any(|p| *p != load.product) => return Ok(false),
        "empty" | "same" | "mixed" => {}
        _ => {
            return Err(Error::validation(format!(
                "Unknown storage policy '{policy}'."
            )));
        }
    }
    occupancy.add(load);
    if max_weight > Decimal::ZERO && occupancy.weight > max_weight {
        return Ok(false);
    }
    for cap in tx
        .query(
            "SELECT product_id,package_type_id,quantity
            FROM stock_storage_category_capacity
            WHERE storage_category_id=$1
            AND (product_id=$2 OR package_type_id IS NOT NULL)",
            &[&category, &load.product],
        )
        .await?
    {
        let product: Option<i64> = cap.try_get(0).map_err(db_err)?;
        let kind: Option<i64> = cap.try_get(1).map_err(db_err)?;
        let limit: Decimal = cap.try_get(2).map_err(db_err)?;
        if product.is_some_and(|p| occupancy.products.get(&p).copied().unwrap_or_default() > limit)
            || kind.is_some_and(|k| {
                Decimal::from(occupancy.by_type.get(&k).copied().unwrap_or_default() as u64) > limit
            })
        {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) struct Placement {
    pub location: i64,
    rule: Option<i64>,
}

fn no_room() -> Error {
    Error::user(
        "No eligible bin has capacity for this product and package. Split the line over several bins in Detailed Operations, make room in a bin, or select another destination.",
    )
}

/// The place the putaway rules and storage categories give `load` arriving at `arriving`, or none
/// when no eligible bin has room for all of it.
pub(super) async fn resolve(
    tx: &mut Transaction,
    company: i64,
    arriving: i64,
    load: &Load,
    planned: &Planned,
) -> Result<Option<Placement>> {
    let kinds: Vec<i64> = load.containers.iter().filter_map(|p| p.kind).collect();
    let rules=tx.query(
       "SELECT r.id,r.location_out_id,r.storage_category_id,r.sublocation
            FROM stock_putaway_rule r
            JOIN product_product p ON p.id=$3
            JOIN product_template t ON t.id=p.product_tmpl_id
            WHERE r.active AND r.company_id=$1 AND r.location_in_id=$2
            AND (r.product_id=$3 OR (r.product_id IS NULL
            AND (r.category_id=t.categ_id OR r.category_id IS NULL)))
            AND (NOT EXISTS (SELECT 1
            FROM stock_package_type_stock_putaway_rule_rel x
            WHERE x.stock_putaway_rule_id=r.id) OR EXISTS (SELECT 1
            FROM stock_package_type_stock_putaway_rule_rel x
            WHERE x.stock_putaway_rule_id=r.id AND x.stock_package_type_id=ANY($4)))
            ORDER BY EXISTS(SELECT 1
            FROM stock_package_type_stock_putaway_rule_rel x
            WHERE x.stock_putaway_rule_id=r.id) DESC, (r.product_id IS NOT NULL) DESC, (r.category_id IS NOT NULL) DESC,
            r.sequence,r.id",
        &[&company,&arriving,&load.product,&kinds]).await?;
    let matched = !rules.is_empty();
    for rule in rules {
        let id: i64 = rule.try_get(0).map_err(db_err)?;
        let root: i64 = rule.try_get(1).map_err(db_err)?;
        let category: Option<i64> = rule.try_get(2).map_err(db_err)?;
        let mode: String = rule
            .try_get::<_, Option<String>>(3)
            .map_err(db_err)?
            .unwrap_or_else(|| "no".into());
        if !matches!(mode.as_str(), "no" | "closest_location" | "last_used") {
            return Err(Error::validation("Unknown putaway sublocation strategy."));
        }
        // A bin remains last-used after its last quant is emptied and pruned. Finalized
        // receipts/placements keep this fact in the stock ledger even at zero on hand.
        let rows = tx.query(
            "SELECT bin.id
               FROM stock_location root
               JOIN stock_location bin ON bin.id=root.id OR (
                    ($3<>'no' OR $4::bigint IS NOT NULL) AND bin.parent_path LIKE root.parent_path || '%')
               LEFT JOIN LATERAL (
                    SELECT line.done_at, line.id
                      FROM stock_move_line line
                     WHERE $3='last_used' AND line.location_dest_id=bin.id
                       AND line.product_id=$5 AND line.company_id=$1 AND line.membership='done'
                       AND line.location_id<>line.location_dest_id AND line.quantity_product_uom>0
                     ORDER BY line.done_at DESC NULLS LAST,line.id DESC LIMIT 1
               ) recent ON TRUE
              WHERE root.id=$2 AND bin.active AND bin.usage='internal'
                AND (bin.company_id IS NULL OR bin.company_id=$1)
                AND ($4::bigint IS NULL OR bin.storage_category_id=$4)
              ORDER BY (bin.id=root.id AND $3<>'no'), recent.done_at DESC NULLS LAST, recent.id DESC NULLS LAST,
                       length(bin.parent_path)-length(replace(bin.parent_path,'/','')),bin.complete_name,bin.id",
            &[&company,&root,&mode,&category,&load.product],
        ).await?;
        for row in rows {
            let bin = row.try_get(0).map_err(db_err)?;
            if accepts(tx, company, bin, load, planned).await? {
                return Ok(Some(Placement {
                    location: bin,
                    rule: Some(id),
                }));
            }
        }
    }
    if matched || !accepts(tx, company, arriving, load, planned).await? {
        return Ok(None);
    }
    Ok(Some(Placement {
        location: arriving,
        rule: None,
    }))
}

/// The locations of `destinations` where arriving goods get a suggested bin: those with an active
/// putaway rule or a storage category, once the warehouse works with several locations.
pub(super) async fn suggesting(
    tx: &mut Transaction,
    destinations: &[i64],
) -> Result<BTreeSet<i64>> {
    if destinations.is_empty()
        || !erp_addon_base::feature_gate::group_enabled(tx, crate::features::LOCATIONS).await?
    {
        return Ok(BTreeSet::new());
    }
    tx.query(
        "SELECT location_in_id FROM stock_putaway_rule WHERE active AND location_in_id=ANY($1) \
         UNION SELECT id FROM stock_location WHERE id=ANY($1) AND storage_category_id IS NOT NULL",
        &[&destinations],
    )
    .await?
    .iter()
    .map(|r| r.try_get(0))
    .collect::<std::result::Result<_, _>>()
    .map_err(db_err)
}

/// The bin for `quantity` of `product` arriving at `arriving`, noted in `planned` for the next
/// line of the same call. None when no bin has room for all of it yet: the line then waits at
/// `arriving`, and its bin is decided when the goods are there ([`complete`]).
pub(super) async fn suggest(
    tx: &mut Transaction,
    company: i64,
    product: i64,
    arriving: i64,
    quantity: Decimal,
    package: Option<i64>,
    planned: &mut Planned,
) -> Result<Option<i64>> {
    let load = Load::read(tx, company, product, quantity, package, None).await?;
    let bin = resolve(tx, company, arriving, &load, planned)
        .await?
        .map(|placement| placement.location);
    if let Some(bin) = bin {
        planned.entry((company, bin)).or_default().push(load);
    }
    Ok(bin)
}

/// Re-evaluate against the actual product-unit quantity and package, including lines packed
/// after the initial suggestion. A category write fence serializes different lots competing
/// for the same physical capacity under repeatable read. Bins chosen by hand are filled first,
/// the suggested ones take the room that is left. Returns the lines that joined another line of
/// their move in its bin and no longer exist.
pub(super) async fn complete(
    records: &Records,
    tx: &mut Transaction,
    lines: &[i64],
) -> Result<BTreeSet<i64>> {
    if lines.is_empty() {
        return Ok(BTreeSet::new());
    }
    let rows=tx.query("SELECT
            l.id,l.company_id,l.product_id,l.location_dest_id,m.location_dest_id,l.quantity_product_uom,l.result_package_id,l.auto_putaway
            FROM stock_move_line l
            JOIN stock_move m ON m.id=l.move_id
            JOIN stock_location d ON d.id=l.location_dest_id
            WHERE l.id=ANY($1) AND d.usage='internal' AND l.location_id<>l.location_dest_id
            AND (d.storage_category_id IS NOT NULL OR (l.auto_putaway AND EXISTS(SELECT 1
            FROM stock_putaway_rule r
            WHERE r.active AND r.company_id=l.company_id AND r.location_in_id=m.location_dest_id)))
            ORDER BY l.auto_putaway IS TRUE,l.id",&[&lines]).await?;
    if rows.is_empty() {
        return Ok(BTreeSet::new());
    }
    let companies = rows
        .iter()
        .map(|r| r.try_get::<_, i64>(1))
        .collect::<std::result::Result<BTreeSet<_>, _>>()
        .map_err(db_err)?;
    let scoped: Vec<_> = companies.into_iter().collect();
    tx.execute(
        "WITH bins AS MATERIALIZED (SELECT id
            FROM stock_storage_category
            WHERE company_id IS NULL OR company_id=ANY($1)
            ORDER BY id FOR UPDATE) UPDATE stock_storage_category c SET max_weight=c.max_weight
            FROM bins
            WHERE c.id=bins.id",
        &[&scoped],
    )
    .await?;
    let mut planned = Planned::new();
    let mut lines_by_destination = BTreeMap::<i64, Vec<i64>>::new();
    for r in rows {
        let id: i64 = r.try_get(0).map_err(db_err)?;
        let company = r.try_get(1).map_err(db_err)?;
        let product = r.try_get(2).map_err(db_err)?;
        let current = r.try_get(3).map_err(db_err)?;
        let arriving = r.try_get(4).map_err(db_err)?;
        let qty = r.try_get(5).map_err(db_err)?;
        let package = r.try_get(6).map_err(db_err)?;
        let auto = r
            .try_get::<_, Option<bool>>(7)
            .map_err(db_err)?
            .unwrap_or(false);
        let load = Load::read(tx, company, product, qty, package, None).await?;
        let chosen = if auto {
            resolve(tx, company, arriving, &load, &planned)
                .await?
                .ok_or_else(no_room)?
                .location
        } else {
            if !accepts(tx, company, current, &load, &planned).await? {
                return Err(Error::user(
                    "The selected bin has insufficient storage capacity for this transfer.",
                ));
            }
            current
        };
        planned.entry((company, chosen)).or_default().push(load);
        if chosen != current {
            records
                .env()
                .records("stock.location")?
                .browse([chosen])?
                .check_access(tx, erp_sdk::Operation::Read)
                .await?;
            lines_by_destination.entry(chosen).or_default().push(id);
        }
    }
    // the validation holds the captured reservations: it settles the joined lines with the others
    tx.extension::<DeferSettle>().active = true;
    let joined =
        join_meeting_lines(records, tx, "location_dest_id", &mut lines_by_destination).await;
    tx.extension::<DeferSettle>().active = false;
    let joined = joined?;
    write_completion_field(records, tx, "location_dest_id", lines_by_destination).await?;
    Ok(joined)
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_boxes_cannot_place_one_pallet_in_two_bins() {
        let load = Load {
            product: 1,
            quantity: Decimal::ONE,
            unit_weight: Decimal::ONE,
            containers: vec![Container {
                id: Some(10),
                kind: None,
                tare: Decimal::ZERO,
            }],
        };
        let planned = Planned::from([((1, 40), vec![load.clone()])]);
        assert!(same_package_in_other_bin(&planned, 1, 41, &load));
        assert!(!same_package_in_other_bin(&planned, 1, 40, &load));
        assert!(!same_package_in_other_bin(&planned, 2, 41, &load));
    }
    #[test]
    fn counts_a_pallet_once_across_multiple_product_lines_and_includes_tare() {
        let pallet = Container {
            id: Some(42),
            kind: Some(5),
            tare: Decimal::from(10),
        };
        let mut o = Occupancy::default();
        for product in [10, 20] {
            o.add(&Load {
                product,
                quantity: Decimal::from(3),
                unit_weight: Decimal::from(2),
                containers: vec![pallet.clone()],
            });
        }
        assert_eq!(o.by_type.get(&5), Some(&1));
        assert_eq!(o.weight, Decimal::from(22));
        o.add_container(&Container {
            id: Some(43),
            ..pallet
        });
        assert_eq!(o.by_type.get(&5), Some(&2));
    }
}

#[model(name="stock.placement.preview",description="Preview Warehouse Placement", kind="transient", transient_max_age_seconds=3600,check_company_auto=true,company_access=direct(field="company_id",branch="exact",empty="deny"))]
struct PlacementPreview {
    #[field(many2one, comodel = "res.company", required = true)]
    company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.location",
        required = true,
        check_company = true,
        string = "Arriving At"
    )]
    location_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "product.product",
        required = true,
        check_company = true,
        string = "Product"
    )]
    product_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.package.type",
        check_company = true,
        string = "Package Type"
    )]
    package_type_id: Option<RecId>,
    #[field(
        float,
        digits = "Product Unit",
        default = 1,
        string = "Quantity in Stock Unit",
        required = true
    )]
    quantity: Decimal,
    #[field(
        many2one,
        comodel = "stock.location",
        check_company = true,
        string = "Suggested Bin"
    )]
    result_location_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "stock.putaway.rule",
        check_company = true,
        string = "Matched Rule"
    )]
    result_rule_id: Option<RecId>,
    #[field(char, string = "Reason")]
    result_reason: Option<Arc<str>>,
}

#[methods(StockPutawayRule, addon = "stock")]
impl StockPutawayRule {
    #[method]
    #[rpc(effect=read)]
    async fn action_preview_placement(
        this: &RecordSet<StockPutawayRule>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let r = this.as_records();
        r.check_access(tx, erp_sdk::Operation::Read).await?;
        let id = r.ensure_one()?.int()?;
        let row = tx
            .query(
                "SELECT company_id,location_in_id,product_id FROM stock_putaway_rule WHERE id=$1",
                &[&id],
            )
            .await?;
        let row = row
            .first()
            .ok_or_else(|| Error::missing("Placement rule not found."))?;
        let mut context = erp_sdk::serde_json::json!({"default_company_id":row.try_get::<_,i64>(0).map_err(db_err)?,"default_location_id":row.try_get::<_,i64>(1).map_err(db_err)?});
        if let Some(product) = row.try_get::<_, Option<i64>>(2).map_err(db_err)? {
            context["default_product_id"] = product.into();
        }
        Ok(Value::Json(Arc::new(
            erp_sdk::serde_json::json!({"type":"ir.actions.act_window","name":"Try Placement","res_model":"stock.placement.preview","target":"new","views":[[false,"form"]],"context":context}),
        )))
    }
}

#[methods(PlacementPreview, addon = "stock")]
impl PlacementPreview {
    #[method]
    #[rpc(effect=write)]
    async fn action_calculate(
        this: &RecordSet<PlacementPreview>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let r = this.as_records();
        r.check_access(tx, erp_sdk::Operation::Write).await?;
        let id = r.ensure_one()?.int()?;
        tx.flush().await?;
        let rows=tx.query("SELECT company_id,location_id,product_id,quantity,package_type_id FROM stock_placement_preview WHERE id=$1",&[&id]).await?;
        let row = rows
            .first()
            .ok_or_else(|| Error::missing("Placement preview not found."))?;
        let company = row.try_get(0).map_err(db_err)?;
        let arriving = row.try_get(1).map_err(db_err)?;
        let product = row.try_get(2).map_err(db_err)?;
        let quantity = row.try_get(3).map_err(db_err)?;
        let kind = row.try_get(4).map_err(db_err)?;
        if quantity <= Decimal::ZERO {
            return Err(Error::user(
                "Enter a positive quantity in the product stock unit.",
            ));
        }
        for (model, id) in [
            ("product.product", Some(product)),
            ("stock.location", Some(arriving)),
            ("stock.package.type", kind),
        ] {
            if let Some(id) = id {
                r.env()
                    .records(model)?
                    .browse([id])?
                    .check_access(tx, erp_sdk::Operation::Read)
                    .await?;
            }
        }
        let load = Load::read(tx, company, product, quantity, None, kind).await?;
        let result = resolve(tx, company, arriving, &load, &Planned::new())
            .await?
            .ok_or_else(no_room)?;
        r.env()
            .records("stock.location")?
            .browse([result.location])?
            .check_access(tx, erp_sdk::Operation::Read)
            .await?;
        if let Some(rule) = result.rule {
            r.env()
                .records("stock.putaway.rule")?
                .browse([rule])?
                .check_access(tx, erp_sdk::Operation::Read)
                .await?;
        }
        let reason = if result.rule.is_some() {
            "Highest-priority matching rule with available product, package and weight capacity."
        } else {
            "No rule matched. The arrival location has available capacity."
        };
        r.write(
            tx,
            RawVals::new()
                .set_cell("result_location_id", Cell::Id(result.location))
                .set_cell("result_rule_id", result.rule.map_or(Cell::Null, Cell::Id))
                .set_cell("result_reason", Cell::Str(reason.into())),
        )
        .await?;
        Ok(Value::Json(Arc::new(
            erp_sdk::serde_json::json!({"type":"ir.actions.act_window","name":"Try Placement","res_model":"stock.placement.preview","res_id":id,"target":"new","views":[[false,"form"]]}),
        )))
    }
}
