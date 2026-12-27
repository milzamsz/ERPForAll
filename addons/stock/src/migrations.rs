// SPDX-License-Identifier: MIT OR Apache-2.0
//! Stock upgrade steps: missing reservation lead times keep their former zero (1.1); the stock unit
//! policy moves from the Settings store to its declared system parameters (1.5);
//! every company without a warehouse gets one (1.8); the move flags become two-valued and a done
//! move has its completion time (1.9); reserved quantities agree with the open lines again and
//! packages belong to a company (1.22).
use erp_sdk::migrations::SemverVersion;
use erp_sdk::prelude::*;

#[erp_sdk::migration(addon="stock",version="1.1",stage=pre)]
async fn reservation_lead_times(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    let rows = tx
        .query("SELECT to_regclass('stock_picking_type') IS NOT NULL", &[])
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::internal("Operation type migration probe returned no row."))?;
    let exists: bool = row
        .try_get(0)
        .map_err(|e| Error::db("Operation type migration probe failed.").with_source(e))?;
    if !exists {
        return Ok(());
    }
    // A legacy missing integer read as zero. Existing nonzero configuration is not reset or
    // clamped: the named checks refuse incompatible values and roll the upgrade back.
    tx.execute("UPDATE stock_picking_type SET reservation_days_before=0 WHERE reservation_days_before IS NULL",&[]).await?;
    tx.execute("UPDATE stock_picking_type SET reservation_days_before_priority=0 WHERE reservation_days_before_priority IS NULL",&[]).await?;
    Ok(())
}

fn db_error(what: &str, error: &dyn std::fmt::Display) -> Error {
    Error::db(format!("stock 1.5 policy move, {what}: {error}"))
}

/// The audit actor of a parameter text this migration replaces.
const POLICY_ACTOR: &str = "migration:stock@1.5";

/// Move the stock unit policy from the global Settings store to its declared system parameters
/// ("Settings to TP"). A stored value becomes the parameter row of the same key in
/// canonical text; the effective value does not change, so no Settings revision advances and no
/// audit row is written, except when a non-empty parameter row held a different text (the Settings
/// value wins, the replaced text is audited). A value outside its declaration, or a final state the
/// backoff group refuses, stops the upgrade naming the key. Source rows stay in place, unread, for
/// one release (lead decision L1). Runs before registry publication creates the default rows.
#[erp_sdk::migration(addon = "stock", version = "1.5", stage = post)]
async fn quant_policy_parameters(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    let env = tx.env();
    let params = erp_sdk::params::registry(&env)?;
    let keys: Vec<String> = crate::settings::QUANT_KEYS
        .iter()
        .map(|key| (*key).to_owned())
        .collect();
    // The scope row lock serialises with a Settings writer of an older node.
    let stored = tx
        .query(
            "SELECT v.setting_key::text, v.value_text::text, s.id::int8, s.revision::text \
             FROM ir_config_setting_value v JOIN ir_config_setting_scope s ON s.id = v.scope_id \
             WHERE s.identity = 'global' AND v.setting_key = ANY($1) ORDER BY v.setting_key FOR UPDATE OF s",
            &[&keys],
        )
        .await?;
    let current = tx
        .query(
            "SELECT key::text, value::text FROM ir_config_parameter WHERE key = ANY($1)",
            &[&keys],
        )
        .await?;
    let mut present = std::collections::BTreeMap::new();
    for row in &current {
        let key: String = row.try_get(0).map_err(|e| db_error("parameter key", &e))?;
        let value: Option<String> = row
            .try_get(1)
            .map_err(|e| db_error("parameter value", &e))?;
        present.insert(key, value.filter(|text| !text.is_empty()));
    }
    let mut moved = std::collections::BTreeMap::new();
    for row in &stored {
        let key: String = row.try_get(0).map_err(|e| db_error("setting key", &e))?;
        let text: String = row.try_get(1).map_err(|e| db_error("setting value", &e))?;
        let scope: i64 = row.try_get(2).map_err(|e| db_error("scope", &e))?;
        let revision: String = row.try_get(3).map_err(|e| db_error("revision", &e))?;
        let decl = params.get(&key).ok_or_else(|| {
            Error::programming(format!(
                "stock 1.5 policy move: {key} is not a declared parameter."
            ))
        })?;
        // `<key> takes <bounds>.`: the upgrade stops, nothing is clamped.
        let Value::Int(value) = decl.check_text(Some(&text))? else {
            return Err(Error::programming(format!(
                "{key} is not declared as an integer."
            )));
        };
        let canonical = value.to_string();
        match present.get(&key).cloned().flatten() {
            Some(old) if old == canonical => {}
            previous => {
                if let Some(old) = &previous {
                    let subject = env.uid().to_string();
                    tx.execute(
                        "INSERT INTO ir_config_setting_audit(scope_id,actor,subject_uid,setting_key,old_value,new_value,revision,create_date) \
                         VALUES ($1,$2,$3,$4,$5,$6,$7,CURRENT_TIMESTAMP AT TIME ZONE 'UTC')",
                        &[&scope, &POLICY_ACTOR, &subject, &key, old, &canonical, &revision],
                    )
                    .await?;
                }
                tx.execute(
                    "INSERT INTO ir_config_parameter(key, value) VALUES ($1, $2) \
                     ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value",
                    &[&key, &canonical],
                )
                .await?;
            }
        }
        moved.insert(key, Value::Int(value));
    }
    // The final state of every key: moved, an existing parameter row or the default. Checked on
    // every path: a parameter row written as free text before 1.5 stops the upgrade too.
    let mut values = std::collections::BTreeMap::new();
    for key in keys {
        let value = match moved.remove(&key) {
            Some(value) => value,
            None => {
                let decl = params.get(&key).ok_or_else(|| {
                    Error::programming(format!(
                        "stock 1.5 policy move: {key} is not a declared parameter."
                    ))
                })?;
                decl.read_text(present.get(&key).cloned().flatten().as_deref())?
            }
        };
        values.insert(key, value);
    }
    params.validate_groups(&values)?;
    tx.invalidate_model("ir.config_parameter", None).await
}

