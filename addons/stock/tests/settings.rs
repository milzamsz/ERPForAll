// SPDX-License-Identifier: MIT OR Apache-2.0
//! Native inventory settings contracts; factories are discovered exactly as installed composition does.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "test assertions"
)]
use erp_sdk::params::PARAMETER_CONTRIBUTIONS;
use erp_sdk::settings::{
    CONTRIBUTIONS, GROUP_CONTRIBUTIONS, ParameterDecl, ParameterRegistry, ScopeKind, SettingDecl,
    SettingKind, SettingsRegistry,
};
use erp_sdk::{ErrorKind, Value};
use std::collections::{BTreeMap, BTreeSet};

fn declarations() -> Vec<SettingDecl> {
    let addon = &erp_addon_stock::ADDON;
    let factories: Vec<_> = CONTRIBUTIONS
        .iter()
        .filter(|c| c.addon.name == addon.name)
        .collect();
    assert_eq!(
        factories.len(),
        1,
        "stock scalar registration must be linked"
    );
    (factories[0].declarations)().unwrap()
}
fn registry() -> SettingsRegistry {
    let installed = BTreeSet::from(["stock".into(), "base".into()]);
    let groups: Vec<_> = GROUP_CONTRIBUTIONS
        .iter()
        .filter(|c| c.addon.name == erp_addon_stock::ADDON.name)
        .collect();
    assert_eq!(groups.len(), 1, "stock group contribution must be linked");
    SettingsRegistry::build(vec![("stock".into(), declarations())], &installed, |_| true)
        .unwrap()
        .with_groups(
            vec![("stock".into(), (groups[0].declarations)().unwrap())],
            &installed,
        )
        .unwrap()
}

#[test]
fn scalar_domains_are_typed_bounded_and_named() {
    let declarations = declarations();
    assert_eq!(declarations.len(), 9);
    let cases = [
        (
            "stock.horizon_days",
            Value::Int(0),
            "stock.horizon_days takes a whole number from 1 to 3650.",
        ),
        (
            "stock.horizon_days",
            Value::Int(3651),
            "stock.horizon_days takes a whole number from 1 to 3650.",
        ),
        (
            "stock.horizon_days",
            Value::Bool(true),
            "stock.horizon_days takes a whole number from 1 to 3650.",
        ),
        (
            "stock.annual_inventory_day",
            Value::Int(32),
            "stock.annual_inventory_day takes a whole number from 1 to 31.",
        ),
        (
            "stock.picking_policy",
            Value::str("unknown"),
            "stock.picking_policy takes one of direct, one.",
        ),
        (
            "stock.annual_inventory_month",
            Value::str("0"),
            "stock.annual_inventory_month takes one of 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12.",
        ),
        (
            "stock.stock_move_email_validation",
            Value::Int(1),
            "stock.stock_move_email_validation takes true or false.",
        ),
        (
            "stock.barcode_separator",
            Value::str(""),
            "stock.barcode_separator takes 1 to 16 UTF-8 bytes without control characters.",
        ),
        (
            "stock.barcode_separator",
            Value::str("\n"),
            "stock.barcode_separator takes 1 to 16 UTF-8 bytes without control characters.",
        ),
        (
            "stock.barcode_separator",
            Value::str("abcdefghijklmnopq"),
            "stock.barcode_separator takes a text of at most 16 bytes.",
        ),
    ];
    for (key, value, expected) in cases {
        let declaration = declarations.iter().find(|d| d.key() == key).unwrap();
        let error = declaration.validate(&value).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Validation);
        assert_eq!(error.message(), expected);
    }
    for (key, value) in [
        ("stock.horizon_days", Value::Int(1)),
        ("stock.horizon_days", Value::Int(3650)),
        ("stock.barcode_separator", Value::str("abcdefghijklmnop")),
        ("stock.barcode_separator", Value::str("éééééééé")),
        ("stock.stock_confirmation_type", Value::str("sms")),
    ] {
        declarations
            .iter()
            .find(|d| d.key() == key)
            .unwrap()
            .validate(&value)
            .unwrap();
    }
    assert_eq!(
        declarations
            .iter()
            .filter(|d| d.scope() == ScopeKind::Company)
            .count(),
        8
    );
}

fn parameters() -> ParameterRegistry {
    let stock: Vec<_> = PARAMETER_CONTRIBUTIONS
        .iter()
        .filter(|c| c.addon.name == erp_addon_stock::ADDON.name)
        .collect();
    assert_eq!(
        stock.len(),
        1,
        "stock parameter registration must be linked"
    );
    ParameterRegistry::build(
        vec![(
            "stock".into(),
            (stock[0].declarations)().unwrap(),
            (stock[0].groups)().unwrap(),
        )],
        &BTreeSet::from(["stock".into(), "base".into()]),
        BTreeSet::new(),
    )
    .unwrap()
}

