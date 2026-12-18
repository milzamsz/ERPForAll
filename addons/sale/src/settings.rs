// SPDX-License-Identifier: MIT OR Apache-2.0
//! Declared settings of the Sales addon (`sale`).

use std::collections::BTreeSet;

use erp_addon_base::feature_gate::disabled_features;
use erp_addon_base::ir_config_setting::read_values;
use erp_sdk::prelude::*;
use erp_sdk::serde_json;
use erp_sdk::settings::{
    Feature, PanelItemDecl, PanelItemValue, ScopeKind, SettingDecl, SettingsScope,
};

/// "Lock confirmed sales": a confirmed order is locked at once.
pub const LOCK_CONFIRMED: &str = "sale.lock_confirmed_sales";
/// Enable percentage discounts on individual order lines and global discounts.
pub const GROUP_DISCOUNT_PER_SO_LINE: &str = "sale.group_discount_per_so_line";
/// Enable multi-currency and rule-based pricelists.
pub const GROUP_PRICELIST: &str = "sale.group_pricelist";
/// Default quotation validity window in days (`0` disables default expiry).
pub const QUOTATION_VALIDITY_DAYS: &str = "sale.quotation_validity_days";
/// Automatically generate a draft invoice upon order confirmation.
pub const AUTOMATIC_INVOICE: &str = "sale.automatic_invoice";
/// Allow customers to sign quotations online via portal.
pub const PORTAL_CONFIRMATION_SIGN: &str = "sale.portal_confirmation_sign";
/// Allow customers to confirm/pay quotations online via portal.
pub const PORTAL_CONFIRMATION_PAY: &str = "sale.portal_confirmation_pay";
/// Enable reusable Quotation Templates.
pub const USE_QUOTATION_TEMPLATES: &str = "sale.use_quotation_templates";
/// Show profit margins on sales order lines and orders.
pub const DISPLAY_MARGINS: &str = "sale.display_margins";

erp_sdk::feature_gates!(&[
    (
        Feature::Setting(USE_QUOTATION_TEMPLATES),
        &[
            "sale.action_sale_order_template",
            "sale.settings_company_templates"
        ]
    ),
    // The catalog action also serves POS. Only the Sales menu follows this setting.
    (
        Feature::Setting(GROUP_PRICELIST),
        &[
            "sale.menu_product_pricelist_main",
            "sale.settings_company_pricelists"
        ]
    ),
    (
        Feature::Setting(DISPLAY_MARGINS),
        &[
            "sale.sale_rep_col_margin",
            "sale.sale_rep_col_margin_pct",
            "sale.sale_prod_col_margin",
            "sale.sale_prod_col_margin_pct",
        ]
    ),
]);

fn settings() -> Result<Vec<SettingDecl>> {
    let admin = |decl: SettingDecl| decl.access(&["base.group_user"], &["base.group_system"]);
    Ok(vec![
        admin(
            SettingDecl::boolean(
                LOCK_CONFIRMED,
                "Lock confirmed sales",
                ScopeKind::Global,
                false,
            )?
            .block("Quotations & Orders")?,
        )?,
        admin(
            SettingDecl::integer(
                QUOTATION_VALIDITY_DAYS,
                "Default quotation validity (days)",
                ScopeKind::Global,
                30,
                (0, 365),
            )?
            .block("Quotations & Orders")?,
        )?,
        admin(
            SettingDecl::boolean(
                USE_QUOTATION_TEMPLATES,
                "Quotation templates",
                ScopeKind::Global,
                true,
            )?
            .block("Quotations & Orders")?,
        )?,
        admin(
            SettingDecl::boolean(
                PORTAL_CONFIRMATION_SIGN,
                "Online signature",
                ScopeKind::Global,
                true,
            )?
            .block("Quotations & Orders")?,
        )?,
        admin(
            SettingDecl::boolean(
                PORTAL_CONFIRMATION_PAY,
                "Online payment",
                ScopeKind::Global,
                false,
            )?
            .block("Quotations & Orders")?,
        )?,
        admin(
            SettingDecl::boolean(
                GROUP_DISCOUNT_PER_SO_LINE,
                "Discounts on order lines & global discounts",
                ScopeKind::Global,
                true,
            )?
            .block("Pricing")?,
        )?,
        admin(
            SettingDecl::boolean(GROUP_PRICELIST, "Pricelists", ScopeKind::Global, true)?
                .block("Pricing")?,
        )?,
        admin(
            SettingDecl::boolean(
                DISPLAY_MARGINS,
                "Show margins on orders",
                ScopeKind::Global,
                true,
            )?
            .block("Pricing")?,
        )?,
        admin(
            SettingDecl::boolean(
                AUTOMATIC_INVOICE,
                "Automatic invoice on confirmation",
                ScopeKind::Global,
                false,
            )?
            .block("Invoicing")?,
        )?,
    ])
}
erp_sdk::setting_declarations!(settings);

