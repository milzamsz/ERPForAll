// SPDX-License-Identifier: MIT OR Apache-2.0
use erp_fields::{Cell, RecId, Value};
use erp_orm::{Command, Context, GenerationAttachment, Orm, RawVals, SUPERUSER_ID, Transaction};
use erp_sdk::expr::{EvalContext, ExprValue, eval_ast, wire::ValidatedAst};
use erp_sdk::web::{Spec, WebNameSearch};
use erp_sdk::{Domain, Operator};
use erp_security::{resolver::Resolver, source::PolicySource};
use erp_testkit::TestDb;
use std::sync::Arc;

/// An Orm that applies the installed access rows and memberships to its users.
pub async fn secured(db: &TestDb, orm: &Orm) -> Orm {
    let registry = orm.registry();
    let policy = PolicySource::build(Arc::clone(registry), db.pool().clone())
        .await
        .unwrap();
    let views = orm
        .env(SUPERUSER_ID, Context::new())
        .generation_attachment::<erp_views::PublishedViewTypes>()
        .unwrap();
    Orm::builder(Arc::clone(registry), db.pool().clone())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .resolver(Resolver::for_registry(registry).unwrap())
        .policy(Arc::new(policy) as Arc<dyn erp_orm::PolicyProvider>)
        .generation_attachment(GenerationAttachment::new(Arc::clone(registry), views))
        .build()
        .unwrap()
}

/// The pickers of `field` in the `kinds` of views of `model` also offer archived employees: the
/// last payslip often belongs to somebody who left.
async fn offers_leavers(tx: &mut Transaction, model: &str, kinds: &[&str], field: &str) {
    let views = erp_addon_web::metadata_test_support::test_get_views(
        &tx.env(),
        tx,
        model,
        kinds
            .iter()
            .map(|kind| Value::list([Value::False, Value::str(*kind)]))
            .collect(),
        32 * 1024 * 1024,
    )
    .await
    .unwrap();
    let description = serde_json::to_value(views).unwrap();
    let views = description["views"].as_array().unwrap();
    assert_eq!(views.len(), kinds.len());
    for view in views {
        let picker = view["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["field"]["name"] == field && node["field"]["model"] == model)
            .unwrap_or_else(|| panic!("{model}.{field}"));
        let domain = serde_json::to_vec(&picker["options"]["domain"]).unwrap();
        let domain = ValidatedAst::from_json(&domain)
            .unwrap_or_else(|_| panic!("{model}.{field} offers only active employees"));
        assert_eq!(
            eval_ast(domain.as_expr(), &EvalContext::standard()).unwrap(),
            ExprValue::list(vec![ExprValue::tuple(vec![
                "active".into(),
                "in".into(),
                ExprValue::list(vec![true.into(), false.into()]),
            ])]),
            "{model}.{field}"
        );
    }
}

/// Lower the actual XML shipped by payroll, including the parent forms that its views extend.
pub async fn check(db: &TestDb, orm: &Orm, modules: &[&str]) {
    let client = db.client().await.unwrap();
    let company: i64 = client
        .query_one(
            "SELECT res_id FROM ir_model_data WHERE module='base' AND name='main_company'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    let groups = client.query(
        "SELECT res_id FROM ir_model_data WHERE (module,name) IN
        (('base','group_system'),('hr_payroll','group_payroll_manager'),('hr_payroll_account','group_payroll_finance'))",
        &[]
    ).await.unwrap()
        .iter().map(|row| RecId::from_real(row.get(0)).unwrap()).collect();
    let primary_views = client
        .query(
            "SELECT DISTINCT root.model, root.type, root.id FROM ir_model_data data
             JOIN ir_ui_view extension ON data.model = 'ir.ui.view' AND extension.id = data.res_id
             JOIN ir_ui_view root ON root.id = COALESCE(extension.inherit_id, extension.id)
             WHERE data.module = ANY($1) AND root.type != 'qweb' ORDER BY root.model, root.type, root.id",
            &[&modules],
        )
        .await
        .unwrap();
    drop(client);
    let mut setup = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let viewer = setup
        .env()
        .records("res.users")
        .unwrap()
        .create(
            &mut setup,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Payroll view tester".into()))
                    .set_cell("login", Cell::Str("payroll-view-tester".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_commands(
                        "company_ids",
                        [Command::Set(vec![RecId::from_real(company).unwrap()])],
                    )
                    .set_commands("group_ids", [Command::Set(groups)]),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap();
    setup.commit().await.unwrap();
    let mut tx = secured(db, orm)
        .await
        .begin(erp_sdk::UserId::new(viewer).unwrap())
        .await
        .unwrap();
    let employees = tx.env().records("hr.employee").unwrap();
    employees
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Archived leaver".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("active", Cell::Bool(false)),
            ],
        )
        .await
        .unwrap();
    for (domain, found) in [
        (serde_json::json!([]), 0),
        (serde_json::json!([["active", "in", [true, false]]]), 1),
    ] {
        let search = WebNameSearch {
            name: "Archived leaver".to_owned(),
            specification: Spec::new().field("display_name"),
            domain: Domain::from_json(&domain).unwrap(),
            operator: Operator::ILike,
            limit: Some(8),
        };
        let offered = employees.web_name_search(&mut tx, search).await.unwrap();
        assert_eq!(offered.len(), found);
    }
    offers_leavers(
        &mut tx,
        "hr.payslip.input",
        &["list", "form"],
        "employee_id",
    )
    .await;
    offers_leavers(&mut tx, "hr.payslip.run", &["form"], "employee_ids").await;
    if modules.contains(&"l10n_id_hr_payroll_bank") {
        for field in ["beneficiary_employee_id", "only_employee_id"] {
            offers_leavers(&mut tx, "hr.payroll.bank.export", &["form"], field).await;
        }
    }
    assert!(!primary_views.is_empty());
    for view in primary_views {
        let model: String = view.get(0);
        let kind: String = view.get(1);
        let id: i64 = view.get(2);
        let requested = Value::list([Value::Int(id), Value::str(&*kind)]);
        let result = erp_addon_web::metadata_test_support::test_get_views(
            &tx.env(),
            &mut tx,
            &model,
            vec![requested],
            32 * 1024 * 1024,
        )
        .await;
        assert!(
            result.is_ok(),
            "{model} {kind} view {id}: {:?}",
            result.err()
        );
    }
    // The client requests the line list and form together, even for a new payroll batch.
    for (module, model) in [
        ("hr_payroll", "hr.payslip.input"),
        ("hr_payroll_account", "hr.payroll.posting"),
    ] {
        if !modules.contains(&module) {
            continue;
        }
        let views = erp_addon_web::metadata_test_support::test_get_views(
            &tx.env(),
            &mut tx,
            model,
            ["list", "form"]
                .into_iter()
                .map(|kind| Value::list([Value::False, Value::str(kind)]))
                .collect(),
            32 * 1024 * 1024,
        )
        .await
        .unwrap_or_else(|error| panic!("{model}: {error}"));
        assert_eq!(views.views.len(), 2, "{model}");
        if model == "hr.payroll.posting" {
            for view in &views.views {
                let root = serde_json::to_value(&view.nodes[view.root as usize]).unwrap();
                for action in ["create", "edit", "delete"] {
                    assert_eq!(root[action], false, "{model}: {action}");
                }
            }
        }
    }
}
