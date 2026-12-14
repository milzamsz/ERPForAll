// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]

use std::path::Path;
use std::sync::Arc;

use erp_addon_base::attachments::{StageRequest, Uploader};
use erp_addon_documents::{append_file, create_file, public};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Command, Context, GenerationAttachment, Orm, Records, SUPERUSER_ID};
use erp_sdk::BoxFuture;
use erp_sdk::blob::{AttachmentLimits, AttachmentRuntime, MemoryStore};
use erp_sdk::documents_worker::{Operation as WorkerOperation, Output, Processor, Service};
use erp_sdk::prelude::*;
use erp_sdk::{Load, Operation};
use erp_security::{resolver::Resolver, source::PolicySource};
use erp_testkit::TemplateDb;

struct ExampleOcr;

impl Processor for ExampleOcr {
    fn execute(&self, operation: WorkerOperation) -> BoxFuture<'_, Result<Output>> {
        Box::pin(async move {
            let WorkerOperation::Extract {
                bytes,
                mimetype,
                structured,
            } = operation
            else {
                panic!("expected an OCR input");
            };
            assert!(bytes.starts_with(b"%PDF-"));
            assert_eq!(mimetype, "application/pdf");
            assert!(!structured);
            Ok(Output::Text {
                text: "invoice acceptance fixture".to_owned(),
                pages: erp_sdk::serde_json::json!([{ "page": 1, "text": "invoice acceptance fixture", "source": "text_layer" }]),
            })
        })
    }
}

const NATIVE_ADDONS: [&str; 5] = [
    "base",
    "web",
    "documents",
    "approvals",
    "documents_approvals",
];

fn snapshot_addons(root: &Path) {
    let addons = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../addons")
        .canonicalize()
        .unwrap();
    for name in NATIVE_ADDONS {
        let snapshot =
            erp_modules::artifact_identity::ArtifactSnapshot::capture(name, &addons.join(name))
                .unwrap();
        for (relative, bytes) in snapshot.files() {
            let file = root.join(name).join(relative);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, bytes).unwrap();
        }
    }
}

fn system(pool: erp_testkit::deadpool_postgres::Pool, root: &Path) -> ModuleSystem {
    let mut index = AddonIndex::new(true);
    let identities = NATIVE_ADDONS
        .into_iter()
        .map(|name| {
            let target = root.join(name);
            let snapshot =
                erp_modules::artifact_identity::ArtifactSnapshot::capture(name, &target).unwrap();
            index.add_dev_path(target);
            (ModuleName::new(name).unwrap(), snapshot.digest().to_owned())
        })
        .collect();
    ModuleSystem::builder(pool, index)
        .native_artifact_identities(identities)
        .view_types(erp_addon_web::view_type_contributions())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .code([
            &erp_addon_base::ADDON,
            &erp_addon_web::ADDON,
            &erp_addon_documents::ADDON,
            &erp_addon_approvals::ADDON,
            &erp_addon_documents_approvals::ADDON,
        ])
        .build()
        .unwrap()
}

async fn make(tx: &mut Transaction, model: &str, vals: RawVals) -> i64 {
    tx.env()
        .records(model)
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
        .ensure_one()
        .unwrap()
        .int()
        .unwrap()
}

fn named(name: &str) -> RawVals {
    RawVals::new().set_cell("name", Cell::Str(Arc::from(name)))
}

fn user(name: &str, company: i64, group: i64) -> RawVals {
    named(name)
        .set_cell("login", Cell::Str(Arc::from(name)))
        .set_cell("company_id", Cell::Id(company))
        .set_commands(
            "company_ids",
            [Command::Set(vec![RecId::from_real(company).unwrap()])],
        )
        .set_commands(
            "group_ids",
            [Command::Set(vec![RecId::from_real(group).unwrap()])],
        )
}

fn browse(tx: &Transaction, model: &str, id: i64) -> Records {
    tx.env().records(model).unwrap().browse([id]).unwrap()
}

async fn no_read(tx: &mut Transaction, model: &str, id: i64) {
    assert!(
        !browse(tx, model, id)
            .has_access(tx, Operation::Read)
            .await
            .unwrap()
    );
}

async fn staged(orm: &Orm, user: i64, name: &str, body: &[u8]) -> String {
    let mut session = orm
        .begin(erp_orm::UserId::new(user).unwrap())
        .await
        .unwrap();
    let env = session.env();
    session.rollback().await.unwrap();
    drop(session);
    let mut source = body;
    Uploader::new(orm)
        .stage(&env, &mut source, StageRequest::named(name))
        .await
        .unwrap()
        .id
        .as_str()
        .to_owned()
}