/// A database that has Inventory without a warehouse gets one per company, through the same path
/// as install and company creation. All upgrade stages share one REPEATABLE READ transaction: a
/// warehouse an older node commits during the upgrade is not in its snapshot, so that company
/// ends with the user's warehouse and the generated one, or, when both carry the same name or
/// short name, the uniqueness check stops the whole upgrade and it can be run again. A company an
/// older node commits during the upgrade is not in the snapshot either and stays without a
/// warehouse; the repair is the next upgrade of Inventory, whose data step
/// (`res.company._stock_create_missing_warehouses`, not `noupdate`) runs on every upgrade, 1.9
/// included, and creates what is missing and nothing else.
#[erp_sdk::migration(addon = "stock", version = "1.8", stage = post)]
async fn company_warehouses(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    let env = tx.env();
    crate::warehouse_setup::provision_missing(tx, &env).await
}

/// Before the 1.9 schema makes `is_scrap` and `picked` required and a done move carry its
/// completion time: a move written before either flag had a default stores `false` (what every
/// reader took a missing flag for), and a done move without a completion time takes its done
/// date. Runs before the schema step, so the NOT NULL and the check meet no old row.
#[erp_sdk::migration(addon = "stock", version = "1.9", stage = pre)]
async fn move_flags_and_done_times(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    let rows = tx
        .query("SELECT to_regclass('stock_move') IS NOT NULL", &[])
        .await?;
    let exists: bool = rows
        .first()
        .ok_or_else(|| Error::internal("Stock move migration probe returned no row."))?
        .try_get(0)
        .map_err(|e| Error::db("Stock move migration probe failed.").with_source(e))?;
    if !exists {
        return Ok(());
    }
    tx.execute(
        "UPDATE stock_move SET is_scrap = COALESCE(is_scrap, false), \
         picked = COALESCE(picked, false) WHERE is_scrap IS NULL OR picked IS NULL",
        &[],
    )
    .await?;
    tx.execute(
        "UPDATE stock_move SET done_at = COALESCE(date, write_date, (now() AT TIME ZONE 'UTC')) \
         WHERE state = 'done' AND done_at IS NULL",
        &[],
    )
    .await?;
    Ok(())
}

