// SPDX-License-Identifier: MIT OR Apache-2.0
//! Addon-owned integrity backstops (1,.10/D6.1).
//! Static errors deliberately contain no row identities; typed writers supply authorized labels.
use erp_sdk::sql_objects::{
    SqlConditionDecl, SqlConditionKind, SqlDep, SqlEvent, SqlFunctionDecl, SqlLanguage, SqlLevel,
    SqlObjectDecl, SqlObjectManifest, SqlResult, SqlTiming, SqlTriggerDecl,
};

/// Independently required by every native build site that can compose stock.
/// The manifest is separate from the linked declarations so a dropped registration fails loudly.
pub static MANIFEST: SqlObjectManifest = SqlObjectManifest::new(
    "stock",
    &[
        "bundle_identity_frozen",
        "fn_bundle_identity",
        "bundle_template_change",
        "bundle_variant_change",
        "done_at_immutable",
        "done_row_fixed",
        "correction_row_immutable",
        "location_policy_required",
        "fn_done_at",
        "fn_correction",
        "fn_policy_insert",
        "fn_policy_keep",
        "move_done_at",
        "line_done_at",
        "correction_update",
        "correction_delete",
        "correction_truncate",
        "location_insert",
        "policy_update",
        "policy_delete",
        "policy_truncate",
        "location_bypass_open_transfers",
        "fn_move_counts",
        "fn_picking_eval_state",
        "fn_location_bypass",
        "move_counts_insert",
        "move_counts_update",
        "move_counts_delete",
        "picking_state_insert",
        "picking_state_update",
        "location_bypass_update",
    ],
);

macro_rules! object {
    ($name:ident, $decl:expr) => {
        #[erp_sdk::sql_objects::linkme::distributed_slice(erp_sdk::sql_objects::SQL_OBJECT_DECLS)]
        #[linkme(crate = erp_sdk::sql_objects::linkme)]
        static $name: SqlObjectDecl = $decl;
    };
}
// the move counter objects (`move_counter_sql`) are declared with the same macro
pub(crate) use object;

object!(
    DONE_CONDITION,
    SqlObjectDecl::condition(
        "stock",
        "done_at_immutable",
        SqlConditionDecl::new(
            "ERP01",
            "stock_done_at_immutable",
            "The first completion time cannot be changed or cleared."
        )
        .kind(SqlConditionKind::Validation)
    )
);
object!(
    DONE_ROW_CONDITION,
    SqlObjectDecl::condition(
        "stock",
        "done_row_fixed",
        SqlConditionDecl::new(
            "ERP05",
            "stock_done_row_fixed",
            "A done stock move or move line cannot change what it moved."
        )
        .kind(SqlConditionKind::Validation)
    )
);
object!(
    CORRECTION_CONDITION,
    SqlObjectDecl::condition(
        "stock",
        "correction_row_immutable",
        SqlConditionDecl::new(
            "ERP02",
            "stock_correction_row_immutable",
            "A stock correction history row was modified."
        )
        .kind(SqlConditionKind::Programming)
    )
);
object!(
    POLICY_CONDITION,
    SqlObjectDecl::condition(
        "stock",
        "location_policy_required",
        SqlConditionDecl::new(
            "ERP03",
            "stock_location_policy_required",
            "Each inventory location must retain its stock policy."
        )
        .kind(SqlConditionKind::Validation)
    )
);

