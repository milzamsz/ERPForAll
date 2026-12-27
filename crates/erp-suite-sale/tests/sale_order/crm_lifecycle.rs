// SPDX-License-Identifier: MIT OR Apache-2.0
//! Installation, workflow rollback, repeated qualification and two-session sales ownership.
use super::*;

pub(super) async fn install_crm() -> (TestDb, Orm) {
    let (db, system, _) = cloned_sale_system().await;
    let installed = Box::pin(system.button_immediate_install(
        &system.system_env(Context::new()),
        &[ModuleName::new("crm").unwrap()],
    ))
    .await
    .unwrap();
    assert!(installed.post_commit.is_clean());
    (db, installed.orm)
}

fn action_record(action: &Value) -> i64 {
    match action {
        Value::Json(j) => j["res_id"].as_i64().expect("form record"),
        Value::Map(m) => match m.get("res_id") {
            Some(Value::Int(id)) => *id,
            _ => panic!("missing form record"),
        },
        _ => panic!("expected a window action"),
    }
}

async fn qualify_business_twice(tx: &mut Transaction, env: &erp_sdk::Env) {
    let leads = env.records("crm.lead").unwrap();
    let wizards = env.records("crm.qualify.wizard").unwrap();
    let initial = RawVals::new()
        .set_cell("name", Cell::Str("Office equipment".into()))
        .set_cell("company_name", Cell::Str("Example Business".into()))
        .set_cell(
            "contact_name",
            Cell::Str("Purchasing representative".into()),
        )
        .set_cell("email", Cell::Str("Purchasing@Example.test".into()));
    let first = leads.create(tx, vec![initial]).await.unwrap();
    let action: Value = first.call(tx, "action_qualify", ()).await.unwrap();
    let wizard = wizards.browse([action_record(&action)]).unwrap();
    assert_eq!(
        wizard.cell(tx, "choice").await.unwrap(),
        Cell::Str("business".into())
    );
    let _: Value = wizard.call(tx, "action_convert", ()).await.unwrap();
    let account = first.related(tx, "partner_id").await.unwrap();
    assert_eq!(
        account.cell(tx, "crm_is_business").await.unwrap(),
        Cell::Bool(true)
    );
    let role = first.related(tx, "contact_role_ids").await.unwrap();
    let contact = role
        .ensure_one()
        .unwrap()
        .related(tx, "partner_id")
        .await
        .unwrap();
    assert_ne!(contact.int().unwrap(), account.int().unwrap());
    assert_eq!(
        contact.cell(tx, "parent_id").await.unwrap(),
        Cell::Id(account.int().unwrap())
    );

    let repeat = leads
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Additional office equipment".into()))
                    .set_cell("email", Cell::Str("purchasing@example.test".into())),
            ],
        )
        .await
        .unwrap();
    let action: Value = repeat.call(tx, "action_qualify", ()).await.unwrap();
    let wizard = wizards.browse([action_record(&action)]).unwrap();
    assert_eq!(
        wizard.cell(tx, "choice").await.unwrap(),
        Cell::Str("existing".into())
    );
    assert_eq!(
        wizard.cell(tx, "partner_id").await.unwrap(),
        Cell::Id(contact.int().unwrap())
    );
    let _: Value = wizard.call(tx, "action_convert", ()).await.unwrap();
    let _: Value = wizard.call(tx, "action_convert", ()).await.unwrap();
    assert_eq!(
        repeat.cell(tx, "partner_id").await.unwrap(),
        Cell::Id(account.int().unwrap())
    );
    let repeated_role = repeat.related(tx, "contact_role_ids").await.unwrap();
    assert_eq!(
        repeated_role
            .ensure_one()
            .unwrap()
            .cell(tx, "partner_id")
            .await
            .unwrap(),
        Cell::Id(contact.int().unwrap())
    );
}

