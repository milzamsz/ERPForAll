// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_addon_hr::employee::{ReviewKind, reviewer_for};

const FIELDS: [&str; 3] = [
    "expense_reviewer_id",
    "leave_reviewer_id",
    "timesheet_reviewer_id",
];

async fn rejected(tx: &mut Transaction, person: i64, field: &'static str, id: i64) -> ErrorKind {
    let record = records(tx, "hr.employee", person);
    let values = RawVals::new().set_cell(field, Cell::Id(id));
    tx.savepoint(async move |tx| record.write(tx, values).await)
        .await
        .unwrap_err()
        .kind()
}

#[test]
fn only_hr_administrators_configure_independent_employee_reviewers() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let (company, worker, officer, other, person) = attendance::people(&db, &orm).await;
        let admin_group = xid(&db, "hr", "group_hr_manager").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let currency = cell(&mut tx, "res.company", company, "currency_id").await;
        let second = create(
            &mut tx,
            "res.company",
            named("Additional office").set_cell("currency_id", currency),
        )
        .await;
        let admin = create(
            &mut tx,
            "res.users",
            named("HR Administrator")
                .set_cell("login", Cell::Str("review-admin".into()))
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "company_ids",
                    [Command::Set(vec![
                        RecId::from_real(company).unwrap(),
                        RecId::from_real(second).unwrap(),
                    ])],
                )
                .set_commands(
                    "group_ids",
                    [Command::Set(vec![RecId::from_real(admin_group).unwrap()])],
                ),
        )
        .await;
        let manager = create(
            &mut tx,
            "hr.employee",
            employee("Manager", company, None).set_cell("user_id", Cell::Id(officer)),
        )
        .await;
        records(&tx, "hr.employee", person)
            .write(
                &mut tx,
                RawVals::new().set_cell("parent_id", Cell::Id(manager)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();

        // The reviewer works in just the employee's company. The administrator
        // can keep both offices selected for a bulk update.
        let companies = Value::list([Value::Int(company), Value::Int(second)]);
        let mut tx = orm
            .begin_with(
                erp_sdk::UserId::new(admin).unwrap(),
                Context::new().with("allowed_company_ids", companies),
            )
            .await
            .unwrap();
        let rec = records(&tx, "hr.employee", person);
        let guarded = rec.with_env(
            rec.env()
                .with_context([("require_unassigned_reviewers", Value::Bool(true))]),
        );
        for field in FIELDS {
            assert_eq!(
                rejected(&mut tx, person, field, worker).await,
                ErrorKind::Validation
            );
            assert_eq!(rec.cell(&mut tx, field).await.unwrap(), Cell::Null);
            guarded
                .web_save_multi(
                    &mut tx,
                    vec![erp_sdk::ValueMap::from_iter([(
                        field.to_owned(),
                        Value::Int(other),
                    )])],
                    erp_orm::Spec::new().field("id"),
                )
                .await
                .unwrap();
            let result = tx
                .savepoint(async |tx| {
                    guarded
                        .write(tx, RawVals::new().set_cell(field, Cell::Id(officer)))
                        .await
                })
                .await
                .unwrap_err();
            assert_eq!(result.kind(), ErrorKind::Lock);
            assert_eq!(rec.cell(&mut tx, field).await.unwrap(), Cell::Id(other));
        }
        rec.write(
            &mut tx,
            RawVals::new().set_cell("leave_reviewer_id", Cell::Null),
        )
        .await
        .unwrap();
        assert_eq!(
            rec.cell(&mut tx, "parent_id").await.unwrap(),
            Cell::Id(manager)
        );
        tx.commit().await.unwrap();

        // An officer can update the employee but cannot grant access to a review.
        for uid in [worker, officer] {
            let mut tx = orm.begin(erp_sdk::UserId::new(uid).unwrap()).await.unwrap();
            let rec = records(&tx, "hr.employee", person);
            for field in FIELDS {
                assert_eq!(
                    rec.read(&mut tx, &[field]).await.unwrap_err().kind(),
                    ErrorKind::Access
                );
                assert_eq!(
                    rejected(&mut tx, person, field, officer).await,
                    ErrorKind::Access
                );
            }
            for (kind, expected) in [
                (ReviewKind::Expense, other),
                (ReviewKind::Leave, officer),
                (ReviewKind::Timesheet, other),
            ] {
                assert_eq!(
                    reviewer_for(&mut tx, person, company, kind).await.unwrap(),
                    Some(expected)
                );
            }
            tx.rollback().await.unwrap();
        }
    });
}

#[test]
fn employee_reviewers_check_identity_company_and_access_again_on_use() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let (company, _, officer, other, _) = attendance::people(&db, &orm).await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let partner = create(&mut tx, "res.partner", named("Reviewer contact")).await;
        records(&tx, "res.users", other)
            .write(
                &mut tx,
                RawVals::new().set_cell("partner_id", Cell::Id(partner)),
            )
            .await
            .unwrap();
        let currency = cell(&mut tx, "res.company", company, "currency_id").await;
        let second = create(
            &mut tx,
            "res.company",
            named("Second office").set_cell("currency_id", currency),
        )
        .await;
        let foreign = create(
            &mut tx,
            "hr.employee",
            employee("Different office", second, None),
        )
        .await;
        let manager = create(
            &mut tx,
            "hr.employee",
            employee("Manager", company, None).set_cell("user_id", Cell::Id(officer)),
        )
        .await;
        let person = create(
            &mut tx,
            "hr.employee",
            employee("No linked account", company, Some(manager))
                .set_cell("expense_reviewer_id", Cell::Id(other)),
        )
        .await;
        assert_eq!(
            rejected(&mut tx, person, "parent_id", foreign).await,
            ErrorKind::UserError
        );
        assert!(matches!(
            rejected(&mut tx, foreign, "expense_reviewer_id", other).await,
            ErrorKind::Validation | ErrorKind::UserError
        ));
        assert!(
            reviewer_for(&mut tx, person, second, ReviewKind::Expense)
                .await
                .is_err()
        );
        assert_eq!(
            rejected(&mut tx, person, "work_contact_id", partner).await,
            ErrorKind::Validation
        );
        assert_eq!(
            reviewer_for(&mut tx, person, company, ReviewKind::Expense)
                .await
                .unwrap(),
            Some(other)
        );
        // The preceding eligibility check has resolved the reviewer as an active
        // principal. Commit that transaction before the separate deactivation.
        tx.commit().await.unwrap();
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        records(&tx, "res.users", other)
            .write(
                &mut tx,
                RawVals::new().set_cell("active", Cell::Bool(false)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        assert_eq!(
            reviewer_for(&mut tx, person, company, ReviewKind::Expense)
                .await
                .unwrap_err()
                .kind(),
            ErrorKind::Validation
        );
        assert_eq!(
            rejected(&mut tx, manager, "timesheet_reviewer_id", other).await,
            ErrorKind::Validation
        );
        // A manager who has left is no manager, so HR takes over instead of an error.
        for (active, expected) in [(false, None), (true, Some(officer))] {
            records(&tx, "hr.employee", manager)
                .write(
                    &mut tx,
                    RawVals::new().set_cell("active", Cell::Bool(active)),
                )
                .await
                .unwrap();
            tx.flush().await.unwrap();
            assert_eq!(
                reviewer_for(&mut tx, person, company, ReviewKind::Leave)
                    .await
                    .unwrap(),
                expected
            );
        }
        tx.rollback().await.unwrap();
    });
}
