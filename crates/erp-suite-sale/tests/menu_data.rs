// SPDX-License-Identifier: MIT OR Apache-2.0
//! Parse the shipped menus with the same schema checks used by module upgrades.

#[test]
fn purchase_request_menu_uses_installable_data_xml() -> Result<(), erp_data::ParseError> {
    let file = "views/purchase_views.xml";
    let xml = include_str!("../../../addons/purchase/views/purchase_views.xml");
    erp_data::parse_xml_str(xml, file, "purchase", false)?;
    Ok(())
}

#[path = "../../../testdata/native_view_layouts.rs"]
mod native_view_layouts;

#[test]
fn vendor_bill_and_bank_matching_views_render_with_the_native_contract()
-> Result<(), Box<dyn std::error::Error>> {
    let registry = erp_sdk::RegistryBuilder::new([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
    ])
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .build()?;
    let views = [
        "account.view_invoice_form",
        "account.view_invoice_line_list",
        "account.view_invoice_line_form",
        "account.view_move_line_lines",
        "account.view_move_line_list",
        "account.view_bank_statement_line_inline_form",
        "account.view_bank_statement_line_reconcile_form",
    ];
    native_view_layouts::check_matching(
        registry,
        &[
            (
                "account",
                "security/account_security.xml",
                include_str!("../../../addons/account/security/account_security.xml"),
            ),
            (
                "account",
                "views/account_invoice_views.xml",
                include_str!("../../../addons/account/views/account_invoice_views.xml"),
            ),
            (
                "account",
                "views/account_move_views.xml",
                include_str!("../../../addons/account/views/account_move_views.xml"),
            ),
            (
                "account",
                "views/account_bank_statement_views.xml",
                include_str!("../../../addons/account/views/account_bank_statement_views.xml"),
            ),
        ],
        views.len(),
        |name| views.contains(&name),
    )
}

#[test]
fn purchase_request_and_budget_source_views_render_with_the_native_contract()
-> Result<(), Box<dyn std::error::Error>> {
    let registry = erp_sdk::RegistryBuilder::new([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_reporting::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
        &erp_addon_purchase::ADDON,
    ])
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .build()?;
    native_view_layouts::check(
        registry,
        &[
            (
                "account",
                "security/account_security.xml",
                include_str!("../../../addons/account/security/account_security.xml"),
            ),
            (
                "purchase",
                "security/purchase_security.xml",
                include_str!("../../../addons/purchase/security/purchase_security.xml"),
            ),
            (
                "account",
                "views/account_budget_views.xml",
                include_str!("../../../addons/account/views/account_budget_views.xml"),
            ),
            (
                "purchase",
                "views/purchase_request_views.xml",
                include_str!("../../../addons/purchase/views/purchase_request_views.xml"),
            ),
        ],
        31, // 20 budget views and 11 purchase views, including the three RFQ wizard views.
    )
}

/// The purchase order list and form with the payment status extension applied: opening a
/// purchase order renders both.
#[test]
fn purchase_order_views_with_payment_status_render_with_the_native_contract()
-> Result<(), Box<dyn std::error::Error>> {
    let registry = erp_sdk::RegistryBuilder::new([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_reporting::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_product::ADDON,
        &erp_addon_analytic::ADDON,
        &erp_addon_account::ADDON,
        &erp_addon_purchase::ADDON,
        &erp_addon_purchase_payment_status::ADDON,
    ])
    .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
    .build()?;
    let views = [
        "purchase.purchase_order_list",
        "purchase.purchase_order_form",
        "purchase.purchase_order_pivot",
        "purchase.purchase_order_graph",
        "purchase_payment_status.purchase_order_payment_status_list",
        "purchase_payment_status.purchase_order_payment_status_form",
    ];
    native_view_layouts::check_matching(
        registry,
        &[
            (
                "account",
                "security/account_security.xml",
                include_str!("../../../addons/account/security/account_security.xml"),
            ),
            (
                "purchase",
                "security/purchase_security.xml",
                include_str!("../../../addons/purchase/security/purchase_security.xml"),
            ),
            (
                "purchase",
                "views/purchase_views.xml",
                include_str!("../../../addons/purchase/views/purchase_views.xml"),
            ),
            (
                "purchase_payment_status",
                "views/purchase_payment_status_views.xml",
                include_str!(
                    "../../../addons/purchase_payment_status/views/purchase_payment_status_views.xml"
                ),
            ),
        ],
        views.len(),
        |name| views.contains(&name),
    )
}

