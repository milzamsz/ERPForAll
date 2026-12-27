// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(clippy::expect_used, clippy::panic, reason = "integration assertions")]
use erp_addon_base::attachments::{StageRequest, Uploader};
use erp_addon_mail::{Body, PostRequest, PostSubtype, Posted};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Context, GenerationAttachment, Orm, SUPERUSER_ID, UserId};
use erp_sdk::blob::{AttachmentLimits, AttachmentRuntime, MemoryStore};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::Value as Json;
use erp_sdk::{ErrorKind, ValueMap};
use erp_testkit::TestDb;
use std::path::Path;

#[test]
fn bridges_lower_native_views_and_protect_provenance() {
    std::thread::Builder::new()
        .stack_size(24 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .expect("test runtime")
                .block_on(check_bridges());
        })
        .expect("spawn")
        .join()
        .expect("bridge scenario");
}

const VIEW_MODULES: [&str; 8] = [
    "documents_account",
    "documents_approvals",
    "documents_hr",
    "documents_mail",
    "documents_project",
    "documents_purchase",
    "documents_sale",
    "documents_sign",
];

async fn xml_id(tx: &mut Transaction, module: &str, name: &str) -> i64 {
    let rows = tx
        .query(
            "SELECT res_id FROM ir_model_data WHERE module=$1 AND name=$2",
            &[&module, &name],
        )
        .await
        .expect("external identity");
    rows.first().expect("XML id exists").get(0)
}

fn has_wire_name(value: &Json, name: &str, object_button: bool) -> bool {
    match value {
        Json::Object(fields) => {
            let named = fields.get("name").and_then(Json::as_str) == Some(name);
            (named
                && (!object_button
                    || fields.get("button_type").and_then(Json::as_str) == Some("object")))
                || fields
                    .values()
                    .any(|value| has_wire_name(value, name, object_button))
        }
        Json::Array(items) => items
            .iter()
            .any(|value| has_wire_name(value, name, object_button)),
        _ => false,
    }
}