#[test]
fn qualification_preserves_the_deal_and_enforces_stage_requirements_on_write() {
    run(async {
        let (_db, orm) = install_crm().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let world = world(&mut tx).await;
        let env = tx.env().with_company(world.company).unwrap();
        let leads = env.records("crm.lead").unwrap();
        qualify_business_twice(&mut tx, &env).await;
        let expected_stage = xmlid(&mut tx, "crm", "stage_prospect").await;
        let expected_pipeline = xmlid(&mut tx, "crm", "pipeline_direct").await;
        let Cell::Id(currency) = env
            .records("res.company")
            .unwrap()
            .browse([world.company])
            .unwrap()
            .cell(&mut tx, "currency_id")
            .await
            .unwrap()
        else {
            panic!("company currency");
        };
        let want = [
            "stage_id",
            "pipeline_id",
            "probability",
            "forecast_category",
            "deal_currency_id",
        ]
        .map(str::to_owned)
        .to_vec();
        let defaults: erp_sdk::ValueMap = leads
            .call(&mut tx, "default_get", (want.clone(),))
            .await
            .unwrap();
        assert_eq!(defaults["stage_id"], Value::Int(expected_stage));
        assert_eq!(defaults["pipeline_id"], Value::Int(expected_pipeline));
        assert_eq!(defaults["deal_currency_id"], Value::Int(currency));
        assert_eq!(defaults["probability"], Value::Int(10));
        let channel = env
            .records("crm.pipeline")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Channel".into()))],
            )
            .await
            .unwrap();
        let channel_stage = env
            .records("crm.stage")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Prospecting".into()))
                        .set_cell("pipeline_id", Cell::Id(channel.int().unwrap()))
                        .set_cell("probability", Cell::Int(42)),
                ],
            )
            .await
            .unwrap();
        let map = |entries: Vec<(String, Value)>| {
            Value::Map(std::sync::Arc::new(
                entries.into_iter().collect::<erp_sdk::ValueMap>(),
            ))
        };
        let spec = map(want
            .iter()
            .map(|field| (field.clone(), map(Vec::new())))
            .collect());
        let values = map(vec![
            ("company_id".to_owned(), Value::Int(world.company)),
            ("stage_id".to_owned(), Value::Int(expected_stage)),
            ("pipeline_id".to_owned(), Value::Int(channel.int().unwrap())),
        ]);
        let changed = leads
            .web_call(
                &mut tx,
                "onchange",
                &map(vec![
                    ("values".to_owned(), values),
                    (
                        "field_names".to_owned(),
                        Value::list([Value::str("pipeline_id")]),
                    ),
                    ("fields_spec".to_owned(), spec),
                ]),
            )
            .await
            .unwrap();
        let result = changed.dict().unwrap().get("value").unwrap();
        assert_eq!(
            result.dict().unwrap().get("stage_id").unwrap(),
            Value::Int(channel_stage.int().unwrap())
        );
        let team = env
            .records("crm.team")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Channel sales".into()))
                        .set_cell("crm_pipeline_id", Cell::Id(channel.int().unwrap()))
                        .set_commands("crm_pipeline_ids", [Command::set([id(expected_pipeline)])]),
                ],
            )
            .await
            .unwrap();
        let intake = leads.with_context([("default_team_id", Value::Int(team.int().unwrap()))]);
        let legacy = intake
            .create(
                &mut tx,
                vec![
                    RawVals::new().set_cell("name", Cell::Str("Historical channel enquiry".into())),
                ],
            )
            .await
            .unwrap();
        channel
            .write(
                &mut tx,
                RawVals::new().set_cell("active", Cell::Bool(false)),
            )
            .await
            .unwrap();
        assert_eq!(
            legacy.cell(&mut tx, "pipeline_id").await.unwrap(),
            Cell::Id(channel.int().unwrap())
        );
        let current = intake
            .default_get(&mut tx, &["pipeline_id", "stage_id"])
            .await
            .unwrap();
        assert_eq!(current["pipeline_id"], Value::Int(expected_pipeline));
        assert_eq!(current["stage_id"], Value::Int(expected_stage));
        assert!(
            tx.savepoint(async |tx| intake
                .create(
                    tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", Cell::Str("Archived channel enquiry".into()))
                            .set_cell("pipeline_id", Cell::Id(channel.int().unwrap()))
                    ]
                )
                .await)
                .await
                .is_err()
        );
        team.write(
            &mut tx,
            RawVals::new().set_commands("crm_pipeline_ids", [Command::set(Vec::<RecId>::new())]),
        )
        .await
        .unwrap();
        assert!(intake.default_get(&mut tx, &["pipeline_id"]).await.is_err());
        team.write(
            &mut tx,
            RawVals::new().set_cell("active", Cell::Bool(false)),
        )
        .await
        .unwrap();
        let lead = leads
            .with_env(env.with_context([("default_probability", Value::Int(26))]))
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Independent buyer".into()))
                        .set_cell("contact_name", Cell::Str("Buyer".into()))
                        .set_cell("phone", Cell::Str("+62 123 456789".into())),
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            lead.cell(&mut tx, "probability").await.unwrap(),
            Cell::Int(26)
        );
        let amount = erp_fields::Decimal::from(160);
        let stage = xmlid(&mut tx, "crm", "stage_negotiate").await;
        let wizard_action: Value = lead.call(&mut tx, "action_qualify", ()).await.unwrap();
        let wizard = env
            .records("crm.qualify.wizard")
            .unwrap()
            .browse([action_record(&wizard_action)])
            .unwrap();
        let action: Value = wizard.call(&mut tx, "action_convert", ()).await.unwrap();
        assert_eq!(action_record(&action), lead.int().unwrap());
        let customer = lead.cell(&mut tx, "partner_id").await.unwrap();
        assert!(matches!(customer, Cell::Id(_)));
        let again: Value = wizard.call(&mut tx, "action_convert", ()).await.unwrap();
        assert_eq!(action_record(&again), lead.int().unwrap());
        assert_eq!(lead.cell(&mut tx, "partner_id").await.unwrap(), customer);
        assert_eq!(
            lead.cell(&mut tx, "originated_as_lead").await.unwrap(),
            Cell::Bool(true)
        );
        let initial_stage = lead.cell(&mut tx, "stage_id").await.unwrap();
        assert!(
            tx.savepoint(async |tx| lead
                .write(tx, RawVals::new().set_cell("stage_id", Cell::Id(stage)))
                .await)
                .await
                .is_err()
        );
        assert_eq!(lead.cell(&mut tx, "stage_id").await.unwrap(), initial_stage);
        lead.write(
            &mut tx,
            RawVals::new()
                .set_cell("stage_id", Cell::Id(stage))
                .set_cell("probability", Cell::Int(68))
                .set_cell("date_deadline", Cell::Date(erp_fields::Date::today()))
                .set_cell("expected_revenue", Cell::Decimal(amount)),
        )
        .await
        .unwrap();
        assert_eq!(
            lead.cell(&mut tx, "probability").await.unwrap(),
            Cell::Int(68)
        );
        assert_eq!(
            lead.cell(&mut tx, "forecast_category").await.unwrap(),
            Cell::Str("commit".into())
        );
        // A manual win needs an accountable salesperson; automatic confirmation may supply one.
        assert!(
            tx.savepoint(async |tx| lead
                .call::<_, ()>(tx, "action_win", ("Signed contract".to_owned(),))
                .await)
                .await
                .is_err()
        );
        admin(&mut tx).await;
        let seller = user(&mut tx, "crm.manual.winner", "group_sale_salesman").await;
        lead.write(
            &mut tx,
            RawVals::new().set_cell("user_id", Cell::Id(seller)),
        )
        .await
        .unwrap();
        let _: () = lead
            .call(
                &mut tx,
                "action_win",
                ("Signed order outside ERP".to_owned(),),
            )
            .await
            .unwrap();
        assert_eq!(
            lead.cell(&mut tx, "won_amount").await.unwrap(),
            Cell::Decimal(amount)
        );
        let _: () = lead
            .call(&mut tx, "action_win", ("Retry".to_owned(),))
            .await
            .unwrap();
        assert_eq!(lead.cell(&mut tx, "won_count").await.unwrap(), Cell::Int(1));
        let _: () = lead.call(&mut tx, "action_reopen", ()).await.unwrap();
        assert_eq!(lead.cell(&mut tx, "won_count").await.unwrap(), Cell::Int(0));
        assert_eq!(
            lead.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("open".into())
        );
        let history = env
            .records("crm.stage.history")
            .unwrap()
            .search(
                &mut tx,
                &erp_sdk::Domain::field("lead_id")
                    .unwrap()
                    .eq(lead.int().unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(history.len(), 3);
        let retained = env
            .records("crm.stage.history")
            .unwrap()
            .search(
                &mut tx,
                &(erp_sdk::Domain::field("lead_id")
                    .unwrap()
                    .eq(lead.int().unwrap())
                    & erp_sdk::Domain::field("outcome").unwrap().eq("won")),
            )
            .await
            .unwrap();
        assert_eq!(
            retained
                .ensure_one()
                .unwrap()
                .cell(&mut tx, "closing_amount")
                .await
                .unwrap(),
            Cell::Decimal(amount)
        );
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_second_claim_cannot_steal_a_locked_or_already_owned_lead() {
    run(async {
        let (db, installed) = install_crm().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let w = world(&mut setup).await;
        admin(&mut setup).await;
        let first = user(&mut setup, "crm.claim.one", "group_sale_salesman").await;
        let second = user(&mut setup, "crm.claim.two", "group_sale_salesman").await;
        let tid = team(&mut setup, "Shared inbox", first).await;
        setup
            .env()
            .records("crm.team.member")
            .unwrap()
            .create(
                &mut setup,
                vec![
                    RawVals::new()
                        .set_cell("crm_team_id", Cell::Id(tid))
                        .set_cell("user_id", Cell::Id(second)),
                ],
            )
            .await
            .unwrap();
        let queue = setup
            .env()
            .with_company(w.company)
            .unwrap()
            .records("crm.lead")
            .unwrap()
            .create(
                &mut setup,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Shared queue".into()))
                        .set_cell("team_id", Cell::Id(tid)),
                ],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);
        let orm = policy_orm(&db, &installed).await;
        let ctx = Context::new().with_company_id(w.company);
        let mut left = orm
            .begin_with(erp_orm::UserId::new(first).unwrap(), ctx.clone())
            .await
            .unwrap();
        let mut right = orm
            .begin_with(erp_orm::UserId::new(second).unwrap(), ctx.clone())
            .await
            .unwrap();
        let a = left
            .env()
            .records("crm.lead")
            .unwrap()
            .browse([queue])
            .unwrap();
        let b = right
            .env()
            .records("crm.lead")
            .unwrap()
            .browse([queue])
            .unwrap();
        let _: () = a.call(&mut left, "action_claim", ()).await.unwrap();
        let err = b
            .call::<_, ()>(&mut right, "action_claim", ())
            .await
            .unwrap_err();
        assert_eq!(err.kind(), ErrorKind::Lock);
        right.rollback().await.unwrap();
        drop(right);
        left.commit().await.unwrap();
        drop(left);
        let mut retry = orm
            .begin_with(erp_orm::UserId::new(second).unwrap(), ctx)
            .await
            .unwrap();
        let b = retry
            .env()
            .records("crm.lead")
            .unwrap()
            .browse([queue])
            .unwrap();
        assert!(
            b.call::<_, ()>(&mut retry, "action_claim", ())
                .await
                .is_err()
        );
        retry.rollback().await.unwrap();
        drop(retry);
        let mut audit = installed.begin(SUPERUSER_ID).await.unwrap();
        assert_eq!(
            audit
                .env()
                .records("crm.lead")
                .unwrap()
                .browse([queue])
                .unwrap()
                .cell(&mut audit, "user_id")
                .await
                .unwrap(),
            Cell::Id(first)
        );
        audit.rollback().await.unwrap();
    });
}

#[test]
fn routing_uses_the_matching_team_and_never_exposes_another_companys_pipeline() {
    run(async {
        let (db, installed) = install_crm().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let w = world(&mut setup).await;
        admin(&mut setup).await;
        let first = user(&mut setup, "route.first", "group_sale_salesman_all_leads").await;
        let second = user(&mut setup, "route.second", "group_sale_salesman").await;
        let team_id = team(&mut setup, "Distribution", first).await;
        let env = setup.env().with_company(w.company).unwrap();
        let second_member = env
            .records("crm.team.member")
            .unwrap()
            .create(
                &mut setup,
                vec![
                    RawVals::new()
                        .set_cell("crm_team_id", Cell::Id(team_id))
                        .set_cell("user_id", Cell::Id(second)),
                ],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        let rule = env
            .records("crm.rule")
            .unwrap()
            .create(
                &mut setup,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Web enquiries".into()))
                        .set_cell("source", Cell::Str("Web".into()))
                        .set_cell("team_id", Cell::Id(team_id))
                        .set_cell("company_id", Cell::Id(w.company))
                        .set_cell("points", Cell::Int(35)),
                ],
            )
            .await
            .unwrap();
        let leads = env.records("crm.lead").unwrap();
        let routed = leads
            .create(
                &mut setup,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Web prospect 1".into()))
                        .set_cell("source", Cell::Str("web".into())),
                    RawVals::new()
                        .set_cell("name", Cell::Str("Web prospect 2".into()))
                        .set_cell("source", Cell::Str(" Web ".into())),
                ],
            )
            .await
            .unwrap();
        let mut assignees = routed.cells(&mut setup, "user_id").await.unwrap();
        assert_eq!(assignees.remove(0), Cell::Id(first));
        assert_eq!(assignees, vec![Cell::Id(second)]);
        assert_eq!(
            routed.cells(&mut setup, "score").await.unwrap(),
            vec![Cell::Int(35); 2]
        );
        // Action defaults participate in routing exactly as values entered on the form.
        let defaulted = leads.with_context([("default_source", Value::str("web"))]);
        let r = defaulted
            .create(
                &mut setup,
                vec![RawVals::new().set_cell("name", Cell::Str("Inbound from campaign".into()))],
            )
            .await
            .unwrap();
        assert_eq!(
            r.cell(&mut setup, "user_id").await.unwrap(),
            Cell::Id(first)
        );
        assert_eq!(
            rule.cell(&mut setup, "cursor_position").await.unwrap(),
            Cell::Int(1)
        );
        rule.write(&mut setup, RawVals::new().set_cell("points", Cell::Int(12)))
            .await
            .unwrap();
        assert_eq!(
            routed.cells(&mut setup, "score").await.unwrap(),
            vec![Cell::Int(12); 2]
        );
        env.records("crm.team")
            .unwrap()
            .browse([team_id])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_cell("active", Cell::Bool(false)),
            )
            .await
            .unwrap();
        let queued = defaulted
            .create(
                &mut setup,
                vec![
                    RawVals::new().set_cell("name", Cell::Str("Inbound after team archive".into())),
                ],
            )
            .await
            .unwrap();
        assert_ne!(
            queued.cell(&mut setup, "team_id").await.unwrap(),
            Cell::Id(team_id)
        );
        assert_eq!(
            queued.cell(&mut setup, "user_id").await.unwrap(),
            Cell::Null
        );
        assert_eq!(
            queued.cell(&mut setup, "score").await.unwrap(),
            Cell::Int(12)
        );
        env.records("crm.team")
            .unwrap()
            .browse([team_id])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_cell("active", Cell::Bool(true)),
            )
            .await
            .unwrap();
        let companies = setup.env().records("res.company").unwrap();
        let currency = companies
            .browse([w.company])
            .unwrap()
            .cell(&mut setup, "currency_id")
            .await
            .unwrap();
        let other = companies
            .create(
                &mut setup,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Other CRM tenant".into()))
                        .set_cell("currency_id", currency),
                ],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        let other_env = env.with_company(other).unwrap();
        let foreign = other_env
            .records("crm.lead")
            .unwrap()
            .create(
                &mut setup,
                vec![RawVals::new().set_cell("name", Cell::Str("Private opportunity".into()))],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        setup.commit().await.unwrap();
        let orm = policy_orm(&db, &installed).await;
        let mut personal = orm
            .begin_with(
                erp_orm::UserId::new(second).unwrap(),
                Context::new().with_company_id(w.company),
            )
            .await
            .unwrap();
        let intake = personal.env().records("crm.lead").unwrap();
        let interactive = intake.with_context([("crm_personal_form", Value::Bool(true))]);
        let mut own = interactive
            .default_get(&mut personal, &["user_id"])
            .await
            .unwrap();
        assert_eq!(own.get("user_id"), Some(&Value::Int(second)));
        own.insert("name".to_owned(), Value::str("Personal lead"));
        own.insert("source".to_owned(), Value::str("Web"));
        let own = interactive
            .web_save(
                &mut personal,
                erp_orm::WebSave {
                    vals: own,
                    specification: erp_orm::Spec::new().field("user_id").field("name"),
                    next_id: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            own[0].dict().unwrap().get("user_id").unwrap(),
            Value::Int(second)
        );
        assert_eq!(
            own[0].dict().unwrap().get("name").unwrap(),
            Value::str("Personal lead")
        );
        let from_rep = intake
            .with_context([
                ("default_source", Value::str("web")),
                ("crm_personal_form", Value::Bool(true)),
                ("import_file", Value::Bool(true)),
            ])
            .create(
                &mut personal,
                vec![
                    RawVals::new().set_cell("name", Cell::Str("Submitted by sales".into())),
                    RawVals::new().set_cell("name", Cell::Str("Submitted for a colleague".into())),
                ],
            )
            .await
            .unwrap();
        let mine = intake
            .search(
                &mut personal,
                &erp_sdk::Domain::condition("id", erp_sdk::Operator::In, from_rep.ids()).unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            mine.ensure_one()
                .unwrap()
                .cell(&mut personal, "user_id")
                .await
                .unwrap(),
            Cell::Id(second)
        );
        let from_rep = from_rep.ids();
        let submitted_name = "Routed wizard submission for colleague";
        let submitted = erp_sdk::Domain::field("name").unwrap().eq(submitted_name);
        for name in ["Routed wizard submission for self", submitted_name] {
            let wizard = personal
                .env()
                .records("crm.submit.wizard")
                .unwrap()
                .create(
                    &mut personal,
                    vec![
                        RawVals::new()
                            .set_cell("name", Cell::Str(name.into()))
                            .set_cell("source", Cell::Str("Web".into())),
                    ],
                )
                .await
                .unwrap();
            let receipt: Value = wizard
                .call(&mut personal, "action_submit", ())
                .await
                .unwrap();
            let Value::Json(body) = &receipt else {
                panic!("submission receipt")
            };
            assert_eq!(body["tag"], "display_notification");
            assert!(body.get("res_id").is_none());
            let again: Value = wizard
                .call(&mut personal, "action_submit", ())
                .await
                .unwrap();
            assert_eq!(receipt, again);
            assert!(
                personal
                    .savepoint(async |tx| {
                        wizard
                            .write(
                                tx,
                                RawVals::new()
                                    .set_cell("name", Cell::Str("Changed after submission".into())),
                            )
                            .await
                    })
                    .await
                    .is_err()
            );
        }
        assert_eq!(
            intake
                .search_count(&mut personal, &submitted, None)
                .await
                .unwrap(),
            0
        );
        personal.commit().await.unwrap();
        let mut active = orm
            .begin_with(
                erp_orm::UserId::new(first).unwrap(),
                Context::new().with_company_id(w.company),
            )
            .await
            .unwrap();
        let visible = active
            .env()
            .records("crm.lead")
            .unwrap()
            .search(
                &mut active,
                &erp_sdk::Domain::condition(
                    "id",
                    erp_sdk::Operator::In,
                    [routed.ids(), vec![foreign]].concat(),
                )
                .unwrap(),
            )
            .await
            .unwrap()
            .ids();
        assert_eq!(visible.len(), 2);
        assert!(!visible.contains(&foreign));
        let received = active
            .env()
            .records("crm.lead")
            .unwrap()
            .search(&mut active, &submitted)
            .await
            .unwrap();
        assert_eq!(
            received
                .ensure_one()
                .unwrap()
                .cell(&mut active, "user_id")
                .await
                .unwrap(),
            Cell::Id(first)
        );
        let owners = active
            .env()
            .records("crm.lead")
            .unwrap()
            .browse(from_rep)
            .unwrap()
            .cells(&mut active, "user_id")
            .await
            .unwrap();
        assert!(owners.contains(&Cell::Id(first)));
        assert!(owners.contains(&Cell::Id(second)));
        // A sales manager can assign from the visible team directory without reading private accounts.
        let assigned = active
            .env()
            .records("crm.lead")
            .unwrap()
            .browse([routed.ids()[0]])
            .unwrap();
        assigned
            .write(
                &mut active,
                RawVals::new().set_cell("salesperson_member_id", Cell::Id(second_member)),
            )
            .await
            .unwrap();
        assert_eq!(
            assigned.cell(&mut active, "user_id").await.unwrap(),
            Cell::Id(second)
        );
        assert_eq!(
            assigned.cell(&mut active, "team_id").await.unwrap(),
            Cell::Id(team_id)
        );
        active.rollback().await.unwrap();
    });
}

