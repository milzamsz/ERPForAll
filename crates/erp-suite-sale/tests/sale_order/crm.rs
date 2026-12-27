// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

fn returned_form(action: &Value, model: &str) -> i64 {
    let Value::Map(values) = action else {
        panic!("expected a window")
    };
    assert_eq!(values["type"], Value::str("ir.actions.act_window"));
    assert_eq!(values["target"], Value::str("current"));
    assert_eq!(values["res_model"], Value::str(model));
    assert_eq!(
        values["views"],
        Value::list([Value::list([Value::False, Value::str("form")])])
    );
    let Value::Int(id) = values["res_id"] else {
        panic!("expected an existing record")
    };
    id
}

async fn review_count(tx: &mut Transaction, opportunity: i64) -> i64 {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT COUNT(*)::int8 FROM mail_activity a
              JOIN ir_model_data d ON d.res_id=a.activity_type_id AND d.model='mail.activity.type'
              WHERE d.module='sale_crm' AND d.name='activity_review_cancelled_booking'
                AND a.res_model='crm.lead' AND a.res_id=$1 AND a.active",
        &[&opportunity],
    )
    .await
    .unwrap()[0]
        .get(0)
}

#[test]
fn confirming_and_cancelling_multiple_linked_orders_updates_the_deal_once() {
    run(async {
        let (db, system, _) = cloned_sale_system().await;
        // Installing CRM after Sales must activate the bridge on an existing database.
        let install = Box::pin(system.button_immediate_install(
            &system.system_env(Context::new()),
            &[ModuleName::new("crm").unwrap()],
        ))
        .await
        .unwrap();
        assert!(install.post_commit.is_clean());
        let orm = install.orm;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let forecast = xmlid(&mut tx, "crm", "forecast_report").await;
        let booking_line = xmlid(&mut tx, "sale_crm", "forecast_bookings").await;
        let booking_expr = xmlid(&mut tx, "sale_crm", "forecast_booking_amount").await;
        let line = tx
            .env()
            .records("reporting.report.line")
            .unwrap()
            .browse([booking_line])
            .unwrap();
        assert_eq!(
            line.cell(&mut tx, "report_id").await.unwrap(),
            Cell::Id(forecast)
        );
        assert_eq!(
            line.cell(&mut tx, "groupby").await.unwrap(),
            Cell::Str("team_id,user_id".into())
        );
        let expr = tx
            .env()
            .records("reporting.report.expression")
            .unwrap()
            .browse([booking_expr])
            .unwrap();
        assert_eq!(
            expr.cell(&mut tx, "field").await.unwrap(),
            Cell::Str("crm_booking_amount".into())
        );
        assert_eq!(
            expr.cell(&mut tx, "date_field").await.unwrap(),
            Cell::Str("date_order".into())
        );
        let world = world(&mut tx).await;
        admin(&mut tx).await;
        let seller = user(&mut tx, "crm-integration-sales", "group_sale_salesman").await;
        let outsider = user(&mut tx, "crm-outsider", "group_sale_salesman").await;
        let team = team(&mut tx, "CRM direct", seller).await;
        let env = tx.env().with_company(world.company).unwrap();
        let lead = env
            .records("crm.lead")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Expansion".into()))
                        .set_cell("kind", Cell::Str("opportunity".into()))
                        .set_cell("user_id", Cell::Id(seller))
                        .set_cell("team_id", Cell::Id(team))
                        .set_cell(
                            "expected_revenue",
                            Cell::Decimal(erp_fields::Decimal::from(1800)),
                        )
                        .set_cell("partner_id", Cell::Id(world.customer)),
                ],
            )
            .await
            .unwrap();
        let deal = lead.ids()[0];
        let mut docs = Vec::new();
        for _ in 0..2 {
            let action: Value = lead
                .call(&mut tx, "action_create_quotation", ())
                .await
                .unwrap();
            let id = returned_form(&action, "sale.order");
            let order = env.records("sale.order").unwrap().browse([id]).unwrap();
            for (field, expected) in [
                ("opportunity_id", deal),
                ("partner_id", world.customer),
                ("company_id", world.company),
                ("user_id", seller),
                ("team_id", team),
            ] {
                assert_eq!(
                    order.cell(&mut tx, field).await.unwrap(),
                    Cell::Id(expected)
                );
            }
            assert_eq!(text(&mut tx, &order, "state").await, "draft");
            let reverse: Value = order
                .call(&mut tx, "action_view_opportunity", ())
                .await
                .unwrap();
            assert_eq!(returned_form(&reverse, "crm.lead"), deal);
            docs.push(order);
        }
        assert_ne!(docs[0].ids(), docs[1].ids());
        let other = partner(
            &mut tx,
            RawVals::new().set_cell("name", Cell::Str("Other buyer".into())),
        )
        .await;
        write(
            &mut tx,
            &docs[0],
            RawVals::new().set_cell("partner_id", Cell::Id(other)),
        )
        .await
        .unwrap_err();
        assert_eq!(
            docs[0].cell(&mut tx, "partner_id").await.unwrap(),
            Cell::Id(world.customer)
        );

        prices::company_country(&mut tx, world.company).await;
        let tax = prices::tax(&mut tx, world.company, "CRM sales tax", "10").await;
        let product = prices::product(&mut tx, "CRM service", "250", &[tax]).await;
        prices::add_line(
            &mut tx,
            &docs[0],
            RawVals::new().set_cell("product_id", Cell::Id(product)),
        )
        .await;
        assert_eq!(
            docs[0].cell(&mut tx, "crm_booking_amount").await.unwrap(),
            Cell::Decimal(0.into())
        );
        act(&mut tx, &docs[0], "action_confirm").await.unwrap();
        assert_eq!(text(&mut tx, &lead, "state").await, "won");
        assert_eq!(
            docs[0].cell(&mut tx, "crm_booking_amount").await.unwrap(),
            Cell::Decimal(250.into())
        );
        assert_eq!(
            docs[0].cell(&mut tx, "amount_total").await.unwrap(),
            Cell::Decimal(275.into())
        );
        let evidence = text(&mut tx, &lead, "close_reason").await;
        assert!(evidence.contains(&text(&mut tx, &docs[0], "name").await));
        assert_eq!(
            lead.cell(&mut tx, "won_amount").await.unwrap(),
            Cell::Decimal(1800.into())
        );
        act(&mut tx, &docs[1], "action_confirm").await.unwrap();
        assert_eq!(text(&mut tx, &lead, "close_reason").await, evidence);
        write(
            &mut tx,
            &docs[0],
            RawVals::new().set_cell("opportunity_id", Cell::Null),
        )
        .await
        .unwrap_err();
        let first_order = docs[0].ids()[0];
        let final_order = docs[1].ids()[0];
        tx.commit().await.unwrap();
        drop(tx);

        // This transaction sees both bookings before the other session cancels the first.
        let mut stale = orm.begin(SUPERUSER_ID).await.unwrap();
        assert_eq!(review_count(&mut stale, deal).await, 0);
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let first = tx
            .env()
            .with_company(world.company)
            .unwrap()
            .records("sale.order")
            .unwrap()
            .browse([first_order])
            .unwrap();
        act(&mut tx, &first, "action_cancel").await.unwrap();
        assert_eq!(review_count(&mut tx, deal).await, 0);
        assert_eq!(
            first.cell(&mut tx, "crm_booking_amount").await.unwrap(),
            Cell::Decimal(0.into())
        );
        tx.commit().await.unwrap();
        drop(tx);
        let last = stale
            .env()
            .with_company(world.company)
            .unwrap()
            .records("sale.order")
            .unwrap()
            .browse([final_order])
            .unwrap();
        let retry = act(&mut stale, &last, "action_cancel").await.unwrap_err();
        assert_eq!(retry.sqlstate(), Some("40001"));
        stale.rollback().await.unwrap();
        drop(stale);

        let policy = policy_orm(&db, &orm).await;
        let mut tx = policy
            .begin(erp_orm::UserId::new(outsider).unwrap())
            .await
            .unwrap();
        let env = tx.env().with_company(world.company).unwrap();
        let hidden = env.records("crm.lead").unwrap().browse([deal]).unwrap();
        let error = hidden
            .call::<_, Value>(&mut tx, "action_create_quotation", ())
            .await
            .unwrap_err();
        assert_eq!(error.kind().http_status(), 403);
        let hidden_order = env
            .records("sale.order")
            .unwrap()
            .browse([final_order])
            .unwrap();
        assert_eq!(
            act(&mut tx, &hidden_order, "action_cancel")
                .await
                .unwrap_err()
                .kind()
                .http_status(),
            403
        );
        assert_eq!(review_count(&mut tx, deal).await, 0);
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = policy
            .begin(erp_orm::UserId::new(seller).unwrap())
            .await
            .unwrap();
        let own = tx
            .env()
            .with_company(world.company)
            .unwrap()
            .records("crm.lead")
            .unwrap()
            .browse([deal])
            .unwrap();
        assert_eq!(
            own.cell(&mut tx, "quotation_count").await.unwrap(),
            Cell::Int(2)
        );
        let order = own
            .env()
            .records("sale.order")
            .unwrap()
            .browse([final_order])
            .unwrap();
        act(&mut tx, &order, "action_cancel").await.unwrap();
        act(&mut tx, &order, "action_cancel").await.unwrap();
        assert_eq!(review_count(&mut tx, deal).await, 1);
        let review = own
            .env()
            .records("mail.activity")
            .unwrap()
            .search(
                &mut tx,
                &(erp_sdk::Domain::field("res_model").unwrap().eq("crm.lead")
                    & erp_sdk::Domain::field("res_id").unwrap().eq(deal)),
            )
            .await
            .unwrap();
        assert_eq!(review.len(), 1);
        assert_eq!(
            review.cell(&mut tx, "user_id").await.unwrap(),
            Cell::Id(seller)
        );
        assert_eq!(text(&mut tx, &own, "state").await, "won");
        tx.rollback().await.unwrap();
        drop(tx);
        drop(policy);
        drop(orm);
        drop(system);
        db.cleanup().await.unwrap();
    });
}