async fn check_installed_views(db: &TestDb, installed: &Orm) {
    let mut setup = erp_testkit::begin_audited_fixture(installed, SUPERUSER_ID)
        .await
        .expect("setup");
    let company: i64 = setup
        .query("SELECT id FROM res_company ORDER BY id LIMIT 1", &[])
        .await
        .expect("company")[0]
        .get(0);
    let group = xml_id(&mut setup, "base", "group_system").await;
    let user = setup
        .env()
        .records("res.users")
        .expect("users")
        .create(
            &mut setup,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Workspace administrator".into()))
                    .set_cell("login", Cell::Str("workspace-view-admin".into()))
                    .set_cell("company_id", Cell::Id(company))
                    .set_commands(
                        "company_ids",
                        [Command::link(
                            RecId::from_real(company).expect("company id"),
                        )],
                    )
                    .set_commands(
                        "group_ids",
                        [Command::link(RecId::from_real(group).expect("group id"))],
                    ),
            ],
        )
        .await
        .expect("administrator")
        .int()
        .expect("user id");
    let project_group = xml_id(&mut setup, "project", "group_project_user").await;
    let document_group = xml_id(&mut setup, "documents", "group_documents_user").await;
    let groups =
        [project_group, document_group].map(|g| Command::link(RecId::from_real(g).expect("group")));
    let partner = create_row(
        &mut setup,
        "res.partner",
        RawVals::new().set_cell("name", Cell::Str("Project collaborator".into())),
    )
    .await;
    let reader = create_row(
        &mut setup,
        "res.users",
        RawVals::new()
            .set_cell("name", Cell::Str("Project collaborator".into()))
            .set_cell("login", Cell::Str("project-document-collaborator".into()))
            .set_cell("partner_id", Cell::Id(partner))
            .set_cell("company_id", Cell::Id(company))
            .set_commands(
                "company_ids",
                [Command::link(RecId::from_real(company).expect("company"))],
            )
            .set_commands("group_ids", groups),
    )
    .await;
    let manager_group = xml_id(&mut setup, "documents", "group_documents_manager").await;
    let mut managers = [0; 2];
    for (manager, (name, module, group)) in managers.iter_mut().zip([
        ("accounting-reader", "account", "group_account_readonly"),
        ("purchasing-user", "purchase", "group_purchase_user"),
    ]) {
        let groups = [xml_id(&mut setup, module, group).await, manager_group]
            .map(|g| Command::link(RecId::from_real(g).expect("group")));
        *manager = create_row(
            &mut setup,
            "res.users",
            RawVals::new()
                .set_cell("name", Cell::Str(name.into()))
                .set_cell("login", Cell::Str(name.into()))
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "company_ids",
                    [Command::link(RecId::from_real(company).expect("company"))],
                )
                .set_commands("group_ids", groups),
        )
        .await;
    }
    setup.commit().await.expect("publish membership");
    drop(setup);

    let registry = installed.registry();
    let policy = erp_security::source::PolicySource::build(Arc::clone(registry), db.pool().clone())
        .await
        .expect("policy with installed groups");
    let published = installed
        .env(SUPERUSER_ID, Context::new())
        .generation_attachment::<erp_views::PublishedViewTypes>()
        .expect("installed view types");
    let runtime = Orm::builder(Arc::clone(registry), db.pool().clone())
        .generation_attachment(GenerationAttachment::new(Arc::clone(registry), published))
        .generation_attachment(GenerationAttachment::new(
            Arc::clone(registry),
            Arc::new(AttachmentRuntime::single(
                "main",
                Arc::new(MemoryStore::new()),
                AttachmentLimits::default(),
            )),
        ))
        .policy(Arc::new(policy) as Arc<dyn erp_orm::PolicyProvider>)
        .resolver(erp_security::resolver::Resolver::for_registry(registry).expect("resolver"))
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .build()
        .expect("request ORM");
    let mut request = runtime
        .begin(UserId::new(user).expect("user id"))
        .await
        .expect("request");
    check_web_views(&mut request).await;
    request.rollback().await.expect("finish request");
    drop(request);
    check_restricted_project_documents(installed, &runtime, company, reader).await;
    check_copy_of_a_readable_order(installed, &runtime, company, managers).await;
    check_request_todo(installed, &runtime, company).await;
}