object!(
    DONE_FUNCTION,
    SqlObjectDecl::function(
        "stock",
        "fn_done_at",
        SqlFunctionDecl::new(
            "stock_guard_done_at",
            SqlLanguage::PlPgSql,
            SqlResult::Trigger,
            r#"
BEGIN
    IF EXISTS (
        SELECT 1 FROM old_rows o LEFT JOIN new_rows n ON n.id = o.id
        WHERE o.done_at IS NOT NULL AND (n.id IS NULL OR n.done_at IS DISTINCT FROM o.done_at)
    ) THEN
        RAISE EXCEPTION 'immutable completion time'
            USING ERRCODE = 'ERP01', CONSTRAINT = 'stock_done_at_immutable';
    END IF;
    -- a done row keeps what it moved; a correction opens exactly what it needs
    IF TG_TABLE_NAME = 'stock_move' THEN
        IF EXISTS (
            SELECT 1 FROM old_rows o JOIN new_rows n ON n.id = o.id
            WHERE o.done_at IS NOT NULL AND o.state = 'done'
              AND (n.state IS DISTINCT FROM o.state OR n.product_uom_qty IS DISTINCT FROM o.product_uom_qty
                -- the quantity of a move is derived from its lines: it follows a corrected line, nothing else
                OR (n.quantity IS DISTINCT FROM o.quantity AND n.quantity IS DISTINCT FROM (
                      SELECT round(COALESCE(sum(l.quantity * l.uom_factor / n.uom_factor), 0), n.product_unit_digits)
                      FROM stock_move_line l WHERE l.move_id = n.id AND l.active)))
        ) THEN
            RAISE EXCEPTION 'fixed done row'
                USING ERRCODE = 'ERP05', CONSTRAINT = 'stock_done_row_fixed';
        END IF;
    ELSE
      IF EXISTS (
        SELECT 1 FROM old_rows o JOIN new_rows n ON n.id = o.id
        WHERE o.done_at IS NOT NULL AND o.membership = 'done'
          AND (n.membership IS DISTINCT FROM o.membership
            OR (n.move_id, n.product_id, n.lot_name, n.package_id, n.result_package_id, n.owner_id,
                n.uom_id, n.picked)
              IS DISTINCT FROM
               (o.move_id, o.product_id, o.lot_name, o.package_id, o.result_package_id, o.owner_id,
                o.uom_id, o.picked))
      ) THEN
        RAISE EXCEPTION 'fixed done row'
            USING ERRCODE = 'ERP05', CONSTRAINT = 'stock_done_row_fixed';
      END IF;
      -- quantity, locations and lot change only with the line's next correction row
      IF EXISTS (
        SELECT 1 FROM old_rows o JOIN new_rows n ON n.id = o.id
        WHERE o.done_at IS NOT NULL AND o.membership = 'done'
          AND (n.quantity, n.location_id, n.location_dest_id, n.lot_id)
              IS DISTINCT FROM (o.quantity, o.location_id, o.location_dest_id, o.lot_id)
          AND NOT (n.correction_seq = o.correction_seq + 1 AND EXISTS (
                SELECT 1 FROM stock_move_line_correction c
                WHERE c.move_line_id = n.id AND c.seq = n.correction_seq))
      ) THEN
        RAISE EXCEPTION 'fixed done row'
            USING ERRCODE = 'ERP05', CONSTRAINT = 'stock_done_row_fixed';
      END IF;
    END IF;
    RETURN NULL;
END
"#
        )
        .deps(&[
            SqlDep::Object {
                addon: "stock",
                key: "done_at_immutable"
            },
            SqlDep::Object {
                addon: "stock",
                key: "done_row_fixed"
            },
            SqlDep::Model("stock.move"),
            SqlDep::Model("stock.move.line"),
        ])
    )
);

object!(
    CORRECTION_FUNCTION,
    SqlObjectDecl::function(
        "stock",
        "fn_correction",
        SqlFunctionDecl::new(
            "stock_guard_correction",
            SqlLanguage::PlPgSql,
            SqlResult::Trigger,
            r#"
BEGIN
    IF TG_OP = 'TRUNCATE' THEN
        RAISE EXCEPTION 'append-only correction history'
            USING ERRCODE = 'ERP02', CONSTRAINT = 'stock_correction_row_immutable';
    ELSIF EXISTS (SELECT 1 FROM old_rows) THEN
        RAISE EXCEPTION 'append-only correction history'
            USING ERRCODE = 'ERP02', CONSTRAINT = 'stock_correction_row_immutable';
    END IF;
    RETURN NULL;
END
"#
        )
        .deps(&[
            SqlDep::Object {
                addon: "stock",
                key: "correction_row_immutable"
            },
            SqlDep::Model("stock.move.line.correction"),
        ])
    )
);