#[test]
fn a_duplicate_is_an_open_deal_without_the_outcome_of_the_original() {
    run(async {
        let (db, installed) = install_crm().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let w = world(&mut setup).await;
        admin(&mut setup).await;
        let seller = user(&mut setup, "crm.duplicate", "group_sale_salesman").await;
        let team_id = team(&mut setup, "Branches", seller).await;
        let first = xmlid(&mut setup, "crm", "stage_prospect").await;
        let late = xmlid(&mut setup, "crm", "stage_negotiate").await;
        setup.commit().await.unwrap();
        drop(setup);
        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm
            .begin_with(
                erp_orm::UserId::new(seller).unwrap(),
                Context::new().with_company_id(w.company),
            )
            .await
            .unwrap();
        let env = tx.env();
        for (kind, outcome) in [
            ("lead", None),
            ("opportunity", None),
            ("opportunity", Some("action_win")),
            ("opportunity", Some("action_lose")),
        ] {
            let original = env
                .records("crm.lead")
                .unwrap()
                .create(
                    &mut tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", Cell::Str("Service contract".into()))
                            .set_cell("kind", Cell::Str(kind.into()))
                            .set_cell("user_id", Cell::Id(seller))
                            .set_cell("team_id", Cell::Id(team_id))
                            .set_cell("partner_id", Cell::Id(w.customer))
                            .set_cell("phone", Cell::Str("+62 812 3456 7890".into()))
                            .set_cell("date_deadline", Cell::Date(erp_fields::Date::today()))
                            .set_cell("deal_amount", Cell::Decimal(120_000_000.into())),
                    ],
                )
                .await
                .unwrap();
            original
                .write(&mut tx, RawVals::new().set_cell("stage_id", Cell::Id(late)))
                .await
                .unwrap();
            env.records("crm.lead.contact")
                .unwrap()
                .create(
                    &mut tx,
                    vec![
                        RawVals::new()
                            .set_cell("lead_id", Cell::Id(original.int().unwrap()))
                            .set_cell("partner_id", Cell::Id(w.customer)),
                    ],
                )
                .await
                .unwrap();
            for (field, expected) in [
                ("probability", Cell::Int(85)),
                ("forecast_category", Cell::Str("commit".into())),
            ] {
                assert_eq!(
                    original.cell(&mut tx, field).await.unwrap(),
                    expected,
                    "{kind} {outcome:?} {field}"
                );
            }
            if let Some(action) = outcome {
                let _: () = original
                    .call(&mut tx, action, ("Decided".to_owned(),))
                    .await
                    .unwrap();
            }
            let copy = original.copy(&mut tx, None).await.unwrap();
            assert_ne!(copy.ids(), original.ids());
            for field in [
                "kind",
                "partner_id",
                "phone",
                "deal_amount",
                "deal_currency_id",
                "expected_revenue",
                "date_deadline",
                "pipeline_id",
                "user_id",
                "team_id",
            ] {
                assert_eq!(
                    copy.cell(&mut tx, field).await.unwrap(),
                    original.cell(&mut tx, field).await.unwrap(),
                    "{kind} {outcome:?} {field}"
                );
            }
            for (field, expected) in [
                ("state", Cell::Str("open".into())),
                ("stage_id", Cell::Id(first)),
                ("forecast_category", Cell::Str("pipeline".into())),
                ("probability", Cell::Int(10)),
                ("weighted_revenue", Cell::Decimal(12_000_000.into())),
                ("originated_as_lead", Cell::Bool(kind == "lead")),
                ("closed_date", Cell::Null),
                ("close_reason", Cell::Null),
                ("won_user_id", Cell::Null),
                ("won_team_id", Cell::Null),
                ("won_currency_id", Cell::Null),
                ("won_rate", Cell::Null),
                ("won_count", Cell::Int(0)),
            ] {
                assert_eq!(
                    copy.cell(&mut tx, field).await.unwrap(),
                    expected,
                    "{kind} {outcome:?} {field}"
                );
            }
            assert!(!matches!(
                copy.cell(&mut tx, "won_amount").await.unwrap(),
                Cell::Decimal(amount) if amount != erp_fields::Decimal::ZERO
            ));
            let contact = copy.related(&mut tx, "contact_role_ids").await.unwrap();
            let contact = contact.ensure_one().unwrap();
            assert_eq!(
                contact.cell(&mut tx, "partner_id").await.unwrap(),
                Cell::Id(w.customer)
            );
            let visit = copy.related(&mut tx, "history_ids").await.unwrap();
            let visit = visit.ensure_one().unwrap();
            assert_eq!(visit.cell(&mut tx, "exited_at").await.unwrap(), Cell::Null);
            assert_eq!(
                visit.cell(&mut tx, "stage_id").await.unwrap(),
                Cell::Id(first)
            );
        }
        tx.rollback().await.unwrap();
    });
}

