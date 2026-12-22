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

async fn start_in(orm: &Orm, uid: i64, company: Option<i64>) -> Transaction {
    let context = company.map_or_else(Context::new, |c| Context::new().with_company_id(c));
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
    let mut tx = start_in(orm, manager, Some(company)).await;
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
        let mut tx = start_in(orm, manager, Some(company)).await;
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

    let mut tx = start_in(orm, manager, Some(company)).await;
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
/// its download lookup must use exactly that: nothing selected by the request. A user who selects
/// company B lists and reads the B ticket; the download of its original file must agree.
#[test]
#[ignore = "known defect: the content route resolves the user's default company, so the file of a ticket in another of the user's companies is not found"]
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
        let mut tx = start_in(&orm, customer, Some(second)).await;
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
        let mut tx = start_in(&orm, customer, None).await;
        assert!(
            matches!(lookup_route(&mut tx, file).await.unwrap(), ContentLookup::Found(f) if f.size() == 0),
            "a member of company B downloads the original file of its B ticket"
        );
        drop(tx);

        let mut tx = start_in(&orm, main_only, None).await;
        assert!(
            matches!(
                lookup_route(&mut tx, file).await.unwrap(),
                ContentLookup::NotFound
            ),
            "a user without company B never downloads the B ticket file"
        );
        drop(tx);
    });
}

/// Archiving a contact partner does not archive its user: base has no such cascade. Whether an
/// archived contact may still use the portal is a policy question (RESULT.md open decisions), so
/// this test pins only the base fact that decision depends on, not a portal outcome.
#[test]
fn archiving_a_portal_contact_leaves_its_user_active() {
    common::run(|| async {
        let (_db, installed) = common::installed(&["helpdesk"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xid(&mut tx, "base", "main_company").await;
        common::ensure_admin(&mut tx, company).await;
        let portal = xid(&mut tx, "base", "group_portal").await;
        let org = create(
            &mut tx,
            "res.partner",
            RawVals::new().set_cell("name", Cell::Str("Archived-contact customer".into())),
        )
        .await;
        let (customer, contact) = member_user(
            &mut tx,
            "archived-contact",
            &[company],
            Some(company),
            org,
            portal,
        )
        .await;
        tx.env()
            .records("res.partner")
            .unwrap()
            .browse([contact])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("active", Cell::Bool(false)),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let user_active: bool = tx
            .query("SELECT active FROM res_users WHERE id=$1", &[&customer])
            .await
            .unwrap()[0]
            .get(0);
        assert!(user_active, "archiving the contact leaves the user active");
        drop(tx);
    });
}

/// One portal user in companies A (default) and B. Revoking B removes every B read path at once:
/// the B ticket's list, detail, history, file and download lookup all deny, while A is unaffected.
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
            Some(second),
            org,
            manager_group,
        )
        .await;
        let resolved = xid(&mut tx, "helpdesk", "stage_resolved").await;
        tx.commit().await.unwrap();
        drop(tx);

        let orm = with_files(&common::policy_orm(&db, &installed).await);
        let source = serde_json::json!({"source":"prior service desk","key":"revoke-1","reference":"REVOKE-1",
            "name":"Revocable fault","company_id":second,"team_id":team_b,"stage_id":resolved,
            "original_stage":"Archived resolution","priority":"1","partner_id":customer_contact,"organization_id":org,
            "user_id":null,"opened_at":"2021-06-01 10:00:00","first_response_at":"2021-06-01 10:15:00",
            "response_due_at":"2021-06-01 12:00:00","resolved_at":"2021-06-04 18:00:00",
            "events":[{"key":"e1","kind":"first resolution","at":"2021-06-02 17:30:00","actor_id":manager}]});
        let (ticket, file) = restore_with_file(&orm, manager, second, &source).await;

        let mut tx = start_in(&orm, customer, Some(second)).await;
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
        drop(tx);
        let mut tx = start_in(&orm, customer, Some(second)).await;
        assert!(
            matches!(
                lookup_route(&mut tx, file).await.unwrap(),
                ContentLookup::Found(_)
            ),
            "before revocation the B file is served to a session in company B"
        );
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

        let orm = with_files(&common::policy_orm(&db, &installed).await);
        let mut tx = start_in(&orm, customer, Some(second)).await;
        let arg = [("ticket_id", Value::Int(ticket))];
        assert!(
            call(&mut tx, "portal_detail", &arg).await.is_err(),
            "after revocation the B ticket detail is denied"
        );
        assert!(
            call(
                &mut tx,
                "public_history",
                &[
                    ("ticket_id", Value::Int(ticket)),
                    ("before_id", Value::Int(i64::MAX))
                ]
            )
            .await
            .is_err(),
            "after revocation the B ticket history is denied"
        );
        let refused = call(&mut tx, "portal_index", &[("before_id", 0.into())])
            .await
            .unwrap_err();
        assert_eq!(
            refused.kind(),
            ErrorKind::Access,
            "a revoked company can no longer be selected: {refused}"
        );
        assert!(
            !matches!(
                lookup_route(&mut tx, file).await,
                Ok(ContentLookup::Found(_))
            ),
            "after revocation the B file is no longer served to a session in company B"
        );
        drop(tx);

        // The remaining company still works and shows nothing of B.
        let mut tx = start_in(&orm, customer, None).await;
        let index = call(&mut tx, "portal_index", &[("before_id", 0.into())])
            .await
            .unwrap();
        assert!(
            !index["tickets"]
                .as_array()
                .unwrap()
                .iter()
                .any(|row| row["id"] == ticket),
            "after revocation the B ticket is no longer listed"
        );
        assert!(
            matches!(
                lookup_route(&mut tx, file).await.unwrap(),
                ContentLookup::NotFound
            ),
            "after revocation no B ticket content is served"
        );
        drop(tx);
    });
}