object!(POLICY_INSERT_FUNCTION, SqlObjectDecl::function("stock", "fn_policy_insert",
    SqlFunctionDecl::new("stock_create_location_policies", SqlLanguage::PlPgSql, SqlResult::Trigger, r#"
BEGIN
    INSERT INTO public.stock_location_policy (location_id, forbid_negative, create_uid, write_uid, create_date, write_date)
        SELECT id, false, create_uid, write_uid, (now() AT TIME ZONE 'UTC'), (now() AT TIME ZONE 'UTC') FROM new_rows ORDER BY id;
    RETURN NULL;
END
"#).deps(&[SqlDep::Model("stock.location"), SqlDep::Model("stock.location.policy")])));

object!(
    POLICY_KEEP_FUNCTION,
    SqlObjectDecl::function(
        "stock",
        "fn_policy_keep",
        SqlFunctionDecl::new(
            "stock_guard_location_policy",
            SqlLanguage::PlPgSql,
            SqlResult::Trigger,
            r#"
BEGIN
    IF TG_OP = 'TRUNCATE' THEN
        RAISE EXCEPTION 'location policy required'
            USING ERRCODE = 'ERP03', CONSTRAINT = 'stock_location_policy_required';
    ELSIF EXISTS (
        SELECT 1 FROM old_rows o
        JOIN public.stock_location l ON l.id = o.location_id
        LEFT JOIN public.stock_location_policy p ON p.location_id = l.id
        WHERE p.id IS NULL
    ) THEN
        RAISE EXCEPTION 'location policy required'
            USING ERRCODE = 'ERP03', CONSTRAINT = 'stock_location_policy_required';
    END IF;
    RETURN NULL;
END
"#
        )
        .deps(&[
            SqlDep::Object {
                addon: "stock",
                key: "location_policy_required"
            },
            SqlDep::Model("stock.location"),
            SqlDep::Model("stock.location.policy"),
        ])
    )
);

const fn update(name: &'static str, model: &'static str, function: &'static str) -> SqlTriggerDecl {
    SqlTriggerDecl::new(
        name,
        model,
        ("stock", function),
        SqlTiming::After,
        &[SqlEvent::Update],
        SqlLevel::Statement,
    )
    .old_table("old_rows")
    .new_table("new_rows")
}
const fn delete(name: &'static str, model: &'static str, function: &'static str) -> SqlTriggerDecl {
    SqlTriggerDecl::new(
        name,
        model,
        ("stock", function),
        SqlTiming::After,
        &[SqlEvent::Delete],
        SqlLevel::Statement,
    )
    .old_table("old_rows")
}
const fn truncate(
    name: &'static str,
    model: &'static str,
    function: &'static str,
) -> SqlTriggerDecl {
    SqlTriggerDecl::new(
        name,
        model,
        ("stock", function),
        SqlTiming::Before,
        &[SqlEvent::Truncate],
        SqlLevel::Statement,
    )
}
object!(
    MOVE_DONE,
    SqlObjectDecl::trigger(
        "stock",
        "move_done_at",
        update("stock_move_done_at_guard", "stock.move", "fn_done_at")
    )
);
object!(
    LINE_DONE,
    SqlObjectDecl::trigger(
        "stock",
        "line_done_at",
        update("stock_line_done_at_guard", "stock.move.line", "fn_done_at")
    )
);
object!(
    CORRECTION_UPDATE,
    SqlObjectDecl::trigger(
        "stock",
        "correction_update",
        update(
            "stock_correction_update_guard",
            "stock.move.line.correction",
            "fn_correction"
        )
    )
);
object!(
    CORRECTION_DELETE,
    SqlObjectDecl::trigger(
        "stock",
        "correction_delete",
        delete(
            "stock_correction_delete_guard",
            "stock.move.line.correction",
            "fn_correction"
        )
    )
);
object!(
    CORRECTION_TRUNCATE,
    SqlObjectDecl::trigger(
        "stock",
        "correction_truncate",
        truncate(
            "stock_correction_truncate_guard",
            "stock.move.line.correction",
            "fn_correction"
        )
    )
);
object!(
    LOCATION_INSERT,
    SqlObjectDecl::trigger(
        "stock",
        "location_insert",
        SqlTriggerDecl::new(
            "stock_location_policy_insert",
            "stock.location",
            ("stock", "fn_policy_insert"),
            SqlTiming::After,
            &[SqlEvent::Insert],
            SqlLevel::Statement
        )
        .new_table("new_rows")
    )
);
object!(
    POLICY_UPDATE,
    SqlObjectDecl::trigger(
        "stock",
        "policy_update",
        update(
            "stock_policy_update_guard",
            "stock.location.policy",
            "fn_policy_keep"
        )
    )
);
object!(
    POLICY_DELETE,
    SqlObjectDecl::trigger(
        "stock",
        "policy_delete",
        delete(
            "stock_policy_delete_guard",
            "stock.location.policy",
            "fn_policy_keep"
        )
    )
);
object!(
    POLICY_TRUNCATE,
    SqlObjectDecl::trigger(
        "stock",
        "policy_truncate",
        truncate(
            "stock_policy_truncate_guard",
            "stock.location.policy",
            "fn_policy_keep"
        )
    )
);

// A document-line fast path may classify ordinary goods without loading a recipe. Therefore
// a packed SKU's identity also has to survive catalog writes, including delegation and upsert.
object!(
    BUNDLE_IDENTITY,
    SqlObjectDecl::condition(
        "stock",
        "bundle_identity_frozen",
        SqlConditionDecl::new(
            "ERP06",
            "stock_bundle_identity_frozen",
            crate::bundle::FROZEN_SKU
        )
        .kind(SqlConditionKind::Validation)
    )
);

object!(
    BUNDLE_IDENTITY_FUNCTION,
    SqlObjectDecl::function(
        "stock","fn_bundle_identity",
        SqlFunctionDecl::new("stock_guard_bundle_identity", SqlLanguage::PlPgSql, SqlResult::Trigger,
            r#"
DECLARE frozen boolean;
BEGIN
    IF TG_TABLE_NAME = 'product_template' THEN
        SELECT EXISTS (
            SELECT 1 FROM old_rows o JOIN new_rows n ON n.id=o.id
            JOIN public.product_product p ON p.product_tmpl_id=n.id
            JOIN public.stock_bundle_recipe r ON r.product_id=p.id
            WHERE (n.type,n.is_prepacked_bundle,n.is_storable,n.uom_id,n.tracking,n.company_id)
                IS DISTINCT FROM (o.type,o.is_prepacked_bundle,o.is_storable,o.uom_id,o.tracking,o.company_id)
        ) INTO frozen;
    ELSE
        SELECT EXISTS (
            SELECT 1 FROM old_rows o JOIN new_rows n ON n.id=o.id
            JOIN public.stock_bundle_recipe r ON r.product_id=n.id
            WHERE n.product_tmpl_id IS DISTINCT FROM o.product_tmpl_id
        ) INTO frozen;
    END IF;
    IF frozen THEN
        RAISE EXCEPTION 'assembled SKU identity is frozen'
            USING ERRCODE='ERP06', CONSTRAINT='stock_bundle_identity_frozen';
    END IF;
    RETURN NULL;
END"#).deps(&[SqlDep::Model("stock.bundle.recipe"),SqlDep::Model("product.product"),
    SqlDep::Model("product.template"),SqlDep::Object{addon:"stock",key:"bundle_identity_frozen"}])
    )
);

object!(
    BUNDLE_TEMPLATE_CHANGE,
    SqlObjectDecl::trigger(
        "stock",
        "bundle_template_change",
        update(
            "stock_bundle_template_identity",
            "product.template",
            "fn_bundle_identity"
        )
    )
);
object!(
    BUNDLE_VARIANT_CHANGE,
    SqlObjectDecl::trigger(
        "stock",
        "bundle_variant_change",
        update(
            "stock_bundle_variant_identity",
            "product.product",
            "fn_bundle_identity"
        )
    )
);