#[test]
fn quant_unit_policy_is_declared_as_bounded_system_parameters() {
    assert!(
        declarations()
            .iter()
            .all(|d| !d.key().starts_with("stock.quant_")),
        "the stock unit policy is not a Settings row"
    );
    let registry = parameters();
    // the quant unit policy only: other stock parameters (stock.move_chain_limit) are not part of it
    let declared: Vec<&ParameterDecl> = registry
        .iter()
        .filter(|d| d.key().starts_with("stock.quant_"))
        .collect();
    assert_eq!(declared.len(), 8);
    for (suffix, default, floor, bound) in [
        ("lock_timeout_ms", 1000, 10, 10000),
        ("max_attempts", 5, 1, 5),
        ("retry_base_ms", 50, 1, 2000),
        ("retry_cap_ms", 2000, 1, 10000),
        ("idle_transaction_timeout_ms", 60000, 1000, 600000),
        ("tcp_keepalives_idle_s", 30, 1, 300),
        ("tcp_keepalives_interval_s", 10, 1, 60),
        ("tcp_keepalives_count", 3, 1, 10),
    ] {
        let key = format!("stock.quant_{suffix}");
        let declaration = registry.get(&key).expect("quant unit parameter declared");
        assert_eq!(declaration.default_value(), &Value::Int(default));
        assert_eq!(declaration.default_text(), default.to_string());
        assert!(!declaration.is_secret());
        assert!(matches!(
            declaration.kind(),
            SettingKind::Integer { min, max } if *min == floor && *max == bound
        ));
        for text in [
            (floor - 1).to_string(),
            (bound + 1).to_string(),
            "0".into(),
            "true".into(),
            i64::MAX.to_string(),
        ] {
            let error = declaration.check_text(Some(&text)).unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Validation);
            assert_eq!(
                error.message(),
                format!("{key} takes a whole number from {floor} to {bound}.")
            );
            assert_eq!(
                declaration.read_text(Some(&text)).unwrap_err().message(),
                format!("Stored parameter {key} is invalid.")
            );
        }
        for value in [floor, default, bound] {
            assert_eq!(
                declaration.check_text(Some(&value.to_string())).unwrap(),
                Value::Int(value)
            );
        }
        assert_eq!(declaration.check_text(None).unwrap(), Value::Int(default));
    }
}

#[test]
fn quant_backoff_base_cannot_exceed_cap() {
    let registry = parameters();
    assert_eq!(
        registry.group_members(["stock.quant_retry_base_ms"]),
        vec!["stock.quant_retry_base_ms", "stock.quant_retry_cap_ms"]
    );
    let mut values = BTreeMap::from([
        ("stock.quant_retry_base_ms".into(), Value::Int(50)),
        ("stock.quant_retry_cap_ms".into(), Value::Int(50)),
    ]);
    registry.validate_groups(&values).unwrap();
    values.insert("stock.quant_retry_cap_ms".into(), Value::Int(49));
    let error = registry.validate_groups(&values).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::Validation);
    assert_eq!(
        error.message(),
        "stock.quant_retry_base_ms cannot exceed stock.quant_retry_cap_ms."
    );
}

#[test]
fn annual_date_group_refuses_impossible_dates_without_clamping() {
    let registry = registry();
    let expanded = registry
        .expanded_keys(&["stock.annual_inventory_month".into()])
        .unwrap();
    assert_eq!(
        expanded,
        vec!["stock.annual_inventory_day", "stock.annual_inventory_month"]
    );
    for month in 1..=12 {
        let max = match month {
            2 => 28,
            4 | 6 | 9 | 11 => 30,
            _ => 31,
        };
        let mut values = BTreeMap::from([
            (
                "stock.annual_inventory_month".into(),
                Value::str(month.to_string()),
            ),
            ("stock.annual_inventory_day".into(), Value::Int(max)),
        ]);
        registry.validate_groups(&values).unwrap();
        values.insert("stock.annual_inventory_day".into(), Value::Int(max + 1));
        let error = registry.validate_groups(&values).unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Validation);
        assert_eq!(
            error.message(),
            format!(
                "stock.annual_inventory_day takes 1 to {max} for stock.annual_inventory_month {month}."
            )
        );
    }
}

