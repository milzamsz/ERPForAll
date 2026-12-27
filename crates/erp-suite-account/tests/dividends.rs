// SPDX-License-Identifier: MIT OR Apache-2.0
//! Direct and indirect interests, company rules and the dividend subledger.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration test"
)]

mod installed;
use erp_addon_reporting::runtime;
use erp_sdk::serde_json::json;
use erp_sdk::{Command, SUPERUSER_ID, prelude::*};
use installed::*;

async fn check_report(tx: &mut Transaction, companies: &[i64], expected: [[i64; 3]; 2]) {
    let report = xml_id(tx, "account_dividend", "distribution_report").await;
    let env = tx.env().with_context([(
        "allowed_company_ids",
        Value::list(companies.iter().copied().map(Value::Int)),
    )]);
    let selection = json!({
        "report":report,"companies":companies,
        "date":{"preset":"custom","from":"2024-04-01","to":"2024-04-30"}
    });
    let options = runtime::report_options(&env, tx, report, &selection)
        .await
        .unwrap()["options"]
        .clone();
    let result = runtime::report_lines(&env, tx, &options).await.unwrap();
    let lines = result["lines"].as_array().unwrap();
    assert_eq!(lines.len(), 2);
    for (row, values) in lines.iter().zip(expected) {
        let amounts: Vec<Decimal> = row["cells"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v["value"].as_str().unwrap().parse().unwrap())
            .collect();
        assert_eq!(amounts, values.map(Decimal::from));
    }
    if expected[0][0] > 0 {
        let mut all = options;
        all["unfold_all"] = json!(true);
        let detail = runtime::report_lines(&env, tx, &all).await.unwrap();
        assert!(detail["lines"].as_array().unwrap().len() >= 8);
    }
}

fn day(month: u32) -> Date {
    Date::from_ymd(2024, month, 1).unwrap()
}

async fn partner(tx: &mut Transaction, name: &str, company: Option<i64>) -> i64 {
    tx.env()
        .records("res.partner")
        .unwrap()
        .create(
            tx,
            vec![RawVals::new().set_cell("name", text(name)).set_cell(
                "trading_partner_company_id",
                company.map_or(Cell::Null, Cell::Id),
            )],
        )
        .await
        .unwrap()
        .int()
        .unwrap()
}

async fn reviewer(tx: &mut Transaction, company: i64, name: &str, group: i64) -> i64 {
    let contact = partner(tx, name, None).await;
    tx.env()
        .records("res.users")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text(name))
                    .set_cell("login", text(&format!("{name}@example.invalid")))
                    .set_cell("partner_id", Cell::Id(contact))
                    .set_cell("company_id", Cell::Id(company))
                    .set_commands("company_ids", vec![Command::link(rec(company))])
                    .set_commands("group_ids", vec![Command::link(rec(group))]),
            ],
        )
        .await
        .unwrap()
        .int()
        .unwrap()
}

fn owner(partner: i64, company: Option<i64>, share: i32, tax: i32) -> Command {
    Command::create(
        RawVals::new()
            .set_cell("partner_id", Cell::Id(partner))
            .set_cell("holder_company_id", company.map_or(Cell::Null, Cell::Id))
            .set_cell("percentage", Cell::Decimal(Decimal::from(share)))
            .set_cell("withholding_pct", Cell::Decimal(Decimal::from(tax))),
    )
}

async fn register(tx: &mut Transaction, cid: i64, month: u32, owners: Vec<Command>) -> Records {
    tx.env()
        .records("account.share.register")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Contoh register"))
                    .set_cell("company_id", Cell::Id(cid))
                    .set_cell("effective_date", Cell::Date(day(month)))
                    .set_commands("holding_ids", owners),
            ],
        )
        .await
        .unwrap()
}

async fn action(tx: &mut Transaction, doc: &Records, method: &'static str) -> Result<()> {
    doc.call(tx, method, ()).await
}

