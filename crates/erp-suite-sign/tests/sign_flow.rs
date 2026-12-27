// SPDX-License-Identifier: MIT OR Apache-2.0
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration fixtures and assertions"
)]

#[path = "support/office.rs"]
mod office;
#[path = "support/relation_views.rs"]
mod relation_views;

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use erp_addon_base::attachments::{StageRequest, Uploader};
use erp_addon_mail::outgoing::{Delivery, Envelope, PreparedSender, Transport, TransportService};
use erp_addon_sign::recipient::{PublicAction, PublicReply, execute};
use erp_addon_sign::{FieldKind, Mark, Placement, RecipientInput, SealedPdf, Sealer, SignRuntime};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{
    BeginOptions, Command, Context, GenerationAttachment, Orm, SUPERUSER_ID, UserId,
    jobs::JobRunner,
};
use erp_sdk::blob::{AttachmentLimits, AttachmentRuntime, MemoryStore};
use erp_sdk::{BoxFuture, Cell, Error, RawVals, RecId, Result, Transaction, attachments};
use erp_testkit::TestDb;
use hmac::{Hmac, KeyInit, Mac};
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::{
    collections::BTreeMap,
    path::Path,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

#[test]
fn install_and_recipient_authorization() {
    run_scenario(false);
}

#[test]
fn signing_archives_outputs_with_original_documents_provenance() {
    run_scenario(true);
}

fn run_scenario(bridge: bool) {
    std::thread::Builder::new().stack_size(32*1024*1024).spawn(move || {
        tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap().block_on(async {
            let db = TestDb::create().await.unwrap();
            let mut index = AddonIndex::new(true);
            let addons = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons").canonicalize().unwrap();
            let mut names = vec!["base","web","mail","sign"];
            let mut code = vec![&erp_addon_base::ADDON,&erp_addon_web::ADDON,&erp_addon_mail::ADDON,&erp_addon_sign::ADDON];
            if bridge {
                names.extend(["documents", "documents_sign"]);
                code.extend([&erp_addon_documents::ADDON,&erp_addon_documents_sign::ADDON]);
            }
            let fixtures = tempfile::tempdir().unwrap();
            let fixtures_path = fixtures.path().canonicalize().unwrap();
            let mut identities = BTreeMap::new();
            for name in names {
                let snapshot = erp_modules::artifact_identity::ArtifactSnapshot::capture(name,&addons.join(name)).unwrap();
                let frozen = fixtures_path.join(name);
                for (file,bytes) in snapshot.files() {
                    let output = frozen.join(file);
                    std::fs::create_dir_all(output.parent().unwrap()).unwrap();
                    std::fs::write(output,bytes.as_slice()).unwrap();
                }
                identities.insert(ModuleName::new(name).unwrap(),snapshot.digest().to_owned());
                index.add_dev_path(frozen);
            }
            let system = ModuleSystem::builder(db.pool().clone(), index)
                .native_artifact_identities(identities)
                .view_types(erp_addon_web::view_type_contributions())
                .require_core_tables(erp_security::auth::core_tables())
                .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
                .code(code)
                .build().unwrap();
            let init = Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true))).await.unwrap();
            let env = init.orm.env(SUPERUSER_ID,Context::new());
            let module = ModuleName::new(if bridge { "documents_sign" } else { "sign" }).unwrap();
            let outcome = Box::pin(system.button_immediate_install(&env,&[module])).await.unwrap();
            assert!(outcome.post_commit.is_clean());

            let client = db.client().await.unwrap();
            let baseline = client.query_one("SELECT id::bigint,currency_id::bigint FROM res_company ORDER BY id LIMIT 1",&[]).await.unwrap();
            let home: i64 = baseline.get(0);
            let currency: i64 = baseline.get(1);
            let (group_module,group_name) = if bridge { ("documents","group_documents_manager") } else { ("base","group_user") };
            let group: i64 = client.query_one("SELECT res_id::bigint FROM ir_model_data WHERE module=$1 AND name=$2",&[&group_module,&group_name]).await.unwrap().get(0);
            let mut bootstrap = erp_testkit::begin_audited_fixture(&outcome.orm, SUPERUSER_ID).await.unwrap();
            let company = bootstrap.env().records("res.company").unwrap().create(&mut bootstrap,vec![
                RawVals::new().set_cell("name",Cell::Str("Selected Sign Company".into())).set_cell("currency_id",Cell::Id(currency)),
            ]).await.unwrap().ensure_one().unwrap().int().unwrap();
            let system_group:i64=client.query_one("SELECT res_id::bigint FROM ir_model_data WHERE module='base' AND name='group_system'",&[]).await.unwrap().get(0);
            let person = |name: &str, companies: &[i64], group: i64| {
                let companies = companies.iter().map(|id| RecId::from_real(*id).unwrap()).collect();
                let login = name.to_lowercase().replace(' ',".");
                RawVals::new().set_cell("name",Cell::Str(name.into()))
                    .set_cell("email",Cell::Str(format!("{login}@example.invalid").into()))
                    .set_cell("login",Cell::Str(login.into()))
                    .set_cell("company_id",Cell::Id(home))
                    .set_commands("company_ids",[Command::Set(companies)])
                    .set_commands("group_ids",[Command::Set(vec![RecId::from_real(group).unwrap()])])
            };
            let people = bootstrap.env().records("res.users").unwrap().create(&mut bootstrap,vec![
                person("Signing Administrator",&[home,company],system_group),
                person("Signing Staff",&[home,company],group),
                person("Signing Clerk",&[home,company],group),
                person("Home Clerk",&[home],group),
            ]).await.unwrap().ids();
            let [admin, sender, clerk, outsider] = people[..].try_into().unwrap();
            bootstrap.commit().await.unwrap();
            drop(bootstrap);

            let outside = Arc::new(Outside::default());
            let signer = Arc::new(SignRuntime::new("https://example.invalid".to_owned(),KEY,Arc::new(FixtureSealer { company, outside: Arc::clone(&outside) })).unwrap());
            let registry = Arc::clone(outcome.orm.registry());
            let policy = erp_security::source::PolicySource::build(Arc::clone(&registry),db.pool().clone()).await.unwrap();
            let store = Arc::new(AttachmentRuntime::single("main",Arc::new(MemoryStore::new()),AttachmentLimits::default()));
            let transport = Arc::new(TransportService(Arc::new(FakeRelay {
                company,outside:Arc::clone(&outside),
            })));
            let published = outcome.orm.env(SUPERUSER_ID, Context::new())
                .generation_attachment::<erp_sdk::views::PublishedViewTypes>().unwrap();
            let orm = Orm::builder(Arc::clone(&registry),db.pool().clone())
                .policy(Arc::new(policy) as Arc<dyn erp_orm::PolicyProvider>)
                .resolver(erp_security::resolver::Resolver::for_registry(&registry).unwrap())
                .impls(erp_modules::base_models::IMPLS.iter().copied())
                .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
                .require_core_tables(erp_security::auth::core_tables())
                .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
                .generation_attachment(GenerationAttachment::new(Arc::clone(&registry),Arc::clone(&store)))
                .require_job_kinds(erp_addon_sign::job_kinds())
                .unlink_hook(erp_addon_base::attachments::UNLINK_HOOK).build().unwrap();
            let orm = orm.rebuild(Arc::clone(&registry))
                .generation_attachment(GenerationAttachment::new(Arc::clone(&registry), published))
                .generation_attachment(GenerationAttachment::new(Arc::clone(&registry),store))
                .generation_attachment(GenerationAttachment::new(Arc::clone(&registry),signer))
                .generation_attachment(GenerationAttachment::new(Arc::clone(&registry),transport))
                .generation_attachment(GenerationAttachment::new(
                    Arc::clone(&registry),Arc::new(Uploader::new(&orm)))).build().unwrap();
            if !bridge {
                let request: i64 = client.query_one("INSERT INTO sign_request (name, company_id, sender_id, state, validity_days, expires_epoch)
                    VALUES ('Contract',$1,$2,'sent',14,extract(epoch from clock_timestamp())::bigint+3600) RETURNING id::bigint",&[&company,&sender]).await.unwrap().get(0);
                let recipient: i64 = client.query_one("INSERT INTO sign_recipient (name,email,role,sequence,state,request_id,company_id,
                    invitation_nonce,challenge_nonce,challenge_expires,challenge_attempts,challenge_count)
                    VALUES ('Recipient','recipient@example.invalid','first',1,'invited',$1,$2,'invite-fixture',
                            'challenge-fixture',extract(epoch from clock_timestamp())::bigint+600,0,1) RETURNING id::bigint",&[&request,&company])
                    .await.unwrap().get(0);
                let invite = format!("{recipient}.{}",URL_SAFE_NO_PAD.encode(mac(b"invite",recipient,"invite-fixture")));
                let code = format!("{:06}",u64::from_be_bytes(mac(b"otp",recipient,"challenge-fixture")[..8].try_into().unwrap())%1_000_000);
                let other_code = if code == "123456" { "654321" } else { "123456" };

                let begin = BeginOptions::caller(UserId::new(sender).unwrap()).unwrap().context(Context::from_pairs([(
                    "allowed_company_ids", erp_sdk::Value::list([erp_sdk::Value::Int(company)]),
                )]));
                let mut tx = orm.begin_opts(begin).await.unwrap();
                assert_eq!(Box::pin(erp_addon_sign::recipient::issuer(&mut tx,&invite,&PublicAction::Preview)).await.unwrap(),(sender,company));
                let records = tx.env().records("sign.request").unwrap();
                let frozen = records.browse([request]).unwrap();
                assert!(frozen.write(&mut tx,RawVals::new().set_cell("name",Cell::Str("Changed".into()))).await.is_err());
                tx.rollback().await.unwrap();

                let preview = json(Box::pin(execute(&mut tx,&invite,PublicAction::Preview)).await.unwrap());
                assert_eq!(preview,serde_json::json!({"status":"verification_required"}));
                assert!(Box::pin(execute(&mut tx,&invite,PublicAction::Detail)).await.is_err());
                tx.rollback().await.unwrap();
                let wrong = json(Box::pin(execute(&mut tx,&invite,PublicAction::VerifyCode{code:other_code.into()})).await.unwrap());
                assert_eq!(wrong["status"],"invalid_code");
                tx.commit().await.unwrap();

                let accepted = json(Box::pin(execute(&mut tx,&invite,PublicAction::VerifyCode{code:code.clone()})).await.unwrap());
                assert_eq!(accepted["status"],"verified");
                let session = accepted["session"].as_str().unwrap();
                tx.commit().await.unwrap();
                let refused = json(Box::pin(execute(&mut tx,&invite,PublicAction::VerifyCode{code})).await.unwrap());
                assert_eq!(refused["status"],"code_expired");
                let detail = json(Box::pin(execute(&mut tx,session,PublicAction::Detail)).await.unwrap());
                assert_eq!(detail["recipient"],"Recipient");
                assert_eq!(detail["request"],"Contract");
                assert!(Box::pin(execute(&mut tx,session,PublicAction::Source{document_id:55555})).await.is_err());
                tx.rollback().await.unwrap();

                let decline = json(Box::pin(execute(&mut tx,session,PublicAction::Decline{reason:"Terms need correcting".into()})).await.unwrap());
                assert_eq!(decline["status"],"declined");
                tx.commit().await.unwrap();
                assert!(Box::pin(execute(&mut tx,session,PublicAction::Detail)).await.is_err());
                tx.rollback().await.unwrap();
                drop(tx);
                while job_runner(&orm).tick().await.unwrap().claimed > 0 {}
                let told = std::mem::take(&mut *outside.mailbox.lock().unwrap());
                assert_eq!(told.len(),1);
                assert_eq!(told[0].recipient,"signing.staff@example.invalid");
                assert_eq!(told[0].subject,"Your signing request was declined");
                assert_eq!(told[0].body,"Recipient declined to sign \"Contract\".\n\nReason: Terms need correcting");
                Box::pin(quick_upload(&orm, company, sender, home)).await;
            }
            Box::pin(delivery_and_completion(&orm,company,sender,home,&outside.mailbox,bridge)).await;
            let office = office::Office { db: &db, orm: &orm, outside: &outside, runner: job_runner(&orm), company, home, sender, admin, clerk, outsider };
            if !bridge {
                Box::pin(office::refusals_come_before_the_last_signature(&office)).await;
                Box::pin(office::mail_leaves_for_the_second_company(&office)).await;
                Box::pin(office::sealing_ends_or_goes_on(&office)).await;
                Box::pin(office::a_busy_mail_server_is_asked_less_often(&office)).await;
                Box::pin(office::a_wrong_pdf_leaves_a_draft_and_a_template(&office)).await;
                Box::pin(office::a_request_starts_again_as_a_copy(&office)).await;
                Box::pin(office::a_colleague_takes_a_request_over(&office)).await;
            } else {
                Box::pin(office::filing_waits_for_its_folder(&office)).await;
            }
            drop(office);
            drop(orm);
            drop(outcome);
            drop(init);
            drop(client);
            drop(system);
            db.cleanup().await.unwrap();
        });
    }).unwrap().join().unwrap();
}