#[test]
fn stock_panel_items_distinguish_available_addons_from_unavailable_features() {
    let entry = erp_sdk::settings::PANEL_CONTRIBUTIONS
        .iter()
        .find(|c| c.addon.name == erp_addon_stock::ADDON.name)
        .expect("stock panel contribution");
    let items = (entry.declarations)().unwrap();
    for (key, expected_label, expected_addon) in [
        (
            "stock.module_product_expiry",
            "Expiry dates",
            "product_expiry",
        ),
        (
            "stock.module_stock_sms",
            "Delivery notifications",
            "stock_sms",
        ),
        ("stock.module_delivery", "Carriers", "delivery"),
        (
            "stock.module_stock_landed_costs",
            "Landed costs",
            "stock_landed_costs",
        ),
        ("stock.module_stock_barcode", "Scanning", "stock_barcode"),
        (
            "stock.module_quality_control",
            "Quality checks",
            "quality_control",
        ),
        ("stock.module_stock_fleet", "Transport", "stock_fleet"),
    ] {
        let item = items.iter().find(|i| i.key() == key).expect(key);
        match item.kind() {
            erp_sdk::settings::PanelItemKind::Module { addon, .. } => {
                assert_eq!(addon, expected_addon, "{key} addon");
            }
            other => panic!("{key} must be a module toggle, got {other:?}"),
        }
        assert_eq!(item.label(), expected_label);
        assert_eq!(item.read_groups(), ["base.group_system"]);
    }
    // Groups that already show or hide menus, view elements or fields are switched for all internal users.
    for (key, expected_label, expected_group) in [
        (
            "stock.group_stock_multi_locations",
            "Multiple locations",
            "stock.group_stock_multi_locations",
        ),
        (
            "stock.group_stock_adv_location",
            "Advanced routes",
            "stock.group_adv_location",
        ),
        (
            "stock.group_stock_production_lot",
            "Company-wide lot tracking",
            "stock.group_production_lot",
        ),
        (
            "stock.group_stock_tracking_lot",
            "Packages",
            "stock.group_tracking_lot",
        ),
        (
            "stock.group_stock_tracking_owner",
            "Consignment",
            "stock.group_tracking_owner",
        ),
        (
            "stock.group_warning_stock",
            "Partner stock warnings",
            "stock.group_warning_stock",
        ),
        (
            "stock.group_stock_picking_batch",
            "Batch transfers",
            "stock.group_stock_picking_batch",
        ),
        (
            "stock.group_stock_lot_print_gs1",
            "GS1 tracking labels",
            "stock.group_stock_lot_print_gs1",
        ),
        (
            "stock.group_lot_on_delivery_slip",
            "Tracking details on delivery documents",
            "stock.group_lot_on_delivery_slip",
        ),
        (
            "stock.group_stock_sign_delivery",
            "Delivery signatures",
            "stock.group_stock_sign_delivery",
        ),
    ] {
        let item = items.iter().find(|i| i.key() == key).expect(key);
        match item.kind() {
            erp_sdk::settings::PanelItemKind::Group { group, .. } => {
                assert_eq!(group, expected_group, "{key} group");
            }
            other => panic!("{key} must be a group toggle, got {other:?}"),
        }
        assert_eq!(item.label(), expected_label);
        assert_eq!(item.read_groups(), ["base.group_system"]);
        assert_eq!(
            item.scope_restriction(),
            None,
            "{key}: groups are database-wide"
        );
    }
}

#[test]
fn inventory_options_gate_menu_bookmark_and_print_actions_together() {
    use erp_sdk::settings::{FEATURE_GATES, Feature};
    let targets: BTreeMap<_, _> = FEATURE_GATES
        .iter()
        .filter(|(addon, _)| addon.name == erp_addon_stock::ADDON.name)
        .flat_map(|(_, rules)| rules.iter())
        .flat_map(|(feature, ids)| ids.iter().map(move |id| (*id, *feature)))
        .collect();
    for (group, ids) in [
        (
            "stock.group_stock_multi_locations",
            &[
                "stock.menu_stock_internal",
                "stock.action_picking_tree_internal",
                "stock.action_stock_location",
                "stock.action_stock_storage_category",
                "stock.action_stock_putaway_rule",
            ][..],
        ),
        (
            "stock.group_adv_location",
            &[
                "stock.menu_stock_route",
                "stock.action_stock_route",
                "stock.action_stock_rule",
            ],
        ),
        (
            "stock.group_production_lot",
            &["stock.menu_stock_lot", "stock.action_stock_lot"],
        ),
        (
            "stock.group_tracking_lot",
            &[
                "stock.menu_stock_package",
                "stock.action_stock_package",
                "stock.action_stock_package_type",
            ],
        ),
        (
            "stock.group_stock_picking_batch",
            &[
                "stock.menu_stock_picking_batch",
                "stock.action_picking_batch",
            ],
        ),
        (
            "stock.group_stock_lot_print_gs1",
            &["stock.action_report_lot_label_gs1"],
        ),
    ] {
        for id in ids {
            assert_eq!(targets.get(id), Some(&Feature::Group(group)), "{id}");
        }
    }
    for id in [
        "stock.action_picking_tree_incoming",
        "stock.action_picking_tree_outgoing",
        "stock.action_report_deliveryslip",
    ] {
        assert!(
            !targets.contains_key(id),
            "{id} must remain available in a single-location warehouse"
        );
    }
}
