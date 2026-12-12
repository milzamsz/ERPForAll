// SPDX-License-Identifier: MIT OR Apache-2.0
//! A manager holding only `create` on `pos.session` can schedule a shift, and the shift form
//! describes its fields as editable for that creation; the saved shift stays unwritable.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]
mod support;
use erp_fields::{Cell, DateTime, ErrorKind};
use erp_orm::{Command, Context, RawVals, SUPERUSER_ID, UserId};

fn run(body: impl std::future::Future<Output = ()> + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(body)
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn create_only_manager_creates_a_shift_but_cannot_write_it() {
    run(async {
        let (db, orm) = support::demo().await;
        let application = support::application(&db, &orm).await;
        let config = support::xid(&db, "point_of_sale", "demo_register").await;
        let manager = support::xid(&db, "point_of_sale", "group_manager").await;
        let internal = support::xid(&db, "base", "group_user").await;

        // An existing shift for the denial checks.
        let existing = support::shift(&orm, config).await;
        // Fixture, as the administrator: a user holding only the POS manager role.
        let mut admin = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let register = admin
            .env()
            .records("pos.config")
            .unwrap()
            .browse([config])
            .unwrap();
        let company = register
            .related(&mut admin, "company_id")
            .await
            .unwrap()
            .int()
            .unwrap();
        let env = admin.env().with_company(company).unwrap();
        let partner = env
            .records("res.partner")
            .unwrap()
            .create(
                &mut admin,
                vec![RawVals::new().set_cell("name", Cell::Str("Create-only manager".into()))],
            )
            .await
            .unwrap();
        let user = env
            .records("res.users")
            .unwrap()
            .create(
                &mut admin,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Create-only manager".into()))
                        .set_cell(
                            "login",
                            Cell::Str("create-only-manager@example.invalid".into()),
                        )
                        .set_cell("partner_id", Cell::Id(partner.int().unwrap()))
                        .set_cell("company_id", Cell::Id(company))
                        .set_commands(
                            "company_ids",
                            [Command::set([
                                erp_fields::RecId::from_real(company).unwrap()
                            ])],
                        )
                        .set_commands(
                            "group_ids",
                            [Command::set([
                                erp_fields::RecId::from_real(internal).unwrap(),
                                erp_fields::RecId::from_real(manager).unwrap(),
                            ])],
                        ),
                ],
            )
            .await
            .unwrap();
        let uid = UserId::new(user.int().unwrap()).unwrap();
        let demo = env
            .records("pos.session")
            .unwrap()
            .browse([existing])
            .unwrap();
        let cashier = demo
            .related(&mut admin, "cashier_id")
            .await
            .unwrap()
            .int()
            .unwrap();
        let employee = demo
            .related(&mut admin, "employee_id")
            .await
            .unwrap()
            .int()
            .unwrap();
        admin.commit().await.unwrap();

        let mut tx = application.begin(uid).await.unwrap();
        let env = tx
            .env()
            .with_context_replaced(Context::new().with_company_id(company));

        // The form description: the role may create but not write, and its fields are editable.
        let lowered = erp_addon_web::metadata_test_support::test_get_views(
            &env,
            &mut tx,
            "pos.session",
            vec![erp_fields::Value::list([
                erp_fields::Value::False,
                erp_fields::Value::str("form"),
            ])],
            32 * 1024 * 1024,
        )
        .await
        .unwrap();
        let described = serde_json::to_value(&lowered).unwrap();
        let root = &described["views"][0]["nodes"][0];
        assert_eq!(
            root["edit"], false,
            "the saved shift must stay read-only: {root}"
        );
        assert_ne!(root["create"], false, "creating stays allowed: {root}");
        for name in ["name", "config_id", "cashier_id", "starts_at", "ends_at"] {
            assert_eq!(
                described["fields"]["pos.session"][name]["readonly"], false,
                "{name} must be editable while the shift is being created"
            );
        }

        // Server authorization is unchanged: create is allowed, write and unlink are refused.
        let now = DateTime::now().micros();
        let sessions = env.records("pos.session").unwrap();
        let created = sessions
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Create-only shift".into()))
                        .set_cell("config_id", Cell::Id(config))
                        .set_cell("cashier_id", Cell::Id(cashier))
                        .set_cell("employee_id", Cell::Id(employee))
                        .set_cell(
                            "starts_at",
                            Cell::DateTime(DateTime::from_micros(now + 3_600_000_000)),
                        )
                        .set_cell(
                            "ends_at",
                            Cell::DateTime(DateTime::from_micros(now + 28_800_000_000)),
                        ),
                ],
            )
            .await
            .unwrap();
        let denied = created
            .write(
                &mut tx,
                RawVals::new().set_cell("name", Cell::Str("Renamed".into())),
            )
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access, "{denied}");
        tx.rollback().await.unwrap();

        let mut tx = application.begin(uid).await.unwrap();
        let existing = env
            .records("pos.session")
            .unwrap()
            .browse([existing])
            .unwrap();
        let denied = existing
            .write(
                &mut tx,
                RawVals::new().set_cell("name", Cell::Str("Renamed".into())),
            )
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access, "{denied}");
        tx.rollback().await.unwrap();
        let mut tx = application.begin(uid).await.unwrap();
        let denied = existing.unlink(&mut tx).await.unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access, "{denied}");
        tx.rollback().await.unwrap();
    });
}
