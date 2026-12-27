// SPDX-License-Identifier: MIT OR Apache-2.0
//! Install real views, groups, rules and a small consumer of the completion hook.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration fixtures and assertions"
)]

use erp_addon_survey::{
    Input,
    public::{PublicAction, execute, issuer},
};
use erp_modules::{
    AddonIndex, InitOptions, ModuleName, ModuleSystem, artifact_identity::ArtifactSnapshot,
};
use erp_orm::{BeginOptions, Context, GenerationAttachment, Orm, SUPERUSER_ID, UserId};
use erp_sdk::prelude::*;
use erp_sdk::{Operation, PublicOrigin};
use erp_testkit::TestDb;
use serde_json::{Value as Json, json};
use std::{collections::BTreeMap, fs, path::Path};

erp_sdk::addon!(name = "survey_consumer", depends = ["base", "survey"]);

#[model(name="survey.consumer.receipt",description="Survey completion",addon="survey_consumer",
    company_access=parent(edge="input_id"))]
pub struct Receipt {
    #[field(many2one, comodel = "survey.input", required)]
    pub input_id: Option<RecId>,
}

#[extend(Input, addon = "survey_consumer")]
pub struct Consumer {}

#[methods(Input, addon = "survey_consumer")]
impl Consumer {
    #[method(override)]
    async fn _survey_completed(
        this: &RecordSet<Input>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let input = this.as_records();
        sup.call(tx, input, ()).await?;
        assert!(!input.env().su());
        assert!(!input.related(tx, "line_ids").await?.rec_ids().is_empty());
        input
            .env()
            .records("survey.consumer.receipt")?
            .create(
                tx,
                vec![RawVals::new().set_cell("input_id", Cell::Id(input.int()?))],
            )
            .await?;
        if input.env().context().get("reject_response").is_some() {
            return Err(Error::validation("The consumer refused the response."));
        }
        Ok(())
    }
}