#[test]
fn registry_links_documents_and_approval_methods() {
    erp_testkit::Harness::builder([
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_documents::ADDON,
        &erp_addon_approvals::ADDON,
        &erp_addon_documents_approvals::ADDON,
    ])
    .check()
    .unwrap();
}

#[test]
fn installation_and_version_permissions() {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(scenario());
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn scenario() {
    let snapshot = tempfile::tempdir().unwrap();
    let root = &snapshot.path().canonicalize().unwrap();
    snapshot_addons(root);
    let db = TemplateDb::clone_or_init(
        "erp-suite-documents:documents-approvals:v2",
        |pool| async move {
            let system = system(pool, root);
            let initialized =
                Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true)))
                    .await
                    .map_err(|error| error.to_string())?;
            let init_env = initialized.orm.env(SUPERUSER_ID, Context::new());
            let module =
                ModuleName::new("documents_approvals").map_err(|error| error.to_string())?;
            let outcome = Box::pin(system.button_immediate_install(&init_env, &[module]))
                .await
                .map_err(|error| error.to_string())?;
            assert!(outcome.post_commit.is_clean());
            assert!(
                outcome.data_notices.is_empty(),
                "{:?}",
                outcome.data_notices
            );
            Ok::<(), String>(())
        },
    )
    .await
    .unwrap();
    let system = system(db.pool().clone(), root);
    let installed = Box::pin(system.load()).await.unwrap().orm;
    let mut admin = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
        .await
        .unwrap();
    let company = admin
        .query("SELECT id FROM res_company ORDER BY id LIMIT 1", &[])
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    let currency = admin
        .query(
            "SELECT currency_id FROM res_company WHERE id=$1",
            &[&company],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    let other_company = make(
        &mut admin,
        "res.company",
        named("Other company").set_cell("currency_id", Cell::Id(currency)),
    )
    .await;
    let group = admin.query("SELECT res_id FROM ir_model_data WHERE module='documents' AND name='group_documents_user'", &[]).await.unwrap()[0].get::<_, i64>(0);
    let manager = admin.query("SELECT res_id FROM ir_model_data WHERE module='documents' AND name='group_documents_manager'", &[]).await.unwrap()[0].get::<_, i64>(0);
    let system_group = admin
        .query(
            "SELECT res_id FROM ir_model_data WHERE module='base' AND name='group_system'",
            &[],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    make(
        &mut admin,
        "res.users",
        user("doc-test-admin", company, system_group),
    )
    .await;
    let alice = make(&mut admin, "res.users", user("doc-owner", company, manager)).await;
    let bob = make(&mut admin, "res.users", user("doc-reader", company, group)).await;
    let carol = make(
        &mut admin,
        "res.users",
        user("doc-other-company", other_company, group),
    )
    .await;
    let unaffiliated = make(
        &mut admin,
        "res.users",
        user("doc-unaffiliated", company, group),
    )
    .await;
    let team = make(
        &mut admin,
        "documents.folder",
        named("Team").set_cell("company_id", Cell::Id(company)),
    )
    .await;
    let confidential = make(
        &mut admin,
        "documents.folder",
        named("Confidential")
            .set_cell("company_id", Cell::Id(company))
            .set_cell("confidential", Cell::Bool(true)),
    )
    .await;
    let tag = make(
        &mut admin,
        "documents.tag",
        named("Text Intake").set_cell("company_id", Cell::Id(company)),
    )
    .await;
    make(
        &mut admin,
        "documents.rule",
        named("Tag Text")
            .set_cell("company_id", Cell::Id(company))
            .set_cell("folder_id", Cell::Id(team))
            .set_cell("mimetype", Cell::Str("text/plain".into()))
            .set_cell("tag_id", Cell::Id(tag)),
    )
    .await;
    admin.commit().await.unwrap();
    drop(admin);

    let registry = Arc::clone(installed.registry());
    let policy = PolicySource::build(Arc::clone(&registry), db.pool().clone())
        .await
        .unwrap();
    let runtime = Arc::new(AttachmentRuntime::single(
        "main",
        Arc::new(MemoryStore::new()),
        AttachmentLimits::default(),
    ));
    let orm = Orm::builder(Arc::clone(&registry), db.pool().clone())
        .policy(Arc::new(policy) as Arc<dyn erp_orm::PolicyProvider>)
        .resolver(Resolver::for_registry(&registry).unwrap())
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .generation_attachment(GenerationAttachment::new(Arc::clone(&registry), runtime))
        .generation_attachment(GenerationAttachment::new(
            registry,
            Arc::new(Service(Arc::new(ExampleOcr))),
        ))
        .require_job_kinds(erp_addon_documents::job_kinds())
        .unlink_hook(erp_addon_base::attachments::UNLINK_HOOK)
        .build()
        .unwrap();

    let first_upload = staged(&orm, alice, "contract.txt", b"original version").await;
    let mut first = orm
        .begin(erp_orm::UserId::new(alice).unwrap())
        .await
        .unwrap();
    let folder = make(
        &mut first,
        "documents.folder",
        named("Private").set_cell("private", Cell::Bool(true)),
    )
    .await;
    let sharing = browse(&first, "documents.folder", folder);
    assert!(
        sharing
            .call::<_, bool>(
                &mut first,
                "erp_share_reader",
                ("doc-reader".to_owned(), true)
            )
            .await
            .unwrap()
    );
    assert!(
        sharing
            .call::<_, bool>(
                &mut first,
                "erp_share_reader",
                ("doc-other-company".to_owned(), true)
            )
            .await
            .is_err()
    );
    let env = first.env();
    let receipt = create_file(&mut first, &env, folder, "contract.txt", &first_upload)
        .await
        .unwrap();
    assert_eq!(receipt.sequence, 1);
    assert_eq!(
        erp_sdk::attachments::read(&mut first, receipt.file.id, 1024)
            .await
            .unwrap(),
        b"original version"
    );
    assert!(
        browse(&first, "documents.document", receipt.document_id)
            .write(
                &mut first,
                RawVals::new().set_cell("released_version_id", Cell::Id(receipt.version_id))
            )
            .await
            .is_err()
    );
    let raw_edit = browse(&first, "ir.attachment", receipt.file.id)
        .write(&mut first, named("changed.txt"))
        .await;
    assert!(raw_edit.is_err(), "published file remains immutable");
    let public = browse(&first, "documents.version", receipt.version_id)
        .call::<_, String>(&mut first, "erp_share_public", (600_i64,))
        .await;
    assert!(
        public.is_err(),
        "private folders cannot publish public links"
    );
    let private_request = make(
        &mut first,
        "documents.request",
        named("Private intake").set_cell("folder_id", Cell::Id(folder)),
    )
    .await;
    let error = browse(&first, "documents.request", private_request)
        .call::<_, bool>(&mut first, "erp_assign_user", ("doc-reader".to_owned(),))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("needs write access"));
    first.commit().await.unwrap();
    drop(first);

    let mut reader = orm.begin(erp_orm::UserId::new(bob).unwrap()).await.unwrap();
    assert_eq!(
        erp_sdk::attachments::read(&mut reader, receipt.file.id, 1024)
            .await
            .unwrap(),
        b"original version"
    );
    assert!(
        !browse(&reader, "documents.document", receipt.document_id)
            .has_access(&mut reader, Operation::Write)
            .await
            .unwrap()
    );
    assert!(
        browse(&reader, "documents.document", receipt.document_id)
            .write(&mut reader, named("reader change"))
            .await
            .is_err()
    );
    let read_only_document = browse(&reader, "documents.document", receipt.document_id);
    assert!(
        read_only_document
            .call::<_, bool>(&mut reader, "erp_favorite", (true,))
            .await
            .unwrap()
    );
    let documents = reader.env().records("documents.document").unwrap();
    assert_eq!(
        documents
            .call::<_, Value>(&mut reader, "erp_favorites", ())
            .await
            .unwrap(),
        Value::list([Value::Int(receipt.document_id)])
    );
    assert!(
        !read_only_document
            .call::<_, bool>(&mut reader, "erp_favorite", (false,))
            .await
            .unwrap()
    );
    assert_eq!(
        documents
            .call::<_, Value>(&mut reader, "erp_favorites", ())
            .await
            .unwrap(),
        Value::list([])
    );
    let shared_folder = browse(&reader, "documents.folder", folder);
    assert!(
        shared_folder
            .call::<_, bool>(
                &mut reader,
                "erp_share_reader",
                ("doc-unaffiliated".to_owned(), true)
            )
            .await
            .is_err()
    );
    reader.rollback().await.unwrap();
    drop(reader);

    for user in [carol, unaffiliated] {
        let mut tx = orm
            .begin(erp_orm::UserId::new(user).unwrap())
            .await
            .unwrap();
        no_read(&mut tx, "documents.document", receipt.document_id).await;
        no_read(&mut tx, "documents.version", receipt.version_id).await;
        assert!(
            erp_sdk::attachments::read(&mut tx, receipt.file.id, 1024)
                .await
                .is_err()
        );
        tx.rollback().await.unwrap();
    }

    let second_upload = staged(&orm, alice, "contract.txt", b"second version").await;
    let third_upload = staged(&orm, alice, "public.txt", b"public version").await;
    let intake_upload = staged(&orm, alice, "submission.txt", b"intake submission").await;
    let mut writer = orm
        .begin(erp_orm::UserId::new(alice).unwrap())
        .await
        .unwrap();
    no_read(&mut writer, "documents.folder", confidential).await;
    let env = writer.env();
    assert!(
        append_file(
            &mut writer,
            &env,
            receipt.document_id,
            "contract.txt",
            &second_upload,
            None
        )
        .await
        .is_err()
    );
    let newer = append_file(
        &mut writer,
        &env,
        receipt.document_id,
        "contract.txt",
        &second_upload,
        Some(receipt.version_id),
    )
    .await
    .unwrap();
    assert_eq!(newer.sequence, 2);
    let rows = browse(&writer, "documents.document", receipt.document_id)
        .read_with(&mut writer, &["current_version_id"], Load::Raw)
        .await
        .unwrap();
    assert_eq!(
        rows[0].get("current_version_id"),
        Some(&Value::Int(newer.version_id))
    );
    assert_eq!(
        erp_sdk::attachments::read(&mut writer, receipt.file.id, 1024)
            .await
            .unwrap(),
        b"original version"
    );

    let previous = browse(&writer, "documents.version", receipt.version_id);
    assert!(
        previous
            .call::<_, bool>(&mut writer, "erp_release_document", ())
            .await
            .is_err()
    );
    let old_version = browse(&writer, "documents.version", receipt.version_id);
    assert!(
        old_version
            .call::<_, Value>(&mut writer, "erp_restore_version", (receipt.version_id,))
            .await
            .is_err()
    );
    let restored = old_version
        .call::<_, Value>(&mut writer, "erp_restore_version", (newer.version_id,))
        .await
        .unwrap();
    let Value::Map(restored) = restored else {
        panic!("restore result must have file metadata");
    };
    assert_eq!(restored.get("sequence"), Some(&Value::Int(3)));
    let Some(Value::Int(restored_attachment)) = restored.get("attachment_id") else {
        panic!("restored attachment is missing");
    };
    assert_ne!(*restored_attachment, receipt.file.id);
    assert_eq!(
        erp_sdk::attachments::read(&mut writer, *restored_attachment, 1024)
            .await
            .unwrap(),
        b"original version"
    );
    let shared = create_file(&mut writer, &env, team, "public.txt", &third_upload)
        .await
        .unwrap();
    let version = browse(&writer, "documents.version", shared.version_id);
    let link = version
        .call::<_, String>(&mut writer, "erp_share_public", (600_i64,))
        .await
        .unwrap();
    let token = link.split_once('#').unwrap().1;
    let grant = public::resolve(&mut writer, token, public::Purpose::Download)
        .await
        .unwrap()
        .unwrap();
    assert!(
        public::resolve(&mut writer, token, public::Purpose::Upload)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        public::download(&mut writer, &grant).await.unwrap().bytes,
        b"public version"
    );
    assert!(
        version
            .call::<_, bool>(&mut writer, "erp_revoke_public", ())
            .await
            .unwrap()
    );
    assert!(
        public::download(&mut writer, &grant).await.is_err(),
        "revoked link cannot be redeemed"
    );
    let tags = browse(&writer, "documents.document", shared.document_id)
        .read_with(&mut writer, &["tag_ids"], Load::Raw)
        .await
        .unwrap();
    assert_eq!(
        tags[0].get("tag_ids"),
        Some(&Value::list([Value::Int(tag)]))
    );
    let request_id = make(
        &mut writer,
        "documents.request",
        named("Invoice intake").set_cell("folder_id", Cell::Id(team)),
    )
    .await;
    let request = browse(&writer, "documents.request", request_id);
    assert!(
        request
            .call::<_, bool>(&mut writer, "erp_assign_user", ("doc-reader".to_owned(),))
            .await
            .unwrap()
    );
    assert!(
        request
            .call::<_, bool>(
                &mut writer,
                "erp_assign_user",
                ("doc-other-company".to_owned(),)
            )
            .await
            .is_err()
    );
    let link = request
        .call::<_, String>(&mut writer, "erp_share_public", (600_i64,))
        .await
        .unwrap();
    let token = link.split_once('#').unwrap().1;
    let grant = public::resolve(&mut writer, token, public::Purpose::Upload)
        .await
        .unwrap()
        .unwrap();
    public::check(&mut writer, &grant, public::Purpose::Upload)
        .await
        .unwrap();
    let intake = public::submit(&mut writer, &grant, "submission.txt", &intake_upload)
        .await
        .unwrap();
    assert!(
        public::submit(&mut writer, &grant, "submission.txt", &intake_upload)
            .await
            .is_err()
    );
    let state = request
        .read_with(&mut writer, &["state", "document_id"], Load::Raw)
        .await
        .unwrap();
    assert_eq!(state[0].get("state"), Some(&Value::str("received")));
    assert_eq!(
        state[0].get("document_id"),
        Some(&Value::Int(intake.document_id))
    );
    writer.rollback().await.unwrap();
    drop(writer);

    let pdf = staged(
        &orm,
        alice,
        "invoice.pdf",
        b"%PDF-1.4\n1 0 obj << /Type /Catalog >> endobj\n%%EOF\n",
    )
    .await;
    let mut upload_tx = orm
        .begin(erp_orm::UserId::new(alice).unwrap())
        .await
        .unwrap();
    let env = upload_tx.env();
    let source_version = create_file(&mut upload_tx, &env, folder, "invoice.pdf", &pdf)
        .await
        .unwrap();
    let source = browse(&upload_tx, "documents.version", source_version.version_id);
    assert!(
        matches!(source.call::<_, Value>(&mut upload_tx, "erp_extract_text", (false,)).await.unwrap(), Value::Int(id) if id > 0)
    );
    upload_tx.commit().await.unwrap();
    drop(upload_tx);

    let runner = erp_orm::jobs::JobRunner::builder(
        orm.clone(),
        erp_security::jobs::SecurityJobPrincipalResolver,
    )
    .only_caller_kinds(&["documents.process".to_owned()])
    .unwrap()
    .build()
    .unwrap();
    let mut claimed = runner.claim(1).await.unwrap();
    assert_eq!(claimed.len(), 1);
    runner.run_claimed(claimed.remove(0)).await.unwrap();

    let mut reader = orm.begin(erp_orm::UserId::new(bob).unwrap()).await.unwrap();
    let docs = reader.env().records("documents.document").unwrap();
    let matched = docs
        .call::<_, Value>(
            &mut reader,
            "erp_search_contents",
            ("acceptance".to_owned(), 10_i64),
        )
        .await
        .unwrap();
    assert_eq!(
        matched,
        Value::list([Value::Int(source_version.document_id)])
    );
    reader.rollback().await.unwrap();
    let mut stranger = orm
        .begin(erp_orm::UserId::new(unaffiliated).unwrap())
        .await
        .unwrap();
    let docs = stranger.env().records("documents.document").unwrap();
    let hidden = docs
        .call::<_, Value>(
            &mut stranger,
            "erp_search_contents",
            ("acceptance".to_owned(), 10_i64),
        )
        .await
        .unwrap();
    assert_eq!(hidden, Value::list([]));
    stranger.rollback().await.unwrap();
    drop(stranger);
    drop(reader);

    let mut owner = orm
        .begin(erp_orm::UserId::new(alice).unwrap())
        .await
        .unwrap();
    let private_folder = browse(&owner, "documents.folder", folder);
    assert!(
        !private_folder
            .call::<_, bool>(
                &mut owner,
                "erp_share_reader",
                ("doc-reader".to_owned(), false)
            )
            .await
            .unwrap()
    );
    owner.commit().await.unwrap();
    drop(owner);
    let mut revoked = orm.begin(erp_orm::UserId::new(bob).unwrap()).await.unwrap();
    no_read(&mut revoked, "documents.document", receipt.document_id).await;
    assert!(
        erp_sdk::attachments::read(&mut revoked, receipt.file.id, 1024)
            .await
            .is_err()
    );
    revoked.rollback().await.unwrap();
}