/// The user who has to send a requested file gets a to-do that lives as long as the request.
async fn check_request_todo(installed: &Orm, runtime: &Orm, company: i64) {
    let mut setup = erp_testkit::begin_audited_fixture(installed, SUPERUSER_ID)
        .await
        .expect("setup");
    let named = |label: &str| RawVals::new().set_cell("name", Cell::Str(label.into()));
    let group = xml_id(&mut setup, "documents", "group_documents_user").await;
    let mut users = Vec::new();
    let mut partners = Vec::new();
    for login in ["request-owner", "request-first", "request-second"] {
        let partner = create_row(&mut setup, "res.partner", named(login)).await;
        partners.push(partner);
        let user = named(login)
            .set_cell("login", Cell::Str(login.into()))
            .set_cell("partner_id", Cell::Id(partner))
            .set_cell("company_id", Cell::Id(company))
            .set_commands(
                "company_ids",
                [Command::link(RecId::from_real(company).expect("company"))],
            )
            .set_commands(
                "group_ids",
                [Command::link(RecId::from_real(group).expect("group"))],
            );
        let user = create_row(&mut setup, "res.users", user).await;
        users.push(UserId::new(user).expect("user"));
    }
    let folder = named("Supplier files").set_cell("company_id", Cell::Id(company));
    let folder = create_row(&mut setup, "documents.folder", folder).await;
    setup.commit().await.expect("publish");
    drop(setup);

    let mut tx = runtime.begin(users[0]).await.expect("owner");
    let deadline = Date::from_ymd(2099, 12, 5).expect("date");
    let mut requests = Vec::new();
    for label in ["Tax card", "Bank letter"] {
        let request = named(label)
            .set_cell("folder_id", Cell::Id(folder))
            .set_cell("deadline", Cell::Date(deadline));
        requests.push(create_row(&mut tx, "documents.request", request).await);
    }
    for (request, login) in [
        (requests[0], "request-first"),
        (requests[1], "request-first"),
        (requests[0], "request-second"),
        (requests[0], "request-second"),
        (requests[1], "request-owner"),
    ] {
        request_row(&tx, request)
            .call::<_, bool>(&mut tx, "erp_assign_user", (login.to_owned(),))
            .await
            .expect("assign");
    }
    assert!(todos(&mut tx, requests[1]).await.is_empty());
    // Whoever had a request before and cannot read it any more gets no messages of it either.
    let mut told = Vec::new();
    for request in &requests {
        let mut message = PostRequest::new(Body::Text("Please send a scan.".to_owned()));
        message.subtype = PostSubtype::Comment;
        let posted: Posted = request_row(&tx, *request)
            .call(&mut tx, "message_post", (message,))
            .await
            .expect("message");
        told.push(posted.notified_partner_ids);
    }
    assert_eq!(told, [vec![partners[2]], vec![]]);
    request_row(&tx, requests[1])
        .call::<_, bool>(&mut tx, "erp_assign_user", ("request-first".to_owned(),))
        .await
        .expect("assign");
    let due = |user: UserId, day: &str| vec![(user.get(), day.to_owned())];
    assert_eq!(
        todos(&mut tx, requests[0]).await,
        due(users[2], "2099-12-05")
    );
    assert_eq!(
        todos(&mut tx, requests[1]).await,
        due(users[1], "2099-12-05")
    );
    request_row(&tx, requests[1])
        .call::<_, bool>(&mut tx, "action_cancel", ())
        .await
        .expect("cancel");
    assert!(todos(&mut tx, requests[1]).await.is_empty());
    tx.commit().await.expect("publish the assignments");
    drop(tx);

    let mut tx = installed.begin(SUPERUSER_ID).await.expect("manager");
    let later = Date::from_ymd(2099, 12, 9).expect("date");
    request_row(&tx, requests[0])
        .write(
            &mut tx,
            RawVals::new().set_cell("deadline", Cell::Date(later)),
        )
        .await
        .expect("new deadline");
    assert_eq!(
        todos(&mut tx, requests[0]).await,
        due(users[2], "2099-12-09")
    );
    request_row(&tx, requests[0])
        .write(&mut tx, RawVals::new().set_cell("deadline", Cell::Null))
        .await
        .expect("no deadline");
    let today = tx.env().context_today().expect("today").to_string();
    assert_eq!(todos(&mut tx, requests[0]).await, due(users[2], &today));
    tx.commit().await.expect("publish the deadline");
    drop(tx);

    let mut scope = runtime.begin(users[2]).await.expect("upload scope");
    let mut body: &[u8] = b"tax card";
    let upload = Uploader::new(runtime)
        .stage(&scope.env(), &mut body, StageRequest::named("card.txt"))
        .await
        .expect("stage");
    scope.rollback().await.expect("finish upload");
    drop(scope);
    let mut tx = runtime.begin(users[2]).await.expect("assignee");
    let file = ("card.txt".to_owned(), upload.id.as_str().to_owned());
    request_row(&tx, requests[0])
        .call::<_, erp_sdk::Value>(&mut tx, "erp_submit", file)
        .await
        .expect("submit");
    assert!(todos(&mut tx, requests[0]).await.is_empty());
    tx.commit().await.expect("finish");
}

fn request_row(tx: &Transaction, id: i64) -> Records {
    tx.env()
        .records("documents.request")
        .expect("requests")
        .browse([id])
        .expect("request")
}

/// The open automated to-dos of a file request: assignee and deadline.
async fn todos(tx: &mut Transaction, request: i64) -> Vec<(i64, String)> {
    tx.flush().await.expect("flush");
    tx.query(
        "SELECT user_id, date_deadline::text FROM mail_activity
         WHERE res_model='documents.request' AND res_id=$1 AND active AND automated",
        &[&request],
    )
    .await
    .expect("activities")
    .iter()
    .map(|row| (row.get(0), row.get(1)))
    .collect()
}