const KEY: [u8; 32] = [29; 32];

fn mac(scope: &[u8], id: i64, nonce: &str) -> [u8; 32] {
    let mut mac = Hmac::<Sha256>::new_from_slice(&KEY).unwrap();
    mac.update(b"ERPForAll.Sign.v1\0");
    mac.update(scope);
    mac.update(&id.to_be_bytes());
    mac.update(nonce.as_bytes());
    mac.finalize().into_bytes().into()
}

fn json(reply: PublicReply) -> Value {
    match reply {
        PublicReply::Json(value) => value,
        PublicReply::Pdf { .. } => panic!("expected JSON"),
    }
}

const ORIGINAL_PDF: &[u8] = b"%PDF-1.7\nsource fixture\n%%EOF";
const REFUSED_PDF: &[u8] = b"%PDF-1.7\ncommented fixture\n%%EOF";
/// Like PDF/A: it can be sealed, but nothing may be written into it.
const ARCHIVE_PDF: &[u8] = b"%PDF-1.7\narchive fixture\n%%EOF";
const SEALED_PDF: &[u8] = b"%PDF-1.7\nsealed fixture\n%%EOF";
const CERTIFICATE: &str = "b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5b5";

/// What reached the services outside the database.
#[derive(Default)]
struct Outside {
    mailbox: Mutex<Vec<Envelope>>,
    /// What sealing answers instead of a sealed PDF.
    seal_failure: Mutex<Option<fn() -> Error>>,
    seals: AtomicUsize,
    /// The mail server asks to try again later.
    busy: AtomicBool,
    mails: AtomicUsize,
}