/// An opportunity of `seller` over 300 for the customer of `world`, with a draft quotation.
async fn quoted_deal(
    tx: &mut Transaction,
    world: &World,
    name: &str,
    seller: i64,
    team: i64,
) -> (Records, Records) {
    let env = tx.env().with_company(world.company).unwrap();
    let lead = env
        .records("crm.lead")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("kind", Cell::Str("opportunity".into()))
                    .set_cell("user_id", Cell::Id(seller))
                    .set_cell("team_id", Cell::Id(team))
                    .set_cell("partner_id", Cell::Id(world.customer))
                    .set_cell("deal_amount", Cell::Decimal(300.into())),
            ],
        )
        .await
        .unwrap();
    let action: Value = lead.call(tx, "action_create_quotation", ()).await.unwrap();
    let order = env
        .records("sale.order")
        .unwrap()
        .browse([returned_form(&action, "sale.order")])
        .unwrap();
    (lead, order)
}

#[test]
fn a_salesperson_finishes_quotations_after_their_deals_moved_to_a_colleague() {
    run(async {
        let (db, installed) = crm_lifecycle::install_crm().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let world = world(&mut setup).await;
        admin(&mut setup).await;
        let previous = user(&mut setup, "crm.previous.owner", "group_sale_salesman").await;
        let owner = user(&mut setup, "crm.new.owner", "group_sale_salesman").await;
        let team = team(&mut setup, "Handover", previous).await;
        let mut deals = Vec::new();
        for name in ["Signed", "Unlinked", "Cancelled"] {
            deals.push(quoted_deal(&mut setup, &world, name, previous, team).await);
        }
        let (booked, booking) = &deals[2];
        act(&mut setup, booking, "action_confirm").await.unwrap();
        let _: () = booked.call(&mut setup, "action_reopen", ()).await.unwrap();
        for (lead, _) in &deals {
            lead.write(
                &mut setup,
                RawVals::new().set_cell("user_id", Cell::Id(owner)),
            )
            .await
            .unwrap();
        }
        let deals: Vec<(i64, i64)> = deals
            .iter()
            .map(|(lead, order)| (lead.int().unwrap(), order.int().unwrap()))
            .collect();
        let (lead, _) = quoted_deal(&mut setup, &world, "Lost", owner, team).await;
        let _: () = lead
            .call(&mut setup, "action_lose", ("No answer".to_owned(),))
            .await
            .unwrap();
        let lost = lead.int().unwrap();
        let prospect = partner(
            &mut setup,
            RawVals::new().set_cell("name", Cell::Str("Own prospect".into())),
        )
        .await;
        setup.commit().await.unwrap();
        drop(setup);

        let policy = policy_orm(&db, &installed).await;
        let mut tx = policy
            .begin_with(
                erp_orm::UserId::new(previous).unwrap(),
                Context::new().with_company_id(world.company),
            )
            .await
            .unwrap();
        let env = tx.env();
        let orders = env.records("sale.order").unwrap();
        let leads = env.records("crm.lead").unwrap();
        let hidden = leads.browse([deals[0].0]).unwrap();
        assert_eq!(
            hidden
                .check_access(&mut tx, erp_sdk::Operation::Read)
                .await
                .unwrap_err()
                .kind()
                .http_status(),
            403
        );

        let signed = orders.browse([deals[0].1]).unwrap();
        act(&mut tx, &signed, "action_confirm").await.unwrap();
        assert_eq!(text(&mut tx, &signed, "state").await, "sale");
        let won = hidden.sudo(true);
        assert_eq!(text(&mut tx, &won, "state").await, "won");
        assert_eq!(many2one(&mut tx, &won, "won_user_id").await, Some(owner));
        assert_eq!(
            won.cell(&mut tx, "won_amount").await.unwrap(),
            Cell::Decimal(300.into())
        );

        let unlinked = orders.browse([deals[1].1]).unwrap();
        write(
            &mut tx,
            &unlinked,
            RawVals::new().set_cell("opportunity_id", Cell::Null),
        )
        .await
        .unwrap();
        assert_eq!(many2one(&mut tx, &unlinked, "opportunity_id").await, None);
        // Only the present link may be given up: the colleague's deal cannot be chosen again.
        let chosen = write(
            &mut tx,
            &unlinked,
            RawVals::new().set_cell("opportunity_id", Cell::Id(deals[1].0)),
        )
        .await
        .unwrap_err();
        assert_eq!(chosen.kind().http_status(), 403);
        let vals = RawVals::new()
            .set_cell("partner_id", Cell::Id(world.customer))
            .set_cell("opportunity_id", Cell::Id(deals[1].0));
        let created = tx
            .savepoint(async |tx| orders.create(tx, vec![vals]).await)
            .await
            .unwrap_err();
        assert_eq!(created.kind().http_status(), 403);
        // Nor does a wrong customer or a lost deal tell anything about it.
        for deal in [deals[1].0, lost] {
            let vals = RawVals::new()
                .set_cell("partner_id", Cell::Id(prospect))
                .set_cell("opportunity_id", Cell::Id(deal));
            let refused = tx
                .savepoint(async |tx| orders.create(tx, vec![vals]).await)
                .await
                .unwrap_err();
            assert_eq!(refused.kind().http_status(), 403, "{refused}");
        }

        let cancelled = orders.browse([deals[2].1]).unwrap();
        act(&mut tx, &cancelled, "action_cancel").await.unwrap();
        assert_eq!(text(&mut tx, &cancelled, "state").await, "cancel");
        assert_eq!(review_count(&mut tx, deals[2].0).await, 1);
        let reviewer: i64 = tx
            .query(
                "SELECT user_id::int8 FROM mail_activity WHERE res_model='crm.lead' AND res_id=$1 AND active",
                &[&deals[2].0],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(reviewer, owner);
        tx.commit().await.unwrap();
    });
}

#[test]
fn confirming_the_quotation_of_a_lost_deal_records_the_win() {
    run(async {
        let (_db, orm) = crm_lifecycle::install_crm().await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let world = world(&mut tx).await;
        admin(&mut tx).await;
        let seller = user(&mut tx, "crm.late.signature", "group_sale_salesman").await;
        let team = team(&mut tx, "Late signatures", seller).await;
        let env = tx.env().with_company(world.company).unwrap();
        let today = env.context_today().unwrap();
        let (year, month, _) = today.ymd();
        let quota = env
            .records("crm.quota")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    RawVals::new()
                        .set_cell("user_id", Cell::Id(seller))
                        .set_cell("team_id", Cell::Id(team))
                        .set_cell("company_id", Cell::Id(world.company))
                        .set_cell(
                            "month",
                            Cell::Date(erp_fields::Date::from_ymd(year, month, 1).unwrap()),
                        )
                        .set_cell("amount", Cell::Decimal(1_000.into())),
                ],
            )
            .await
            .unwrap();
        let (lead, order) = quoted_deal(&mut tx, &world, "Silent buyer", seller, team).await;
        let _: () = lead
            .call(&mut tx, "action_lose", ("No answer".to_owned(),))
            .await
            .unwrap();
        assert_eq!(text(&mut tx, &lead, "state").await, "lost");
        assert_eq!(
            quota.cell(&mut tx, "achieved_amount").await.unwrap(),
            Cell::Decimal(0.into())
        );

        act(&mut tx, &order, "action_confirm").await.unwrap();
        assert_eq!(text(&mut tx, &order, "state").await, "sale");
        assert_eq!(text(&mut tx, &lead, "state").await, "won");
        assert_eq!(
            lead.cell(&mut tx, "closed_date").await.unwrap(),
            Cell::Date(today)
        );
        assert_eq!(many2one(&mut tx, &lead, "won_user_id").await, Some(seller));
        assert_eq!(
            text(&mut tx, &lead, "forecast_category").await,
            "closed_won"
        );
        let order_name = text(&mut tx, &order, "name").await;
        assert!(
            text(&mut tx, &lead, "close_reason")
                .await
                .contains(&order_name)
        );
        assert_eq!(
            quota.cell(&mut tx, "achieved_amount").await.unwrap(),
            Cell::Decimal(300.into())
        );
        // The loss stays in the history: every opening has its own closed visit.
        tx.flush().await.unwrap();
        let visits: Vec<Option<String>> = tx
            .query(
                "SELECT outcome FROM crm_stage_history WHERE lead_id=$1 ORDER BY id",
                &[&lead.int().unwrap()],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        assert_eq!(visits, [Some("lost".to_owned()), Some("won".to_owned())]);
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_sales_manager_uses_the_team_directory_for_quotas_under_private_account_rules() {
    run(async {
        let (db, system, _) = cloned_sale_system().await;
        let install = Box::pin(system.button_immediate_install(
            &system.system_env(Context::new()),
            &[ModuleName::new("crm").unwrap()],
        ))
        .await
        .unwrap();
        let orm = install.orm;
        let mut setup = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let world = world(&mut setup).await;
        admin(&mut setup).await;
        let manager = user(&mut setup, "crm-quota-manager", "group_sale_manager").await;
        let seller = user(&mut setup, "crm-quota-rep", "group_sale_salesman").await;
        let sale_team = team(&mut setup, "Quota team", seller).await;
        let other_team = team(&mut setup, "Other quota team", manager).await;
        let member = setup
            .env()
            .records("crm.team.member")
            .unwrap()
            .search(
                &mut setup,
                &(erp_sdk::Domain::field("crm_team_id").unwrap().eq(sale_team)
                    & erp_sdk::Domain::field("user_id").unwrap().eq(seller)),
            )
            .await
            .unwrap()
            .int()
            .unwrap();
        setup.commit().await.unwrap();
        let policy = policy_orm(&db, &orm).await;
        let mut tx = policy
            .begin_with(
                erp_orm::UserId::new(manager).unwrap(),
                Context::new().with_company_id(world.company),
            )
            .await
            .unwrap();
        let env = tx.env();
        assert_eq!(
            env.records("res.users")
                .unwrap()
                .browse([seller])
                .unwrap()
                .check_access(&mut tx, erp_sdk::Operation::Read)
                .await
                .unwrap_err()
                .kind()
                .http_status(),
            403
        );
        let matches = env
            .records("crm.team.member")
            .unwrap()
            .name_search_with(
                &mut tx,
                "crm-quota-rep",
                &erp_orm::NameSearch::new()
                    .domain(erp_sdk::Domain::field("crm_team_id").unwrap().eq(sale_team)),
            )
            .await
            .unwrap();
        assert_eq!(matches, vec![(member, Some("crm-quota-rep".into()))]);
        let model = env.records("crm.quota").unwrap();
        let fields = RawVals::new()
            .set_cell("company_id", Cell::Id(world.company))
            .set_cell(
                "month",
                Cell::Date(erp_fields::Date::from_ymd(2026, 1, 1).unwrap()),
            )
            .set_cell("amount", Cell::Decimal(100.into()))
            .set_cell("salesperson_member_id", Cell::Id(member));
        let invalid = fields.clone().set_cell("team_id", Cell::Id(other_team));
        let rejected = tx
            .savepoint(async |tx| model.create(tx, vec![invalid]).await)
            .await;
        assert!(
            rejected
                .unwrap_err()
                .to_string()
                .contains("membership must match")
        );
        let quota = model.create(&mut tx, vec![fields]).await.unwrap();
        assert_eq!(
            quota.cell(&mut tx, "team_id").await.unwrap(),
            Cell::Id(sale_team)
        );
        assert_eq!(
            quota.cell(&mut tx, "user_id").await.unwrap(),
            Cell::Id(seller)
        );
        write(
            &mut tx,
            &quota,
            RawVals::new()
                .set_cell("team_id", Cell::Id(other_team))
                .set_cell("user_id", Cell::Id(manager)),
        )
        .await
        .unwrap();
        assert_ne!(
            quota.cell(&mut tx, "salesperson_member_id").await.unwrap(),
            Cell::Id(member)
        );
        assert!(matches!(
            quota.cell(&mut tx, "salesperson_member_id").await.unwrap(),
            Cell::Id(_)
        ));
        tx.rollback().await.unwrap();
    });
}

/// A sales manager builds a team from colleagues, sets its target and hands a quotation over. The
/// form shows every member by name; the accounts stay closed, and a salesperson changes no team.
#[test]
fn a_sales_manager_builds_a_team_and_hands_over_a_quotation_by_name() {
    use erp_sdk::serde_json::json;

    run(async {
        let (db, _, orm) = cloned_sale_system().await;
        let mut setup = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let world = world(&mut setup).await;
        admin(&mut setup).await;
        let manager = user(&mut setup, "team-manager", "group_sale_manager").await;
        let seller = user(&mut setup, "team-seller", "group_sale_salesman").await;
        let second = user(&mut setup, "team-second", "group_sale_salesman").await;
        let sale_team = team(&mut setup, "Field team", seller).await;
        let quotation = new_order(&mut setup, &world).await.ids()[0];
        let export = xmlid(&mut setup, "base", "group_allow_export").await;
        let account = setup.env().records("res.users").unwrap();
        account
            .browse([manager])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_commands("group_ids", [Command::link(id(export))]),
            )
            .await
            .unwrap();
        setup.commit().await.unwrap();
        let policy = policy_orm(&db, &orm).await;
        let web = async |tx: &mut Transaction, records: Records, method: &str, args| {
            let answer = records
                .web_call(tx, method, &erp_orm::ir_default::json_to_value(&args))
                .await?;
            erp_fields::convert::value_to_json(&answer)
        };
        let begin = async |uid: i64| {
            policy
                .begin_with(
                    erp_orm::UserId::new(uid).unwrap(),
                    Context::new().with_company_id(world.company),
                )
                .await
                .unwrap()
        };
        let form = json!({
            "name": {},
            "user_id": {"fields": {"display_name": {}}},
            "invoiced_target": {},
            "member_ids": {"fields": {"display_name": {}}},
        });
        let person = |id: i64, name: &str| json!({"id": id, "display_name": name});

        let mut tx = begin(manager).await;
        let users = tx.env().records("res.users").unwrap();
        let offered = web(
            &mut tx,
            users,
            "web_name_search",
            json!({"name": "team-se", "specification": {"display_name": {}}}),
        )
        .await
        .unwrap();
        let mut names: Vec<&str> = offered
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["display_name"].as_str().unwrap())
            .collect();
        names.sort_unstable();
        assert_eq!(names, ["team-second", "team-seller"]);

        // the form opens with its member, and saves a target, a leader and a second member
        let teams = tx.env().records("crm.team").unwrap();
        let field_team = teams.browse([sale_team]).unwrap();
        let opened = web(
            &mut tx,
            field_team.clone(),
            "web_read",
            json!({"specification": form}),
        )
        .await
        .unwrap();
        assert_eq!(
            opened[0]["member_ids"],
            json!([person(seller, "team-seller")])
        );
        let saved = web(
            &mut tx,
            field_team.clone(),
            "web_save",
            json!({
                "vals": {
                    "invoiced_target": 5000,
                    "user_id": manager,
                    "member_ids": [[4, second]],
                },
                "specification": form,
            }),
        )
        .await
        .unwrap();
        assert_eq!(saved[0]["user_id"], person(manager, "team-manager"));
        assert_eq!(
            field_team.cell(&mut tx, "invoiced_target").await.unwrap(),
            Cell::Decimal(5000.into())
        );
        let mut members: Vec<i64> = saved[0]["member_ids"]
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_i64().unwrap())
            .collect();
        members.sort_unstable();
        assert_eq!(members, [seller, second]);

        // the quotation goes to the colleague and takes the colleague's team
        let order = tx
            .env()
            .records("sale.order")
            .unwrap()
            .browse([quotation])
            .unwrap();
        write(
            &mut tx,
            &order,
            RawVals::new().set_cell("user_id", Cell::Id(second)),
        )
        .await
        .unwrap();
        assert_eq!(many2one(&mut tx, &order, "user_id").await, Some(second));
        assert_eq!(many2one(&mut tx, &order, "team_id").await, Some(sale_team));
        tx.flush().await.unwrap();
        // an exported list of quotations names the salesperson
        let sheet = erp_data::impex::export_data(
            &order,
            &mut tx,
            &["user_id"],
            &erp_data::impex::GroupExportRights,
        )
        .await
        .unwrap();
        assert_eq!(
            erp_fields::convert::value_to_json(&sheet.to_value()).unwrap()["datas"],
            json!([["team-second"]])
        );
        tx.commit().await.unwrap();
        drop(tx);

        // both memberships are real and current
        let mut check = orm.begin(SUPERUSER_ID).await.unwrap();
        let rows = check
            .query(
                "SELECT user_id::int8 FROM crm_team_member WHERE crm_team_id = $1 AND active \
                 ORDER BY user_id",
                &[&sale_team],
            )
            .await
            .unwrap();
        let current: Vec<i64> = rows.iter().map(|row| row.get(0)).collect();
        assert_eq!(current, [seller, second]);
        check.rollback().await.unwrap();
        drop(check);

        // a salesperson reads the team, colleagues by name included, and changes nothing
        let mut tx = begin(seller).await;
        let field_team = tx
            .env()
            .records("crm.team")
            .unwrap()
            .browse([sale_team])
            .unwrap();
        let opened = web(
            &mut tx,
            field_team.clone(),
            "web_read",
            json!({"specification": form}),
        )
        .await
        .unwrap();
        assert_eq!(opened[0]["member_ids"].as_array().unwrap().len(), 2);
        refused(
            write(
                &mut tx,
                &field_team,
                RawVals::new().set_commands("member_ids", [Command::unlink(id(second))]),
            )
            .await,
            ErrorKind::Access,
            "",
        );
        tx.rollback().await.unwrap();
        drop(tx);
        db.cleanup().await.unwrap();
    });
}