/// Accounting reads purchase orders. It may file a copy made from a document of an order, such as
/// the signed one, but neither link another file to that order nor delete one of its files.
async fn check_copy_of_a_readable_order(
    installed: &Orm,
    runtime: &Orm,
    company: i64,
    managers: [i64; 2],
) {
    let mut setup = installed.begin(SUPERUSER_ID).await.expect("setup");
    let named = |label: &str| RawVals::new().set_cell("name", Cell::Str(label.into()));
    let vendor = create_row(&mut setup, "res.partner", named("Vendor")).await;
    let order = create_row(
        &mut setup,
        "purchase.order",
        RawVals::new()
            .set_cell("partner_id", Cell::Id(vendor))
            .set_cell("company_id", Cell::Id(company)),
    )
    .await;
    let folder = create_row(
        &mut setup,
        "documents.folder",
        named("Purchasing").set_cell("company_id", Cell::Id(company)),
    )
    .await;
    let linked = |label: &str| {
        named(label)
            .set_cell("folder_id", Cell::Id(folder))
            .set_cell("source_purchase_order_id", Cell::Id(order))
    };
    let document = create_row(&mut setup, "documents.document", linked("Order.txt")).await;
    setup.commit().await.expect("publish");
    drop(setup);

    let [accountant, buyer] = managers.map(|user| UserId::new(user).expect("manager"));
    let mut scope = runtime.begin(accountant).await.expect("upload scope");
    let mut body: &[u8] = b"order terms";
    let upload = Uploader::new(runtime)
        .stage(&scope.env(), &mut body, StageRequest::named("Order.txt"))
        .await
        .expect("stage");
    scope.rollback().await.expect("finish upload");
    drop(scope);

    let mut tx = runtime.begin(accountant).await.expect("accountant");
    let env = tx.env();
    let source = erp_addon_documents::append_file(
        &mut tx,
        &env,
        document,
        "Order.txt",
        upload.id.as_str(),
        None,
    )
    .await
    .expect("first version");
    let documents = env.records("documents.document").expect("documents");
    let copy: i64 = documents
        .browse([document])
        .expect("document")
        .call(
            &mut tx,
            "_archive_derived_attachment",
            (
                "Order - signed.txt".to_owned(),
                source.file.id,
                source.version_id,
            ),
        )
        .await
        .expect("a copy of a readable document");
    let filed = tx
        .query(
            "SELECT source_purchase_order_id,source_version_id,folder_id
             FROM documents_document WHERE id=$1",
            &[&copy],
        )
        .await
        .expect("filed copy");
    assert_eq!(
        [0, 1, 2].map(|column| filed[0].get::<_, i64>(column)),
        [order, source.version_id, folder]
    );
    let refused = documents
        .create(&mut tx, vec![linked("Another file.txt")])
        .await
        .expect_err("a new link needs write access to the order");
    assert_eq!(refused.kind(), ErrorKind::Access);
    for file in [copy, document] {
        let file = documents.browse([file]).expect("document");
        let kept = tx
            .savepoint(async |tx| file.unlink(tx).await)
            .await
            .expect_err("deleting evidence needs write access to the order");
        assert_eq!(kept.kind(), ErrorKind::Access, "{kept}");
    }
    tx.commit().await.expect("publish the copy");
    drop(tx);

    let mut tx = runtime.begin(buyer).await.expect("buyer");
    let documents = tx.env().records("documents.document").expect("documents");
    for file in [copy, document] {
        documents
            .browse([file])
            .expect("document")
            .unlink(&mut tx)
            .await
            .expect("whoever may change the order deletes its files");
    }
    tx.rollback().await.expect("keep the files");
    drop(tx);

    // Once the version is sent for signing, neither the file nor the copies made from it can go.
    let mut tx = installed
        .begin(SUPERUSER_ID)
        .await
        .expect("signing request");
    let env = tx.env().with_company(company).expect("company");
    let requests = env.records("sign.request").expect("signing requests");
    let request = requests
        .create(&mut tx, vec![named("Order terms")])
        .await
        .expect("signing request")
        .int()
        .expect("id");
    let link = RawVals::new()
        .set_cell("request_id", Cell::Id(request))
        .set_cell("document_id", Cell::Id(document))
        .set_cell("version_id", Cell::Id(source.version_id));
    create_row(&mut tx, "documents.sign.link", link).await;
    let documents = tx.env().records("documents.document").expect("documents");
    for file in [copy, document] {
        let file = documents.browse([file]).expect("document");
        let kept = tx
            .savepoint(async |tx| file.unlink(tx).await)
            .await
            .expect_err("a file of a signing request stays");
        assert!(kept.to_string().contains("signing request"), "{kept}");
    }
    tx.rollback().await.expect("finish");
}