#[test]
fn purchasing_and_inventory_expose_one_menu_per_shared_action() -> Result<(), erp_data::ParseError>
{
    use erp_data::{DataOperation, MenuItemOp, parse_xml_str};

    fn matching(menu: &MenuItemOp, action: &str, result: &mut Vec<(String, bool)>) {
        if menu.action().is_some_and(|id| id.name() == action) {
            result.push((menu.id().name().to_owned(), menu.active().unwrap_or(true)));
        }
        for child in menu.children() {
            matching(child, action, result);
        }
    }

    for (addon, files, action, canonical, legacy) in [
        (
            "purchase",
            &[include_str!(
                "../../../addons/purchase/views/purchase_views.xml"
            )][..],
            "action_product_supplierinfo",
            "menu_purchase_supplierinfo",
            "menu_purchase_config_supplierinfo",
        ),
        (
            "stock",
            &[
                include_str!("../../../addons/stock/views/stock_menus_master.xml"),
                include_str!("../../../addons/stock/views/stock_orderpoint_views.xml"),
            ][..],
            "action_stock_orderpoint",
            "menu_stock_operations_replenishment",
            "menu_stock_orderpoint",
        ),
    ] {
        let mut menus = Vec::new();
        for xml in files {
            for op in parse_xml_str(xml, "menu.xml", addon, false)? {
                if let DataOperation::MenuItem(menu) = op {
                    matching(&menu, action, &mut menus);
                }
            }
        }
        menus.sort();
        let mut expected = [(canonical.to_owned(), true), (legacy.to_owned(), false)];
        expected.sort();
        assert_eq!(menus, expected, "{addon}.{action}");
    }
    Ok(())
}

#[test]
fn sale_order_form_exposes_each_optional_control_only_under_its_feature()
-> Result<(), Box<dyn std::error::Error>> {
    use erp_data::{DataOperation, FieldValue};
    use erp_views::{ViewCatalogue, ViewDescriptor};
    let xml = include_str!("../../../addons/sale/views/sale_order_views.xml");
    let ops = erp_data::parse_xml_str(xml, "sale_order_views.xml", "sale", false)?;
    let arch = ops
        .iter()
        .find_map(|op| {
            let DataOperation::Record(record) = op else {
                return None;
            };
            let FieldValue::Xml(arch) = record.field("arch")?.value() else {
                return None;
            };
            (record.id()?.complete_name("sale") == "sale.view_order_form").then_some(arch)
        })
        .ok_or("missing Sales order form")?;
    let form = ViewDescriptor::new(1, "sale.view_order_form", "sale.order", arch);
    let mut combined = ViewCatalogue::new(vec![form])?.combine(1)?;
    let header = combined
        .arch()
        .root()
        .children()
        .find(|node| node.tag() == "header")
        .ok_or("missing Sales order header")?;
    for (name, hidden) in [
        ("action_quotation_sent", "state != 'draft' or locked"),
        (
            "action_close_invoicing",
            "state != 'sale' or invoicing_closed or invoice_status == 'invoiced'",
        ),
        (
            "action_reopen_order",
            "state != 'sale' or not invoicing_closed",
        ),
    ] {
        assert!(
            header.children().any(|node| node.tag() == "button"
                && node.attr("name") == Some(name)
                && node.attr("type") == Some("object")
                && node.attr("invisible") == Some(hidden)),
            "missing or incorrectly gated Sales order button {name}"
        );
    }
    let guards = combined.take_feature_attributes();
    for (name, key) in [
        ("pricelist_id", "sale.group_pricelist"),
        ("action_update_prices", "sale.group_pricelist"),
        ("sale_order_template_id", "sale.use_quotation_templates"),
        ("action_apply_template", "sale.use_quotation_templates"),
        (
            "action_open_discount_wizard",
            "sale.group_discount_per_so_line",
        ),
        ("action_open_sign_wizard", "sale.portal_confirmation_sign"),
        ("require_payment", "sale.portal_confirmation_pay"),
        ("margin", "sale.display_margins"),
    ] {
        assert!(
            guards.iter().any(|(node, attr, feature)| {
                *attr == "feature_setting"
                    && feature == key
                    && combined
                        .arch()
                        .attrs_of(*node)
                        .iter()
                        .any(|(attr, value)| attr == "name" && value == name)
            }),
            "the Sales form must gate {name} with {key}"
        );
    }
    Ok(())
}