struct FixtureSealer {
    company: i64,
    outside: Arc<Outside>,
}

/// The fixture fields take 64 characters.
fn fits<'t>(mut texts: impl Iterator<Item = &'t String>) -> Result<()> {
    if texts.any(|text| text.len() > 64) {
        return Err(Error::validation("The text of a field does not fit."));
    }
    Ok(())
}

fn texts(marks: &[Mark]) -> impl Iterator<Item = &String> {
    marks
        .iter()
        .filter(|mark| mark.placement.kind == FieldKind::Text)
        .map(|mark| &mark.value)
}

impl Sealer for FixtureSealer {
    fn profile(&self, company: i64) -> Result<String> {
        assert_eq!(company, self.company);
        Ok("test_profile".to_owned())
    }

    fn validate<'a>(
        &'a self,
        pdf: Vec<u8>,
        fields: Vec<Placement>,
        marks: Vec<Mark>,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            if pdf == REFUSED_PDF {
                return Err(Error::validation("This PDF has comments."));
            }
            if pdf == ARCHIVE_PDF {
                return if fields.is_empty() && marks.is_empty() {
                    Ok(())
                } else {
                    Err(Error::validation("This PDF is an archive file."))
                };
            }
            assert_eq!(pdf, ORIGINAL_PDF);
            fits(fields.iter().flat_map(|field| &field.options))?;
            fits(texts(&marks))
        })
    }

    fn seal<'a>(
        &'a self,
        company: i64,
        profile: &'a str,
        pdf: Vec<u8>,
        marks: Vec<Mark>,
    ) -> BoxFuture<'a, Result<SealedPdf>> {
        Box::pin(async move {
            assert_eq!(company, self.company);
            assert_eq!(profile, "test_profile");
            self.outside.seals.fetch_add(1, Ordering::Relaxed);
            if let Some(failure) = *self.outside.seal_failure.lock().unwrap() {
                return Err(failure());
            }
            if pdf == ARCHIVE_PDF {
                assert!(marks.is_empty());
            } else {
                assert_eq!(pdf, ORIGINAL_PDF);
                assert_eq!(marks[0].placement.kind, FieldKind::Signature);
                assert!(marks[0].value.starts_with("data:image/png;base64,"));
            }
            fits(texts(&marks))?;
            Ok(SealedPdf {
                bytes: SEALED_PDF.to_vec(),
                certificate_sha256: CERTIFICATE.to_owned(),
            })
        })
    }
}