async fn create_row(tx: &mut Transaction, model: &str, values: RawVals) -> i64 {
    tx.env()
        .records(model)
        .expect("model")
        .create(tx, vec![values])
        .await
        .unwrap_or_else(|e| panic!("create {model}: {e}"))
        .int()
        .expect("id")
}

async fn check_restricted_project_documents(
    installed: &Orm,
    runtime: &Orm,
    company: i64,
    reader: i64,
) {
    let mut setup = installed.begin(SUPERUSER_ID).await.expect("setup");
    let named = |label: &str| RawVals::new().set_cell("name", Cell::Str(label.into()));
    let project = create_row(
        &mut setup,
        "project.project",
        named("Restricted")
            .set_cell("company_id", Cell::Id(company))
            .set_cell("privacy_visibility", Cell::Str("followers".into())),
    )
    .await;
    let task = create_row(
        &mut setup,
        "project.task",
        named("Assigned task").set_cell("project_id", Cell::Id(project)),
    )
    .await;
    let folder = create_row(
        &mut setup,
        "documents.folder",
        named("Shared work").set_cell("company_id", Cell::Id(company)),
    )
    .await;
    let mut files = Vec::new();
    for (field, id) in [("source_project_id", project), ("source_task_id", task)] {
        files.push(
            create_row(
                &mut setup,
                "documents.document",
                named("Work document")
                    .set_cell("folder_id", Cell::Id(folder))
                    .set_cell(field, Cell::Id(id)),
            )
            .await,
        );
    }
    let partner: i64 = setup
        .query("SELECT partner_id FROM res_users WHERE id=$1", &[&reader])
        .await
        .expect("user partner")[0]
        .get(0);
    setup.commit().await.expect("publish");
    drop(setup);
    let member = UserId::new(reader).expect("reader");
    // Both documents are in a shared folder. Following a task opens that document only.
    for (pass, readable) in [vec![], vec![files[1]], files.clone()]
        .into_iter()
        .enumerate()
    {
        if let Some((model, id)) = match pass {
            1 => Some(("project.task", task)),
            2 => Some(("project.project", project)),
            _ => None,
        } {
            let mut setup = installed.begin(SUPERUSER_ID).await.expect("add recipient");
            create_row(
                &mut setup,
                "mail.followers",
                RawVals::new()
                    .set_cell("res_model", Cell::Str(model.into()))
                    .set_cell("res_id", Cell::Id(id))
                    .set_cell("partner_id", Cell::Id(partner)),
            )
            .await;
            setup.commit().await.expect("publish follow");
        }
        let mut tx = runtime.begin(member).await.expect("reader request");
        let docs = tx.env().records("documents.document").expect("documents");
        let mut found = docs
            .search(
                &mut tx,
                &Domain::field("id").expect("id").in_(files.clone()),
            )
            .await
            .expect("search")
            .ids();
        found.sort_unstable();
        assert_eq!(found, readable);
        for &file in &files {
            let result = docs
                .browse([file])
                .expect("document")
                .read(&mut tx, &["name"])
                .await;
            if readable.contains(&file) {
                result.expect("read");
            } else {
                assert_eq!(
                    result.expect_err("private document").kind(),
                    ErrorKind::Access
                );
            }
        }
    }
}