#[test]
fn direct_owner_list_and_form_render_in_the_shareholder_register() {
    big_stack(|| async {
        let (_db, orm) = install("account_dividend").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let views = erp_addon_web::metadata_test_support::test_get_views(
            &tx.env(),
            &mut tx,
            "account.share.holding",
            ["list", "form"]
                .map(|kind| Value::list([Value::False, Value::str(kind)]))
                .into(),
            32 * 1024 * 1024,
        )
        .await
        .unwrap();
        assert_eq!(views.views.len(), 2);
    });
}

#[test]
fn direct_entitlements_and_indirect_interests_stay_separate_through_posting_and_reversal() {
    big_stack(workflow);
}

async fn workflow() {
    let (db, orm) = install("account_dividend").await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let main = xml_id(&mut tx, "base", "main_company").await;
    let parent = company(&mut tx, main, "Contoh Holding").await;
    let group = xml_id(&mut tx, "account", "group_account_manager").await;
    let approver = reviewer(&mut tx, main, "reviewer", group).await;
    let officer_role = xml_id(&mut tx, "account_dividend", "group_dividend_officer").await;
    let officer = reviewer(&mut tx, main, "preparer", officer_role).await;
    let outside = reviewer(&mut tx, parent, "other", group).await;
    let p1 = partner(&mut tx, "Contoh Holding", Some(parent)).await;
    let p2 = partner(&mut tx, "External", None).await;
    let p3 = partner(&mut tx, "Owner A", None).await;
    let p4 = partner(&mut tx, "Owner B", None).await;
    let upstream = register(
        &mut tx,
        parent,
        1,
        vec![owner(p3, None, 60, 0), owner(p4, None, 40, 0)],
    )
    .await;
    action(&mut tx, &upstream, "action_confirm").await.unwrap();
    let old = register(
        &mut tx,
        main,
        1,
        vec![owner(p1, Some(parent), 70, 0), owner(p2, None, 30, 15)],
    )
    .await;
    action(&mut tx, &old, "action_confirm").await.unwrap();
    // The withholding rate was confirmed with a mistake, and no resolution uses it yet.
    action(&mut tx, &old, "action_return").await.unwrap();
    assert_eq!(old.cell(&mut tx, "state").await.unwrap(), text("draft"));
    assert_eq!(
        old.cell(&mut tx, "confirmed_by_id").await.unwrap(),
        Cell::Null
    );
    let shares = old.related(&mut tx, "holding_ids").await.unwrap().ids();
    old.write(
        &mut tx,
        RawVals::new().set_commands(
            "holding_ids",
            [Command::update(
                rec(shares[1]),
                RawVals::new().set_cell("withholding_pct", Cell::Decimal(Decimal::from(10))),
            )],
        ),
    )
    .await
    .unwrap();
    action(&mut tx, &old, "action_confirm").await.unwrap();
    let future = register(&mut tx, main, 9, vec![owner(p2, None, 100, 0)]).await;
    action(&mut tx, &future, "action_confirm").await.unwrap();
    let invalid = register(&mut tx, main, 10, vec![owner(p1, None, 100, 0)]).await;
    assert!(
        tx.savepoint(async |tx| action(tx, &invalid, "action_confirm").await)
            .await
            .is_err()
    );
    let circular = register(&mut tx, parent, 10, vec![owner(p1, Some(parent), 100, 0)]).await;
    assert!(
        tx.savepoint(async |tx| action(tx, &circular, "action_confirm").await)
            .await
            .is_err()
    );
    // An owner may be a contact person of the issuer, but not of another group company.
    let own = tx
        .query(
            "SELECT partner_id::int8 FROM res_company WHERE id = $1",
            &[&main],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    for (firm, accepted) in [(own, true), (p1, false)] {
        let checked = tx
            .savepoint(async |tx| {
                let person = partner(tx, "Owner C", None).await;
                let parent = RawVals::new().set_cell("parent_id", Cell::Id(firm));
                let env = tx.env().with_company(main).unwrap();
                let contacts = env.records("res.partner").unwrap();
                let person_record = contacts.browse([person]).unwrap();
                person_record.write(tx, parent).await.unwrap();
                let register = register(tx, main, 11, vec![owner(person, None, 100, 0)]).await;
                action(tx, &register, "action_confirm").await?;
                Err::<(), _>(Error::user("confirmed"))
            })
            .await
            .unwrap_err();
        let expected = if accepted {
            "confirmed"
        } else {
            "holds the shares privately"
        };
        assert!(checked.message().contains(expected), "{checked}");
    }
    let holding = old.related(&mut tx, "holding_ids").await.unwrap();
    assert!(
        tx.savepoint(async |tx| holding
            .write(
                tx,
                RawVals::new().set_cell("percentage", Cell::Decimal(Decimal::ONE))
            )
            .await)
            .await
            .is_err()
    );
    let journal = journal(&mut tx, main, "DIV").await;
    let equity = account(&mut tx, main, "301001", "equity").await;
    let payable = account(&mut tx, main, "201001", "liability_current").await;
    let tax = account(&mut tx, main, "201002", "liability_current").await;
    tx.commit().await.unwrap();
    periods(&orm, main).await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let doc = resolution(&mut tx, main, journal, equity, payable, tax, 1000).await;
    let id = doc.int().unwrap();
    assert!(
        tx.savepoint(async |tx| doc
            .write(tx, RawVals::new().set_cell("state", text("approved")))
            .await)
            .await
            .is_err()
    );
    action(&mut tx, &doc, "action_submit").await.unwrap();
    assert!(
        tx.savepoint(async |tx| action(tx, &doc, "action_approve").await)
            .await
            .is_err()
    );
    assert!(
        tx.savepoint(async |tx| action(tx, &doc, "action_post").await)
            .await
            .is_err()
    );
    action(&mut tx, &doc, "action_return").await.unwrap();
    action(&mut tx, &doc, "action_submit").await.unwrap();
    assert_eq!(
        doc.cell(&mut tx, "register_id").await.unwrap(),
        Cell::Id(old.int().unwrap())
    );
    for (field, expected) in [
        ("group_amount", 700),
        ("external_amount", 300),
        ("tax_amount", 30),
        ("net_amount", 970),
    ] {
        assert_eq!(
            doc.cell(&mut tx, field).await.unwrap(),
            Cell::Decimal(Decimal::from(expected))
        );
    }
    let Cell::Str(trace) = doc.cell(&mut tx, "exposure").await.unwrap() else {
        panic!("missing analysis")
    };
    assert!(
        trace.contains("Owner A · 42% · 420") && trace.contains("Owner B · 28% · 280"),
        "{trace}"
    );
    let used = tx
        .savepoint(async |tx| action(tx, &old, "action_return").await)
        .await
        .unwrap_err();
    assert!(
        used.message()
            .contains("Return that resolution to draft first"),
        "{used}"
    );
    let retro = register(&mut tx, main, 2, vec![owner(p2, None, 100, 0)]).await;
    assert!(
        tx.savepoint(async |tx| action(tx, &retro, "action_confirm").await)
            .await
            .is_err()
    );
    let lines = doc.related(&mut tx, "line_ids").await.unwrap();
    assert_eq!(lines.ids().len(), 2);
    tx.commit().await.unwrap();

    // Activating the inbox must not appropriate an earlier, unreviewed submission.
    let module_system = installed::system(db.pool().clone());
    let outcome = Box::pin(module_system.button_immediate_install(
        &module_system.system_env(erp_orm::Context::new()),
        &[erp_modules::ModuleName::new("approvals").unwrap()],
    ))
    .await
    .unwrap();
    assert!(outcome.post_commit.is_clean());
    let orm = outcome.orm;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    {
        use erp_addon_base::ir_config_setting::{read_values, write_values};
        use erp_sdk::views::wire::{SettingsScope, WireId};
        let env = tx.env().with_company(main).unwrap();
        let scope = || SettingsScope::Company {
            company_id: WireId::try_from(u64::try_from(main).unwrap()).unwrap(),
        };
        let key = "approvals.dividends";
        let current = read_values(&env, &mut tx, scope(), vec![key.into()])
            .await
            .unwrap();
        let revision = erp_sdk::serde_json::json!(current)["revision"]
            .as_str()
            .unwrap()
            .to_owned();
        // An unrelated feature cannot be switched on without its business app.
        let unavailable = write_values(
            &env,
            &mut tx,
            scope(),
            revision.clone(),
            vec![("approvals.payroll".into(), Value::Bool(true))],
        )
        .await
        .unwrap_err();
        assert!(unavailable.to_string().contains("Install the business app"));
        write_values(
            &env,
            &mut tx,
            scope(),
            revision,
            vec![(key.into(), Value::Bool(true))],
        )
        .await
        .unwrap();
    }

    assert!(tx.query(
        "SELECT FROM ir_approval_request WHERE target_model='account.dividend' AND document_id=$1",
        &[&id],
    ).await.unwrap().is_empty());
    tx.commit().await.unwrap();
    let policy = policy_orm(&db, &orm).await;
    let mut tx = policy
        .begin(erp_orm::UserId::new(outside).unwrap())
        .await
        .unwrap();
    assert!(
        tx.env()
            .records("account.dividend")
            .unwrap()
            .search(&mut tx, &Domain::field("id").unwrap().eq(id))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        tx.env()
            .records("account.dividend.line")
            .unwrap()
            .search(&mut tx, &Domain::field("dividend_id").unwrap().eq(id))
            .await
            .unwrap()
            .is_empty()
    );
    tx.commit().await.unwrap();

    let mut tx = policy
        .begin(erp_orm::UserId::new(officer).unwrap())
        .await
        .unwrap();
    let proposal = tx
        .env()
        .records("account.dividend")
        .unwrap()
        .browse([id])
        .unwrap();
    action(&mut tx, &proposal, "action_return").await.unwrap();
    action(&mut tx, &proposal, "action_submit").await.unwrap();
    assert!(
        tx.savepoint(async |tx| action(tx, &proposal, "action_approve").await)
            .await
            .is_err()
    );
    assert_eq!(
        proposal.cell(&mut tx, "submitted_by_id").await.unwrap(),
        Cell::Id(officer)
    );
    // An officer returns a resolution in review only: the server refuses an approved one.
    assert_eq!(return_buttons(&mut tx, "account.dividend").await, 1);
    assert_eq!(return_buttons(&mut tx, "account.share.register").await, 0);
    let basis = tx
        .env()
        .records("account.share.register")
        .unwrap()
        .browse(old.ids())
        .unwrap();
    let refused = tx
        .savepoint(async |tx| action(tx, &basis, "action_return").await)
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), erp_sdk::ErrorKind::Access, "{refused}");
    tx.commit().await.unwrap();

    let mut tx = policy
        .begin(erp_orm::UserId::new(approver).unwrap())
        .await
        .unwrap();
    let doc = tx
        .env()
        .records("account.dividend")
        .unwrap()
        .browse([id])
        .unwrap();
    assert_eq!(return_buttons(&mut tx, "account.dividend").await, 2);
    assert_eq!(return_buttons(&mut tx, "account.share.register").await, 1);
    let Cell::Str(trace) = doc.cell(&mut tx, "exposure").await.unwrap() else {
        panic!("missing access notice")
    };
    assert!(!trace.contains("Owner A"));
    assert!(
        tx.savepoint(async |tx| doc.related(tx, "line_ids").await.unwrap().unlink(tx).await)
            .await
            .is_err()
    );
    assert_eq!(
        doc.cell(&mut tx, "approval_visible").await.unwrap(),
        Cell::Bool(true)
    );
    erp_addon_approvals::documents::decide(&mut tx, &doc, true, "Reviewed")
        .await
        .unwrap();
    let signing = tx
        .query(
            "SELECT d.reviewer_id FROM ir_approval_request r
         JOIN ir_approval_decision d ON d.request_id=r.id
         WHERE r.target_model='account.dividend' AND r.document_id=$1 AND r.state='approved'",
            &[&id],
        )
        .await
        .unwrap();
    assert_eq!(signing.len(), 1);
    assert_eq!(signing[0].get::<_, i64>(0), approver);
    action(&mut tx, &doc, "action_post").await.unwrap();
    let entry = doc.related(&mut tx, "move_id").await.unwrap();
    action(&mut tx, &doc, "action_post").await.unwrap();
    assert_eq!(
        entry.int().unwrap(),
        doc.related(&mut tx, "move_id")
            .await
            .unwrap()
            .int()
            .unwrap()
    );
    let rows=tx.query("SELECT partner_id::int8,balance FROM account_move_line WHERE move_id=$1 AND account_id=$2 ORDER BY partner_id",&[&entry.int().unwrap(),&payable]).await.unwrap();
    assert_eq!(rows.len(), 2);
    for (row, (holder, net)) in rows.iter().zip([(p1, -700), (p2, -270)]) {
        assert_eq!(row.get::<_, i64>(0), holder);
        assert_eq!(row.get::<_, Decimal>(1), Decimal::from(net));
    }
    check_report(&mut tx, &[main], [[700, 0, 700], [300, 30, 270]]).await;
    assert!(
        tx.savepoint(async |tx| action(tx, &entry, "button_draft").await)
            .await
            .is_err()
    );
    assert!(
        tx.savepoint(async |tx| entry.call::<_, Value>(tx, "action_reverse", ()).await)
            .await
            .is_err()
    );
    action(&mut tx, &doc, "action_reverse").await.unwrap();
    check_report(&mut tx, &[main], [[0; 3]; 2]).await;
    let reversal = doc
        .related(&mut tx, "reversal_id")
        .await
        .unwrap()
        .int()
        .unwrap();
    action(&mut tx, &doc, "action_reverse").await.unwrap();
    assert_eq!(
        doc.cell(&mut tx, "reversal_id").await.unwrap(),
        Cell::Id(reversal)
    );
    assert!(tx.query("SELECT account_id FROM account_move_line WHERE move_id IN ($1,$2) GROUP BY account_id HAVING sum(balance)<>0",&[&entry.int().unwrap(),&reversal]).await.unwrap().is_empty());
    // The reversed distribution keeps its own lines, so the register can be corrected again.
    let basis = doc.related(&mut tx, "register_id").await.unwrap();
    action(&mut tx, &basis, "action_return").await.unwrap();
    assert_eq!(basis.cell(&mut tx, "state").await.unwrap(), text("draft"));
    assert_eq!(
        doc.related(&mut tx, "line_ids").await.unwrap().ids().len(),
        2
    );
    tx.commit().await.unwrap();
}

