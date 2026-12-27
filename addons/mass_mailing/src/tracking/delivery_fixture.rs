// SPDX-License-Identifier: MIT OR Apache-2.0
//! Exercise the actual issuance, relay guard and recipient routes with synthetic isolated rows.
#![allow(clippy::unwrap_used, reason = "synthetic database fixture")]
use super::*;

#[tokio::test]
async fn one_delivery_per_subscription_and_aggregates_reveal_no_contact_identity() {
    let h = erp_testkit::Harness::builder([&erp_addon_base::ADDON])
        .without_schema()
        .build()
        .await
        .unwrap();
    let mut tx = h.begin().await.unwrap();
    // The times of a delivery are kept in UTC, whatever the time zone of the database server is.
    tx.batch("SET LOCAL TIME ZONE 'Asia/Jakarta';
      CREATE TEMP TABLE mailing_list(id bigint primary key);
      CREATE TEMP TABLE mailing_mailing(id bigint primary key,name text,list_id bigint,company_id bigint,tracked_link_id bigint,source_id bigint,medium_id bigint,campaign_id bigint,team_id bigint,state text);
      CREATE TEMP TABLE res_company(id bigint primary key,tz text);
      CREATE TEMP TABLE mailing_contact(id bigint primary key,name text,list_id bigint,email text,consent boolean,subscribed_at timestamp,unsubscribed_at timestamp,write_date timestamp);
      CREATE TEMP TABLE mailing_blacklist(company_id bigint,email text);
      CREATE TEMP TABLE mailing_trace(id bigserial primary key,mailing_id bigint,contact_id bigint,open_code text,click_code text,unsubscribe_hash text,open_count integer,click_count integer,
        opened_at timestamp,clicked_at timestamp,sent_at timestamp,unsubscribed_at timestamp,create_uid bigint,write_uid bigint,create_date timestamp,write_date timestamp,unique(mailing_id,contact_id));
      CREATE TEMP TABLE link_tracker(id bigint primary key,code text,company_id bigint,active boolean,destination text,click_count integer,source_id bigint,medium_id bigint,campaign_id bigint);
      CREATE TEMP TABLE utm_source(id bigint primary key,name text);
      CREATE TEMP TABLE utm_medium(id bigint primary key,name text);
      CREATE TEMP TABLE utm_campaign(id bigint primary key,name text);
      CREATE TEMP TABLE mailing_performance(mailing_id bigint,date date,name text,company_id bigint,campaign_id bigint,team_id bigint,sent_count integer,opened_count integer,clicked_count integer,unsubscribed_count integer,unique(mailing_id,date));
      INSERT INTO utm_campaign VALUES (7,'Workshop');
      INSERT INTO mailing_mailing VALUES (11,'Workshop',5,1,9,NULL,NULL,7,8,'queued');
      INSERT INTO res_company VALUES (1,'Asia/Jakarta');
      INSERT INTO link_tracker VALUES(9,'links',1,true,'https://erpforall.example.id/workshop?stay=1',0,NULL,NULL,NULL);
      INSERT INTO mailing_contact(id,list_id,email,consent) VALUES (31,5,'reader@example.invalid',true),(32,5,'blocked@example.invalid',true),(33,5,'withdrawn@example.invalid',false);
      INSERT INTO mailing_blacklist VALUES (1,'blocked@example.invalid');").await.unwrap();
    let origin = "https://mail.erpforall.example.id";
    for (contact, address) in [
        (32, "blocked@example.invalid"),
        (33, "withdrawn@example.invalid"),
    ] {
        assert!(
            issue(&mut tx, 11, contact, address, origin, true)
                .await
                .unwrap()
                .is_none()
        );
    }
    let issued = issue(&mut tx, 11, 31, "reader@example.invalid", origin, true)
        .await
        .unwrap()
        .unwrap();
    assert!(
        issue(&mut tx, 11, 31, "reader@example.invalid", origin, true)
            .await
            .unwrap()
            .is_none()
    );
    let open = preflight(&mut tx, issued.id, "reader@example.invalid", 1)
        .await
        .unwrap();
    assert!(
        preflight(&mut tx, issued.id, "different@example.invalid", 1)
            .await
            .is_err()
    );
    assert!(
        preflight(&mut tx, issued.id, "reader@example.invalid", 2)
            .await
            .is_err()
    );
    let click = issued.click.as_ref().unwrap().rsplit('/').next().unwrap();
    let optout = issued.unsubscribe.rsplit('/').next().unwrap();
    for _ in 0..2 {
        opened(&mut tx, &open).await.unwrap();
        let target = clicked(&mut tx, click).await.unwrap().unwrap();
        assert_eq!(
            target,
            "https://erpforall.example.id/workshop?stay=1&utm_campaign=Workshop"
        );
    }
    unsubscribe(&mut tx, click).await.unwrap();
    assert!(
        preflight(&mut tx, issued.id, "reader@example.invalid", 1)
            .await
            .is_ok()
    );
    tx.execute(
        "INSERT INTO mailing_blacklist VALUES(1,'reader@example.invalid')",
        &[],
    )
    .await
    .unwrap();
    assert!(
        preflight(&mut tx, issued.id, "reader@example.invalid", 1)
            .await
            .is_err()
    );
    tx.execute(
        "DELETE FROM mailing_blacklist WHERE email='reader@example.invalid'",
        &[],
    )
    .await
    .unwrap();
    unsubscribe(&mut tx, optout).await.unwrap();
    unsubscribe(&mut tx, optout).await.unwrap();
    assert!(
        preflight(&mut tx, issued.id, "reader@example.invalid", 1)
            .await
            .is_err()
    );
    let rows = tx
        .query(
            "SELECT team_id,opened_count,clicked_count,unsubscribed_count FROM mailing_performance",
            &[],
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].get::<_, i64>(0), 8);
    for col in 1..=3 {
        assert_eq!(rows[0].get::<_, i32>(col), 1);
    }
    let events = tx
        .query(
            "SELECT t.open_count,t.click_count FROM mailing_trace t JOIN mailing_contact c ON c.id=t.contact_id
             WHERE t.id=$1 AND now() AT TIME ZONE 'UTC'
              =ALL(ARRAY[t.create_date,t.opened_at,t.clicked_at,t.unsubscribed_at,c.unsubscribed_at])",
            &[&issued.id],
        )
        .await
        .unwrap();
    assert_eq!(events[0].get::<_, i32>(0), 2);
    assert_eq!(events[0].get::<_, i32>(1), 2);
    tx.rollback().await.unwrap();
}
