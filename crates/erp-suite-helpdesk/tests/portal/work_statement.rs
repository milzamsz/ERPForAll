// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

async fn restore(tx: &mut Transaction, ticket: i64, payload: &Json) -> erp_fields::Result<i64> {
    tx.env()
        .records("helpdesk.ticket")?
        .browse([ticket])?
        .call(tx, "restore_public_work_statement", (payload.to_string(),))
        .await
}

pub(super) async fn check(
    orm: &Orm,
    header: &Json,
    manager: i64,
    customer: i64,
    outsider: i64,
    contact: i64,
) {
    let mut source = header.clone();
    source["key"] = "service-log-ticket".into();
    source["reference"] = "ORIGINAL-SERVICE-LOG".into();
    source["portal_named_only"] = true.into();
    let statement = serde_json::json!({"source_key":"private-job-id","unit":"Hours","total":"1.125","display_total":"01:08",
        "rows":[{"source_key":"private-time-id","worker":"Public technician","description":"Visit","date":"2021-06-04","quantity":"1.125","display_quantity":"01:08"}]});
    let mut setup = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let currency = xid(&mut setup, "base", "USD").await;
    let second = create(
        &mut setup,
        "res.company",
        RawVals::new()
            .set_cell("name", Cell::Str("Second service owner".into()))
            .set_cell("currency_id", Cell::Id(currency)),
    )
    .await;
    let portal = xid(&mut setup, "base", "group_portal").await;
    let group = xid(&mut setup, "helpdesk", "group_helpdesk_manager").await;
    let organization = header["organization_id"].as_i64().unwrap();
    let (foreign, _) = user(
        &mut setup,
        "second-hours-reader",
        second,
        organization,
        portal,
    )
    .await;
    let (foreign_manager, _) = user(
        &mut setup,
        "second-hours-manager",
        second,
        organization,
        group,
    )
    .await;
    setup.commit().await.unwrap();
    drop(setup);
    archived::check(
        orm,
        header,
        manager,
        foreign_manager,
        customer,
        [outsider, foreign],
    )
    .await;
    let mut tx = start(orm, manager).await;
    let tid: i64 = tx
        .env()
        .records("helpdesk.ticket")
        .unwrap()
        .call(&mut tx, "restore_closed_history", (source.to_string(),))
        .await
        .unwrap();
    assert_eq!(restore(&mut tx, tid, &statement).await.unwrap(), tid);
    assert_eq!(restore(&mut tx, tid, &statement).await.unwrap(), tid);
    let grant = create(
        &mut tx,
        "helpdesk.portal.ticket.grant",
        RawVals::new()
            .set_cell("ticket_id", Cell::Id(tid))
            .set_cell("contact_id", Cell::Id(contact))
            .set_cell("listed", Cell::Bool(false)),
    )
    .await;
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = start(orm, manager).await;
    let mut other = statement.clone();
    other["rows"][0]["worker"] = "Changed".into();
    assert!(restore(&mut tx, tid, &other).await.is_err());
    let row = tx
        .env()
        .records("helpdesk.ticket")
        .unwrap()
        .browse([tid])
        .unwrap();
    assert!(
        row.write(
            &mut tx,
            RawVals::new().set_cell("original_work_statement", Cell::Null)
        )
        .await
        .is_err()
    );
    drop(tx);
    let arg = [("ticket_id", Value::Int(tid))];
    let mut tx = start(orm, customer).await;
    let visible = call(&mut tx, "portal_detail", &arg).await.unwrap();
    assert_eq!(
        visible["work_statement"]["rows"][0]["worker"],
        "Public technician"
    );
    assert_eq!(visible["work_statement"]["total"], "1.125");
    assert!(!visible["work_statement"].to_string().contains("private-"));
    assert!(restore(&mut tx, tid, &statement).await.is_err());
    let index = call(&mut tx, "portal_index", &[("before_id", 0.into())])
        .await
        .unwrap();
    assert!(
        !index["tickets"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| t["id"] == tid)
    );
    drop(tx);
    let mut tx = start(orm, foreign).await;
    assert!(call(&mut tx, "portal_detail", &arg).await.is_err());
    drop(tx);
    let mut tx = start(orm, foreign_manager).await;
    assert!(restore(&mut tx, tid, &statement).await.is_err());
    drop(tx);
    let mut tx = start(orm, outsider).await;
    assert!(call(&mut tx, "portal_detail", &arg).await.is_err());
    drop(tx);
    let mut tx = start(orm, manager).await;
    let metrics:i64=tx.query("SELECT (SELECT count(*) FROM mail_message WHERE model='helpdesk.ticket' AND res_id=$1)+(SELECT count(*) FROM helpdesk_update WHERE ticket_id=$1)+(SELECT count(*) FROM helpdesk_sla_cycle WHERE ticket_id=$1)",&[&tid]).await.unwrap()[0].get(0);
    assert_eq!(metrics, 0);
    tx.env()
        .records("helpdesk.portal.ticket.grant")
        .unwrap()
        .browse([grant])
        .unwrap()
        .unlink(&mut tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = start(orm, customer).await;
    assert!(call(&mut tx, "portal_detail", &arg).await.is_err());
}
