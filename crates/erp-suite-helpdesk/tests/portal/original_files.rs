// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_addon_base::attachments::{
    StageRequest, Uploader,
    content::{ContentLookup, lookup_route},
};
use erp_orm::{Context, GenerationAttachment};
use erp_sdk::blob::{AttachmentLimits, AttachmentRuntime, MemoryStore};
use std::sync::Arc;
use tokio::io::AsyncReadExt;

async fn restore(tx: &mut Transaction, ticket: i64, original: &Json) -> erp_fields::Result<i64> {
    tx.env()
        .records("helpdesk.ticket")?
        .browse([ticket])?
        .call(tx, "restore_public_file_message", (original.to_string(),))
        .await
}

pub(super) async fn check(
    installed: &Orm,
    ticket: i64,
    manager: i64,
    customer: i64,
    outsider: i64,
    company: i64,
) {
    let registry = installed.registry().clone();
    let runtime = Arc::new(AttachmentRuntime::single(
        "main",
        Arc::new(MemoryStore::new()),
        AttachmentLimits::default(),
    ));
    let builder = || {
        installed
            .rebuild(registry.clone())
            .generation_attachment(GenerationAttachment::new(registry.clone(), runtime.clone()))
    };
    let upload_orm = builder().build().unwrap();
    let uploader = Arc::new(Uploader::new(&upload_orm));
    let orm = builder()
        .generation_attachment(GenerationAttachment::new(
            registry.clone(),
            uploader.clone(),
        ))
        .build()
        .unwrap();
    // Exceed the interactive customer reply attachment limit with an original streamed file.
    let bytes = vec![b'x'; 512 * 1024 + 1];
    let env = orm.env(
        UserId::new(manager).unwrap(),
        Context::new().with_company_id(company),
    );
    let token = uploader
        .stage(
            &env,
            &mut std::io::Cursor::new(&bytes),
            StageRequest::named("original.txt"),
        )
        .await
        .unwrap();
    let mut tx = start(&orm, manager).await;
    let digest: String = tx
        .query("SELECT encode(sha256($1::bytea),'hex')", &[&&bytes[..]])
        .await
        .unwrap()[0]
        .get(0);
    let message = serde_json::json!({"source_key":"file-only-note","author":"Warehouse","author_partner_id":null,"occurred_at":"2022-06-02 10:33:00","body":""});
    let payload = serde_json::json!({"message":message,"files":[
        {"source_key":"evidence-A","name":"original.txt","mimetype":"text/plain","size":bytes.len(),"sha256":digest,"upload_id":token.id.as_str()},
        {"source_key":"evidence-B","name":"empty.dat","mimetype":"application/octet-stream","size":0,"sha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"}
    ]});
    let mut conflict = payload.clone();
    conflict["files"][1]["sha256"] = "0".repeat(64).into();
    assert!(restore(&mut tx, ticket, &conflict).await.is_err());
    let orphan:i64=tx.query("SELECT count(*) FROM helpdesk_update WHERE ticket_id=$1 AND source_key='file-only-note'",&[&ticket]).await.unwrap()[0].get(0);
    assert_eq!(orphan, 0);
    let update = restore(&mut tx, ticket, &payload).await.unwrap();
    let mut repeat = payload.clone();
    repeat["files"][0]
        .as_object_mut()
        .unwrap()
        .remove("upload_id");
    assert_eq!(restore(&mut tx, ticket, &repeat).await.unwrap(), update);
    assert!(restore(&mut tx, ticket, &conflict).await.is_err());
    let mut changed = repeat.clone();
    changed["message"]["source_key"] = "public-0".into();
    assert!(restore(&mut tx, ticket, &changed).await.is_err());
    let ids: Vec<i64> = tx
        .query(
            "SELECT attachment_id FROM helpdesk_public_file WHERE update_id=$1 ORDER BY source_key",
            &[&update],
        )
        .await
        .unwrap()
        .into_iter()
        .map(|r| r.get(0))
        .collect();
    assert_eq!(ids.len(), 2);
    let file = tx
        .env()
        .records("ir.attachment")
        .unwrap()
        .browse([ids[0]])
        .unwrap();
    assert!(
        file.call::<_, String>(&mut tx, "erp_share_content", (true, 600_i64))
            .await
            .is_err()
    );
    assert!(file.unlink(&mut tx).await.is_err());
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = start(&orm, customer).await;
    let detail = call(&mut tx, "portal_detail", &[("ticket_id", ticket.into())])
        .await
        .unwrap();
    let event = detail["events"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["id"] == update)
        .unwrap();
    assert_eq!(event["body"], "");
    assert_eq!(event["files"][0]["attachment_id"], ids[0]);
    assert!(event["files"][0].get("source_key").is_none());
    let file = lookup_route(&mut tx, ids[0]).await.unwrap();
    assert!(matches!(file, ContentLookup::Found(_)));
    if let ContentLookup::Found(content) = file {
        let mut stream = content.open(None).await.unwrap();
        let mut actual = Vec::new();
        stream.read_to_end(&mut actual).await.unwrap();
        assert_eq!(actual, bytes);
    }
    assert!(
        matches!(lookup_route(&mut tx,ids[1]).await.unwrap(),ContentLookup::Found(f) if f.size()==0)
    );
    drop(tx);
    let mut tx = start(&orm, outsider).await;
    assert!(matches!(
        lookup_route(&mut tx, ids[0]).await.unwrap(),
        ContentLookup::NotFound
    ));
    drop(tx);
    let mut tx = start(&orm, manager).await;
    let ticket_row = tx
        .env()
        .records("helpdesk.ticket")
        .unwrap()
        .browse([ticket])
        .unwrap();
    let organization = ticket_row.cell(&mut tx, "organization_id").await.unwrap();
    let contact: i64 = tx
        .query(
            "SELECT partner_id::bigint FROM res_users WHERE id=$1",
            &[&outsider],
        )
        .await
        .unwrap()[0]
        .get(0);
    let grant = create(
        &mut tx,
        "helpdesk.portal.grant",
        RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("contact_id", Cell::Id(contact))
            .set_cell("organization_id", organization),
    )
    .await;
    tx.commit().await.unwrap();
    let mut tx = start(&orm, outsider).await;
    assert!(
        matches!(lookup_route(&mut tx, ids[0]).await.unwrap(), ContentLookup::Found(f) if f.size() == bytes.len() as u64)
    );
    drop(tx);
    let mut tx = start(&orm, manager).await;
    tx.env()
        .records("helpdesk.portal.grant")
        .unwrap()
        .browse([grant])
        .unwrap()
        .unlink(&mut tx)
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let mut tx = start(&orm, outsider).await;
    assert!(matches!(
        lookup_route(&mut tx, ids[0]).await.unwrap(),
        ContentLookup::NotFound
    ));
    assert_eq!(
        call(&mut tx, "portal_detail", &[("ticket_id", ticket.into())])
            .await
            .unwrap_err()
            .kind(),
        ErrorKind::Access
    );
    drop(tx);

    // An employee streams it once the ticket is shared with them, without access to Helpdesk.
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let internal = xid(&mut tx, "base", "group_user").await;
    let (employee, contact) = user(&mut tx, "employee", company, contact, internal).await;
    let team = xid(&mut tx, "helpdesk", "team_support").await;
    tx.env()
        .records("helpdesk.team")
        .unwrap()
        .browse([team])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("employee_enabled", Cell::Bool(true)),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    for shared in [false, true] {
        if shared {
            let mut tx = start(&orm, manager).await;
            let contact = Command::Link(RecId::from_real(contact).unwrap());
            tx.env()
                .records("helpdesk.ticket")
                .unwrap()
                .browse([ticket])
                .unwrap()
                .write(
                    &mut tx,
                    RawVals::new().set_commands("shared_partner_ids", [contact]),
                )
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        let mut tx = start(&orm, employee).await;
        let file = lookup_route(&mut tx, ids[0]).await.unwrap();
        assert_eq!(matches!(file, ContentLookup::Found(_)), shared);
    }
}