/// Upgrade previously installed one-step warehouses without replacing administrator routes.
#[erp_sdk::migration(addon = "stock", version = "1.13", stage = post)]
async fn ship_only_delivery_routes(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    let env = tx.env();
    crate::warehouse_setup::backfill_ship_only_routes(tx, &env).await
}

/// Legacy step changes enabled rules without changing the operation types used by orders.
/// Only repair generated defaults. Existing transfers retain their captured locations.
#[erp_sdk::migration(addon = "stock", version = "1.20", stage = post)]
async fn staged_operation_defaults(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    let ids=tx.query("SELECT id FROM stock_warehouse WHERE reception_steps<>'one_step' OR delivery_steps<>'ship_only' ORDER BY id",&[])
        .await?.iter().map(|r|r.try_get(0)).collect::<std::result::Result<Vec<i64>,_>>()
        .map_err(|e|Error::db("Could not identify warehouses with multiple steps.").with_source(e))?;
    crate::procurement::sync_stage_locations(tx, &ids, true).await
}

/// Up through 1.20.2 the warehouse write could publish new step counts alongside
/// the previous policy's generated operations. This also catches a change back to
/// direct shipping or receiving. Deliberately customised endpoints are preserved.
#[erp_sdk::migration(addon = "stock", version = "1.20.3", stage = post)]
async fn repair_stale_step_defaults(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    let rows=tx.query("SELECT DISTINCT w.id FROM stock_warehouse w JOIN stock_picking_type t
        ON t.generated_warehouse_id=w.id AND t.generated_addon='stock' AND t.company_id=w.company_id
        WHERE w.active AND (w.reception_steps<>'one_step' OR w.delivery_steps<>'ship_only'
          OR EXISTS (SELECT 1 FROM stock_rule r JOIN stock_route route ON route.id=r.route_id
                     WHERE r.active AND r.warehouse_id=w.id AND route.company_id=w.company_id
                       AND route.name->>'en_US' IN (w.name || ': Receive in 2 steps',w.name || ': Receive in 3 steps',
                                                    w.name || ': Deliver in 2 steps',w.name || ': Deliver in 3 steps'))
          OR CASE t.generated_role
          WHEN 'in_type_id' THEN (w.reception_steps='one_step' AND t.default_location_dest_id=w.wh_input_stock_loc_id)
                              OR (w.reception_steps<>'one_step' AND t.default_location_dest_id=w.lot_stock_id)
          WHEN 'out_type_id' THEN (w.delivery_steps='ship_only' AND t.default_location_src_id=w.wh_output_stock_loc_id)
                               OR (w.delivery_steps<>'ship_only' AND t.default_location_src_id=w.lot_stock_id)
          WHEN 'qc_type_id' THEN t.active IS DISTINCT FROM (w.reception_steps='three_steps')
          WHEN 'store_type_id' THEN t.active IS DISTINCT FROM (w.reception_steps<>'one_step')
                               OR (w.reception_steps='three_steps' AND t.default_location_src_id=w.wh_input_stock_loc_id)
                               OR (w.reception_steps='two_steps' AND t.default_location_src_id=w.wh_qc_stock_loc_id)
          WHEN 'pack_type_id' THEN t.active IS DISTINCT FROM (w.delivery_steps='pick_pack_ship')
          WHEN 'pick_type_id' THEN t.active IS DISTINCT FROM (w.delivery_steps<>'ship_only')
                              OR (w.delivery_steps='pick_ship' AND t.default_location_dest_id=w.wh_pack_stock_loc_id)
                              OR (w.delivery_steps='pick_pack_ship' AND t.default_location_dest_id=w.wh_output_stock_loc_id)
          ELSE false END) ORDER BY w.id",&[]).await?;
    let ids = rows
        .iter()
        .map(|r| r.try_get(0))
        .collect::<std::result::Result<Vec<i64>, _>>()
        .map_err(|e| {
            Error::db("Could not identify stale warehouse operation defaults.").with_source(e)
        })?;
    crate::procurement::sync_warehouse_step_rules(&tx.env(), tx, &ids, true).await
}

/// Until 1.22 a product could start or stop being tracked in inventory while its lines were open.
/// A line that opened before the switch then released a quantity that was never reserved, which
/// blocked its transfer, or left a reservation behind that nothing could release. Every reservation
/// comes from an open line, so the lines say what is reserved.
#[erp_sdk::migration(addon = "stock", version = "1.22", stage = post)]
async fn reservations_follow_open_lines(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    let usages = crate::quant_engine::BYPASS_USAGES.as_slice();
    tx.execute(
        "WITH held AS MATERIALIZED (
           SELECT l.company_id, l.product_id, l.location_id, l.lot_id, l.package_id, l.owner_id,
                  sum(l.quantity_product_uom) AS reserved
             FROM stock_move_line l
             JOIN product_product pp ON pp.id = l.product_id
             JOIN product_template pt ON pt.id = pp.product_tmpl_id
             JOIN stock_location s ON s.id = l.location_id
            WHERE l.membership = 'open' AND l.active AND pt.is_storable
              AND l.quantity_product_uom <> 0 AND s.usage <> ALL($1)
            GROUP BY 1, 2, 3, 4, 5, 6),
         released AS (
           UPDATE stock_quant q SET reserved_quantity = 0
            WHERE q.reserved_quantity <> 0 AND NOT EXISTS (
                  SELECT 1 FROM held h
                   WHERE h.company_id = q.company_id AND h.product_id = q.product_id
                     AND h.location_id = q.location_id
                     AND h.lot_id IS NOT DISTINCT FROM q.lot_id
                     AND h.package_id IS NOT DISTINCT FROM q.package_id
                     AND h.owner_id IS NOT DISTINCT FROM q.owner_id))
         INSERT INTO stock_quant AS q (company_id, product_id, location_id, lot_id, package_id,
                owner_id, quantity, reserved_quantity, in_date, create_uid, create_date, write_uid,
                write_date)
         SELECT company_id, product_id, location_id, lot_id, package_id, owner_id, 0, reserved,
                now() AT TIME ZONE 'UTC', 1, now() AT TIME ZONE 'UTC', 1, now() AT TIME ZONE 'UTC'
           FROM held
         ON CONFLICT ON CONSTRAINT stock_quant_key DO UPDATE
            SET reserved_quantity = EXCLUDED.reserved_quantity
          WHERE q.reserved_quantity <> EXCLUDED.reserved_quantity",
        &[&usages],
    )
    .await?;
    Ok(())
}

