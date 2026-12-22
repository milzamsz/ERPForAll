// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_addon_ai_base::conversation::{begin, finish, previous_read, transcript};
use erp_fields::Uuid;
use serde_json::json;

#[test]
fn restored_dashboard_rechecks_the_reader_and_keeps_queries_out_of_model_history() {
    big(async {
        let db = TestDb::create().await.unwrap();
        let retail = retail::install(&db).await;
        let owner = retail.users[1];
        let turn = Uuid::parse("1288604c-b112-4461-9556-c276f1a71bb6").unwrap();
        let mut tx = retail.orm.begin(owner).await.unwrap();
        let id = begin(&mut tx, None, turn, "Count orders by status")
            .await
            .unwrap();
        let tree = json!([
            {"id":"root","component":"Column","children":["note","status","views","badge","alert"]},
            {"id":"note","component":"Text","text":"Private note"},
            {"id":"status","component":"Filter","kind":"choice","field":"state","panels":[0],"label":"Private filter"},
            {"id":"views","component":"Tabs","children":["plot","table"],"labels":["Private plot","Private rows"]},
            {"id":"plot","component":"Chart","panel":0,"variant":"bar","title":"Private caption"},
            {"id":"table","component":"Table","panel":0,"title":"Private detail"},
            {"id":"badge","component":"Badge","text":"Private status"},
            {"id":"alert","component":"Alert","text":"Private warning"}
        ]);
        let panel = json!({"title":"Record count by state","model":"sale.order",
            "groupby":["state"],"aggregates":["id:count"],"domain":[],"limit":8,"order":""});
        let surface = json!({"components":tree,"dataModel":{
            "panels":[panel],"lang":"id_ID","title":"Private dashboard","data":[{"records":[]}]
        }});
        erp_addon_ai_base::ui::remember(&mut tx, id, turn, &surface, false)
            .await
            .unwrap();
        assert!(
            transcript(&mut tx, id, true).await.unwrap()[1]
                .get("dashboard")
                .is_none()
        );
        finish(&mut tx, id, turn, "Private answer", 2, 1, None)
            .await
            .unwrap();
        let browser = transcript(&mut tx, id, true).await.unwrap();
        let report = &browser[1]["dashboard"];
        assert_eq!(report["surfaceId"], turn.to_string());
        assert_eq!(report["lang"], "id_ID");
        assert_eq!(report["title"], "Private dashboard");
        assert_eq!(report["components"], tree);
        assert_eq!(report["revise"], false);
        assert!(report.get("replaces").is_none());
        assert_eq!(report["panels"][0]["method"], "web_read_group");
        assert_eq!(
            report["panels"][0]["args"]["context"]["allowed_company_ids"],
            json!([retail.company])
        );
        assert!(report.get("data").is_none());
        assert!(report["panels"][0].get("records").is_none());
        let provider = transcript(&mut tx, id, false).await.unwrap();
        assert!(provider[1].get("dashboard").is_none());
        assert!(!json!(provider).to_string().contains("Private"));
        let hint = erp_addon_ai_base::ui::previous(&mut tx, id)
            .await
            .unwrap()
            .unwrap();
        assert!(!hint.contains("sale.order") && !hint.contains("Private"));
        assert!(hint.contains("views"));
        tx.commit().await.unwrap();
        drop(tx);

        let mut setup = erp_testkit::begin_audited_fixture(&retail.installed, SUPERUSER_ID)
            .await
            .unwrap();
        setup
            .execute(
                "INSERT INTO ai_capability(kind,key,version,default_enabled,draft_version)
            VALUES ('tool','aggregate_records',1,false,0)
            ON CONFLICT(kind,key) DO UPDATE SET default_enabled=false",
                &[],
            )
            .await
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);
        let mut tx = retail.orm.begin(owner).await.unwrap();
        assert!(transcript(&mut tx, id, true).await.unwrap()[1]["dashboard"].is_null());
        tx.rollback().await.unwrap();
        drop(tx);
        drop(retail);
        db.cleanup().await.unwrap();
    });
}

#[test]
fn saved_transcripts_bind_owner_request_and_source_visibility() {
    big(async {
        let db = TestDb::create().await.unwrap();
        let retail = retail::install(&db).await;
        let owner = retail.users[0];
        let other = retail.users[1];
        let first = Uuid::parse("1a6ea645-6821-4699-8ba2-a3a6afe00ff1").unwrap();
        let next = Uuid::parse("1a6ea645-6821-4699-8ba2-a3a6afe00ff2").unwrap();
        let mut tx = retail.orm.begin(owner).await.unwrap();
        let id = begin(&mut tx, None, first, "Help me set up purchasing")
            .await
            .unwrap();
        finish(&mut tx, id, first, "Start with suppliers", 1, 0, None)
            .await
            .unwrap();
        assert_eq!(previous_read(&mut tx, id).await.unwrap(), None);
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = retail.orm.begin(owner).await.unwrap();
        assert!(begin(&mut tx, None, first, "Retry").await.is_err());
        tx.rollback().await.unwrap();
        drop(tx);

        let mut tx = retail.orm.begin(owner).await.unwrap();
        assert_eq!(
            begin(&mut tx, Some(id), next, "Show amounts")
                .await
                .unwrap(),
            id
        );
        let query = serde_json::json!({"model": "purchase.order", "fields": ["amount_total"]});
        finish(
            &mut tx,
            id,
            next,
            "Sensitive business figures",
            2,
            1,
            Some(&query),
        )
        .await
        .unwrap();
        assert_eq!(previous_read(&mut tx, id).await.unwrap(), Some(query));
        let rows = transcript(&mut tx, id, true).await.unwrap();
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[1]["text"], "Start with suppliers");
        assert!(!rows[3]["text"].as_str().unwrap().contains("Sensitive"));
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = retail.orm.begin(other).await.unwrap();
        assert!(previous_read(&mut tx, id).await.is_err());
        assert!(transcript(&mut tx, id, true).await.is_err());
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = retail.orm.begin(owner).await.unwrap();
        let session = tx
            .env()
            .records("ai.session")
            .unwrap()
            .browse([id])
            .unwrap();
        assert!(
            session
                .write(
                    &mut tx,
                    RawVals::new().set_cell("owner_user_id", Cell::Id(other.get()))
                )
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
    });
}