async fn check_web_views(tx: &mut Transaction) {
    let env = tx.env();
    let actions = env
        .records("ir.actions.act_window")
        .expect("window actions");
    for name in [
        "document_action",
        "folder_action",
        "tag_action",
        "request_action",
        "rule_action",
    ] {
        let id = xml_id(tx, "documents", name).await;
        let action = actions.browse([id]).expect("explicit action");
        let bundle: Value = action
            .call(
                tx,
                "erp_load_web_action_views",
                (1_u64, None::<ValueMap>, None::<bool>),
            )
            .await
            .unwrap_or_else(|error| panic!("documents.{name}: {error}"));
        assert!(
            matches!(bundle, Value::Json(value) if value.get("action").is_some() && value.get("views").is_some()),
            "documents.{name}"
        );
    }

    for (model, module, view, names) in [
        (
            "documents.version",
            "documents",
            "version_form",
            &[
                "action_download",
                "action_request_signature",
                "erp_release_document",
            ][..],
        ),
        (
            "documents.document",
            "documents",
            "document_form",
            &[
                "version_ids",
                "signing_link_ids",
                "released_version_id",
                "source_sale_order_id",
                "source_purchase_order_id",
                "source_account_move_id",
                "source_employee_id",
                "source_project_id",
                "source_task_id",
            ][..],
        ),
        (
            "sale.order",
            "sale",
            "view_order_form",
            &["managed_document_ids"][..],
        ),
        (
            "purchase.order",
            "purchase",
            "purchase_order_form",
            &["managed_document_ids"][..],
        ),
        (
            "account.move",
            "account",
            "view_invoice_form",
            &["managed_document_ids"][..],
        ),
        (
            "project.project",
            "project",
            "project_project_view_form",
            &["managed_document_ids"][..],
        ),
        (
            "project.task",
            "project",
            "project_task_view_form",
            &["managed_document_ids"][..],
        ),
        (
            "hr.employee",
            "hr",
            "hr_employee_view_form",
            &["managed_document_ids"][..],
        ),
    ] {
        let id = xml_id(tx, module, view).await;
        let request = vec![Value::list([Value::Int(id), Value::str("form")])];
        let lowered: Value = env
            .records(model)
            .expect("form model")
            .call(tx, "get_views", (request, 1_u64, None::<ValueMap>))
            .await
            .unwrap_or_else(|error| panic!("{module}.{view}: {error}"));
        let Value::Json(description) = lowered else {
            panic!("{module}.{view} did not return a JSON view description");
        };
        let layout = description.get("views").expect("form view descriptions");
        for name in names {
            assert!(
                has_wire_name(layout, name, model == "documents.version"),
                "{module}.{view} omits {name}"
            );
        }
    }
}