/// Orders and bookings in another currency kept six digits of the exchange rate, which reads
/// 0.000061 for 16,300 to one. The upgrade completes the rates it still finds.
#[test]
fn an_upgrade_values_foreign_orders_at_their_whole_exchange_rate() {
    run(async {
        let (_db, system, _) = cloned_sale_system().await;
        let install = Box::pin(system.button_immediate_install(
            &system.system_env(Context::new()),
            &[ModuleName::new("crm").unwrap()],
        ))
        .await
        .unwrap();
        let orm = install.orm;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let tx = &mut tx;
        let world = world(tx).await;
        admin(tx).await;
        let seller = user(tx, "crm-abroad", "group_sale_salesman").await;
        let team = team(tx, "CRM abroad", seller).await;
        let day = erp_fields::Date::from_ymd(2026, 1, 1).unwrap();
        let (_, foreign) = prices::foreign_rates(tx, &world, day, "0.00006134969325").await;
        let env = tx.env().with_company(world.company).unwrap();
        let create = async |tx: &mut Transaction, model: &str, vals: RawVals| {
            let model = env.records(model).unwrap();
            model.create(tx, vec![vals]).await.unwrap()
        };
        let abroad = RawVals::new()
            .set_cell("name", Cell::Str("Abroad".into()))
            .set_cell("currency_id", Cell::Id(foreign));
        let abroad = create(tx, "product.pricelist", abroad).await.ids()[0];
        let lead = RawVals::new()
            .set_cell("name", Cell::Str("Export".into()))
            .set_cell("kind", Cell::Str("opportunity".into()))
            .set_cell("user_id", Cell::Id(seller))
            .set_cell("team_id", Cell::Id(team))
            .set_cell("partner_id", Cell::Id(world.customer));
        let lead = create(tx, "crm.lead", lead).await;
        let press = prices::product(tx, "Press", "1", &[]).await;
        let decimal = |value: &str| Cell::Decimal(prices::dec(value));
        let mut orders = Vec::new();
        for _ in 0..2 {
            let action: Value = lead.call(tx, "action_create_quotation", ()).await.unwrap();
            let order = returned_form(&action, "sale.order");
            let order = env.records("sale.order").unwrap().browse([order]).unwrap();
            write(
                tx,
                &order,
                RawVals::new().set_cell("pricelist_id", Cell::Id(abroad)),
            )
            .await
            .unwrap();
            let line = prices::add_line(
                tx,
                &order,
                RawVals::new()
                    .set_cell("product_id", Cell::Id(press))
                    .set_cell("price_unit", decimal("10000"))
                    .set_cell("purchase_price", decimal("4000")),
            )
            .await;
            act(tx, &order, "action_confirm").await.unwrap();
            orders.push((order, line));
        }
        let stored = async |tx: &mut Transaction| {
            tx.invalidate_all().await.unwrap();
            let mut stored = Vec::new();
            for (order, line) in &orders {
                stored.push([
                    order.cell(tx, "currency_rate").await.unwrap(),
                    order.cell(tx, "crm_booking_amount").await.unwrap(),
                    line.cell(tx, "purchase_price").await.unwrap(),
                ]);
            }
            stored
        };
        let whole = ["0.000061349693", "163000000.67", "4000"].map(decimal);
        assert_eq!(stored(tx).await, [whole.clone(), whole.clone()]);

        // as an earlier version stored them; the second rate is no longer in the table
        for ((order, _), (rate, booked)) in orders
            .iter()
            .zip([("0.000061", "163934426.23"), ("0.000058", "172413793.10")])
        {
            tx.execute(
                "UPDATE sale_order SET currency_rate = $1, crm_booking_amount = $2 WHERE id = $3",
                &[&prices::dec(rate), &prices::dec(booked), &order.ids()[0]],
            )
            .await
            .unwrap();
        }
        let from = erp_modules::migrations::parse_migration_folder_version("1.0.1").unwrap();
        for _ in 0..2 {
            for (addon, name) in [
                ("sale", "complete_order_rates"),
                ("sale_crm", "value_foreign_bookings"),
            ] {
                let step = erp_modules::MIGRATIONS
                    .iter()
                    .find(|step| step.addon() == addon && step.name() == name)
                    .unwrap();
                (step.run())(tx, &from).await.unwrap();
            }
            let recorded = ["0.000058", "172413793.10", "4000"].map(decimal);
            assert_eq!(stored(tx).await, [whole.clone(), recorded]);
        }
    });
}
