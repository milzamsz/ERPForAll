// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]

use std::path::Path;
use std::sync::Arc;

use erp_addon_base::approval_request::{Admission, Call, admit};
use erp_addon_base::attachments::{StageRequest, Uploader};
use erp_addon_documents::{VersionReceipt, append_file, create_file, public};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Command, Context, GenerationAttachment, Orm, Records, SUPERUSER_ID};
use erp_sdk::BoxFuture;
use erp_sdk::blob::{AttachmentLimits, AttachmentRuntime, MemoryStore};
use erp_sdk::documents_worker::{Operation as WorkerOperation, Output, Processor, Service};
use erp_sdk::prelude::*;
use erp_sdk::rpc::Effect;
use erp_sdk::{Load, Operation};
use erp_security::{resolver::Resolver, source::PolicySource};
use erp_testkit::{TemplateDb, TestDb};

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

fn run<F: Future<Output = ()>>(scenario: impl FnOnce() -> F + Send + 'static) {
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

#[test]
fn installation_and_version_permissions() {
    run(scenario);
}

#[test]
fn an_upgrade_repairs_what_the_first_version_stored() {
    run(upgrade);
}

async fn installed(root: &Path) -> TestDb {
    TemplateDb::clone_or_init(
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
    .unwrap()
}

/// The people and folders of the scenario, after its files were stored.
struct Office {
    orm: Orm,
    company: i64,
    team: i64,
    confidential: i64,
    rule: i64,
    tag: i64,
    /// Documents manager without access to confidential folders.
    alice: i64,
    /// Documents user.
    bob: i64,
    /// Documents manager with access to confidential folders.
    officer: i64,
}

impl Office {
    async fn begin(&self, user: i64) -> Transaction {
        self.orm
            .begin(erp_orm::UserId::new(user).unwrap())
            .await
            .unwrap()
    }

    async fn upload(&self, user: i64, folder: i64, name: &str, body: &[u8]) -> VersionReceipt {
        let upload = staged(&self.orm, user, name, body).await;
        let mut tx = self.begin(user).await;
        let env = tx.env();
        let receipt = create_file(&mut tx, &env, folder, name, &upload)
            .await
            .unwrap();
        tx.commit().await.unwrap();
        receipt
    }
}

/// Why a new record, or a change of `id`, is refused. The savepoint undoes the attempt, as the end
/// of a failed call does.
async fn refused(tx: &mut Transaction, model: &str, id: Option<i64>, vals: RawVals) -> String {
    let records = tx.env().records(model).unwrap();
    tx.savepoint(async |tx| match id {
        Some(id) => records.browse([id])?.write(tx, vals).await,
        None => records.create(tx, vec![vals]).await.map(drop),
    })
    .await
    .unwrap_err()
    .to_string()
}

async fn count(tx: &mut Transaction, sql: &str, id: i64) -> i64 {
    tx.flush().await.unwrap();
    tx.query(sql, &[&id]).await.unwrap()[0].get(0)
}

fn active(on: bool) -> RawVals {
    RawVals::new().set_cell("active", Cell::Bool(on))
}

/// A rule that is off does nothing, and a rule that would refuse uploads cannot be saved.
async fn upload_rules(office: &Office) {
    let notes = staged(&office.orm, office.alice, "notes.txt", b"rule is off").await;
    // The workspace reads archived records too.
    let context = Context::from_pairs([("active_test", Value::Bool(false))]);
    let user = erp_orm::UserId::new(office.alice).unwrap();
    let mut tx = office.orm.begin_with(user, context).await.unwrap();
    browse(&tx, "documents.rule", office.rule)
        .write(&mut tx, active(false))
        .await
        .unwrap();
    let env = tx.env();
    let receipt = create_file(&mut tx, &env, office.team, "notes.txt", &notes)
        .await
        .unwrap();
    let stored = browse(&tx, "documents.document", receipt.document_id)
        .read_with(&mut tx, &["folder_id", "tag_ids"], Load::Raw)
        .await
        .unwrap();
    assert_eq!(stored[0].get("folder_id"), Some(&Value::Int(office.team)));
    assert_eq!(stored[0].get("tag_ids"), Some(&Value::list([])));
    let events = "SELECT count(*) FROM documents_rule_event WHERE version_id=$1";
    assert_eq!(count(&mut tx, events, receipt.version_id).await, 0);
    tx.rollback().await.unwrap();
    drop(tx);

    let prices = staged(&office.orm, office.officer, "prices.txt", b"sorted by rule").await;
    let mut tx = office.begin(office.officer).await;
    let own = make(
        &mut tx,
        "documents.folder",
        named("Own").set_cell("private", Cell::Bool(true)),
    )
    .await;
    let sorted = make(&mut tx, "documents.folder", named("Sorted")).await;
    let moving = |destination| {
        named("Sort files")
            .set_cell("folder_id", Cell::Id(office.team))
            .set_cell("destination_id", Cell::Id(destination))
    };
    for destination in [office.confidential, own] {
        let error = refused(&mut tx, "documents.rule", None, moving(destination)).await;
        assert!(error.contains("Choose another destination"), "{error}");
    }
    let rule = make(&mut tx, "documents.rule", moving(sorted)).await;
    let change = RawVals::new().set_cell("destination_id", Cell::Id(office.confidential));
    let error = refused(&mut tx, "documents.rule", Some(rule), change).await;
    assert!(error.contains("Choose another destination"), "{error}");
    let error = refused(&mut tx, "documents.folder", Some(sorted), active(false)).await;
    assert!(error.contains("rule Sort files still moves"), "{error}");
    let env = tx.env();
    let receipt = create_file(&mut tx, &env, office.team, "prices.txt", &prices)
        .await
        .unwrap();
    assert_eq!(
        browse(&tx, "documents.document", receipt.document_id)
            .cell(&mut tx, "folder_id")
            .await
            .unwrap(),
        Cell::Id(sorted)
    );
    for (model, id) in [("documents.rule", rule), ("documents.folder", sorted)] {
        browse(&tx, model, id)
            .write(&mut tx, active(false))
            .await
            .unwrap();
    }
    let error = refused(&mut tx, "documents.rule", Some(rule), active(true)).await;
    assert!(error.contains("Choose another destination"), "{error}");
    let tagging = named("Tag own files")
        .set_cell("folder_id", Cell::Id(own))
        .set_cell("tag_id", Cell::Id(office.tag));
    make(&mut tx, "documents.rule", tagging).await;
    tx.rollback().await.unwrap();
}

/// A file in the wrong shared folder moves to a confidential one, and nothing moves back.
async fn misfiled_document(office: &Office) {
    let file = office
        .upload(office.officer, office.team, "salaries.txt", b"45 salaries")
        .await;
    let filed = |folder| RawVals::new().set_cell("folder_id", Cell::Id(folder));
    let mut reader = office.begin(office.bob).await;
    assert_eq!(
        erp_sdk::attachments::read(&mut reader, file.file.id, 1024)
            .await
            .unwrap(),
        b"45 salaries"
    );
    let document = Some(file.document_id);
    let hide = filed(office.confidential);
    refused(&mut reader, "documents.document", document, hide).await;
    reader.rollback().await.unwrap();
    drop(reader);

    let mut tx = office.begin(office.officer).await;
    browse(&tx, "documents.document", file.document_id)
        .write(&mut tx, filed(office.confidential))
        .await
        .unwrap();
    let error = refused(&mut tx, "documents.document", document, filed(office.team)).await;
    assert!(error.contains("a confidential file stays"), "{error}");
    tx.commit().await.unwrap();
    drop(tx);

    let mut reader = office.begin(office.bob).await;
    no_read(&mut reader, "documents.document", file.document_id).await;
    no_read(&mut reader, "documents.version", file.version_id).await;
    assert!(
        erp_sdk::attachments::read(&mut reader, file.file.id, 1024)
            .await
            .is_err()
    );
    reader.rollback().await.unwrap();
}

async fn kept(tx: &mut Transaction, document: i64) -> String {
    let document = browse(tx, "documents.document", document);
    tx.savepoint(async |tx| document.unlink(tx).await)
        .await
        .unwrap_err()
        .to_string()
}

/// A manager deletes a file with everything that hangs on it. Evidence stays, and copies go first.
async fn deleted_document(office: &Office) {
    let first = staged(&office.orm, office.alice, "wrong.txt", b"first").await;
    let second = staged(&office.orm, office.alice, "wrong.txt", b"second").await;
    let released = office
        .upload(office.alice, office.team, "released.txt", b"released")
        .await;
    let reviewed = office
        .upload(office.alice, office.team, "reviewed.txt", b"reviewed")
        .await;

    let mut tx = office.begin(office.alice).await;
    let env = tx.env();
    let request = named("Send the file").set_cell("folder_id", Cell::Id(office.team));
    let request = make(&mut tx, "documents.request", request).await;
    let submitted = browse(&tx, "documents.request", request);
    submitted
        .call::<_, Value>(&mut tx, "erp_submit", ("wrong.txt".to_owned(), first))
        .await
        .unwrap();
    let Cell::Id(wrong) = submitted.cell(&mut tx, "document_id").await.unwrap() else {
        panic!("the request keeps its file");
    };
    let document = browse(&tx, "documents.document", wrong);
    let Cell::Id(version) = document.cell(&mut tx, "current_version_id").await.unwrap() else {
        panic!("the file has a version");
    };
    let latest = append_file(&mut tx, &env, wrong, "wrong.txt", &second, Some(version))
        .await
        .unwrap();
    let old = browse(&tx, "documents.version", version);
    old.call::<_, Value>(&mut tx, "erp_restore_version", (latest.version_id,))
        .await
        .unwrap();
    old.call::<_, String>(&mut tx, "erp_share_public", (600_i64,))
        .await
        .unwrap();
    document
        .call::<_, bool>(&mut tx, "erp_favorite", (true,))
        .await
        .unwrap();
    let copy: i64 = document
        .call(
            &mut tx,
            "_archive_derived_attachment",
            ("copy.txt".to_owned(), latest.file.id, latest.version_id),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    let mut reader = office.begin(office.bob).await;
    kept(&mut reader, wrong).await;
    reader.rollback().await.unwrap();
    drop(reader);

    let mut tx = office.begin(office.alice).await;
    let error = kept(&mut tx, wrong).await;
    assert!(error.contains("The file copy.txt was made"), "{error}");
    let versions = "SELECT count(*) FROM documents_version WHERE document_id=$1";
    assert_eq!(count(&mut tx, versions, wrong).await, 3);
    for document in [copy, wrong] {
        browse(&tx, "documents.document", document)
            .unlink(&mut tx)
            .await
            .unwrap();
    }
    for (rows, id) in [
        (versions, wrong),
        ("SELECT count(*) FROM documents_document WHERE id=$1", wrong),
        (
            "SELECT count(*) FROM documents_favorite WHERE document_id=$1",
            wrong,
        ),
        (
            "SELECT count(*) FROM documents_public_grant WHERE version_id=$1",
            version,
        ),
        (
            "SELECT count(*) FROM ir_attachment WHERE id=$1",
            latest.file.id,
        ),
        (
            "SELECT count(document_id) FROM documents_request WHERE id=$1 AND state='received'",
            request,
        ),
    ] {
        assert_eq!(count(&mut tx, rows, id).await, 0, "{rows}");
    }

    browse(&tx, "documents.version", released.version_id)
        .call::<_, bool>(&mut tx, "erp_release_document", ())
        .await
        .unwrap();
    let error = kept(&mut tx, released.document_id).await;
    assert!(error.contains("released version"), "{error}");
    tx.rollback().await.unwrap();
    drop(tx);

    // Bob presses Release, which waits for a review. No file goes before that review ends.
    let mut tx = office.begin(office.bob).await;
    let release = Call {
        model: "documents.version",
        method: "erp_release_document",
        effect: Effect::Write,
        key: Some("release-reviewed"),
        payload: Some(&[1; 32]),
        binding: Some(&[2; 32]),
    };
    let admission = admit(&mut tx, release).await.unwrap();
    assert!(matches!(admission, Admission::Defer(_)), "{admission:?}");
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = office.begin(office.alice).await;
    let review: i64 = tx
        .query(
            "SELECT id FROM ir_approval_request WHERE requester_id=$1 AND state='pending'",
            &[&office.bob],
        )
        .await
        .unwrap()[0]
        .get(0);
    for (approve, state) in [(true, "approved"), (false, "denied")] {
        let error = kept(&mut tx, reviewed.document_id).await;
        assert!(error.contains("release is under review"), "{error}");
        let decision = (review, approve, None::<String>, None::<i64>);
        let reviews = tx.env().records("ir.approval.request").unwrap();
        let decided: Value = reviews.call(&mut tx, "erp_decide", decision).await.unwrap();
        let Value::Json(decided) = decided else {
            panic!("a decision returns its receipt");
        };
        assert_eq!(decided["state"], state);
        if approve {
            // The approved release is still to be carried out.
            let error = kept(&mut tx, reviewed.document_id).await;
            assert!(error.contains("release is under review"), "{error}");
            tx.rollback().await.unwrap();
        }
    }
    browse(&tx, "documents.document", reviewed.document_id)
        .unlink(&mut tx)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    drop(tx);

    // Reading a private folder is not enough, also for a manager.
    let mut tx = office.begin(office.bob).await;
    let private = named("Shared by a user").set_cell("private", Cell::Bool(true));
    let private = make(&mut tx, "documents.folder", private).await;
    browse(&tx, "documents.folder", private)
        .call::<_, bool>(&mut tx, "erp_share_reader", ("doc-owner".to_owned(), true))
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let own = office
        .upload(office.bob, private, "own.txt", b"own file")
        .await;
    let mut tx = office.begin(office.alice).await;
    let document = browse(&tx, "documents.document", own.document_id);
    for (right, allowed) in [(Operation::Read, true), (Operation::Unlink, false)] {
        assert_eq!(document.has_access(&mut tx, right).await.unwrap(), allowed);
    }
    tx.rollback().await.unwrap();
}

/// Whoever may change a file or manages a request ends the links that others issued.
async fn revoked_links(office: &Office) {
    let file = office
        .upload(office.alice, office.team, "prices.txt", b"price list")
        .await;
    let mut tx = office.begin(office.alice).await;
    let request = named("Send the price list").set_cell("folder_id", Cell::Id(office.team));
    let request = make(&mut tx, "documents.request", request).await;
    browse(&tx, "documents.request", request)
        .call::<_, bool>(&mut tx, "erp_assign_user", ("doc-reader".to_owned(),))
        .await
        .unwrap();
    tx.execute("SET LOCAL TIME ZONE 'Asia/Jakarta'", &[])
        .await
        .unwrap();
    let mut tokens = Vec::new();
    for (model, id) in [
        ("documents.version", file.version_id),
        ("documents.request", request),
    ] {
        let link = browse(&tx, model, id)
            .call::<_, String>(&mut tx, "erp_share_public", (600_i64,))
            .await
            .unwrap();
        tokens.push(link.split_once('#').unwrap().1.to_owned());
    }
    // Audit timestamps have no zone. Link expiry is an instant.
    let grants = tx
        .query(
            "SELECT create_date = (now() AT TIME ZONE 'UTC'), write_date = create_date,
                expires_at > clock_timestamp() FROM documents_public_grant
          WHERE version_id=$1 OR request_id=$2",
            &[&file.version_id, &request],
        )
        .await
        .unwrap();
    assert_eq!(grants.len(), 2);
    for grant in grants {
        assert!(grant.get::<_, bool>(0) && grant.get::<_, bool>(1) && grant.get::<_, bool>(2));
    }
    tx.commit().await.unwrap();
    drop(tx);

    // The assignee neither created the request nor manages requests, so that link stays.
    for (user, model, id, revoked) in [
        (office.bob, "documents.version", file.version_id, true),
        (office.bob, "documents.version", file.version_id, false),
        (office.bob, "documents.request", request, false),
        (office.officer, "documents.request", request, true),
    ] {
        let target = usize::from(model == "documents.request");
        let purpose = [public::Purpose::Download, public::Purpose::Upload][target];
        let mut tx = office.begin(user).await;
        assert_eq!(
            browse(&tx, model, id)
                .call::<_, bool>(&mut tx, "erp_revoke_public", ())
                .await
                .unwrap(),
            revoked,
            "{model}"
        );
        let open = public::resolve(&mut tx, &tokens[target], purpose)
            .await
            .unwrap();
        assert_eq!(open.is_some(), model == "documents.request" && !revoked);
        tx.commit().await.unwrap();
    }
}

/// A merge across folders is refused when it is asked for, not later in the background.
async fn merged_files(office: &Office) {
    const PDF: &[u8] = b"%PDF-1.4\n1 0 obj << /Type /Catalog >> endobj\n%%EOF\n";
    let mut tx = office.begin(office.alice).await;
    let warehouse = make(&mut tx, "documents.folder", named("Warehouse")).await;
    tx.commit().await.unwrap();
    drop(tx);
    let mut files = Vec::new();
    for folder in [office.team, office.team, warehouse] {
        let file = office.upload(office.alice, folder, "page.pdf", PDF).await;
        files.push(file.version_id);
    }
    let mut tx = office.begin(office.alice).await;
    let versions = tx.env().records("documents.version").unwrap();
    let queued = "SELECT count(*) FROM erp_job WHERE kind='documents.process' AND $1::int8>0";
    let before = count(&mut tx, queued, 1).await;
    let merge = |other: usize| (vec![files[0], files[other]], "All pages.pdf".to_owned());
    let error = versions
        .call::<_, Value>(&mut tx, "erp_pdf_merge", merge(2))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("same folder"), "{error}");
    assert_eq!(count(&mut tx, queued, 1).await, before);
    versions
        .call::<_, Value>(&mut tx, "erp_pdf_merge", merge(1))
        .await
        .unwrap();
    assert_eq!(count(&mut tx, queued, 1).await, before + 1);
    tx.rollback().await.unwrap();
}

/// The deadline of a request ends with the day of its company, wherever the database runs.
async fn request_deadline(office: &Office) {
    let late = staged(&office.orm, office.alice, "offer.txt", b"offer").await;
    let mut tx = office.begin(office.alice).await;
    let hour = "SELECT extract(hour FROM now() AT TIME ZONE 'UTC')::int8 + $1";
    // One of these two companies is always on another day than UTC. In the first the deadline was
    // yesterday, in the second it is today.
    let (zone, days, open) = if count(&mut tx, hour, 0).await >= 10 {
        ("Pacific/Kiritimati", 1, false)
    } else {
        ("Pacific/Pago_Pago", 0, true)
    };
    let request = named("Offer").set_cell("folder_id", Cell::Id(office.team));
    let request = make(&mut tx, "documents.request", request).await;
    tx.flush().await.unwrap();
    tx.execute(
        "UPDATE res_company SET tz=$2 WHERE id=$1",
        &[&office.company, &zone],
    )
    .await
    .unwrap();
    tx.execute(
        "UPDATE documents_request SET deadline=(now() AT TIME ZONE $2::text)::date - $3::int
         WHERE id=$1",
        &[&request, &zone, &days],
    )
    .await
    .unwrap();
    let submitted = browse(&tx, "documents.request", request)
        .call::<_, Value>(&mut tx, "erp_submit", ("offer.txt".to_owned(), late))
        .await;
    match submitted {
        Ok(_) => assert!(open, "{zone}: the deadline was yesterday"),
        Err(error) => assert!(
            !open && error.to_string().contains("deadline has passed"),
            "{zone}: {error}"
        ),
    }
    tx.rollback().await.unwrap();
}

/// The private folders of one user do not take names away from another.
async fn folder_names(office: &Office) {
    let mut tx = office.begin(office.bob).await;
    let private = || named("Private").set_cell("private", Cell::Bool(true));
    make(&mut tx, "documents.folder", private()).await;
    let error = refused(&mut tx, "documents.folder", None, private()).await;
    assert!(error.contains("name already exists here"), "{error}");
    tx.rollback().await.unwrap();
    drop(tx);
    let mut tx = office.begin(office.alice).await;
    let error = refused(&mut tx, "documents.folder", None, named("Team")).await;
    assert!(error.contains("name already exists here"), "{error}");
    // Alice cannot see the confidential folder, so its name is free for a shared one.
    make(&mut tx, "documents.folder", named("Confidential")).await;
    tx.rollback().await.unwrap();
}

/// A Documents user asks a colleague or an outsider for a file without help from a manager.
async fn request_of_a_user(office: &Office) {
    let mut tx = office.begin(office.alice).await;
    let request = |folder| named("Tax card").set_cell("folder_id", Cell::Id(folder));
    let other = make(&mut tx, "documents.request", request(office.team)).await;
    tx.commit().await.unwrap();
    drop(tx);

    let mut tx = office.begin(office.bob).await;
    no_read(&mut tx, "documents.request", other).await;
    refused(
        &mut tx,
        "documents.request",
        None,
        request(office.confidential),
    )
    .await;
    let own = make(&mut tx, "documents.request", request(office.team)).await;
    let own = browse(&tx, "documents.request", own);
    assert!(
        own.call::<_, bool>(&mut tx, "erp_assign_user", ("doc-owner".to_owned(),))
            .await
            .unwrap()
    );
    own.call::<_, String>(&mut tx, "erp_share_public", (600_i64,))
        .await
        .unwrap();
    for step in ["erp_revoke_public", "action_cancel"] {
        assert!(
            own.call::<_, bool>(&mut tx, step, ()).await.unwrap(),
            "{step}"
        );
    }
    assert_eq!(
        own.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("cancelled".into())
    );
    tx.rollback().await.unwrap();
}

/// Upgrade a database that holds what version 1.0 could store.
async fn upgrade() {
    let snapshot = tempfile::tempdir().unwrap();
    let root = &snapshot.path().canonicalize().unwrap();
    snapshot_addons(root);
    let db = installed(root).await;
    let system = system(db.pool().clone(), root);
    let orm = Box::pin(system.load()).await.unwrap().orm;
    let mut admin = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let company: i64 = admin
        .query("SELECT id FROM res_company ORDER BY id LIMIT 1", &[])
        .await
        .unwrap()[0]
        .get(0);
    let folder = |name| named(name).set_cell("company_id", Cell::Id(company));
    let inbox = make(&mut admin, "documents.folder", folder("Inbox")).await;
    let sorted = make(&mut admin, "documents.folder", folder("Sorted")).await;
    let payroll = folder("Payroll").set_cell("confidential", Cell::Bool(true));
    let payroll = make(&mut admin, "documents.folder", payroll).await;
    let mut rules = Vec::new();
    for name in ["Sort files", "Hide files"] {
        let vals = folder(name)
            .set_cell("folder_id", Cell::Id(inbox))
            .set_cell("destination_id", Cell::Id(sorted));
        rules.push(make(&mut admin, "documents.rule", vals).await);
    }
    admin.commit().await.unwrap();
    drop(admin);
    let client = db.client().await.unwrap();
    client
        .execute(
            "UPDATE documents_rule SET destination_id=$1 WHERE id=$2",
            &[&payroll, &rules[1]],
        )
        .await
        .unwrap();
    client
        .batch_execute(
            "ALTER TABLE documents_request DROP CONSTRAINT documents_request_document_id_fkey;
             ALTER TABLE documents_request ADD CONSTRAINT documents_request_document_id_fkey
                 FOREIGN KEY (document_id) REFERENCES documents_document(id) ON DELETE RESTRICT;
             ALTER TABLE documents_folder ADD CONSTRAINT documents_folder_sibling_name
                 UNIQUE NULLS NOT DISTINCT (company_id, parent_id, name);
             DROP INDEX documents_folder_name_in_scope;
             UPDATE ir_module_module SET latest_version='1.0.0' WHERE name='documents'",
        )
        .await
        .unwrap();

    let module = [ModuleName::new("documents").unwrap()];
    let outcome =
        Box::pin(system.button_immediate_upgrade(&system.system_env(Context::new()), &module))
            .await
            .unwrap();
    assert!(outcome.post_commit.is_clean(), "{:?}", outcome.post_commit);
    let kept: Vec<bool> = client
        .query("SELECT active FROM documents_rule ORDER BY id", &[])
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    assert_eq!(
        kept,
        [true, false],
        "only the unusable rule is switched off"
    );
    let link = client
        .query_one(
            "SELECT pg_get_constraintdef(oid) FROM pg_constraint
             WHERE conname='documents_request_document_id_fkey'",
            &[],
        )
        .await
        .unwrap();
    let link: String = link.get(0);
    assert!(link.contains("ON DELETE SET NULL"), "{link}");
    let names = client
        .query(
            "SELECT indexrelid::regclass::text FROM pg_index
             WHERE indrelid='documents_folder'::regclass AND indisunique AND NOT indisprimary",
            &[],
        )
        .await
        .unwrap();
    let names: Vec<String> = names.iter().map(|row| row.get(0)).collect();
    assert_eq!(names, ["documents_folder_name_in_scope"]);
}

async fn scenario() {
    let snapshot = tempfile::tempdir().unwrap();
    let root = &snapshot.path().canonicalize().unwrap();
    snapshot_addons(root);
    let db = installed(root).await;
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
    let confidential_group = admin
        .query(
            "SELECT res_id FROM ir_model_data WHERE module='documents' AND name='group_documents_confidential'",
            &[],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    let officer = user("doc-officer", company, manager).set_commands(
        "group_ids",
        [manager, confidential_group].map(|group| Command::Link(RecId::from_real(group).unwrap())),
    );
    let officer = make(&mut admin, "res.users", officer).await;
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
    let rule = make(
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
    drop(revoked);

    let office = Office {
        orm,
        company,
        team,
        confidential,
        rule,
        tag,
        alice,
        bob,
        officer,
    };
    upload_rules(&office).await;
    misfiled_document(&office).await;
    deleted_document(&office).await;
    revoked_links(&office).await;
    merged_files(&office).await;
    request_deadline(&office).await;
    folder_names(&office).await;
    request_of_a_user(&office).await;
}
