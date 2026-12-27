// SPDX-License-Identifier: MIT OR Apache-2.0

use super::*;

/// `active` of the menu `module.name`, and the external names of its children by sequence.
async fn menu(tx: &mut Transaction, module: &str, name: &str) -> (bool, Vec<String>) {
    let id = xmlid(tx, module, name).await;
    let active: bool = tx
        .query("SELECT active FROM ir_ui_menu WHERE id = $1", &[&id])
        .await
        .unwrap()[0]
        .get(0);
    let children = tx
        .query(
            "SELECT d.module || '.' || d.name FROM ir_ui_menu m \
               JOIN ir_model_data d ON d.model = 'ir.ui.menu' AND d.res_id = m.id \
              WHERE m.parent_id = $1 ORDER BY m.sequence, m.id",
            &[&id],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    (active, children)
}

#[test]
fn the_sales_application_shows_the_sales_menu() {
    run(async {
        let (_db, system, orm) = cloned_sale_system().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let (active, children) = menu(&mut tx, "sale", "sale_menu_root").await;
        assert!(!active, "sale alone keeps its root menu hidden");
        assert_eq!(
            children,
            [
                "sale.menu_sale_teams_dashboard",
                "sale.sale_order_menu",
                "sale.product_menu_catalog",
                "sale.menu_sale_report",
                "sale.menu_sale_config",
            ]
        );
        let (_, orders) = menu(&mut tx, "sale", "sale_order_menu").await;
        assert_eq!(
            orders,
            [
                "sale.menu_sale_quotations",
                "sale.menu_sale_order",
                "sale.res_partner_menu",
            ]
        );
        let (_, config) = menu(&mut tx, "sale", "menu_sale_config").await;
        assert_eq!(
            config,
            [
                "sale.menu_sale_settings",
                "sale.sales_team_config",
                "sale.menu_sale_order_template",
            ]
        );
        tx.rollback().await.unwrap();

        let application = [ModuleName::new("sale_management").unwrap()];
        let installed = Box::pin(
            system.button_immediate_install(&system.system_env(Context::new()), &application),
        )
        .await
        .unwrap();
        let mut tx = installed.orm.begin(SUPERUSER_ID).await.unwrap();
        assert!(menu(&mut tx, "sale", "sale_menu_root").await.0);
        tx.rollback().await.unwrap();

        let removed = Box::pin(
            system.button_immediate_uninstall(&system.system_env(Context::new()), &application),
        )
        .await
        .unwrap();
        assert!(removed.uninstalled.contains(&application[0]));
        let mut tx = removed.orm.begin(SUPERUSER_ID).await.unwrap();
        // no uninstall hook: the menu stays shown, and every entry still opens, while sale is
        // installed (a data-only application cannot undo its data record)
        assert!(menu(&mut tx, "sale", "sale_menu_root").await.0);
    });
}

#[test]
fn quotations_and_orders_open_without_a_fixed_state_domain() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        for (name, filter) in [("action_quotations", "draft"), ("action_orders", "sales")] {
            let action = xmlid(&mut tx, "sale", name).await;
            let actions = tx
                .env()
                .records("ir.actions.act_window")
                .unwrap()
                .browse([action])
                .unwrap();
            let domain = actions.cell(&mut tx, "domain").await.unwrap();
            assert!(
                matches!(&domain, Cell::Null | Cell::Bool(false))
                    || matches!(&domain, Cell::Str(text) if matches!(text.trim(), "" | "[]")),
                "{name}.domain is {domain:?}"
            );
            assert_eq!(
                text(&mut tx, &actions, "context").await,
                format!("{{'search_default_{filter}': 1}}")
            );
        }
        // a new record of the actions is a quotation
        let world = world(&mut tx).await;
        let quotation = new_order(&mut tx, &world).await;
        assert_eq!(text(&mut tx, &quotation, "state").await, "draft");
    });
}

/// The screens offer what the sales orders do: no promotion that applies by itself or grants
/// points, and the invoicing policy that new products and lines without product take.
#[test]
fn the_forms_offer_only_the_choices_that_have_an_effect() {
    run(async {
        let (_db, orm) = cloned_sale().await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let company = xmlid(&mut tx, "base", "settings_companies_form").await;
        for (model, view, shown, dropped) in [
            ("loyalty.program", None, "program_type", "trigger"),
            ("loyalty.rule", None, "minimum_qty", "reward_point_amount"),
            ("res.company", Some(company), "sale_invoice_policy", ""),
        ] {
            let fields = erp_addon_web::metadata_test_support::test_form_readonly(
                &tx.env(),
                &mut tx,
                model,
                view,
                &[],
            )
            .await
            .unwrap();
            assert_eq!(fields.get(shown), Some(&false), "{model}.{shown}");
            assert!(!fields.contains_key(dropped), "{model}.{dropped}");
        }
        tx.rollback().await.unwrap();
    });
}