/// How many "Return to Draft" buttons the form of `model` offers this reader.
async fn return_buttons(tx: &mut Transaction, model: &str) -> usize {
    let views = erp_addon_web::metadata_test_support::test_get_views(
        &tx.env(),
        tx,
        model,
        vec![Value::list([Value::False, Value::str("form")])],
        32 * 1024 * 1024,
    )
    .await
    .unwrap();
    json!(views.views[0].nodes)
        .to_string()
        .matches("\"action_return\"")
        .count()
}

async fn resolution(
    tx: &mut Transaction,
    main: i64,
    journal: i64,
    equity: i64,
    payable: i64,
    tax: i64,
    total: i64,
) -> Records {
    tx.env()
        .with_company(main)
        .unwrap()
        .records("account.dividend")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("company_id", Cell::Id(main))
                    .set_cell("name", text("Contoh-2024-01"))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("equity_account_id", Cell::Id(equity))
                    .set_cell("payable_account_id", Cell::Id(payable))
                    .set_cell("tax_account_id", Cell::Id(tax))
                    .set_cell("gross_amount", Cell::Decimal(Decimal::from(total)))
                    .set_cell("record_date", Cell::Date(day(3)))
                    .set_cell("declaration_date", Cell::Date(day(4)))
                    .set_cell("payment_date", Cell::Date(day(5))),
            ],
        )
        .await
        .unwrap()
}