struct FakeRelay {
    company: i64,
    outside: Arc<Outside>,
}

impl Transport for FakeRelay {
    fn prepare<'a>(
        &'a self,
        tx: &'a mut Transaction,
        company: i64,
    ) -> BoxFuture<'a, Result<Box<dyn PreparedSender>>> {
        Box::pin(async move {
            assert_eq!(company, self.company);
            assert_eq!(tx.env().company_id()?, Some(company));
            Ok(Box::new(Spool(Arc::clone(&self.outside))) as Box<dyn PreparedSender>)
        })
    }
}

struct Spool(Arc<Outside>);

impl PreparedSender for Spool {
    fn send(self: Box<Self>, email: Envelope) -> BoxFuture<'static, Delivery> {
        Box::pin(async move {
            self.0.mails.fetch_add(1, Ordering::Relaxed);
            if self.0.busy.load(Ordering::Relaxed) {
                return Delivery::Temporary("too many logins");
            }
            self.0.mailbox.lock().unwrap().push(email);
            Delivery::Accepted
        })
    }
}

fn caller(sender: i64, company: i64) -> BeginOptions {
    BeginOptions::caller(UserId::new(sender).unwrap())
        .unwrap()
        .context(Context::from_pairs([(
            "allowed_company_ids",
            erp_sdk::Value::list([erp_sdk::Value::Int(company)]),
        )]))
}