fn panel_items() -> Result<Vec<PanelItemDecl>> {
    let mut items = [
        (
            "sale.setup_company_teams",
            "Sales teams",
            "sale.settings_company_teams",
            "Sales teams",
            10,
        ),
        (
            "sale.setup_company_templates",
            "Quotation templates",
            "sale.settings_company_templates",
            "Quotations",
            20,
        ),
        (
            "sale.setup_company_pricelists",
            "Pricelists",
            "sale.settings_company_pricelists",
            "Pricing",
            30,
        ),
    ]
    .into_iter()
    .map(|(key, label, target, block, order)| {
        PanelItemDecl::action_link(key, label, target, false)?
            .block(block)?
            .sequence(order)
            .scope(ScopeKind::Company)
            .access(&["sales_team.group_sale_manager"])
    })
    .collect::<Result<Vec<_>>>()?;
    items.push(
        PanelItemDecl::menu_link(
            "sale.document_numbering",
            "Document numbering",
            "base.technical_sequences_menu",
        )?
        .block("Quotations & Orders")?
        .scope(ScopeKind::Company)
        .sequence(10)
        .access(&["base.group_system"])?,
    );
    items.push(
        PanelItemDecl::module_toggle(
            "sale.module_approvals",
            "Enable approvals",
            "sale_approvals",
        )?
        .block("Quotations & Orders")?
        .sequence(200)
        .access(&["base.group_system"])?,
    );
    Ok(items)
}

// The Settings service resolves the declared list actions without a record resolver.
fn resolve_setup<'a>(
    _: &'a Env,
    _: &'a mut Transaction,
    _: &'a SettingsScope,
    key: &'a str,
) -> erp_sdk::BoxFuture<'a, Result<PanelItemValue>> {
    Box::pin(async move {
        Err(Error::programming(format!(
            "Sales has no dynamic setup value for {key}."
        )))
    })
}
erp_sdk::settings_panel_items!(panel_items, resolve_setup);

pub(crate) async fn read_bool(tx: &mut Transaction, key: &str) -> Result<bool> {
    let requested = BTreeSet::from([Feature::Setting(key)]);
    Ok(disabled_features(&tx.env(), tx, &requested)
        .await?
        .is_empty())
}

pub(crate) async fn require(tx: &mut Transaction, key: &str) -> Result<()> {
    if read_bool(tx, key).await? {
        Ok(())
    } else {
        Err(feature_off(key))
    }
}

fn feature_off(key: &str) -> Error {
    let name = match key {
        USE_QUOTATION_TEMPLATES => "Quotation templates",
        GROUP_DISCOUNT_PER_SO_LINE => "Discounts on order lines & global discounts",
        GROUP_PRICELIST => "Pricelists",
        DISPLAY_MARGINS => "Show margins on orders",
        PORTAL_CONFIRMATION_SIGN => "Online signature",
        PORTAL_CONFIRMATION_PAY => "Online payment",
        _ => return Error::programming(format!("Unknown Sales feature '{key}'.")),
    };
    Error::user(format!(
        "Enable {name} in Sales settings to use this feature."
    ))
}

pub(crate) const ORDER_FEATURE_FIELDS: &[(&str, &str)] = &[
    ("pricelist_id", GROUP_PRICELIST),
    ("sale_order_template_id", USE_QUOTATION_TEMPLATES),
    ("require_signature", PORTAL_CONFIRMATION_SIGN),
    ("require_payment", PORTAL_CONFIRMATION_PAY),
];
pub(crate) const DISCOUNT_FIELD: &[(&str, &str)] = &[("discount", GROUP_DISCOUNT_PER_SO_LINE)];
pub(crate) const TEMPLATE_FEATURE_FIELDS: &[(&str, &str)] = &[
    ("require_signature", PORTAL_CONFIRMATION_SIGN),
    ("require_payment", PORTAL_CONFIRMATION_PAY),
];

// Clearing a disabled feature is legitimate. An unrelated edit need not revalidate
// a stored discount, currency or signed quotation from before the switch changed.
pub(crate) async fn check_inputs(
    tx: &mut Transaction,
    context_defaults: Option<&Env>,
    rows: &[RawVals],
    features: &[(&str, &str)],
) -> Result<()> {
    let mut requested = BTreeSet::new();
    for &(field, key) in features {
        let from_context = context_defaults
            .and_then(|env| env.context().get(&format!("default_{field}")))
            .is_some_and(|v| v.is_truthy());
        if rows.iter().any(|row| {
            row.get(field)
                .map_or(from_context, |cell| Value::from_cell(cell).is_truthy())
        }) {
            requested.insert(Feature::Setting(key));
        }
    }
    if let Some(Feature::Setting(key)) = disabled_features(&tx.env(), tx, &requested).await?.first()
    {
        return Err(feature_off(key));
    }
    Ok(())
}

