// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

async fn assert_report_access(tx: &mut Transaction, ids: [i64; 3], allowed: bool) {
    for ((model, field), key) in [
        ("hr.expense.history", "claimant_name"),
        ("hr.expense.history.item", "name"),
        ("hr.expense.history.receipt", "content"),
    ]
    .into_iter()
    .zip(ids)
    {
        let row = tx.env().records(model).unwrap().browse([key]).unwrap();
        assert_eq!(row.cell(tx, field).await.is_ok(), allowed);
    }
    if allowed {
        let parent = tx
            .env()
            .records("hr.expense.history")
            .unwrap()
            .browse([ids[0]])
            .unwrap();
        assert_eq!(
            parent.related(tx, "receipt_ids").await.unwrap().ids(),
            &[ids[2]]
        );
    }
}

#[test]
fn source_claimant_controls_access_to_the_report_items_and_original_receipt() {
    run(|| async {
        let (db, installed) = installed(&["hr_expense"], true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let company = external(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, company).await;
        let currency = external(&mut tx, "base", "USD").await;
        let other = create(
            &mut tx,
            "res.company",
            RawVals::new()
                .set_cell("name", Cell::Str("Receiving employer".into()))
                .set_cell("currency_id", Cell::Id(currency)),
        )
        .await
        .int()
        .unwrap();
        let import_group = external(&mut tx, "hr_expense", "group_history_importer").await;
        let audit_group = external(&mut tx, "hr_expense", "group_history_auditor").await;
        let internal = external(&mut tx, "base", "group_user").await;
        let portal = external(&mut tx, "base", "group_portal").await;
        let importer = person(&mut tx, "restore", import_group, company).await;
        let auditor = person(&mut tx, "review", audit_group, company).await;
        let owner = person(&mut tx, "original-owner", internal, company).await;
        let outsider = person(&mut tx, "other-member", internal, company).await;
        let external_user = person(&mut tx, "portal-reader", portal, company).await;
        let foreign_user = person(&mut tx, "other-employer", internal, other).await;
        let parked = person(&mut tx, "parked-account", portal, company).await;
        tx.env()
            .records("res.users")
            .unwrap()
            .browse([parked])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("active", Cell::Bool(false)),
            )
            .await
            .unwrap();
        let employee = external(&mut tx, "hr", "hr_demo_emp_nadia").await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = ui_orm(&db, &installed).await;
        let start = |uid| {
            orm.begin_with(
                erp_orm::UserId::new(uid).unwrap(),
                Context::new().with_company_id(company),
            )
        };
        let original = json!({"source_system":"archive","source_key":"one","name":"Historical claim","company_id":company,
            "claimant":{"key":"former-7","name":"Original claimant","user_id":owner},"company_currency_id":currency,
            "date":"2025-11-11","state":"refused","paid_by":"employee","amount_company":"1.00",
            "items":[{"key":"cost","name":"Original expense","date":"2025-11-11","currency_id":currency,"amount":"1.00","amount_company":"1.00"}],
            "receipts":[{"key":"scan","name":"receipt.txt","mimetype":"text/plain","size":3,"sha256":"ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"}]});
        let mut tx = start(importer).await.unwrap();
        let id = restore(&mut tx, &original).await.unwrap();
        assert_eq!(restore(&mut tx, &original).await.unwrap(), id);
        let mut hidden = original.clone();
        hidden["source_key"] = "two".into();
        hidden["claimant"]
            .as_object_mut()
            .unwrap()
            .remove("user_id");
        let private_id = restore(&mut tx, &hidden).await.unwrap();
        let mut dormant = original.clone();
        dormant["source_key"] = "awaiting-activation".into();
        dormant["claimant"]["user_id"] = parked.into();
        let dormant_report = restore(&mut tx, &dormant).await.unwrap();
        let mut ids = Vec::new();
        for report in [id, private_id] {
            let record = tx
                .env()
                .records("hr.expense.history")
                .unwrap()
                .browse([report])
                .unwrap();
            let item = record
                .related(&mut tx, "item_ids")
                .await
                .unwrap()
                .int()
                .unwrap();
            let file = record.related(&mut tx, "receipt_ids").await.unwrap();
            file.call::<_, ()>(&mut tx, "restore_content", ("YWJj".to_owned(),))
                .await
                .unwrap();
            ids.push([report, item, file.int().unwrap()]);
        }
        tx.commit().await.unwrap();
        drop(tx);
        for (principal, permitted) in [
            (owner, [true, false]),
            (auditor, [true, true]),
            (outsider, [false, false]),
            (external_user, [false, false]),
        ] {
            let mut tx = start(principal).await.unwrap();
            for (children, can_read) in ids.iter().zip(permitted) {
                assert_report_access(&mut tx, *children, can_read).await;
            }
        }
        let mut mixed = original.clone();
        mixed["employee_id"] = employee.into();
        let mut invalid_reader = original.clone();
        invalid_reader["claimant"]["user_id"] = foreign_user.into();
        let mut portal_reader = original.clone();
        portal_reader["claimant"]["user_id"] = external_user.into();
        let mut absent = original.clone();
        absent.as_object_mut().unwrap().remove("claimant");
        let mut unlabeled = original.clone();
        unlabeled["claimant"]["name"] = "  ".into();
        for mut rejected in [mixed, invalid_reader, portal_reader, absent, unlabeled] {
            rejected["source_key"] = "invalid".into();
            let mut tx = start(importer).await.unwrap();
            assert!(restore(&mut tx, &rejected).await.is_err());
        }
        let mut tx = start(owner).await.unwrap();
        let report = tx
            .env()
            .records("hr.expense.history")
            .unwrap()
            .browse([id])
            .unwrap();
        assert!(
            report
                .call::<_, ()>(&mut tx, "revoke_claimant_access", ())
                .await
                .is_err()
        );
        drop(tx);
        let mut tx = start(importer).await.unwrap();
        let report = tx
            .env()
            .records("hr.expense.history")
            .unwrap()
            .browse([id])
            .unwrap();
        report
            .call::<_, ()>(&mut tx, "revoke_claimant_access", ())
            .await
            .unwrap();
        report
            .call::<_, ()>(&mut tx, "revoke_claimant_access", ())
            .await
            .unwrap();
        assert_eq!(restore(&mut tx, &original).await.unwrap(), id);
        assert_eq!(
            report.cell(&mut tx, "claimant_user_id").await.unwrap(),
            Cell::Null
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(owner).await.unwrap();
        assert_report_access(&mut tx, ids[0], false).await;
        drop(tx);
        let mut changed = original.clone();
        changed["claimant"]["user_id"] = outsider.into();
        let mut tx = start(importer).await.unwrap();
        assert!(restore(&mut tx, &changed).await.is_err());
        drop(tx);
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        tx.env()
            .records("res.users")
            .unwrap()
            .browse([owner])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "group_ids",
                    [Command::set([RecId::from_real(portal).unwrap()])],
                ),
            )
            .await
            .unwrap();
        tx.env()
            .records("res.users")
            .unwrap()
            .browse([parked])
            .unwrap()
            .write(&mut tx, RawVals::new().set_cell("active", Cell::Bool(true)))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = start(parked).await.unwrap();
        assert!(
            tx.env()
                .records("hr.expense.history")
                .unwrap()
                .browse([dormant_report])
                .unwrap()
                .cell(&mut tx, "claimant_name")
                .await
                .is_err()
        );
        drop(tx);
        let mut tx = start(owner).await.unwrap();
        assert_report_access(&mut tx, ids[0], false).await;
    })
}