fn image() -> String {
    let mut bytes = Vec::new();
    let mut encoder = png::Encoder::new(&mut bytes, 1, 1);
    encoder.set_color(png::ColorType::Rgba);
    let mut writer = encoder.write_header().unwrap();
    writer.write_image_data(&[0, 0, 0, 255]).unwrap();
    writer.finish().unwrap();
    format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(bytes)
    )
}

async fn quick_upload(orm: &Orm, company: i64, sender: i64, home: i64) {
    let invalid = stage_pdf(orm, company, sender, b"not a PDF").await;
    let valid = stage_pdf(orm, company, sender, ORIGINAL_PDF).await;
    let mut tx = orm.begin_opts(caller(sender, company)).await.unwrap();
    let requests = tx.env().records("sign.request").unwrap();
    let before = upload_counts(&mut tx).await;
    assert!(
        requests
            .call::<(String, String), erp_sdk::Value>(
                &mut tx,
                "erp_create_from_upload",
                ("Draft.pdf".into(), invalid),
            )
            .await
            .is_err()
    );
    // A caller that handles the RPC error can still use this transaction. Neither business rows
    // nor attachment metadata may survive this failed attempt.
    assert_eq!(upload_counts(&mut tx).await, before);

    let action: erp_sdk::Value = requests
        .call(
            &mut tx,
            "erp_create_from_upload",
            ("Board resolution.PDF".to_owned(), valid.clone()),
        )
        .await
        .unwrap();
    let erp_sdk::Value::Json(action) = action else {
        panic!("expected editor action")
    };
    assert_eq!(action["tag"], "sign.editor");
    let id = action["params"]["request"].as_i64().unwrap();
    let row = tx
        .query(
            "SELECT r.name,r.sender_id,r.company_id,r.state,d.name,d.source_attachment_id
         FROM sign_request r JOIN sign_document d ON d.request_id=r.id WHERE r.id=$1",
            &[&id],
        )
        .await
        .unwrap();
    assert_eq!(row.len(), 1);
    assert_eq!(row[0].get::<_, String>(0), "Board resolution");
    assert_eq!(row[0].get::<_, i64>(1), sender);
    assert_eq!(row[0].get::<_, i64>(2), company);
    assert_eq!(row[0].get::<_, String>(3), "draft");
    assert_eq!(row[0].get::<_, String>(4), "Board resolution.PDF");
    let attachment: i64 = row[0].get(5);
    assert_eq!(
        attachments::read(&mut tx, attachment, 1024).await.unwrap(),
        ORIGINAL_PDF
    );
    assert_eq!(upload_counts(&mut tx).await, before.map(|count| count + 1));
    tx.commit().await.unwrap();
    drop(tx);
    Uploader::flush_outcomes().await;

    let mut tx = orm.begin_opts(caller(sender, company)).await.unwrap();
    let user_model = tx.env().records("res.users").unwrap();
    let normalized: erp_sdk::Value = user_model
        .call(
            &mut tx,
            "erp_normalize_action_result",
            (1_u64, erp_sdk::Value::Json(Arc::clone(&action))),
        )
        .await
        .unwrap();
    let erp_sdk::Value::Json(normalized) = normalized else {
        panic!("expected normalized editor action")
    };
    assert_eq!(normalized["result"]["tag"], "sign.editor");
    assert_eq!(normalized["result"]["params"]["request"], id);

    let requests = tx.env().records("sign.request").unwrap();
    assert!(
        requests
            .call::<(String, String), erp_sdk::Value>(
                &mut tx,
                "erp_create_from_upload",
                ("Board resolution.PDF".into(), valid),
            )
            .await
            .is_err()
    );
    assert_eq!(upload_counts(&mut tx).await, before.map(|count| count + 1));
    tx.rollback().await.unwrap();
    drop(tx);

    let mut outside_company = orm.begin_opts(caller(sender, home)).await.unwrap();
    let user_model = outside_company.env().records("res.users").unwrap();
    assert!(
        user_model
            .call::<(u64, erp_sdk::Value), erp_sdk::Value>(
                &mut outside_company,
                "erp_normalize_action_result",
                (1, erp_sdk::Value::Json(action)),
            )
            .await
            .is_err()
    );
    outside_company.rollback().await.unwrap();
}