// default_get also runs for imports and omitted fields in nested ORM creates.
// Ignore latent per-user defaults for a feature while it is turned off.
pub(crate) async fn filter_defaults(
    tx: &mut Transaction,
    values: &mut erp_sdk::ValueMap,
    features: &[(&str, &str)],
) -> Result<()> {
    let requested = features
        .iter()
        .filter(|(field, _)| values.get(*field).is_some_and(Value::is_truthy))
        .map(|&(_, key)| Feature::Setting(key))
        .collect();
    let disabled = disabled_features(&tx.env(), tx, &requested).await?;
    for &(field, key) in features {
        if disabled.contains(&Feature::Setting(key)) {
            values.insert(
                field.to_owned(),
                match field {
                    "discount" => Value::Decimal(Decimal::ZERO),
                    "require_signature" | "require_payment" => Value::Bool(false),
                    _ => Value::False,
                },
            );
        }
    }
    Ok(())
}

/// The value of [`LOCK_CONFIRMED`], read with the framework's rights.
pub(crate) async fn lock_confirmed(tx: &mut Transaction) -> Result<bool> {
    read_bool(tx, LOCK_CONFIRMED).await
}

/// The value of [`AUTOMATIC_INVOICE`].
pub async fn automatic_invoice(tx: &mut Transaction) -> Result<bool> {
    read_bool(tx, AUTOMATIC_INVOICE).await
}

/// The value of [`QUOTATION_VALIDITY_DAYS`].
pub(crate) async fn quotation_validity_days(tx: &mut Transaction) -> Result<i32> {
    let env = tx.env().sudo(true);
    let read = read_values(
        &env,
        tx,
        SettingsScope::Global {},
        vec![QUOTATION_VALIDITY_DAYS.to_owned()],
    )
    .await?;
    let read = serde_json::to_value(&read)
        .map_err(|error| Error::internal(format!("sales settings: {error}")))?;
    let entry = read["values"]
        .as_array()
        .and_then(|values| values.iter().find(|v| v["key"] == QUOTATION_VALIDITY_DAYS))
        .ok_or_else(|| {
            Error::internal(format!(
                "sales setting '{QUOTATION_VALIDITY_DAYS}' missing from response"
            ))
        })?;
    let raw = entry["value"].as_i64().ok_or_else(|| {
        Error::internal(format!(
            "sales setting '{QUOTATION_VALIDITY_DAYS}' is not an integer"
        ))
    })?;
    i32::try_from(raw).map_err(|_| {
        Error::validation(format!(
            "sales setting '{QUOTATION_VALIDITY_DAYS}' ({raw}) is out of i32 range"
        ))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_sales_navigation_targets_match_their_switch_and_leave_other_channels_independent() {
        let targets: Vec<_> = FEATURE_GATES
            .1
            .iter()
            .flat_map(|(switch, ids)| ids.iter().map(move |&id| (*switch, id)))
            .collect();
        assert!(targets.contains(&(
            Feature::Setting(USE_QUOTATION_TEMPLATES),
            "sale.action_sale_order_template"
        )));
        assert!(targets.contains(&(
            Feature::Setting(GROUP_PRICELIST),
            "sale.menu_product_pricelist_main"
        )));
        assert!(
            !targets
                .iter()
                .any(|(_, id)| *id == "product.product_pricelist_action2")
        );
        for col in [
            "sale.sale_rep_col_margin",
            "sale.sale_rep_col_margin_pct",
            "sale.sale_prod_col_margin",
            "sale.sale_prod_col_margin_pct",
        ] {
            assert!(targets.contains(&(Feature::Setting(DISPLAY_MARGINS), col)));
        }
    }
}

#[test]
fn company_setup_links_belong_to_the_company_scope() -> Result<()> {
    let links = panel_items()?;
    let numbering = links
        .iter()
        .find(|item| item.key() == "sale.document_numbering")
        .ok_or_else(|| Error::invariant("Missing Sales numbering link."))?;
    assert_eq!(numbering.read_groups(), &["base.group_system"]);
    assert!(numbering.shows_in(ScopeKind::Company));
    let approvals = links
        .iter()
        .find(|item| item.key() == "sale.module_approvals")
        .ok_or_else(|| Error::invariant("Missing Sales approval toggle."))?;
    assert_eq!(approvals.read_groups(), &["base.group_system"]);
    for key in [
        "sale.setup_company_teams",
        "sale.setup_company_templates",
        "sale.setup_company_pricelists",
    ] {
        let item = links.iter().find(|item| item.key() == key).ok_or_else(|| {
            Error::programming(format!("Missing company configuration link {key}"))
        })?;
        assert!(item.shows_in(ScopeKind::Company));
        assert!(!item.shows_in(ScopeKind::Global));
        assert_eq!(item.read_groups(), &["sales_team.group_sale_manager"]);
    }
    Ok(())
}
