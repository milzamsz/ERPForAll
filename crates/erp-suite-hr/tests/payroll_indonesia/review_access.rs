// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_orm::Operation;
use erp_security::{resolver::Resolver, source::PolicySource};
use std::sync::Arc;

async fn source(tx: &mut Transaction, company: i64) -> i64 {
    let emp = create(tx, "hr.employee", named("Synthetic shared name", company))
        .await
        .int()
        .unwrap();
    let reference = create(
        tx,
        "hr.payroll.history.reference",
        named("Employee", company)
            .set_cell("source_system", Cell::Str("fixture".into()))
            .set_cell("source_key", Cell::Str("E1".into()))
            .set_cell("evidence", Cell::Str("record".into()))
            .set_cell("kind", Cell::Str("employee".into())),
    )
    .await
    .int()
    .unwrap();
    create(
        tx,
        "hr.payroll.history.slip",
        named("Original January", company)
            .set_cell("employee_id", Cell::Id(emp))
            .set_cell("source_employee_id", Cell::Id(reference))
            .set_cell("source_system", Cell::Str("fixture".into()))
            .set_cell("source_key", Cell::Str("S1".into()))
            .set_cell("evidence", Cell::Str("statement".into()))
            .set_cell("state", Cell::Str("paid".into()))
            .set_cell("date_from", Cell::Date(Date::from_ymd(2026, 1, 1).unwrap()))
            .set_cell("date_to", Cell::Date(Date::from_ymd(2026, 1, 31).unwrap())),
    )
    .await
    .int()
    .unwrap()
}
async fn scoped_reviews() {
    let (db, orm, mut tx, company) = installed_company(true).await;
    let footer_actions: bool = db
        .client()
        .await
        .unwrap()
        .query_one(
            "SELECT xpath_exists('/form/footer/button[@name=\"action_finish_review\" and @type=\"object\"]', v.arch_db::xml)
                AND xpath_exists('/form/footer/button[@special=\"cancel\"]', v.arch_db::xml)
             FROM ir_ui_view v JOIN ir_model_data d ON d.res_id=v.id AND d.model='ir.ui.view'
             WHERE d.module='hr_payroll_history' AND d.name='tax_review_form'",
            &[],
        )
        .await
        .unwrap()
        .get(0);
    assert!(
        footer_actions,
        "The historical review dialog needs a way to record or cancel the decision."
    );
    let original = source(&mut tx, company).await;
    let currency = tx
        .env()
        .records("res.company")
        .unwrap()
        .browse([company])
        .unwrap()
        .cell(&mut tx, "currency_id")
        .await
        .unwrap();
    let foreign = create(
        &mut tx,
        "res.company",
        RawVals::new()
            .set_cell("name", Cell::Str("Independent employer".into()))
            .set_cell("currency_id", currency),
    )
    .await
    .int()
    .unwrap();
    let group: i64 = db.client().await.unwrap().query_one(
        "SELECT res_id FROM ir_model_data WHERE module='hr_payroll' AND name='group_payroll_manager'",&[]).await.unwrap().get(0);
    let manager = create(
        &mut tx,
        "res.users",
        named("Review manager", company)
            .set_cell("login", Cell::Str("review-manager".into()))
            .set_commands(
                "group_ids",
                [Command::Set(vec![RecId::from_real(group).unwrap()])],
            )
            .set_commands(
                "company_ids",
                [Command::Set(vec![RecId::from_real(company).unwrap()])],
            ),
    )
    .await
    .int()
    .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut foreign_tx = orm
        .begin_with(SUPERUSER_ID, Context::new().with_company_id(foreign))
        .await
        .unwrap();
    let foreign_slip = source(&mut foreign_tx, foreign).await;
    let foreign_review = create(
        &mut foreign_tx,
        "hr.payroll.history.tax.review",
        decision(foreign_slip, "R1", 700_000),
    )
    .await
    .int()
    .unwrap();
    foreign_tx.commit().await.unwrap();
    drop(foreign_tx);
    let policy = PolicySource::build(orm.registry().clone(), db.pool().clone())
        .await
        .unwrap();
    let secured = erp_orm::Orm::builder(orm.registry().clone(), db.pool().clone())
        .require_core_tables(erp_security::auth::core_tables())
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .resolver(Resolver::for_registry(orm.registry()).unwrap())
        .policy(Arc::new(policy) as Arc<dyn erp_orm::PolicyProvider>)
        .build()
        .unwrap();
    let user = erp_sdk::UserId::new(manager).unwrap();
    let context = Context::new().with_company_id(company);
    let mut one = secured.begin_with(user, context.clone()).await.unwrap();
    let mut other = secured.begin_with(user, context.clone()).await.unwrap();
    let model = "hr.payroll.history.tax.review";
    let a = one.env().records(model).unwrap();
    let fields = a
        .fields_get(
            &mut one,
            Some(&["approval_reference", "tax_withheld", "payroll_revision"]),
            Some(&["readonly"]),
        )
        .await
        .unwrap();
    assert_eq!(fields["approval_reference"]["readonly"], Value::Bool(false));
    assert_eq!(fields["tax_withheld"]["readonly"], Value::Bool(false));
    assert_eq!(fields["payroll_revision"]["readonly"], Value::Bool(true));
    assert!(
        a.browse([foreign_review])
            .unwrap()
            .check_access(&mut one, Operation::Read)
            .await
            .is_err()
    );
    assert!(
        one.savepoint(async |tx| a
            .create(tx, vec![decision(foreign_slip, "foreign", 1)])
            .await)
            .await
            .is_err()
    );
    let b = other.env().records(model).unwrap();
    assert!(
        b.search(&mut other, &erp_sdk::Domain::TRUE)
            .await
            .unwrap()
            .is_empty()
    );
    let first = a
        .create(&mut one, vec![decision(original, "R1", -2)])
        .await
        .unwrap();
    assert_eq!(
        first.cell(&mut one, "create_uid").await.unwrap(),
        Cell::Id(manager)
    );
    assert!(
        b.create(&mut other, vec![decision(original, "R2", 1)])
            .await
            .is_err()
    );
    other.rollback().await.unwrap();
    one.commit().await.unwrap();
    drop(one);
    drop(other);
    let mut retry = secured.begin_with(user, context).await.unwrap();
    let b = retry.env().records(model).unwrap();
    assert!(
        retry
            .savepoint(async |tx| b.create(tx, vec![decision(original, "R2", 1)]).await)
            .await
            .is_err()
    );
    let path = retry
        .env()
        .records("hr.payroll.history.slip")
        .unwrap()
        .browse([original])
        .unwrap()
        .call::<_, Value>(&mut retry, "action_review_tax_basis", ())
        .await
        .unwrap();
    let context = path.dict().unwrap().get("context").unwrap();
    let ctx = context.dict().unwrap();
    assert_eq!(
        ctx.get("default_supersedes_id").unwrap(),
        Value::Int(first.int().unwrap())
    );
    let next = b
        .create(
            &mut retry,
            vec![
                decision(original, "R2", 2)
                    .set_cell("supersedes_id", Cell::Id(first.int().unwrap())),
            ],
        )
        .await
        .unwrap();
    assert_eq!(
        next.cell(&mut retry, "payroll_revision").await.unwrap(),
        Cell::Int(3)
    );
    assert!(
        retry
            .savepoint(async |tx| next
                .write(
                    tx,
                    RawVals::new().set_cell("approval_reference", Cell::Str("edit".into()))
                )
                .await)
            .await
            .is_err()
    );
    assert!(
        retry
            .savepoint(async |tx| next.unlink(tx).await)
            .await
            .is_err()
    );
    let close = next
        .call::<_, Value>(&mut retry, "action_finish_review", ())
        .await
        .unwrap();
    assert_eq!(
        close.dict().unwrap().get("type").unwrap(),
        Value::str("ir.actions.act_window_close")
    );
    assert_eq!(
        b.search(&mut retry, &erp_sdk::Domain::TRUE)
            .await
            .unwrap()
            .len(),
        2
    );
    retry.commit().await.unwrap();
}

#[test]
fn review_scopes_recorded_decisions_and_serializes_concurrent_replacements() {
    run_db(scoped_reviews);
}