async fn upload_counts(tx: &mut Transaction) -> [i64; 3] {
    let rows = tx
        .query(
            "SELECT (SELECT count(*) FROM sign_request), (SELECT count(*) FROM sign_document),
                (SELECT count(*) FROM ir_attachment)",
            &[],
        )
        .await
        .unwrap();
    [rows[0].get(0), rows[0].get(1), rows[0].get(2)]
}

fn job_runner(orm: &Orm) -> JobRunner {
    JobRunner::builder(
        orm.clone(),
        erp_security::jobs::SecurityJobPrincipalResolver,
    )
    .only_caller_kinds(&[
        "sign.deliver".into(),
        "sign.expire".into(),
        "sign.finalize".into(),
    ])
    .unwrap()
    .build()
    .unwrap()
}

async fn delivery_and_completion(
    orm: &Orm,
    company: i64,
    sender: i64,
    home: i64,
    mailbox: &Mutex<Vec<Envelope>>,
    bridge: bool,
) {
    let runner = job_runner(orm);
    let upload = stage_pdf(orm, company, sender, ORIGINAL_PDF).await;
    let mut tx = orm.begin_opts(caller(sender, company)).await.unwrap();
    let (request, document, source) = if bridge {
        prepare_bridge_request(&mut tx, &upload, "Legal Archive", company, home).await
    } else {
        let draft = tx
            .env()
            .records("sign.request")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Signed contract".into()))],
            )
            .await
            .unwrap();
        let request = draft.int().unwrap();
        let document = draft
            .call::<(String, String), i64>(
                &mut tx,
                "erp_add_document",
                ("contract.pdf".to_owned(), upload),
            )
            .await
            .unwrap();
        (request, document, None)
    };
    let draft = tx
        .env()
        .records("sign.request")
        .unwrap()
        .browse([request])
        .unwrap();
    draft
        .call::<(i64, Vec<Placement>), ()>(
            &mut tx,
            "erp_set_fields",
            (
                document,
                vec![Placement {
                    key: "signature".into(),
                    role: "customer".into(),
                    page: 1,
                    x: 0.1,
                    y: 0.3,
                    width: 0.5,
                    height: 0.2,
                    kind: FieldKind::Signature,
                    required: true,
                    options: vec![],
                }],
            ),
        )
        .await
        .unwrap();
    draft
        .call::<(Vec<RecipientInput>,), ()>(
            &mut tx,
            "erp_set_recipients",
            (vec![RecipientInput {
                name: "A Customer".into(),
                email: "customer@example.invalid".into(),
                role: "customer".into(),
                sequence: 1,
            }],),
        )
        .await
        .unwrap();
    draft
        .call::<(), ()>(&mut tx, "action_send", ())
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    Uploader::flush_outcomes().await;
    let newer = if let Some(source) = &source {
        Some(revise_source(orm, company, sender, source).await)
    } else {
        None
    };
    assert_eq!(runner.tick().await.unwrap().claimed, 1);
    let invite = {
        let mails = mailbox.lock().unwrap();
        assert_eq!(mails.len(), 1);
        assert_eq!(mails[0].recipient, "customer@example.invalid");
        mails[0].body.rsplit_once('#').unwrap().1.trim().to_owned()
    };

    let mut tx = orm.begin_opts(caller(sender, company)).await.unwrap();
    let status = json(
        Box::pin(execute(&mut tx, &invite, PublicAction::RequestCode))
            .await
            .unwrap(),
    );
    assert_eq!(status["status"], "code_requested");
    tx.commit().await.unwrap();
    drop(tx);
    assert_eq!(runner.tick().await.unwrap().claimed, 1);
    let code = {
        let mails = mailbox.lock().unwrap();
        assert_eq!(mails.len(), 2);
        assert_eq!(mails[1].recipient, "customer@example.invalid");
        mails[1]
            .body
            .split_ascii_whitespace()
            .find_map(|word| {
                let value = word.trim_end_matches('.');
                (value.len() == 6 && value.bytes().all(|byte| byte.is_ascii_digit()))
                    .then(|| value.to_owned())
            })
            .unwrap()
    };

    let mut tx = orm.begin_opts(caller(sender, company)).await.unwrap();
    let accepted = json(
        Box::pin(execute(&mut tx, &invite, PublicAction::VerifyCode { code }))
            .await
            .unwrap(),
    );
    let session = accepted["session"].as_str().unwrap().to_owned();
    tx.commit().await.unwrap();
    let detail = json(
        Box::pin(execute(&mut tx, &session, PublicAction::Detail))
            .await
            .unwrap(),
    );
    assert_eq!(detail["status"], "ready");
    assert_eq!(detail["documents"][0]["id"], document);
    assert!(
        matches!(Box::pin(execute(&mut tx,&session,PublicAction::Source{document_id:document})).await.unwrap(),PublicReply::Pdf{bytes,..} if bytes==ORIGINAL_PDF)
    );
    let response = Box::pin(execute(
        &mut tx,
        &session,
        PublicAction::Submit {
            consent: true,
            values: BTreeMap::from([("signature".to_owned(), image())]),
        },
    ))
    .await
    .unwrap();
    assert_eq!(json(response)["status"], "signed");
    tx.commit().await.unwrap();
    drop(tx);

    assert_eq!(runner.tick().await.unwrap().claimed, 1);
    while runner.tick().await.unwrap().claimed > 0 {}
    let mut told = mailbox.lock().unwrap()[2..]
        .iter()
        .map(|mail| (mail.recipient.clone(), mail.subject.clone()))
        .collect::<Vec<_>>();
    told.sort();
    assert_eq!(
        told,
        [
            (
                "customer@example.invalid".into(),
                "Your signed documents are ready".into()
            ),
            (
                "signing.staff@example.invalid".into(),
                "Your signing request is completed".into()
            )
        ]
    );
    let mut tx = orm.begin_opts(caller(sender, company)).await.unwrap();
    let displayed = json(
        Box::pin(execute(&mut tx, &session, PublicAction::Detail))
            .await
            .unwrap(),
    );
    assert_eq!(displayed["status"], "completed");
    assert!(
        matches!(Box::pin(execute(&mut tx,&session,PublicAction::Download{document_id:document})).await.unwrap(),PublicReply::Pdf{bytes,..} if bytes==SEALED_PDF)
    );
    relation_views::check_request(&mut tx, request, document).await;
    relation_views::check_template(&mut tx, company).await;
    if let (Some(source), Some(newer)) = (&source, newer) {
        relation_views::check_document_link(&mut tx, source.document, source.version, request)
            .await;
        verify_archive(&mut tx, company, request, source, newer).await;
    }
    let evidence: i64 = tx
        .query(
            "SELECT evidence_attachment_id FROM sign_request WHERE id=$1",
            &[&request],
        )
        .await
        .unwrap()[0]
        .get(0);
    let bytes = attachments::read(&mut tx, evidence, 64 * 1024)
        .await
        .unwrap();
    let evidence: Value = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(evidence["company"], company);
    assert_eq!(
        evidence["documents"][0]["source_sha256"],
        hex::encode(Sha256::digest(ORIGINAL_PDF))
    );
    assert_eq!(
        evidence["documents"][0]["sealed_sha256"],
        hex::encode(Sha256::digest(SEALED_PDF))
    );
    assert_eq!(evidence["documents"][0]["certificate_sha256"], CERTIFICATE);
    assert!(
        evidence["events"]
            .as_array()
            .unwrap()
            .iter()
            .any(|event| event["event"] == "signed")
    );
    tx.commit().await.unwrap();
    Uploader::flush_outcomes().await;
}

