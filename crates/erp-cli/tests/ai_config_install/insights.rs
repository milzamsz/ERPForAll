// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_sdk::{Operation, Value};
use serde_json::json;

#[test]
fn saved_definitions_follow_group_membership_and_source_rights_on_every_open() {
    big(async {
        let db = TestDb::create().await.unwrap();
        let retail::Retail {
            installed,
            orm,
            company,
            users,
        } = retail::install(&db).await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let group: i64 = setup.query("SELECT res_id FROM ir_model_data WHERE module='purchase' AND name='group_purchase_user'", &[]).await.unwrap()[0].get(0);
        let admin = UserId::new(
            setup
                .query("SELECT id FROM res_users WHERE login='catalog-base'", &[])
                .await
                .unwrap()[0]
                .get(0),
        )
        .unwrap();
        let sales_group: i64 = setup.query("SELECT res_id FROM ir_model_data WHERE module='sales_team' AND name='group_sale_salesman'", &[]).await.unwrap()[0].get(0);
        setup
            .env()
            .records("res.users")
            .unwrap()
            .browse([admin.get()])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_commands(
                    "group_ids",
                    [Command::link(RecId::from_real(sales_group).unwrap())],
                ),
            )
            .await
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);
        let panel = json!({"title":"Sales","model":"sale.order","groupby":["state"],"aggregates":["id:count"],"domain":[],"limit":8,"order":""});
        let def = json!({"panels":[panel]}).to_string();
        let mut owner = orm.begin(admin).await.unwrap();
        let model = owner.env().records("ai.insight").unwrap();
        let Value::Json(action) = erp_orm::call_method::<(String, String), Value>(
            &mut owner,
            &model,
            "save_analysis",
            ("Sales dashboard".into(), def.clone()),
        )
        .await
        .unwrap() else {
            panic!("expected a native form action for the saved insight");
        };
        let (destination, id) = erp_addon_ai_base::operation::destination(&action).unwrap();
        assert_eq!(destination, "ai.insight");
        assert!(id > 0);
        assert_eq!(action["views"], json!([[false, "form"]]));
        let saved = model.browse([id]).unwrap();
        let Value::Json(live) =
            erp_orm::call_method::<(), Value>(&mut owner, &saved, "erp_analysis_queries", ())
                .await
                .unwrap()
        else {
            panic!("expected a JSON report definition");
        };
        assert_eq!(
            live["panels"][0]["args"]["context"]["allowed_company_ids"],
            json!([company])
        );
        assert_eq!(live["panels"][0]["method"], "web_read_group");
        let layout = json!([
            {"id":"root","component":"Column","children":["stage","dates","sales"]},
            {"id":"stage","component":"Filter","kind":"choice","field":"state","panels":[0],"label":"Status"},
            {"id":"dates","component":"Filter","kind":"date","field":"date_order","panels":[0],"label":"Order dates"},
            {"id":"sales","component":"Table","panel":0}
        ]);
        let mut surface = json!({"surface":{"version":"1.0","catalogId":"urn:erpforall:assistant:1","components":layout,"panels":[panel]}});
        saved
            .write(
                &mut owner,
                RawVals::new().set_cell("definition", Cell::Str(surface.to_string().into())),
            )
            .await
            .unwrap();
        let Value::Json(reopened) =
            erp_orm::call_method::<(), Value>(&mut owner, &saved, "erp_analysis_queries", ())
                .await
                .unwrap()
        else {
            panic!("expected the saved surface");
        };
        assert_eq!(reopened["surface"]["components"], layout);
        assert_eq!(reopened["panels"][0]["args"], live["panels"][0]["args"]);
        for filtered in [
            json!([["state", "=", "sale"]]),
            json!([["id", ">", 0], ["state", "in", ["draft", "sale"]]]),
        ] {
            surface["surface"]["panels"][0]["domain"] = filtered.clone();
            let Value::Json(refresh) = erp_orm::call_method::<(String,), Value>(
                &mut owner,
                &model,
                "erp_surface_queries",
                (surface.to_string(),),
            )
            .await
            .unwrap() else {
                panic!("expected a refreshed query");
            };
            assert_eq!(refresh["panels"][0]["args"]["domain"], filtered);
            assert_eq!(
                refresh["panels"][0]["args"]["context"]["allowed_company_ids"],
                json!([company])
            );
        }
        owner.commit().await.unwrap();
        drop(owner);
        // Save the original template, never the reader's comparison.
        let mut owner = orm.begin(admin).await.unwrap();
        let saved = owner
            .env()
            .records("ai.insight")
            .unwrap()
            .browse([id])
            .unwrap();
        let error = saved
            .write(
                &mut owner,
                RawVals::new().set_cell("definition", Cell::Str(surface.to_string().into())),
            )
            .await
            .unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Validation);
        owner.rollback().await.unwrap();
        drop(owner);
        let mut missing_group = surface.clone();
        missing_group["surface"]["components"][1]["field"] = json!("partner_id");
        let mut bad_date = surface.clone();
        bad_date["surface"]["components"][2]["field"] = json!("state");
        // A grouped field alone does not authorize a list operand.
        let mut unlinked = surface.clone();
        unlinked["surface"]["components"] = json!([{"id":"root","component":"Table","panel":0}]);
        for invalid in [missing_group, bad_date, unlinked] {
            let mut owner = orm.begin(admin).await.unwrap();
            let model = owner.env().records("ai.insight").unwrap();
            let error = erp_orm::call_method::<(String,), Value>(
                &mut owner,
                &model,
                "erp_surface_queries",
                (invalid.to_string(),),
            )
            .await
            .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Validation);
            owner.rollback().await.unwrap();
        }
        let mut reader = orm.begin(users[0]).await.unwrap();
        let private = reader
            .env()
            .records("ai.insight")
            .unwrap()
            .browse([id])
            .unwrap();
        assert!(
            !private
                .has_access(&mut reader, Operation::Read)
                .await
                .unwrap()
        );
        reader.rollback().await.unwrap();
        drop(reader);

        let mut owner = orm.begin(admin).await.unwrap();
        let shared = owner
            .env()
            .records("ai.insight")
            .unwrap()
            .browse([id])
            .unwrap();
        shared
            .write(
                &mut owner,
                RawVals::new().set_cell("shared_group_id", Cell::Id(group)),
            )
            .await
            .unwrap();
        owner.commit().await.unwrap();
        drop(owner);
        let mut reader = orm.begin(users[0]).await.unwrap();
        let shared = reader
            .env()
            .records("ai.insight")
            .unwrap()
            .browse([id])
            .unwrap();
        assert!(
            shared
                .has_access(&mut reader, Operation::Read)
                .await
                .unwrap()
        );
        assert!(
            !shared
                .has_access(&mut reader, Operation::Write)
                .await
                .unwrap()
        );
        // The buyer can read this definition but the sales source is checked using the buyer's current rights.
        let source_error =
            erp_orm::call_method::<(), Value>(&mut reader, &shared, "erp_analysis_queries", ())
                .await
                .unwrap_err();
        assert_eq!(source_error.kind(), ErrorKind::Access);
        reader.rollback().await.unwrap();
        drop(reader);
        let mut reader = orm.begin(users[0]).await.unwrap();
        let model = reader.env().records("ai.insight").unwrap();
        let denied = erp_orm::call_method::<(String,), Value>(
            &mut reader,
            &model,
            "erp_surface_queries",
            (surface.to_string(),),
        )
        .await
        .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access);
        reader.rollback().await.unwrap();
        drop(reader);

        let mut sales = orm.begin(users[1]).await.unwrap();
        let foreign = sales
            .env()
            .records("ai.insight")
            .unwrap()
            .browse([id])
            .unwrap();
        assert!(
            !foreign
                .has_access(&mut sales, Operation::Read)
                .await
                .unwrap()
        );
        let own = sales.env().records("ai.insight").unwrap();
        assert!(
            own.create(
                &mut sales,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Forbidden publication".into()))
                        .set_cell("definition", Cell::Str(def.into()))
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("shared_group_id", Cell::Id(group))
                ]
            )
            .await
            .is_err()
        );
        sales.rollback().await.unwrap();
        drop(sales);
        let mut owner = orm.begin(admin).await.unwrap();
        let shared = owner
            .env()
            .records("ai.insight")
            .unwrap()
            .browse([id])
            .unwrap();
        shared
            .write(
                &mut owner,
                RawVals::new().set_cell("shared_group_id", Cell::Null),
            )
            .await
            .unwrap();
        owner.commit().await.unwrap();
        drop(owner);
        let mut reader = orm.begin(users[0]).await.unwrap();
        let private = reader
            .env()
            .records("ai.insight")
            .unwrap()
            .browse([id])
            .unwrap();
        assert!(
            !private
                .has_access(&mut reader, Operation::Read)
                .await
                .unwrap()
        );
        reader.rollback().await.unwrap();
        drop(reader);
        db.cleanup().await.unwrap();
    });
}
