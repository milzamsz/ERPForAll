// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;
use erp_addon_base::attachments::{
    Uploader,
    content::{ContentLookup, lookup_route},
};
use erp_orm::{Context, GenerationAttachment};
use erp_sdk::blob::{AttachmentLimits, AttachmentRuntime, MemoryStore};
use std::sync::Arc;

/// The same ORM with an attachment store in memory, as a serving node composes it.
fn with_files(orm: &Orm) -> Orm {
    let registry = orm.registry().clone();
    let runtime = Arc::new(AttachmentRuntime::single(
        "main",
        Arc::new(MemoryStore::new()),
        AttachmentLimits::default(),
    ));
    let builder = || {
        orm.rebuild(registry.clone())
            .generation_attachment(GenerationAttachment::new(registry.clone(), runtime.clone()))
    };
    let uploader = Arc::new(Uploader::new(&builder().build().unwrap()));
    builder()
        .generation_attachment(GenerationAttachment::new(registry.clone(), uploader))
        .build()
        .unwrap()
}

/// An internal or portal user whose default company is `companies[0]` and who is a member of all
/// of `companies`, with one contact partner under `org`.
async fn member_user(
    tx: &mut Transaction,
    login: &str,
    companies: &[i64],
    contact_company: Option<i64>,
    org: i64,
    group: i64,
) -> (i64, i64) {
    let contact = create(
        tx,
        "res.partner",
        RawVals::new()
            .set_cell("name", Cell::Str(login.into()))
            .set_cell("parent_id", Cell::Id(org))
            .set_cell("company_id", contact_company.map_or(Cell::Null, Cell::Id)),
    )
    .await;
    let members = companies
        .iter()
        .map(|c| Command::link(RecId::from_real(*c).unwrap()))
        .collect::<Vec<_>>();
    let uid = create(
        tx,
        "res.users",
        RawVals::new()
            .set_cell("login", Cell::Str(login.into()))
            .set_cell("name", Cell::Str(login.into()))
            .set_cell("partner_id", Cell::Id(contact))
            .set_cell("company_id", Cell::Id(companies[0]))
            .set_commands("company_ids", members)
            .set_commands(
                "group_ids",
                [Command::set([RecId::from_real(group).unwrap()])],
            ),
    )
    .await;
    (uid, contact)
}

/// A session that selected `companies`, current first; empty as the content route opens it.
async fn start_in(orm: &Orm, uid: i64, companies: &[i64]) -> Transaction {
    let mut context = Context::new();
    if !companies.is_empty() {
        let selected = companies.iter().copied().map(Value::Int);
        context.set("allowed_company_ids", Value::list(selected));
    }
    orm.begin_opts(
        BeginOptions::new(UserId::new(uid).unwrap())
            .context(context)
            .operation_identity(OperationIdentity::generate().unwrap()),
    )
    .await
    .unwrap()
}

/// Restore one closed ticket in `company` with an empty original file. Returns the ticket and the
/// attachment that holds the file.
async fn restore_with_file(
    orm: &Orm,
    manager: i64,
    company: i64,
    source: &serde_json::Value,
) -> (i64, i64) {
    let mut tx = start_in(orm, manager, &[company]).await;
    let ticket = call(
        &mut tx,
        "restore_closed_history",
        &[("original", Value::Str(source.to_string().into()))],
    )
    .await
    .unwrap()
    .as_i64()
    .unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    // An empty original file needs no staged upload; its evidence is the empty SHA-256.
    let payload = serde_json::json!({
        "message": {"source_key":"file-only-note","author":"Warehouse","author_partner_id":null,"occurred_at":"2022-06-02 10:33:00","body":""},
        "files": [{"source_key":"evidence-B","name":"empty.dat","mimetype":"application/octet-stream","size":0,"sha256":"e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855"}]
    });
    // The first use registers the store and asks for a new transaction, which a server retries.
    let mut attempts = 0;
    loop {
        attempts += 1;
        let mut tx = start_in(orm, manager, &[company]).await;
        let restored = tx
            .env()
            .records("helpdesk.ticket")
            .unwrap()
            .browse([ticket])
            .unwrap()
            .call::<_, i64>(
                &mut tx,
                "restore_public_file_message",
                (payload.to_string(),),
            )
            .await;
        match restored {
            Ok(_) => {
                tx.commit().await.unwrap();
                break;
            }
            Err(error) => {
                assert!(
                    error.kind() == ErrorKind::Concurrency && attempts == 1,
                    "restoring the original file: {error}"
                );
                tx.rollback().await.unwrap();
            }
        }
    }

    let mut tx = start_in(orm, manager, &[company]).await;
    let file: i64 = tx
        .query(
            "SELECT f.attachment_id FROM helpdesk_public_file f JOIN helpdesk_update u ON u.id=f.update_id
             WHERE u.ticket_id=$1 AND f.attachment_id IS NOT NULL",
            &[&ticket],
        )
        .await
        .unwrap()[0]
        .get(0);
    drop(tx);
    (ticket, file)
}