/// A package takes the company of the goods in it or in the packages it contains. An empty tree of
/// packages takes the company that moved one of them last, and a pallet that mixes companies stays
/// shared, so each of them can still take its own packages out.
#[erp_sdk::migration(addon = "stock", version = "1.22", stage = post)]
async fn packages_take_the_company_of_their_goods(
    tx: &mut Transaction,
    _from: &SemverVersion,
) -> Result<()> {
    tx.execute(
        "WITH content AS (
           SELECT DISTINCT a.id::int8 AS id, q.company_id
             FROM stock_quant q JOIN stock_package box ON box.id = q.package_id
             CROSS JOIN LATERAL unnest(string_to_array(rtrim(box.parent_path, '/'), '/')) AS a(id)
            WHERE q.quantity <> 0 OR q.reserved_quantity <> 0),
         held AS (
           SELECT id, CASE WHEN count(*) = 1 THEN min(company_id) END AS company
             FROM content GROUP BY id),
         used AS (
           SELECT DISTINCT ON (1) split_part(box.parent_path, '/', 1)::int8 AS root, l.company_id
             FROM stock_move_line l
             CROSS JOIN LATERAL (VALUES (l.package_id), (l.result_package_id)) AS v(id)
             JOIN stock_package box ON box.id = v.id
            ORDER BY 1, l.id DESC)
         UPDATE stock_package p
            SET company_id = CASE WHEN own.id IS NOT NULL THEN own.company
                                  WHEN tree.id IS NOT NULL THEN tree.company
                                  ELSE used.company_id END
           FROM stock_package s
           LEFT JOIN held own ON own.id = s.id
           LEFT JOIN held tree ON tree.id = split_part(s.parent_path, '/', 1)::int8
           LEFT JOIN used ON used.root = split_part(s.parent_path, '/', 1)::int8
          WHERE p.id = s.id AND p.company_id IS NULL",
        &[],
    )
    .await?;
    Ok(())
}

