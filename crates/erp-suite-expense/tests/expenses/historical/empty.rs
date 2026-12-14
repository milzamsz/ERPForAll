// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

#[test]
fn unbooked_empty_originals_keep_the_payer_absent() {
    run(|| async {
        let (db, installed) = installed(&["hr_expense"], true).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let company = external(&mut tx, "base", "main_company").await;
        ensure_admin(&mut tx, company).await;
        let currency = external(&mut tx, "base", "USD").await;
        let employee = external(&mut tx, "hr", "hr_demo_emp_nadia").await;
        let group = external(&mut tx, "hr_expense", "group_history_importer").await;
        let importer = person(&mut tx, "restore-empty-report", group, company).await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = ui_orm(&db, &installed).await;
        let mut tx = orm
            .begin_with(
                erp_orm::UserId::new(importer).unwrap(),
                Context::new().with_company_id(company),
            )
            .await
            .unwrap();
        let original = json!({"source_system":"original filing","source_key":"draft-1",
            "name":"Filed travel report","employee_id":employee,"company_id":company,
            "company_currency_id":currency,"date":"2025-01-04","state":"draft","amount_company":"0",
            "items":[],"settlements":[]});
        let counts = "SELECT (SELECT count(*) FROM account_move),(SELECT count(*) FROM hr_expense)";
        let before = tx.query(counts, &[]).await.unwrap();
        for state in ["draft", "submitted", "refused"] {
            let mut filed = original.clone();
            filed["state"] = state.into();
            filed["source_key"] = format!("{state}-original").into();
            if state == "submitted" {
                filed["paid_by"] = Json::Null;
            }
            let report = restore(&mut tx, &filed).await.unwrap();
            assert_eq!(restore(&mut tx, &filed).await.unwrap(), report);
            let row = tx
                .env()
                .records("hr.expense.history")
                .unwrap()
                .browse([report])
                .unwrap();
            assert_eq!(row.cell(&mut tx, "paid_by").await.unwrap(), Cell::Null);
            assert!(row.related(&mut tx, "item_ids").await.unwrap().is_empty());
            assert_eq!(
                row.cell(&mut tx, "state").await.unwrap(),
                Cell::Str(state.into())
            );
            filed["paid_by"] = "company".into();
            assert!(restore(&mut tx, &filed).await.is_err());
        }
        for (key, value) in [
            ("state", json!("paid")),
            ("state", json!("approved")),
            ("amount_company", json!("2")),
            (
                "items",
                json!([{"key":"item","name":"Zero item","amount":"0","amount_company":"0",
                "date":"2025-01-04","currency_id":currency}]),
            ),
            ("settlements", json!([{}])),
            ("move_id", json!(42)),
            ("reversal_id", json!(41)),
            ("paid_by", json!("unknown")),
            ("paid_by", json!("")),
            ("paid_by", json!(false)),
        ] {
            let mut invalid = original.clone();
            invalid[key] = value;
            assert!(restore(&mut tx, &invalid).await.is_err(), "{key}");
        }
        let after = tx.query(counts, &[]).await.unwrap();
        for column in [0, 1] {
            assert_eq!(
                before[0].get::<_, i64>(column),
                after[0].get::<_, i64>(column)
            );
        }
    })
}