#[test]
fn five_issuers_report_only_their_direct_liabilities_in_the_selected_period() {
    big_stack(group_workflow);
}

async fn group_workflow() {
    let (db, orm) = install("account_dividend").await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let parent = xml_id(&mut tx, "base", "main_company").await;
    let group = xml_id(&mut tx, "account", "group_account_manager").await;
    let approver = reviewer(&mut tx, parent, "reviewer", group).await;
    let holding = partner(&mut tx, "Contoh Holding", Some(parent)).await;
    let mut people = Vec::new();
    for (i, pct) in [35, 25, 20, 15, 5].into_iter().enumerate() {
        let person = partner(&mut tx, &format!("Contoh {i}"), None).await;
        people.push(owner(person, None, pct, 0));
    }
    let reg = register(&mut tx, parent, 1, people).await;
    action(&mut tx, &reg, "action_confirm").await.unwrap();
    let mut companies = Vec::new();
    let mut documents = Vec::new();
    for i in 1..=5 {
        let issuer = company(&mut tx, parent, &format!("Issuer {i}")).await;
        companies.push(issuer);
        let shareholders = if i <= 3 {
            vec![owner(holding, Some(parent), 100, 0)]
        } else {
            let outside = partner(&mut tx, &format!("Outside {i}"), None).await;
            vec![
                owner(holding, Some(parent), 70, 0),
                owner(outside, None, 30, 0),
            ]
        };
        let reg = register(&mut tx, issuer, 1, shareholders).await;
        action(&mut tx, &reg, "action_confirm").await.unwrap();
        let journal = journal(&mut tx, issuer, "DIV").await;
        let equity = account(&mut tx, issuer, "301001", "equity").await;
        let payable = account(&mut tx, issuer, "201001", "liability_current").await;
        let tax = account(&mut tx, issuer, "201002", "liability_current").await;
        let doc = resolution(&mut tx, issuer, journal, equity, payable, tax, 100_000_000).await;
        action(&mut tx, &doc, "action_submit").await.unwrap();
        documents.push(doc.int().unwrap());
    }
    tx.env()
        .records("res.users")
        .unwrap()
        .browse([approver])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_commands(
                "company_ids",
                companies.iter().map(|id| Command::link(rec(*id))),
            ),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    for company in &companies {
        periods(&orm, *company).await;
    }
    let policy = policy_orm(&db, &orm).await;
    let mut tx = policy
        .begin(erp_orm::UserId::new(approver).unwrap())
        .await
        .unwrap();
    for (company, id) in companies.iter().zip(documents) {
        let doc = tx
            .env()
            .with_company(*company)
            .unwrap()
            .records("account.dividend")
            .unwrap()
            .browse([id])
            .unwrap();
        action(&mut tx, &doc, "action_approve").await.unwrap();
        action(&mut tx, &doc, "action_post").await.unwrap();
    }
    check_report(
        &mut tx,
        &companies,
        [[440_000_000, 0, 440_000_000], [60_000_000, 0, 60_000_000]],
    )
    .await;
    let count = tx
        .query(
            "SELECT count(*) FROM account_move WHERE company_id=$1",
            &[&parent],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    assert_eq!(count, 0);
    tx.commit().await.unwrap();
}
