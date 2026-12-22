// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_addon_ai_base::conversation::{begin, finish, transcript};
use erp_fields::Uuid;
use erp_sdk::Value;
use serde_json::{Value as Json, json};

#[test]
fn only_the_owner_can_select_existing_views_on_a_completed_dashboard() {
    big(async {
        let db = TestDb::create().await.unwrap();
        let retail = retail::install(&db).await;
        let owner = retail.users[1];
        let request = Uuid::parse("1288604c-b112-4461-9556-c276f1a71bb8").unwrap();
        let mut tx = retail.orm.begin(owner).await.unwrap();
        let id = begin(&mut tx, None, request, "Compare orders")
            .await
            .unwrap();
        let tree = json!([
            {"id":"root","component":"Row","children":["plot","rows"]},
            {"id":"plot","component":"Chart","panel":0,"variant":"bar"},
            {"id":"rows","component":"Table","panel":0}
        ]);
        let surface = json!({"components":tree, "dataModel":{
            "title":"Order comparison","lang":"en_US","panels":[{
                "title":"Record count by state","model":"sale.order","groupby":["state"],
                "aggregates":["id:count"],"domain":[],"limit":8,"order":""
            }]
        }});
        erp_addon_ai_base::ui::remember(&mut tx, id, request, &surface, false)
            .await
            .unwrap();
        let method = "set_dashboard_view";
        let view =
            json!({"together":false,"selected":[["root","rows"]],"charts":[["plot","line"]]});
        let args = |value: &Json| (request.to_string(), value.to_string());
        let sessions = tx.env().records("ai.session").unwrap();
        let denied = sessions
            .call::<_, Value>(&mut tx, method, args(&view))
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access);
        finish(&mut tx, id, request, "Ready", 2, 1, None)
            .await
            .unwrap();
        let saved: Value = sessions.call(&mut tx, method, args(&view)).await.unwrap();
        assert_eq!(saved, Value::Bool(true));
        for forged in [
            json!({"selected":[],"charts":[],"panels":[]}),
            json!({"selected":[["root","other"]],"charts":[]}),
            json!({"selected":[["root","plot"],["root","rows"]],"charts":[]}),
            json!({"selected":[],"charts":[["rows","bar"]]}),
            json!({"selected":[],"charts":[["plot","pie"]]}),
            json!({"selected":[],"charts":[["plot","table"]]}),
        ] {
            let error = sessions
                .call::<_, Value>(&mut tx, method, args(&forged))
                .await
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Validation);
        }
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = retail.orm.begin(retail.users[0]).await.unwrap();
        let sessions = tx.env().records("ai.session").unwrap();
        let reset = json!({"selected":[],"charts":[]});
        let denied = sessions
            .call::<_, Value>(&mut tx, method, args(&reset))
            .await
            .unwrap_err();
        assert_eq!(denied.kind(), ErrorKind::Access);
        tx.rollback().await.unwrap();
        drop(tx);

        let mut tx = retail.orm.begin(owner).await.unwrap();
        let browser = transcript(&mut tx, id, true).await.unwrap();
        let dashboard = &browser[1]["dashboard"];
        assert_eq!(dashboard["view"], view);
        assert_eq!(dashboard["components"], tree);
        assert_eq!(dashboard["title"], "Order comparison");
        assert!(
            transcript(&mut tx, id, false).await.unwrap()[1]
                .get("dashboard")
                .is_none()
        );
        tx.rollback().await.unwrap();
        drop(tx);
        drop(retail);
        db.cleanup().await.unwrap();
    });
}