/// Existing transfers confirmed before date-based scheduling could have no reservation date.
#[erp_sdk::migration(addon = "stock", version = "1.21", stage = post)]
async fn schedule_open_reservations(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    tx.execute(
        concat!(
            "UPDATE stock_move m SET reservation_date = ",
            crate::operation_type_reservation::due_date!(),
            " FROM stock_move s
              JOIN res_company c ON c.id = s.company_id
              LEFT JOIN stock_picking p ON p.id = s.picking_id
              JOIN stock_picking_type t ON t.id = COALESCE(s.picking_type_id, p.picking_type_id)
              WHERE m.id = s.id AND t.reservation_method = 'by_date'
                AND m.state IN ('draft','confirmed','waiting','partially_available')"
        ),
        &[],
    )
    .await?;
    Ok(())
}

/// The replacement of returned goods and the return of a return belong to the demand of the first
/// move since 1.22. A replacement made before names its return only, so its moves are matched with
/// the returned ones by product and unit, in their order.
#[erp_sdk::migration(addon = "stock", version = "1.22", stage = post)]
async fn link_replacements_to_demand(tx: &mut Transaction, _from: &SemverVersion) -> Result<()> {
    tx.execute(
        "WITH RECURSIVE returned AS (
             SELECT id,picking_id,product_id,uom_id,
                    row_number() OVER (PARTITION BY picking_id,product_id,uom_id ORDER BY id) AS place,
                    count(*) OVER (PARTITION BY picking_id,product_id,uom_id) AS places
             FROM stock_move WHERE origin_returned_move_id IS NOT NULL AND is_scrap IS NOT TRUE AND quantity>0
         ), replacing AS (
             SELECT m.id,p.return_id,m.product_id,m.uom_id,
                    row_number() OVER (PARTITION BY m.picking_id,m.product_id,m.uom_id ORDER BY m.id) AS place
             FROM stock_move m JOIN stock_picking p ON p.id=m.picking_id AND p.return_id IS NOT NULL
             WHERE m.origin_returned_move_id IS NULL AND m.is_scrap IS NOT TRUE
         ), next(source,id) AS (
             SELECT origin_returned_move_id,id FROM stock_move WHERE origin_returned_move_id IS NOT NULL
             UNION ALL
             SELECT r.id,n.id FROM replacing n JOIN returned r ON r.picking_id=n.return_id
                AND r.product_id=n.product_id AND r.uom_id=n.uom_id AND r.place=LEAST(n.place,r.places)
         ), chain(id,root,back) AS (
             SELECT m.id,COALESCE(m.backorder_root_move_id,m.id),FALSE FROM stock_move m
             WHERE m.origin_returned_move_id IS NULL AND m.id IN (SELECT source FROM next)
               AND m.id NOT IN (SELECT id FROM replacing)
             UNION ALL
             SELECT next.id,chain.root,NOT chain.back FROM chain JOIN next ON next.source=chain.id
         )
         UPDATE stock_move m SET backorder_root_move_id=chain.root FROM chain
         WHERE m.id=chain.id AND NOT chain.back AND m.id<>chain.root AND m.backorder_root_move_id IS NULL",
        &[],
    )
    .await?;
    tx.invalidate_model("stock.move", Some(&["backorder_root_move_id"]))
        .await
}