async fn install(db: &TestDb) -> (Orm, i64, i64, i64) {
    let mut index = AddonIndex::new(true);
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../addons")
        .canonicalize()
        .unwrap();
    let fixture = tempfile::tempdir().unwrap();
    // On macOS the system temporary directory can sit under the /var symlink.
    // Resolve its parent before creating the addon. Snapshot checks stay strict.
    let consumer = fixture
        .path()
        .canonicalize()
        .unwrap()
        .join("survey_consumer");
    fs::create_dir(&consumer).unwrap();
    fs::write(
        consumer.join("manifest.toml"),
        r#"name = "Survey Consumer"
version = "1.0.0"
depends = ["base","survey"]
data = ["ir.access.csv"]
"#,
    )
    .unwrap();
    fs::write(consumer.join("ir.access.csv"),"id,name,model_id/id,group_id/id,operation,domain\nreceipt,Receipt,model_survey_consumer_receipt,survey.group_survey_manager,cr,\n").unwrap();
    let mut identities = BTreeMap::new();
    for name in ["base", "web", "mail", "survey", "survey_consumer"] {
        let path = if name == "survey_consumer" {
            consumer.clone()
        } else {
            root.join(name)
        };
        let snapshot = ArtifactSnapshot::capture(name, &path).unwrap();
        identities.insert(ModuleName::new(name).unwrap(), snapshot.digest().to_owned());
        index.add_dev_path(path);
    }
    let system = ModuleSystem::builder(db.pool().clone(), index)
        .native_artifact_identities(identities)
        .view_types(erp_addon_web::view_type_contributions())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .code([
            &erp_addon_base::ADDON,
            &erp_addon_web::ADDON,
            &erp_addon_mail::ADDON,
            &erp_addon_survey::ADDON,
            &ADDON,
        ])
        .build()
        .unwrap();
    let init = Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true)))
        .await
        .unwrap();
    let env = init.orm.env(SUPERUSER_ID, Context::new());
    let outcome = Box::pin(
        system.button_immediate_install(&env, &[ModuleName::new("survey_consumer").unwrap()]),
    )
    .await
    .unwrap();
    assert!(outcome.post_commit.is_clean());
    let mut tx = erp_testkit::begin_audited_fixture(&outcome.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let baseline = tx
        .query(
            "SELECT id::bigint,currency_id::bigint FROM res_company ORDER BY id LIMIT 1",
            &[],
        )
        .await
        .unwrap();
    let home: i64 = baseline[0].get(0);
    let other = insert(
        &mut tx,
        "res.company",
        RawVals::new()
            .set_cell("name", Cell::Str("Contoh Dua".into()))
            .set_cell("currency_id", Cell::Id(baseline[0].get(1))),
    )
    .await;
    let groups=tx.query("SELECT res_id::bigint FROM ir_model_data WHERE module='survey' AND name='group_survey_manager'",&[]).await.unwrap();
    let group: i64 = groups[0].get(0);
    let admin: i64 = tx
        .query(
            "SELECT res_id::bigint FROM ir_model_data WHERE module='base' AND name='group_system'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    insert(
        &mut tx,
        "res.users",
        RawVals::new()
            .set_cell("name", Cell::Str("Administrator".into()))
            .set_cell("login", Cell::Str("admin@erpforall.example.id".into()))
            .set_cell("company_id", Cell::Id(home))
            .set_commands(
                "company_ids",
                [Command::Set(vec![RecId::from_real(home).unwrap()])],
            )
            .set_commands(
                "group_ids",
                [Command::Set(vec![RecId::from_real(admin).unwrap()])],
            ),
    )
    .await;
    let partner = insert(
        &mut tx,
        "res.partner",
        RawVals::new()
            .set_cell("name", Cell::Str("Survey Manager".into()))
            .set_cell("email", Cell::Str("manager@erpforall.example.id".into())),
    )
    .await;
    let user = insert(
        &mut tx,
        "res.users",
        RawVals::new()
            .set_cell("name", Cell::Str("Survey Manager".into()))
            .set_cell("partner_id", Cell::Id(partner))
            .set_cell("login", Cell::Str("manager@erpforall.example.id".into()))
            .set_cell("company_id", Cell::Id(home))
            .set_commands(
                "company_ids",
                [Command::Set(vec![
                    RecId::from_real(home).unwrap(),
                    RecId::from_real(other).unwrap(),
                ])],
            )
            .set_commands(
                "group_ids",
                [Command::Set(vec![RecId::from_real(group).unwrap()])],
            ),
    )
    .await;
    tx.commit().await.unwrap();
    drop(tx);
    let registry = Arc::clone(outcome.orm.registry());
    let policy =
        erp_security::source::PolicySource::build(Arc::clone(&registry), db.pool().clone())
            .await
            .unwrap();
    let orm = Orm::builder(Arc::clone(&registry), db.pool().clone())
        .policy(Arc::new(policy) as Arc<dyn erp_orm::PolicyProvider>)
        .resolver(erp_security::resolver::Resolver::for_registry(&registry).unwrap())
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .generation_attachment(GenerationAttachment::new(
            Arc::clone(&registry),
            Arc::new(PublicOrigin("https://erpforall.example.id".to_owned())),
        ))
        .build()
        .unwrap();
    (orm, home, other, user)
}

async fn insert(tx: &mut Transaction, model: &str, values: RawVals) -> i64 {
    tx.env()
        .records(model)
        .unwrap()
        .create(tx, vec![values])
        .await
        .unwrap()
        .ensure_one()
        .unwrap()
        .int()
        .unwrap()
}

fn caller(user: i64, company: i64) -> BeginOptions {
    BeginOptions::caller(UserId::new(user).unwrap())
        .unwrap()
        .context(Context::from_pairs([(
            "allowed_company_ids",
            Value::list([Value::Int(company)]),
        )]))
}

async fn survey(tx: &mut Transaction, mode: &str, scored: bool) -> i64 {
    insert(
        tx,
        "survey.survey",
        RawVals::new()
            .set_cell("title", Cell::Str("Contoh".into()))
            .set_cell(
                "company_id",
                Cell::Id(tx.env().company_id().unwrap().unwrap()),
            )
            .set_cell("access_mode", Cell::Str(mode.into()))
            .set_cell("scoring", Cell::Bool(scored))
            .set_cell("certification", Cell::Bool(scored))
            .set_cell("pass_mark", Cell::Int(50)),
    )
    .await
}

async fn question(tx: &mut Transaction, survey: i64, kind: &str) -> i64 {
    insert(
        tx,
        "survey.question",
        RawVals::new()
            .set_cell("survey_id", Cell::Id(survey))
            .set_cell("title", Cell::Str(kind.into()))
            .set_cell("required", Cell::Bool(true))
            .set_cell("kind", Cell::Str(kind.into())),
    )
    .await
}