struct Source {
    folder: i64,
    document: i64,
    version: i64,
    attachment: i64,
}

async fn stage_pdf(orm: &Orm, company: i64, sender: i64, mut bytes: &[u8]) -> String {
    let mut scope = orm.begin_opts(caller(sender, company)).await.unwrap();
    let upload = Uploader::new(orm)
        .stage(
            &scope.env(),
            &mut bytes,
            StageRequest::named("contract.pdf"),
        )
        .await
        .unwrap();
    scope.rollback().await.unwrap();
    upload.id.as_str().to_owned()
}

async fn prepare_bridge_request(
    tx: &mut Transaction,
    upload: &str,
    folder: &str,
    company: i64,
    home: i64,
) -> (i64, i64, Option<Source>) {
    let env = tx.env();
    let folder = env
        .records("documents.folder")
        .unwrap()
        .create(
            tx,
            vec![RawVals::new().set_cell("name", Cell::Str(folder.into()))],
        )
        .await
        .unwrap()
        .int()
        .unwrap();
    let receipt = erp_addon_documents::create_file(tx, &env, folder, "contract.pdf", upload)
        .await
        .unwrap();
    // The user has another company selected first. The company of the document signs.
    let action = env
        .with_company(home)
        .unwrap()
        .records("documents.version")
        .unwrap()
        .browse([receipt.version_id])
        .unwrap()
        .call::<(), erp_sdk::Value>(tx, "action_request_signature", ())
        .await
        .unwrap();
    let erp_sdk::Value::Json(action) = action else {
        panic!("expected the new Sign request action");
    };
    let request = action["res_id"].as_i64().unwrap();
    let owner = tx
        .query(
            "SELECT company_id FROM sign_request WHERE id=$1",
            &[&request],
        )
        .await
        .unwrap();
    assert_eq!(owner[0].get::<_, i64>(0), company);
    let sign_document = tx
        .query(
            "SELECT id,source_attachment_id,source_sha256 FROM sign_document WHERE request_id=$1",
            &[&request],
        )
        .await
        .unwrap();
    assert_eq!(sign_document.len(), 1);
    let id: i64 = sign_document[0].get(0);
    let snapshot: i64 = sign_document[0].get(1);
    let hash: String = sign_document[0].get(2);
    assert_ne!(snapshot, receipt.file.id);
    assert_eq!(hash, receipt.file.sha256);
    (
        request,
        id,
        Some(Source {
            folder,
            document: receipt.document_id,
            version: receipt.version_id,
            attachment: receipt.file.id,
        }),
    )
}