async fn check_bridges() {
    let db = TestDb::create().await.expect("isolated database");
    let mut index = AddonIndex::new(true);
    let addons = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../addons")
        .canonicalize()
        .expect("addon tree");
    let names = [
        "account",
        "analytic",
        "approvals",
        "base",
        "uom",
        "web",
        "mail",
        "web_gantt",
        "project",
        "hr",
        "sign",
        "documents",
        "documents_approvals",
        "documents_business",
        "documents_hr",
        "documents_mail",
        "documents_sign",
        "product",
        "purchase",
        "reporting",
        "sale",
        "sales_team",
    ];
    // Keep the install and its post-commit identity checks on the same snapshot.
    let snapshot_dir = tempfile::tempdir().expect("temporary addon directory");
    let root = snapshot_dir.path().canonicalize().expect("snapshot path");
    let mut identities = std::collections::BTreeMap::new();
    for name in names.into_iter().chain(
        VIEW_MODULES
            .into_iter()
            .filter(|name| !names.contains(name)),
    ) {
        let snapshot =
            erp_modules::artifact_identity::ArtifactSnapshot::capture(name, &addons.join(name))
                .expect("capture addon");
        let target = root.join(name);
        for (relative, bytes) in snapshot.files() {
            let file = target.join(relative);
            std::fs::create_dir_all(file.parent().expect("file parent"))
                .expect("snapshot directory");
            std::fs::write(file, bytes).expect("snapshot file");
        }
        index.add_dev_path(target);
        if names.contains(&name) {
            identities.insert(
                ModuleName::new(name).expect("module name"),
                snapshot.digest().to_owned(),
            );
        }
    }
    let system = ModuleSystem::builder(db.pool().clone(), index)
        .native_artifact_identities(identities)
        .require_sql_objects([&erp_addon_account::reconcile::history_guard::MANIFEST])
        .require_sql_uninstall_guards([&erp_addon_account::reconcile::history_guard::UNINSTALL])
        .view_types(erp_addon_web::view_type_contributions())
        .view_types(erp_addon_web_gantt::view_type_contributions())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .code([
            &erp_addon_account::ADDON,
            &erp_addon_analytic::ADDON,
            &erp_addon_approvals::ADDON,
            &erp_addon_base::ADDON,
            &erp_addon_uom::ADDON,
            &erp_addon_web::ADDON,
            &erp_addon_mail::ADDON,
            &erp_addon_web_gantt::ADDON,
            &erp_addon_project::ADDON,
            &erp_addon_hr::ADDON,
            &erp_addon_sign::ADDON,
            &erp_addon_documents::ADDON,
            &erp_addon_documents_approvals::ADDON,
            &erp_addon_documents_business::ADDON,
            &erp_addon_documents_hr::ADDON,
            &erp_addon_documents_mail::ADDON,
            &erp_addon_documents_sign::ADDON,
            &erp_addon_product::ADDON,
            &erp_addon_purchase::ADDON,
            &erp_addon_reporting::ADDON,
            &erp_addon_sale::ADDON,
            &erp_addon_sales_team::ADDON,
        ])
        .build()
        .expect("test module system");
    let initialized = Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true)))
        .await
        .expect("base");
    let installer = initialized.orm.env(SUPERUSER_ID, Context::new());
    let names = VIEW_MODULES.map(|n| ModuleName::new(n).expect("valid module name"));
    let installed = Box::pin(system.button_immediate_install(&installer, &names))
        .await
        .expect("Documents extensions");
    assert!(installed.post_commit.is_clean());
    assert!(
        installed.data_notices.is_empty(),
        "{:?}",
        installed.data_notices
    );
    check_installed_views(&db, &installed.orm).await;
    let mut tx = installed
        .orm
        .begin(SUPERUSER_ID)
        .await
        .expect("transaction");
    let company: i64 = tx
        .query("SELECT id FROM res_company ORDER BY id LIMIT 1", &[])
        .await
        .expect("company")[0]
        .get(0);
    let make = |name: &str| {
        RawVals::new()
            .set_cell("name", Cell::Str(name.into()))
            .set_cell("company_id", Cell::Id(company))
    };
    let folders = tx.env().records("documents.folder").expect("folders");
    let folder = folders
        .create(&mut tx, vec![make("Shared")])
        .await
        .expect("shared folder")
        .ensure_one()
        .expect("one")
        .int()
        .expect("id");
    let projects = tx.env().records("project.project").expect("projects");
    let project = projects
        .create(&mut tx, vec![make("Client implementation")])
        .await
        .expect("project")
        .ensure_one()
        .expect("one")
        .int()
        .expect("id");
    let documents = tx.env().records("documents.document").expect("documents");
    let file = documents
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Brief".into()))
                    .set_cell("folder_id", Cell::Id(folder))
                    .set_cell("source_project_id", Cell::Id(project)),
            ],
        )
        .await
        .expect("business file");
    assert!(
        file.write(
            &mut tx,
            RawVals::new().set_cell("source_project_id", Cell::Null)
        )
        .await
        .is_err()
    );
    let employee = tx
        .env()
        .records("hr.employee")
        .expect("employees")
        .create(&mut tx, vec![make("Employee")])
        .await
        .expect("employee")
        .ensure_one()
        .expect("one")
        .int()
        .expect("id");
    assert!(
        file.write(
            &mut tx,
            RawVals::new().set_cell("source_employee_id", Cell::Id(employee))
        )
        .await
        .is_err(),
        "employee records require confidential folders"
    );
    let document = installed
        .orm
        .registry()
        .model("documents.document")
        .expect("document registry");
    for field in [
        "source_employee_id",
        "source_project_id",
        "source_task_id",
        "signing_link_ids",
    ] {
        assert!(document.field(field).is_some(), "{field}");
    }
    tx.rollback().await.expect("finish");
    drop(tx);
    drop(installed);
    drop(initialized);
    drop(system);
    db.cleanup().await.expect("cleanup isolated database");
}
