// SPDX-License-Identifier: MIT OR Apache-2.0
//! Installable valuation views, product inheritance, field metadata and native renderer without a database.
#[path = "../../../testdata/native_view_layouts.rs"]
#[allow(dead_code, reason = "shared fixture also supports complete XML files")]
mod native_view_layouts;

#[test]
fn inventory_posting_views_render_with_the_product_and_accounting_contract()
-> Result<(), Box<dyn std::error::Error>> {
    let registry = erp_sdk::RegistryBuilder::new([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_barcodes::ADDON,
        &erp_addon_barcodes_gs1_nomenclature::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_stock::ADDON,
        &erp_addon_reporting::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
        &erp_addon_stock_account::ADDON,
        &erp_addon_valuation::ADDON,
    ])
    .require_sql_objects([
        &erp_addon_account::reconcile::history_guard::MANIFEST,
        &erp_addon_stock::schema_guards::MANIFEST,
        &erp_addon_stock_account::history_guards::MANIFEST,
        &erp_addon_valuation::MANIFEST,
    ])
    .build()?;
    macro_rules! source {
        ($addon:literal, $path:literal) => {
            (
                $addon,
                $path,
                include_str!(concat!("../../../addons/", $addon, "/", $path)),
            )
        };
    }
    let mut sources = vec![
        source!("account", "security/account_security.xml"),
        source!("account", "views/account_move_views.xml"),
        source!("account", "views/account_invoice_views.xml"),
        source!("product", "views/product_product_views.xml"),
        source!("stock", "security/stock_security.xml"),
        source!("stock", "views/stock_picking_views.xml"),
    ];
    let folder =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons/valuation/views");
    let mut files = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "xml") {
            files.push((
                path.to_string_lossy().into_owned(),
                std::fs::read_to_string(path)?,
            ));
        }
    }
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut declared = std::collections::BTreeSet::new();
    for (path, xml) in &files {
        sources.push(("valuation", path, xml));
        for item in erp_data::parse_xml_str(xml, path, "valuation", false)? {
            if let erp_data::DataOperation::Record(r) = item
                && r.model() == "ir.ui.view"
            {
                declared.insert(
                    r.id()
                        .ok_or("Missing valuation view identifier")?
                        .complete_name("valuation"),
                );
            }
        }
    }
    assert!(declared.contains("valuation.view_posting_transition_form"));
    assert!(declared.contains("valuation.intercompany_match_wizard_form"));
    assert!(declared.contains("valuation.intercompany_match_form"));
    let parents = [
        "product.product_product_tree_view",
        "product.product_normal_form_view",
        "account.view_move_form",
        "account.view_invoice_form",
        "stock.view_picking_form",
        "stock.view_stock_move_form",
    ];
    native_view_layouts::check_matching(
        registry,
        &sources,
        declared.len() + parents.len(),
        |name| declared.contains(name) || parents.contains(&name),
    )
}