/// The values the form of a new record saves: every default, and empty for the other fields.
async fn new_form(tx: &mut Transaction, model: &Records) -> erp_sdk::ValueMap {
    let fields = [
        "kind",
        "company_id",
        "team_id",
        "user_id",
        "salesperson_member_id",
        "pipeline_id",
        "stage_id",
        "probability",
        "forecast_category",
        "deal_currency_id",
        "deal_amount",
    ];
    let mut values = model.default_get(tx, &fields).await.unwrap();
    for field in fields {
        values.entry(field.to_owned()).or_insert(Value::False);
    }
    values
}

#[test]
fn rules_assign_a_lead_typed_by_a_manager_and_the_salesperson_brings_the_team() {
    run(async {
        let (db, installed) = install_crm().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let w = world(&mut setup).await;
        admin(&mut setup).await;
        let manager = user(&mut setup, "crm.north.manager", "group_sale_manager").await;
        let seller = user(&mut setup, "crm.south.seller", "group_sale_salesman").await;
        let north = team(&mut setup, "North", manager).await;
        let south = team(&mut setup, "South", seller).await;
        let env = setup.env().with_company(w.company).unwrap();
        env.records("crm.rule")
            .unwrap()
            .create(
                &mut setup,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Web to South".into()))
                        .set_cell("source", Cell::Str("Web".into()))
                        .set_cell("team_id", Cell::Id(south))
                        .set_cell("company_id", Cell::Id(w.company)),
                ],
            )
            .await
            .unwrap();
        let projects = env
            .records("crm.pipeline")
            .unwrap()
            .create(
                &mut setup,
                vec![RawVals::new().set_cell("name", Cell::Str("Projects".into()))],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        let survey = env
            .records("crm.stage")
            .unwrap()
            .create(
                &mut setup,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Survey".into()))
                        .set_cell("pipeline_id", Cell::Id(projects))
                        .set_cell("probability", Cell::Int(35)),
                ],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        let direct = xmlid(&mut setup, "crm", "pipeline_direct").await;
        setup.commit().await.unwrap();
        drop(setup);
        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm
            .begin_with(
                erp_orm::UserId::new(manager).unwrap(),
                Context::new().with_company_id(w.company),
            )
            .await
            .unwrap();
        let leads = tx.env().records("crm.lead").unwrap();
        let membership = tx
            .env()
            .records("crm.team.member")
            .unwrap()
            .search(
                &mut tx,
                &erp_sdk::Domain::field("user_id").unwrap().eq(seller),
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        let form = leads.with_context([("default_kind", Value::str("lead"))]);
        let typed = async |tx: &mut Transaction, source: &str, team: Option<i64>| {
            let mut values = new_form(tx, &form).await;
            values.insert("name".to_owned(), Value::str("Typed enquiry"));
            values.insert("source".to_owned(), Value::str(source));
            if let Some(team) = team {
                values.insert("team_id".to_owned(), Value::Int(team));
            }
            let saved = form
                .web_save(
                    tx,
                    erp_orm::WebSave {
                        vals: values,
                        specification: erp_orm::Spec::new().field("name"),
                        next_id: None,
                    },
                )
                .await
                .unwrap();
            let Value::Int(lead) = saved[0].dict().unwrap().get("id").unwrap() else {
                panic!("a saved lead has an id");
            };
            leads.browse([lead]).unwrap()
        };

        let routed = typed(&mut tx, "web", None).await;
        for (field, expected) in [
            ("team_id", Cell::Id(south)),
            ("user_id", Cell::Id(seller)),
            ("salesperson_member_id", Cell::Id(membership)),
            ("pipeline_id", Cell::Id(direct)),
            ("probability", Cell::Int(10)),
        ] {
            assert_eq!(routed.cell(&mut tx, field).await.unwrap(), expected);
        }
        // A team chosen on the form stays, and so does the submitter's team without a rule.
        let chosen = typed(&mut tx, "web", Some(north)).await;
        let unmatched = typed(&mut tx, "Phone", None).await;
        for lead in [chosen, unmatched] {
            assert_eq!(many2one(&mut tx, &lead, "team_id").await, Some(north));
            assert_eq!(many2one(&mut tx, &lead, "user_id").await, None);
        }

        // The team of the rule works in its own pipeline, not in the one the form proposed.
        tx.env()
            .records("crm.team")
            .unwrap()
            .browse([south])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("crm_pipeline_id", Cell::Id(projects)),
            )
            .await
            .unwrap();
        let moved = typed(&mut tx, "web", None).await;
        for (field, expected) in [
            ("team_id", Cell::Id(south)),
            ("user_id", Cell::Id(seller)),
            ("pipeline_id", Cell::Id(projects)),
            ("stage_id", Cell::Id(survey)),
            ("probability", Cell::Int(35)),
        ] {
            assert_eq!(moved.cell(&mut tx, field).await.unwrap(), expected);
        }

        // An opportunity still starts in the manager's own team, unless it names a salesperson.
        let opportunities = leads.with_context([("default_kind", Value::str("opportunity"))]);
        assert_eq!(
            opportunities
                .default_get(&mut tx, &["team_id"])
                .await
                .unwrap()
                .get("team_id"),
            Some(&Value::Int(north))
        );
        let imported = leads
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Imported deal".into()))
                        .set_cell("kind", Cell::Str("opportunity".into()))
                        .set_cell("deal_amount", Cell::Decimal(10.into()))
                        .set_cell("user_id", Cell::Id(seller)),
                    RawVals::new()
                        .set_cell("name", Cell::Str("Unowned deal".into()))
                        .set_cell("kind", Cell::Str("opportunity".into())),
                ],
            )
            .await
            .unwrap();
        assert_eq!(
            imported.cells(&mut tx, "team_id").await.unwrap(),
            [Cell::Id(south), Cell::Id(north)]
        );
        assert_eq!(
            imported
                .cells(&mut tx, "salesperson_member_id")
                .await
                .unwrap(),
            [Cell::Id(membership), Cell::Null]
        );
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_submitted_lead_finds_its_customer_and_its_campaign_source() {
    run(async {
        let (db, installed) = install_crm().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let w = world(&mut setup).await;
        admin(&mut setup).await;
        let seller = user(&mut setup, "crm.phone", "group_sale_salesman").await;
        team(&mut setup, "Phones", seller).await;
        let indonesia = xmlid(&mut setup, "base", "id").await;
        let own = xmlid(&mut setup, "base", "main_partner").await;
        setup
            .env()
            .with_company(w.company)
            .unwrap()
            .records("res.partner")
            .unwrap()
            .browse([own])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_cell("country_id", Cell::Id(indonesia)),
            )
            .await
            .unwrap();
        let mut customers = Vec::new();
        for (name, phone) in [
            ("Toko Makmur", "+62 812-3456-7890"),
            ("Toko Sentosa", "0813 1111 2222"),
        ] {
            customers.push(
                partner(
                    &mut setup,
                    RawVals::new()
                        .set_cell("name", Cell::Str(name.into()))
                        .set_cell("phone", Cell::Str(phone.into())),
                )
                .await,
            );
        }
        let exhibition = setup
            .env()
            .records("utm.source")
            .unwrap()
            .create(
                &mut setup,
                vec![RawVals::new().set_cell("name", Cell::Str("Exhibition Jakarta".into()))],
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);
        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm
            .begin_with(
                erp_orm::UserId::new(seller).unwrap(),
                Context::new().with_company_id(w.company),
            )
            .await
            .unwrap();
        let env = tx.env();
        for (name, phone, source, customer, known) in [
            (
                "Written locally",
                "0812 3456 7890",
                " exhibition jakarta",
                customers[0],
                Some(exhibition),
            ),
            (
                "Written internationally",
                "+62 813-1111-2222",
                "Exhibition%",
                customers[1],
                None,
            ),
        ] {
            let wizard = env
                .records("crm.submit.wizard")
                .unwrap()
                .create(
                    &mut tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", Cell::Str(name.into()))
                            .set_cell("company_name", Cell::Str("Toko".into()))
                            .set_cell("phone", Cell::Str(phone.into()))
                            .set_cell("source", Cell::Str(source.into())),
                    ],
                )
                .await
                .unwrap();
            let _: Value = wizard.call(&mut tx, "action_submit", ()).await.unwrap();
            let lead = env
                .records("crm.lead")
                .unwrap()
                .search(&mut tx, &erp_sdk::Domain::field("name").unwrap().eq(name))
                .await
                .unwrap();
            assert_eq!(many2one(&mut tx, &lead, "source_id").await, known);
            assert_eq!(text(&mut tx, &lead, "source").await.trim(), source.trim());
            let action: Value = lead.call(&mut tx, "action_qualify", ()).await.unwrap();
            let wizard = env
                .records("crm.qualify.wizard")
                .unwrap()
                .browse([action_record(&action)])
                .unwrap();
            assert_eq!(text(&mut tx, &wizard, "choice").await, "existing");
            assert_eq!(
                many2one(&mut tx, &wizard, "partner_id").await,
                Some(customer)
            );
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_sales_manager_deletes_wrong_leads_but_no_win_and_no_quoted_deal() {
    run(async {
        let (db, installed) = install_crm().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let w = world(&mut setup).await;
        admin(&mut setup).await;
        let manager = user(&mut setup, "crm.cleanup.manager", "group_sale_manager").await;
        let seller = user(&mut setup, "crm.cleanup.seller", "group_sale_salesman").await;
        let env = setup.env().with_company(w.company).unwrap();
        let mut records = Vec::new();
        for (name, kind) in [
            ("Duplicate enquiry", "lead"),
            ("Won deal", "opportunity"),
            ("Quoted deal", "opportunity"),
        ] {
            records.push(
                env.records("crm.lead")
                    .unwrap()
                    .create(
                        &mut setup,
                        vec![
                            RawVals::new()
                                .set_cell("name", Cell::Str(name.into()))
                                .set_cell("kind", Cell::Str(kind.into()))
                                .set_cell("user_id", Cell::Id(seller))
                                .set_cell("partner_id", Cell::Id(w.customer)),
                        ],
                    )
                    .await
                    .unwrap(),
            );
        }
        let _: () = records[1]
            .call(&mut setup, "action_win", ("Signed".to_owned(),))
            .await
            .unwrap();
        let _: Value = records[2]
            .call(&mut setup, "action_create_quotation", ())
            .await
            .unwrap();
        let [wrong, won, quoted] = [0, 1, 2].map(|i: usize| records[i].int().unwrap());
        setup.commit().await.unwrap();
        drop(setup);
        let orm = policy_orm(&db, &installed).await;
        let context = Context::new().with_company_id(w.company);
        let delete = async |tx: &mut Transaction, ids: Vec<i64>| {
            let leads = tx.env().records("crm.lead").unwrap().browse(ids).unwrap();
            tx.savepoint(async move |tx| {
                leads.unlink(tx).await?;
                tx.flush().await
            })
            .await
        };
        let mut tx = orm
            .begin_with(erp_orm::UserId::new(seller).unwrap(), context.clone())
            .await
            .unwrap();
        assert_eq!(
            delete(&mut tx, vec![wrong])
                .await
                .unwrap_err()
                .kind()
                .http_status(),
            403
        );
        tx.rollback().await.unwrap();
        drop(tx);

        let mut tx = orm
            .begin_with(erp_orm::UserId::new(manager).unwrap(), context)
            .await
            .unwrap();
        let leads = tx.env().records("crm.lead").unwrap();
        // What Sales Conversion counts as received.
        let received = erp_sdk::Domain::field("originated_as_lead")
            .unwrap()
            .eq(true);
        let before = leads.search_count(&mut tx, &received, None).await.unwrap();
        refused(
            delete(&mut tx, vec![wrong, won]).await,
            ErrorKind::UserError,
            "Reopen it before deleting it",
        );
        refused(
            delete(&mut tx, vec![quoted]).await,
            ErrorKind::UserError,
            "has quotations or orders",
        );
        delete(&mut tx, vec![wrong]).await.unwrap();
        assert_eq!(
            leads.search_count(&mut tx, &received, None).await.unwrap(),
            before - 1
        );
        let visits: i64 = tx
            .query(
                "SELECT count(*)::int8 FROM crm_stage_history WHERE lead_id = $1",
                &[&wrong],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(visits, 0);
        let mistaken = leads.browse([won]).unwrap();
        let _: () = mistaken.call(&mut tx, "action_reopen", ()).await.unwrap();
        delete(&mut tx, vec![won]).await.unwrap();
        tx.commit().await.unwrap();
    });
}