async fn option(tx: &mut Transaction, question: i64, title: &str, row: bool, correct: bool) -> i64 {
    insert(
        tx,
        "survey.option",
        RawVals::new()
            .set_cell("question_id", Cell::Id(question))
            .set_cell("title", Cell::Str(title.into()))
            .set_cell("is_row", Cell::Bool(row))
            .set_cell("correct", Cell::Bool(correct)),
    )
    .await
}

async fn issue(tx: &mut Transaction, survey: i64) -> String {
    let record = tx
        .env()
        .records("survey.survey")
        .unwrap()
        .browse([survey])
        .unwrap();
    let Value::Json(action) = record
        .call::<_, Value>(tx, "action_issue_link", ())
        .await
        .unwrap()
    else {
        panic!("expected link action")
    };
    action["context"]["default_url"]
        .as_str()
        .unwrap()
        .strip_prefix("https://erpforall.example.id/erp/survey#")
        .unwrap()
        .to_owned()
}

fn submit(answers: Json) -> PublicAction {
    serde_json::from_value(json!({"action":"submit","answers":answers})).unwrap()
}

#[test]
fn installed_survey_portal() {
    std::thread::Builder::new()
        .stack_size(32 * 1024 * 1024)
        .spawn(|| {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(run())
        })
        .unwrap()
        .join()
        .unwrap();
}