/// The content route opens its session with no company context (`CredentialOptions::new()`), so
/// its download lookup uses exactly that: nothing selected by the request. A user who selects
/// company B lists and reads the B ticket, and the download of its original file agrees. A session
/// that selected company A alone does not reach it.
#[test]
fn route_download_of_a_second_company_ticket_file_follows_the_ticket_company() {
    common::run(|| async {
        let (db, installed) = common::installed(&["helpdesk"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let main = xid(&mut tx, "base", "main_company").await;
        common::ensure_admin(&mut tx, main).await;
        let currency = xid(&mut tx, "base", "USD").await;
        let second = create(
            &mut tx,
            "res.company",
            RawVals::new()
                .set_cell("name", Cell::Str("Second service company".into()))
                .set_cell("currency_id", Cell::Id(currency)),
        )
        .await;
        let portal = xid(&mut tx, "base", "group_portal").await;
        let manager_group = xid(&mut tx, "helpdesk", "group_helpdesk_manager").await;
        let team = create(
            &mut tx,
            "helpdesk.team",
            RawVals::new()
                .set_cell("name", Cell::Str("Second support".into()))
                .set_cell("company_id", Cell::Id(second))
                .set_cell("portal_enabled", Cell::Bool(true)),
        )
        .await;
        let org = create(
            &mut tx,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Multi-site customer".into())),
        )
        .await;
        let (customer, customer_contact) = member_user(
            &mut tx,
            "multi-site",
            &[main, second],
            Some(second),
            org,
            portal,
        )
        .await;
        let (main_only, _) =
            member_user(&mut tx, "main-only", &[main], Some(main), org, portal).await;
        let (manager, _) = member_user(
            &mut tx,
            "second-manager",
            &[main, second],
            Some(second),
            org,
            manager_group,
        )
        .await;
        let resolved = xid(&mut tx, "helpdesk", "stage_resolved").await;
        tx.commit().await.unwrap();
        drop(tx);

        let orm = with_files(&common::policy_orm(&db, &installed).await);
        let source = serde_json::json!({"source":"prior service desk","key":"second-1","reference":"SECOND-1",
            "name":"Second site fault","company_id":second,"team_id":team,"stage_id":resolved,
            "original_stage":"Archived resolution","priority":"1","partner_id":customer_contact,"organization_id":org,
            "user_id":null,"opened_at":"2021-06-01 10:00:00","first_response_at":"2021-06-01 10:15:00",
            "response_due_at":"2021-06-01 12:00:00","resolved_at":"2021-06-04 18:00:00",
            "events":[{"key":"e1","kind":"first resolution","at":"2021-06-02 17:30:00","actor_id":manager}]});
        let (ticket, file) = restore_with_file(&orm, manager, second, &source).await;

        // The selected-company read of the ticket lists the original file.
        let mut tx = start_in(&orm, customer, &[second]).await;
        let detail = call(
            &mut tx,
            "portal_detail",
            &[("ticket_id", Value::Int(ticket))],
        )
        .await
        .unwrap();
        let listed = detail["events"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|event| event["files"].as_array().cloned().unwrap_or_default())
            .any(|f| f["attachment_id"] == file);
        assert!(listed, "the B ticket lists its original file under cids=B");
        drop(tx);

        // The content route: no selected company, the same options as `/erp/content/<id>`.
        let mut tx = start_in(&orm, customer, &[]).await;
        assert!(
            matches!(lookup_route(&mut tx, file).await.unwrap(), ContentLookup::Found(f) if f.size() == 0),
            "a member of company B downloads the original file of its B ticket"
        );
        drop(tx);

        let mut tx = start_in(&orm, customer, &[main, second]).await;
        assert!(
            matches!(
                lookup_route(&mut tx, file).await.unwrap(),
                ContentLookup::Found(_)
            ),
            "a session that selected both companies downloads it too, whichever is current"
        );
        drop(tx);

        let mut tx = start_in(&orm, main_only, &[]).await;
        assert!(
            matches!(
                lookup_route(&mut tx, file).await.unwrap(),
                ContentLookup::NotFound
            ),
            "another contact, without company B, never downloads the B ticket file"
        );
        drop(tx);

        let mut tx = start_in(&orm, customer, &[main]).await;
        assert!(
            matches!(
                lookup_route(&mut tx, file).await.unwrap(),
                ContentLookup::NotFound
            ),
            "a session in company A alone does not serve the B file"
        );
        let refused = call(
            &mut tx,
            "portal_detail",
            &[("ticket_id", Value::Int(ticket))],
        )
        .await
        .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
        drop(tx);
    });
}

/// One portal user in companies A (default) and B. Revoking B removes every B read path at once:
/// the B ticket's list, detail, history and original file all deny, while A is unaffected. The user,
/// contact and reporter stay the same, so only the membership decides.
#[test]
fn revoking_a_second_company_denies_its_portal_paths() {
    common::run(|| async {
        let (db, installed) = common::installed(&["helpdesk"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let main = xid(&mut tx, "base", "main_company").await;
        common::ensure_admin(&mut tx, main).await;
        let currency = xid(&mut tx, "base", "USD").await;
        let second = create(
            &mut tx,
            "res.company",
            RawVals::new()
                .set_cell("name", Cell::Str("Revocable service company".into()))
                .set_cell("currency_id", Cell::Id(currency)),
        )
        .await;
        let portal = xid(&mut tx, "base", "group_portal").await;
        let manager_group = xid(&mut tx, "helpdesk", "group_helpdesk_manager").await;
        let team_b = create(
            &mut tx,
            "helpdesk.team",
            RawVals::new()
                .set_cell("name", Cell::Str("Revocable support".into()))
                .set_cell("company_id", Cell::Id(second))
                .set_cell("portal_enabled", Cell::Bool(true)),
        )
        .await;
        let team_a = create(
            &mut tx,
            "helpdesk.team",
            RawVals::new()
                .set_cell("name", Cell::Str("Remaining support".into()))
                .set_cell("company_id", Cell::Id(main))
                .set_cell("portal_enabled", Cell::Bool(true)),
        )
        .await;
        let org = create(
            &mut tx,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Revocable customer".into())),
        )
        .await;
        let (customer, customer_contact) =
            member_user(&mut tx, "revocable", &[main, second], None, org, portal).await;
        let (manager, _) = member_user(
            &mut tx,
            "revocable-manager",
            &[main, second],
            None,
            org,
            manager_group,
        )
        .await;
        let resolved = xid(&mut tx, "helpdesk", "stage_resolved").await;
        tx.commit().await.unwrap();
        drop(tx);

        let orm = with_files(&common::policy_orm(&db, &installed).await);
        let source = |key: &str, company: i64, team: i64| {
            serde_json::json!({"source":"prior service desk","key":key,"reference":key,
                "name":"Service fault","company_id":company,"team_id":team,"stage_id":resolved,
                "original_stage":"Archived resolution","priority":"1","partner_id":customer_contact,"organization_id":org,
                "user_id":null,"opened_at":"2021-06-01 10:00:00","first_response_at":"2021-06-01 10:15:00",
                "response_due_at":"2021-06-01 12:00:00","resolved_at":"2021-06-04 18:00:00",
                "events":[{"key":"e1","kind":"first resolution","at":"2021-06-02 17:30:00","actor_id":manager}]})
        };
        let (ticket, file) =
            restore_with_file(&orm, manager, second, &source("REVOKE-B", second, team_b)).await;
        let (kept_ticket, kept_file) =
            restore_with_file(&orm, manager, main, &source("REVOKE-A", main, team_a)).await;
        let detail = [("ticket_id", Value::Int(ticket))];
        let history = [
            ("ticket_id", Value::Int(ticket)),
            ("before_id", Value::Int(i64::MAX)),
        ];

        let mut tx = start_in(&orm, customer, &[second]).await;
        let listed = call(&mut tx, "portal_index", &[("before_id", 0.into())])
            .await
            .unwrap();
        assert!(
            listed["tickets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == ticket),
            "before revocation the B ticket is listed"
        );
        call(&mut tx, "portal_detail", &detail).await.unwrap();
        call(&mut tx, "public_history", &history).await.unwrap();
        assert!(
            matches!(
                lookup_route(&mut tx, file).await.unwrap(),
                ContentLookup::Found(_)
            ),
            "before revocation the B file is served to a session in company B"
        );
        drop(tx);
        let mut tx = start_in(&orm, customer, &[]).await;
        for id in [file, kept_file] {
            assert!(
                matches!(
                    lookup_route(&mut tx, id).await.unwrap(),
                    ContentLookup::Found(_)
                ),
                "before revocation the download address serves the files of both companies"
            );
        }
        drop(tx);

        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        tx.env()
            .records("res.users")
            .unwrap()
            .browse([customer])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "company_ids",
                    [Command::Unlink(RecId::from_real(second).unwrap())],
                ),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        // The node that served the customer before the revocation refuses the file as well.
        let mut tx = start_in(&orm, customer, &[]).await;
        assert!(
            matches!(
                lookup_route(&mut tx, file).await.unwrap(),
                ContentLookup::NotFound
            ),
            "a running node stops serving the B file"
        );
        drop(tx);

        let orm = with_files(&common::policy_orm(&db, &installed).await);
        // A session that still names company B is refused as a whole.
        let mut tx = start_in(&orm, customer, &[second]).await;
        for (method, args) in [
            ("portal_index", &[("before_id", Value::Int(0))][..]),
            ("portal_detail", &detail[..]),
            ("public_history", &history[..]),
        ] {
            let refused = call(&mut tx, method, args).await.unwrap_err();
            assert_eq!(refused.kind(), ErrorKind::Access, "{method}: {refused}");
        }
        match lookup_route(&mut tx, file).await {
            Ok(ContentLookup::NotFound) => {}
            Err(error) => assert_eq!(error.kind(), ErrorKind::Access, "{error}"),
            Ok(_) => panic!("after revocation the B file is served to a session in company B"),
        }
        drop(tx);

        // The download address names no company: the B file is gone and the A file stays.
        let mut tx = start_in(&orm, customer, &[]).await;
        let index = call(&mut tx, "portal_index", &[("before_id", 0.into())])
            .await
            .unwrap();
        let listed: Vec<i64> = index["tickets"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_i64().unwrap())
            .collect();
        assert_eq!(listed, [kept_ticket], "only the A ticket is listed");
        assert!(
            matches!(
                lookup_route(&mut tx, file).await.unwrap(),
                ContentLookup::NotFound
            ),
            "after revocation the B file is not served"
        );
        assert!(
            matches!(
                lookup_route(&mut tx, kept_file).await.unwrap(),
                ContentLookup::Found(_)
            ),
            "the A file is still served"
        );
        let refused = call(&mut tx, "portal_detail", &detail).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
        drop(tx);
    });
}