async fn revise_source(orm: &Orm, company: i64, sender: i64, source: &Source) -> i64 {
    let upload = stage_pdf(
        orm,
        company,
        sender,
        b"%PDF-1.7\nunsigned later version\n%%EOF",
    )
    .await;
    let mut tx = orm.begin_opts(caller(sender, company)).await.unwrap();
    let env = tx.env();
    let receipt = erp_addon_documents::append_file(
        &mut tx,
        &env,
        source.document,
        "contract.pdf",
        &upload,
        Some(source.version),
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    Uploader::flush_outcomes().await;
    receipt.version_id
}

async fn verify_archive(
    tx: &mut Transaction,
    company: i64,
    request: i64,
    source: &Source,
    newer: i64,
) {
    let link = tx
        .query(
            "SELECT document_id,version_id FROM documents_sign_link WHERE request_id=$1",
            &[&request],
        )
        .await
        .unwrap();
    assert_eq!(link.len(), 1);
    assert_eq!(link[0].get::<_, i64>(0), source.document);
    assert_eq!(link[0].get::<_, i64>(1), source.version);
    let original = tx
        .query(
            "SELECT current_version_id FROM documents_document WHERE id=$1",
            &[&source.document],
        )
        .await
        .unwrap();
    assert_eq!(original[0].get::<_, i64>(0), newer);
    assert_ne!(newer, source.version);
    assert_eq!(
        attachments::read(tx, source.attachment, 1024)
            .await
            .unwrap(),
        ORIGINAL_PDF
    );
    let rows = tx.query(
        "SELECT d.name,d.folder_id,d.company_id,v.sealed,v.attachment_id FROM documents_document d
         JOIN documents_version v ON v.id=d.current_version_id WHERE d.source_version_id=$1 ORDER BY d.name",
        &[&source.version],
    ).await.unwrap();
    assert_eq!(rows.len(), 2);
    let mut saw_signed = false;
    let mut saw_evidence = false;
    for row in rows {
        let name: String = row.get(0);
        assert_eq!(row.get::<_, i64>(1), source.folder);
        assert_eq!(row.get::<_, i64>(2), company);
        assert!(row.get::<_, bool>(3));
        let data = attachments::read(tx, row.get(4), 64 * 1024).await.unwrap();
        if name == "contract - signed.pdf" {
            assert_eq!(data, SEALED_PDF);
            saw_signed = true;
        } else {
            assert_eq!(name, "Signing evidence.json");
            let proof: Value = serde_json::from_slice(&data).unwrap();
            assert_eq!(proof["request"], request);
            assert_eq!(
                proof["documents"][0]["sealed_sha256"],
                hex::encode(Sha256::digest(SEALED_PDF))
            );
            saw_evidence = true;
        }
    }
    assert!(saw_signed && saw_evidence);
}