async fn run() {
    let db = TestDb::create().await.unwrap();
    let (orm, home, other, user) = Box::pin(install(&db)).await;
    let mut tx = orm.begin_opts(caller(user, home)).await.unwrap();
    let public = survey(&mut tx, "public", false).await;
    let text = question(&mut tx, public, "text").await;
    let number = question(&mut tx, public, "number").await;
    let matrix = question(&mut tx, public, "matrix").await;
    let row = option(&mut tx, matrix, "Service", true, false).await;
    let col = option(&mut tx, matrix, "Good", false, false).await;
    let file = question(&mut tx, public, "file").await;
    let token = issue(&mut tx, public).await;
    let exam = survey(&mut tx, "invite", true).await;
    let single = question(&mut tx, exam, "single").await;
    let yes = option(&mut tx, single, "Yes", false, true).await;
    let no = option(&mut tx, single, "No", false, false).await;
    let multiple = question(&mut tx, exam, "multiple").await;
    let a = option(&mut tx, multiple, "A", false, true).await;
    let b = option(&mut tx, multiple, "B", false, true).await;
    let invitation = issue(&mut tx, exam).await;
    let invite_id: i64 = tx
        .query(
            "SELECT id::bigint FROM survey_invite WHERE survey_id=$1",
            &[&exam],
        )
        .await
        .unwrap()[0]
        .get(0);
    let invite = tx
        .env()
        .records("survey.invite")
        .unwrap()
        .browse([invite_id])
        .unwrap();
    invite
        .call::<_, ()>(&mut tx, "action_revoke", ())
        .await
        .unwrap();
    assert!(
        issuer(&mut tx, &invitation, &PublicAction::Preview)
            .await
            .is_err()
    );
    let pass = issue(&mut tx, exam).await;
    let fail = issue(&mut tx, exam).await;
    let raced = issue(&mut tx, exam).await;
    tx.commit().await.unwrap();
    drop(tx);
    let mut lookup = orm.begin(SUPERUSER_ID).await.unwrap();
    assert_eq!(
        issuer(&mut lookup, &token, &PublicAction::Preview)
            .await
            .unwrap(),
        (user, home)
    );
    assert!(
        issuer(&mut lookup, "unknown", &PublicAction::Preview)
            .await
            .is_err()
    );
    lookup.commit().await.unwrap();
    drop(lookup);
    let mut tx = orm.begin_opts(caller(user, home)).await.unwrap();
    let preview = execute(&mut tx, &pass, PublicAction::Preview)
        .await
        .unwrap();
    assert!(!preview.to_string().contains("correct"));
    assert_eq!(preview["questions"].as_array().unwrap().len(), 2);
    let option = tx
        .env()
        .records("survey.option")
        .unwrap()
        .browse([yes])
        .unwrap();
    assert!(
        tx.savepoint(async |tx| option
            .write(tx, RawVals::new().set_cell("correct", Cell::Bool(false)))
            .await)
            .await
            .is_err()
    );
    assert!(execute(&mut tx, &token, submit(json!([]))).await.is_err());
    assert!(
        execute(
            &mut tx,
            &token,
            submit(json!([{"question_id":text,"value":"missing required"}]))
        )
        .await
        .is_err()
    );
    let anonymous = |row_id: i64, filename: &str, data: &str| {
        submit(json!([
            {"question_id":text,"value":"Thank you"},
            {"question_id":number,"value":12.25},
            {"question_id":matrix,"value":[{"row_id":row_id,"option_id":col}]},
            {"question_id":file,"value":{"name":filename,"data":data}}
        ]))
    };
    let pdf = "JVBERi0xLjQKJSVFT0Y=";
    for invalid in [
        anonymous(col, "sample.pdf", pdf),
        anonymous(row, "../sample.pdf", pdf),
        anonymous(row, "sample.png", pdf),
        anonymous(row, "sample.pdf", "not-base64"),
    ] {
        assert!(execute(&mut tx, &token, invalid).await.is_err());
    }
    for _ in 0..2 {
        let result = execute(&mut tx, &token, anonymous(row, "sample.pdf", pdf))
            .await
            .unwrap();
        assert_eq!(result["state"], "done");
        assert!(result["passed"].is_null());
        assert_eq!(result["certified"], false);
    }
    let attempt = |choice, choices: Vec<i64>| {
        submit(json!([
            {"question_id":single,"value":choice},
            {"question_id":multiple,"value":choices}
        ]))
    };
    assert!(
        execute(&mut tx, &pass, attempt(col, vec![a]))
            .await
            .is_err()
    );
    assert!(
        execute(&mut tx, &pass, attempt(yes, vec![a, a]))
            .await
            .is_err()
    );
    let result = execute(&mut tx, &pass, attempt(yes, vec![a]))
        .await
        .unwrap();
    assert_eq!(result["passed"], true);
    assert_eq!(result["certified"], true);
    assert!(
        result["certificate"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(
        execute(&mut tx, &pass, attempt(yes, vec![a, b]))
            .await
            .is_err()
    );
    let result = execute(&mut tx, &fail, attempt(no, vec![b])).await.unwrap();
    assert_eq!(result["passed"], false);
    assert!(result["certificate"].is_null());
    tx.commit().await.unwrap();
    drop(tx);
    let mut tx = orm.begin_opts(caller(user, home)).await.unwrap();
    let counts=tx.query("SELECT (SELECT count(*) FROM survey_consumer_receipt),(SELECT count(*) FROM survey_input),(SELECT count(*) FROM survey_input_line),(SELECT count(*) FROM survey_input_line WHERE file_data IS NOT NULL)",&[]).await.unwrap();
    assert_eq!(
        (0..4)
            .map(|i| counts[0].get::<_, i64>(i))
            .collect::<Vec<_>>(),
        [4, 4, 12, 2]
    );
    let opt = tx
        .env()
        .records("survey.option")
        .unwrap()
        .browse([col])
        .unwrap();
    assert_eq!(opt.cell(&mut tx, "count").await.unwrap(), Cell::Int(2));
    assert!(
        issuer(&mut tx, &pass, &PublicAction::Preview)
            .await
            .is_err()
    );
    let id: i64 = tx
        .query(
            "SELECT id::bigint FROM survey_input ORDER BY id LIMIT 1",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let input = tx
        .env()
        .records("survey.input")
        .unwrap()
        .browse([id])
        .unwrap();
    assert!(
        input
            .write(&mut tx, RawVals::new().set_cell("passed", Cell::Bool(true)))
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    drop(tx);
    // Queue a synthetic invitation inside a transaction that is always rolled
    // back. No delivery transport is installed in this database.
    let mut tx = orm.begin_opts(caller(user, home)).await.unwrap();
    let survey = tx
        .env()
        .records("survey.survey")
        .unwrap()
        .browse([exam])
        .unwrap();
    assert!(
        survey
            .call::<_, Value>(&mut tx, "action_send_invitation", (String::from("bad"),))
            .await
            .is_err()
    );
    survey
        .call::<_, Value>(
            &mut tx,
            "action_send_invitation",
            (String::from("test@erpforall.example.id"),),
        )
        .await
        .unwrap();
    let queued=tx.query("SELECT count(*) FROM mail_outgoing o JOIN mail_message m ON m.id=o.message_id WHERE o.body LIKE '%/erp/survey#%' AND m.body NOT LIKE '%/erp/survey#%' AND o.state='pending'",&[]).await.unwrap();
    assert_eq!(queued[0].get::<_, i64>(0), 1);
    tx.rollback().await.unwrap();
    drop(tx);
    // A consumer can veto completion. The savepoint rolls back both its
    // receipt and the single-use flag even if the outer transaction commits.
    let mut reject = orm
        .begin_opts(caller(user, home).context(Context::from_pairs([
            ("allowed_company_ids", Value::list([Value::Int(home)])),
            ("reject_response", Value::Bool(true)),
        ])))
        .await
        .unwrap();
    let failure = execute(&mut reject, &raced, attempt(yes, vec![a, b]))
        .await
        .unwrap_err();
    assert!(failure.to_string().contains("consumer refused"));
    reject.commit().await.unwrap();
    drop(reject);
    // Separate transactions compete for the same token. Only the winner may
    // persist its response and downstream receipt.
    let send = || async {
        let mut response = orm.begin_opts(caller(user, home)).await.unwrap();
        match execute(&mut response, &raced, attempt(yes, vec![a, b])).await {
            Ok(result) => {
                response.commit().await.unwrap();
                assert_eq!(result["passed"], true);
                true
            }
            Err(_) => {
                response.rollback().await.unwrap();
                false
            }
        }
    };
    let (one, two) = tokio::join!(send(), send());
    assert_ne!(one, two);
    let mut tx = orm.begin_opts(caller(user, home)).await.unwrap();
    let saved=tx.query("SELECT (SELECT count(*) FROM survey_consumer_receipt), (SELECT count(*) FROM survey_input), (SELECT count(*) FROM survey_input WHERE score=50 AND passed AND certified)",&[]).await.unwrap();
    assert_eq!(
        (0..3)
            .map(|i| saved[0].get::<_, i64>(i))
            .collect::<Vec<_>>(),
        [5, 5, 1]
    );
    // Responses grouped by survey show the average score.
    let responses = tx.env().records("survey.input").unwrap();
    let described = responses
        .fields_get(&mut tx, Some(&["score"]), None)
        .await
        .unwrap();
    assert_eq!(
        described["score"].get("aggregator"),
        Some(&Value::str("avg"))
    );
    // A revision starts as a copy: the questions and the answer key, without links or responses.
    let copy = tx
        .env()
        .records("survey.survey")
        .unwrap()
        .browse([exam])
        .unwrap()
        .copy(&mut tx, None)
        .await
        .unwrap();
    let copy = copy.int().unwrap();
    let copied = tx
        .query(
            "SELECT q.kind, o.title, o.correct FROM survey_question q
             JOIN survey_option o ON o.question_id = q.id
             WHERE q.survey_id = $1 ORDER BY q.id, o.id",
            &[&copy],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1), row.get(2)))
        .collect::<Vec<(String, String, bool)>>();
    let expected = [
        ("single", "Yes", true),
        ("single", "No", false),
        ("multiple", "A", true),
        ("multiple", "B", true),
    ]
    .map(|(kind, title, correct)| (kind.to_owned(), title.to_owned(), correct));
    assert_eq!(copied, expected);
    issue(&mut tx, copy).await;
    // The answer type cannot hide options that still exist.
    let draft = self::survey(&mut tx, "public", false).await;
    let department = question(&mut tx, draft, "single").await;
    let sales = self::option(&mut tx, department, "Sales", false, false).await;
    let changed = tx
        .env()
        .records("survey.question")
        .unwrap()
        .browse([department])
        .unwrap();
    let as_text = || {
        RawVals::new()
            .set_cell("title", Cell::Str("Department?".into()))
            .set_cell("kind", Cell::Str("text".into()))
    };
    let refused = tx
        .savepoint(async |tx| changed.write(tx, as_text()).await)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("\"Department?\""), "{refused}");
    let remove = Command::Delete(RecId::from_real(sales).unwrap());
    changed
        .write(&mut tx, as_text().set_commands("option_ids", [remove]))
        .await
        .unwrap();
    issue(&mut tx, draft).await;
    tx.env()
        .records("survey.survey")
        .unwrap()
        .browse([public])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("active", Cell::Bool(false)),
        )
        .await
        .unwrap();
    assert!(
        issuer(&mut tx, &token, &PublicAction::Preview)
            .await
            .is_err()
    );
    tx.rollback().await.unwrap();
    drop(tx);
    let mut tx = orm.begin_opts(caller(user, other)).await.unwrap();
    assert!(
        execute(&mut tx, &token, PublicAction::Preview)
            .await
            .is_err()
    );
    let input = tx
        .env()
        .records("survey.input")
        .unwrap()
        .browse([id])
        .unwrap();
    assert!(input.check_access(&mut tx, Operation::Read).await.is_err());
    tx.rollback().await.unwrap();
}
