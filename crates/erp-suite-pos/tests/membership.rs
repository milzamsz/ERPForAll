// SPDX-License-Identifier: MIT OR Apache-2.0
//! Deferred database coverage for a membership network with two legal entities and one IDR ledger.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration assertions")]
mod support;

use erp_fields::{Cell, Date, Decimal, Error, ErrorKind, RecId, Value};
use erp_orm::{Command, Context, Env, Orm, Records, SUPERUSER_ID, Transaction, UserId};
use erp_sdk::{Domain, RawVals};
use erp_testkit::TestDb;
use serde_json::{Value as Json, json};
use std::collections::BTreeMap;

fn record(env: &Env, model: &str, id: i64) -> Records {
    env.records(model).unwrap().browse([id]).unwrap()
}
fn company(tx: &Transaction, id: i64) -> Env {
    tx.env()
        .with_context_replaced(Context::new().with_company_id(id))
}

fn run<F: Future<Output = ()>>(body: impl FnOnce() -> F + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(body())
        })
        .unwrap()
        .join()
        .unwrap();
}
/// Gives a user exactly these groups and companies.
async fn roles(db: &TestDb, orm: &Orm, user: i64, groups: &[(&str, &str)], companies: &[i64]) {
    let id = |id: &i64| RecId::from_real(*id).unwrap();
    let mut links = Vec::new();
    for (module, name) in groups {
        links.push(id(&support::xid(db, module, name).await));
    }
    let mut tx = support::membership_setup(orm).await.unwrap();
    record(&tx.env(), "res.users", user)
        .write(
            &mut tx,
            RawVals::new()
                .set_commands("group_ids", [Command::set(links)])
                .set_commands("company_ids", [Command::set(companies.iter().map(id))]),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
}
async fn act(tx: &mut Transaction, rec: &Records, method: &'static str) {
    rec.call::<_, ()>(tx, method, ()).await.unwrap();
}
async fn refusal(tx: &mut Transaction, rec: &Records, method: &'static str) -> Error {
    tx.savepoint(async |tx| rec.call::<_, ()>(tx, method, ()).await)
        .await
        .unwrap_err()
}
async fn number(tx: &mut Transaction, rec: &Records, field: &'static str) -> Decimal {
    match rec.cell(tx, field).await.unwrap() {
        Cell::Decimal(value) => value,
        Cell::Int(value) => value.into(),
        Cell::Null => Decimal::ZERO,
        other => panic!("{field} is {other:?}"),
    }
}
/// The records of a model with this reference, oldest first.
async fn named(tx: &mut Transaction, env: &Env, model: &str, name: &str) -> Records {
    env.records(model)
        .unwrap()
        .search_with(
            tx,
            &Domain::field("name").unwrap().eq(name.to_owned()),
            &erp_sdk::SearchOptions::new().order("id"),
        )
        .await
        .unwrap()
}
async fn opens(tx: &mut Transaction, env: &Env, model: &str) -> String {
    let views = erp_addon_web::metadata_test_support::test_get_views(
        env,
        tx,
        model,
        vec![Value::list([Value::False, Value::str("form")])],
        32 * 1024 * 1024,
    )
    .await
    .unwrap();
    json!(views.views[0]).to_string()
}

#[test]
fn earn_redeem_reserve_concurrently_and_post_both_companies() {
    run(scenario);
}

#[test]
fn an_unused_redemption_is_delivered_again_or_given_back_once() {
    run(|| async {
        let (db, orm) = support::demo().await;
        let application = support::application(&db, &orm).await;
        let card_id = support::xid(&db, "membership", "demo_card").await;
        let store = support::xid(&db, "membership", "demo_participant").await;
        let lottery = support::xid(&db, "membership", "demo_lottery").await;
        let gift = support::xid(&db, "membership", "demo_gift").await;
        let currency = support::xid(&db, "base", "IDR").await;
        let clerk = support::xid(&db, "point_of_sale", "demo_cashier_partner").await;
        let user = UserId::new(clerk).unwrap();
        let n = |value: i64| Decimal::from(value);

        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let card = record(&company(&tx, store), "membership.card", card_id);
        card.call::<_, i64>(
            &mut tx,
            "_pos_earn_v1",
            ("sale-1".to_owned(), n(300_000), currency),
        )
        .await
        .unwrap();
        let mug: i64 = card
            .call(
                &mut tx,
                "redeem_reward_v1",
                ("mug-1".to_owned(), gift, 1_i64),
            )
            .await
            .unwrap();
        assert_eq!(number(&mut tx, &card, "balance").await, n(30));
        tx.commit().await.unwrap();

        // A cashier without the member services role cannot give points back.
        let mut tx = application.begin(user).await.unwrap();
        let entry = record(&company(&tx, store), "membership.entry", mug);
        let refused = refusal(&mut tx, &entry, "action_cancel_redemption").await;
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
        tx.rollback().await.unwrap();
        drop(tx);
        roles(
            &db,
            &orm,
            clerk,
            &[
                ("membership", "group_member_service"),
                ("stock", "group_stock_user"),
            ],
            &[store],
        )
        .await;

        let mut tx = application.begin(user).await.unwrap();
        let desk = company(&tx, store);
        let form = opens(&mut tx, &desk, "membership.entry").await;
        assert!(form.contains("action_cancel_redemption"));
        let entry = record(&desk, "membership.entry", mug);
        act(&mut tx, &entry, "action_prepare_gift_delivery").await;
        let first = entry.related(&mut tx, "picking_id").await.unwrap();
        let refused = refusal(&mut tx, &entry, "action_cancel_redemption").await;
        assert!(refused.message().contains("Cancel the gift delivery"));

        // The warehouse cancels the delivery, so a second one can be prepared, and only one.
        act(&mut tx, &first, "action_cancel").await;
        act(&mut tx, &entry, "action_prepare_gift_delivery").await;
        let second = entry.related(&mut tx, "picking_id").await.unwrap();
        assert_ne!(second.ids(), first.ids());
        act(&mut tx, &entry, "action_prepare_gift_delivery").await;
        assert_eq!(
            entry.related(&mut tx, "picking_id").await.unwrap().ids(),
            second.ids()
        );
        let (before, after) = (
            first.related(&mut tx, "move_ids").await.unwrap(),
            second.related(&mut tx, "move_ids").await.unwrap(),
        );
        assert_ne!(
            second.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("cancel".into())
        );
        assert_eq!(
            after.cell(&mut tx, "product_id").await.unwrap(),
            before.cell(&mut tx, "product_id").await.unwrap()
        );
        assert_eq!(number(&mut tx, &after, "product_uom_qty").await, n(1));

        // Without a delivery the points and the unit return, once.
        act(&mut tx, &second, "action_cancel").await;
        act(&mut tx, &entry, "action_cancel_redemption").await;
        act(&mut tx, &entry, "action_cancel_redemption").await;
        let card = record(&desk, "membership.card", card_id);
        let reward = record(&desk, "membership.reward", gift);
        assert_eq!(number(&mut tx, &card, "balance").await, n(40));
        assert_eq!(number(&mut tx, &reward, "consumed").await, n(0));
        let history = named(&mut tx, &desk, "membership.entry", "mug-1").await;
        assert_eq!(
            history.cells(&mut tx, "kind").await.unwrap(),
            [
                Cell::Str("reward".into()),
                Cell::Str("reward_cancel".into())
            ]
        );
        assert_eq!(
            history.cells(&mut tx, "points").await.unwrap(),
            [Cell::Decimal(n(-10)), Cell::Decimal(n(10))]
        );
        let refused = refusal(&mut tx, &entry, "action_prepare_gift_delivery").await;
        assert!(refused.message().contains("was cancelled"), "{refused}");
        // A register that repeats the request of a cancelled redemption must not hand out the gift.
        let repeated = card
            .call::<_, i64>(
                &mut tx,
                "redeem_reward_v1",
                ("mug-1".to_owned(), gift, 1_i64),
            )
            .await
            .unwrap_err();
        assert!(repeated.message().contains("was cancelled"), "{repeated}");

        let bought: i64 = card
            .call(&mut tx, "redeem_voucher_v1", ("V-1".to_owned(), 5_i64))
            .await
            .unwrap();
        let bought = record(&desk, "membership.entry", bought);
        assert_eq!(number(&mut tx, &card, "balance").await, n(35));
        act(&mut tx, &bought, "action_cancel_redemption").await;
        let voucher = bought.related(&mut tx, "voucher_id").await.unwrap();
        assert_eq!(number(&mut tx, &card, "balance").await, n(40));
        assert_eq!(number(&mut tx, &voucher, "balance").await, n(0));

        // A voucher that is held or used at a checkout stays a voucher.
        let used: i64 = card
            .call(&mut tx, "redeem_voucher_v1", ("V-2".to_owned(), 5_i64))
            .await
            .unwrap();
        let used = record(&desk, "membership.entry", used);
        let voucher = used.related(&mut tx, "voucher_id").await.unwrap();
        let code: String = voucher
            .call(&mut tx, "_pos_issued_code_v1", ("V-2".to_owned(),))
            .await
            .unwrap();
        desk.records("membership.voucher")
            .unwrap()
            .call::<_, i64>(
                &mut tx,
                "reserve_v1",
                (code, "TILL-1".to_owned(), "100".to_owned()),
            )
            .await
            .unwrap();
        let refused = refusal(&mut tx, &used, "action_cancel_redemption").await;
        assert!(refused.message().contains("unused voucher"), "{refused}");
        voucher
            .call::<_, i64>(
                &mut tx,
                "_pos_consume_v1",
                ("sale-2".to_owned(), "TILL-1".to_owned(), n(100), currency),
            )
            .await
            .unwrap();
        let refused = refusal(&mut tx, &used, "action_cancel_redemption").await;
        assert!(refused.message().contains("unused voucher"), "{refused}");

        // Neither do coupons in a draw or a gift that was handed over return.
        for (reference, reward, reason) in [
            ("draw", lottery, "lottery coupons"),
            ("mug-2", gift, "Cancel the gift delivery"),
        ] {
            let claim: i64 = card
                .call(
                    &mut tx,
                    "redeem_reward_v1",
                    (reference.to_owned(), reward, 1_i64),
                )
                .await
                .unwrap();
            let claim = record(&desk, "membership.entry", claim);
            if reward == gift {
                act(&mut tx, &claim, "action_prepare_gift_delivery").await;
                let handed = claim.related(&mut tx, "picking_id").await.unwrap();
                act(&mut tx, &handed, "button_validate").await;
            }
            let refused = refusal(&mut tx, &claim, "action_cancel_redemption").await;
            assert!(refused.message().contains(reason), "{refused}");
        }
        assert_eq!(number(&mut tx, &card, "balance").await, n(23));
        tx.commit().await.unwrap();
        drop(tx);

        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = company(&tx, store);
        // The points of an earlier year have expired and must not come back.
        let old: i64 = record(&env, "membership.card", card_id)
            .call(&mut tx, "redeem_voucher_v1", ("V-3".to_owned(), 1_i64))
            .await
            .unwrap();
        let old = record(&env, "membership.entry", old);
        let past = Date::from_ymd(2020, 12, 30).unwrap();
        old.write(&mut tx, RawVals::new().set_cell("date", Cell::Date(past)))
            .await
            .unwrap();
        let refused = refusal(&mut tx, &old, "action_cancel_redemption").await;
        assert!(refused.message().contains("have expired"), "{refused}");

        // The cancelled gift leaves nothing in the books; a voucher never had a settlement.
        assert!(
            named(&mut tx, &env, "membership.settlement", "V-1")
                .await
                .is_empty()
        );
        let claims = named(&mut tx, &env, "membership.settlement", "mug-1").await;
        assert_eq!(
            claims.cells(&mut tx, "amount").await.unwrap(),
            [Cell::Decimal(n(-1_000)), Cell::Decimal(n(1_000))]
        );
        act(&mut tx, &claims, "action_post").await;
        // Benefit cost and member liability return to zero; the stores net the rest between them.
        for (side, account) in [
            ("participant_move_id", "demo_expense"),
            ("operator_move_id", "demo_liability"),
        ] {
            let mut accounts = BTreeMap::<i64, Decimal>::new();
            for claim in claims.iter() {
                let posted = claim.related(&mut tx, side).await.unwrap();
                let lines = posted.related(&mut tx, "line_ids").await.unwrap();
                assert_eq!(lines.len(), 2);
                for line in lines.iter() {
                    let account = line.related(&mut tx, "account_id").await.unwrap();
                    *accounts.entry(account.int().unwrap()).or_default() +=
                        number(&mut tx, &line, "balance").await;
                }
            }
            let account = support::xid(&db, "membership", account).await;
            assert_eq!(accounts[&account], Decimal::ZERO, "{accounts:?}");
        }
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_lost_card_gets_a_new_number_and_keeps_its_points() {
    run(|| async {
        let (db, orm) = support::demo().await;
        let application = support::application(&db, &orm).await;
        let card_id = support::xid(&db, "membership", "demo_card").await;
        let program = support::xid(&db, "membership", "demo_program").await;
        let store = support::xid(&db, "membership", "demo_participant").await;
        let register = support::xid(&db, "point_of_sale", "demo_register_partner").await;
        let clerk = support::xid(&db, "point_of_sale", "demo_cashier_partner").await;
        let user = UserId::new(clerk).unwrap();
        let shift = support::shift(&orm, register).await;
        let rename = |name: &str| RawVals::new().set_cell("name", Cell::Str(name.into()));

        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let contacts = tx
            .env()
            .records("res.partner")
            .unwrap()
            .create(&mut tx, vec![rename("Budi Santoso"), rename("Ani Lestari")])
            .await
            .unwrap()
            .ids();
        tx.commit().await.unwrap();

        // Cashiers look cards up; only member services change them.
        let mut tx = application.begin(user).await.unwrap();
        let card = record(&company(&tx, store), "membership.card", card_id);
        let refused = tx
            .savepoint(async |tx| card.write(tx, rename("SAHABAT-0100")).await)
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
        tx.rollback().await.unwrap();
        drop(tx);
        roles(
            &db,
            &orm,
            clerk,
            &[
                ("point_of_sale", "group_cashier"),
                ("membership", "group_member_service"),
            ],
            &[store],
        )
        .await;

        let mut tx = application.begin(user).await.unwrap();
        let desk = company(&tx, store);
        opens(&mut tx, &desk, "membership.card").await;
        let card = record(&desk, "membership.card", card_id);
        card.write(&mut tx, rename("SAHABAT-0100")).await.unwrap();
        let till = record(&desk, "pos.session", shift);
        let found: Value = till
            .call(&mut tx, "desktop_member_v1", ("SAHABAT-0100".to_owned(),))
            .await
            .unwrap();
        let Value::Json(found) = found else {
            panic!("missing card")
        };
        assert_eq!(found["id"], card_id);
        assert_eq!(
            found["balance"].as_str().unwrap().parse::<Decimal>(),
            Ok(Decimal::from(10))
        );
        assert!(
            till.call::<_, Value>(&mut tx, "desktop_member_v1", ("SAHABAT-0001".to_owned(),),)
                .await
                .is_err()
        );

        // The old card turns up again and is lost for good later.
        for name in ["SAHABAT-0001", "SAHABAT-0001", "SAHABAT-0100"] {
            card.write(&mut tx, rename(name)).await.unwrap();
        }
        let changes = desk
            .records("membership.entry")
            .unwrap()
            .search_with(
                &mut tx,
                &(Domain::field("card_id").unwrap().eq(card_id)
                    & Domain::field("kind").unwrap().eq("card_number")),
                &erp_sdk::SearchOptions::new().order("id"),
            )
            .await
            .unwrap();
        assert_eq!(
            changes.cells(&mut tx, "name").await.unwrap(),
            [
                Cell::Str(format!("CARD/{card_id}/SAHABAT-0001/1").into()),
                Cell::Str(format!("CARD/{card_id}/SAHABAT-0100/2").into()),
                Cell::Str(format!("CARD/{card_id}/SAHABAT-0001/3").into()),
            ]
        );
        for change in changes.iter() {
            assert_eq!(number(&mut tx, &change, "points").await, Decimal::ZERO);
            assert_eq!(
                number(&mut tx, &change, "balance_after").await,
                Decimal::from(10)
            );
        }
        let refused = tx
            .savepoint(async |tx| {
                card.write(
                    tx,
                    RawVals::new().set_cell("partner_id", Cell::Id(contacts[0])),
                )
                .await
            })
            .await
            .unwrap_err();
        assert!(refused.message().contains("point history"), "{refused}");

        // A card that was never used is corrected without a trace in the ledger.
        let fresh = desk
            .records("membership.card")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    rename("SAHABAT-0002")
                        .set_cell("program_id", Cell::Id(program))
                        .set_cell("partner_id", Cell::Id(contacts[0])),
                ],
            )
            .await
            .unwrap();
        fresh
            .write(
                &mut tx,
                rename("SAHABAT-0003").set_cell("partner_id", Cell::Id(contacts[1])),
            )
            .await
            .unwrap();
        assert_eq!(
            fresh.cell(&mut tx, "partner_id").await.unwrap(),
            Cell::Id(contacts[1])
        );
        assert!(
            fresh
                .related(&mut tx, "entry_ids")
                .await
                .unwrap()
                .is_empty()
        );
        tx.commit().await.unwrap();
    });
}

/// Return lines of a demo receipt as this user and give the member's points back.
async fn give_back(
    tx: &mut Transaction,
    env: &Env,
    receipt: &Records,
    shift: i64,
    key: &str,
    tender: Json,
) -> Json {
    let line = receipt.related(tx, "line_ids").await.unwrap();
    let mut request = json!({"key":key,"reason":"Customer return","session_id":shift,
        "lines":[{"line_id":line.int().unwrap(),"qty":"1"}],"payments":[]});
    for (field, value) in tender.as_object().unwrap() {
        request[field] = value.clone();
    }
    let result: Value = receipt
        .with_env(env.clone())
        .call(tx, "refund_v1", (request.to_string(),))
        .await
        .unwrap();
    let Value::Json(result) = result else {
        panic!("missing refund")
    };
    (*result).clone()
}

#[test]
fn a_sale_is_returned_after_the_card_the_program_or_the_store_left() {
    run(|| async {
        let (db, orm) = support::demo().await;
        let application = support::application(&db, &orm).await;
        let card_id = support::xid(&db, "membership", "demo_card").await;
        let program = support::xid(&db, "membership", "demo_program").await;
        let operator = support::xid(&db, "membership", "demo_operator").await;
        let store = support::xid(&db, "membership", "demo_participant").await;
        let service = support::xid(&db, "point_of_sale", "demo_service").await;
        let cashier = support::xid(&db, "point_of_sale", "demo_cashier").await;
        let other = support::xid(&db, "point_of_sale", "demo_cashier_partner").await;
        let jakarta = support::xid(&db, "point_of_sale", "demo_register").await;
        let bandung = support::xid(&db, "point_of_sale", "demo_register_partner").await;
        let cash = support::xid(&db, "point_of_sale", "demo_cash").await;
        let cash_other = support::xid(&db, "point_of_sale", "demo_cash_partner").await;
        let voucher_method = support::xid(&db, "point_of_sale", "demo_voucher_partner").await;
        let shift = support::shift(&orm, jakarta).await;
        let shift_other = support::shift(&orm, bandung).await;
        roles(
            &db,
            &orm,
            other,
            &[("point_of_sale", "group_returns")],
            &[store],
        )
        .await;
        let n = |value: i64| Decimal::from(value);
        let active = |on: bool| RawVals::new().set_cell("active", Cell::Bool(on));

        // Two items were sold to the card; one comes back after the card is archived and the
        // other after its program is archived.
        for (model, id, key, balance) in [
            ("membership.card", card_id, "return-1", 5),
            ("membership.program", program, "return-2", 0),
        ] {
            let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
            let row = record(&tx.env(), model, id);
            row.write(&mut tx, active(false)).await.unwrap();
            tx.commit().await.unwrap();
            drop(tx);

            let mut tx = application
                .begin(UserId::new(cashier).unwrap())
                .await
                .unwrap();
            let env = company(&tx, operator);
            let cart = json!({"key":"new-sale","member_id":card_id,"payments":[],
                "lines":[{"key":"service","product_id":service,"qty":"1"}]});
            let refused = record(&env, "pos.session", shift)
                .call::<_, Value>(&mut tx, "quote_v1", (cart.to_string(),))
                .await
                .unwrap_err();
            assert!(refused.message().contains("archived"), "{refused}");
            let sold = env
                .records("pos.order")
                .unwrap()
                .search(&mut tx, &Domain::field("key").unwrap().eq("MEMBER-JKT"))
                .await
                .unwrap();
            let back = give_back(
                &mut tx,
                &env,
                &sold,
                shift,
                key,
                json!({"refund_method_id":cash}),
            )
            .await;
            assert_eq!(
                back["total"].as_str().unwrap().parse::<Decimal>(),
                Ok(n(-50_000))
            );
            let receipt = back["receipt"].as_str().unwrap();
            let entry = named(&mut tx, &env, "membership.entry", receipt).await;
            assert_eq!(entry.len(), 1);
            assert_eq!(
                entry.cell(&mut tx, "kind").await.unwrap(),
                Cell::Str("refund".into())
            );
            assert_eq!(number(&mut tx, &entry, "points").await, n(-5));
            tx.commit().await.unwrap();
            drop(tx);

            let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
            let card = record(&tx.env(), "membership.card", card_id);
            assert_eq!(number(&mut tx, &card, "balance").await, n(balance));
            let row = record(&tx.env(), model, id);
            row.write(&mut tx, active(true)).await.unwrap();
            tx.commit().await.unwrap();
        }

        // The Bandung store leaves the network. Its member paid part of the sale with a voucher.
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        record(&tx.env(), "membership.program", program)
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "company_ids",
                    [Command::set([RecId::from_real(operator).unwrap()])],
                ),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = application
            .begin(UserId::new(other).unwrap())
            .await
            .unwrap();
        let env = company(&tx, store);
        let sold = env
            .records("pos.order")
            .unwrap()
            .search(&mut tx, &Domain::field("key").unwrap().eq("MEMBER-BDG"))
            .await
            .unwrap();
        let mut voucher = None;
        for payment in sold.related(&mut tx, "payment_ids").await.unwrap().iter() {
            if let Cell::Id(id) = payment.cell(&mut tx, "voucher_id").await.unwrap() {
                voucher = Some(id);
            }
        }
        let voucher = voucher.unwrap();
        let back = give_back(
            &mut tx,
            &env,
            &sold,
            shift_other,
            "return-3",
            json!({"payments":[
                {"method_id":voucher_method,"amount":"500","voucher_id":voucher},
                {"method_id":cash_other,"amount":"49500"}
            ]}),
        )
        .await;
        assert_eq!(
            back["total"].as_str().unwrap().parse::<Decimal>(),
            Ok(n(-50_000))
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let env = company(&tx, store);
        let card = record(&env, "membership.card", card_id);
        let voucher = record(&env, "membership.voucher", voucher);
        assert_eq!(number(&mut tx, &card, "balance").await, n(-5));
        assert_eq!(number(&mut tx, &voucher, "balance").await, n(500));
        let receipt = back["receipt"].as_str().unwrap();
        let claims = named(&mut tx, &env, "membership.settlement", receipt).await;
        assert_eq!(claims.len(), 2);
        act(&mut tx, &claims, "action_post").await;
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_manager_posts_all_pending_settlements_of_a_store_together() {
    run(|| async {
        let (db, orm) = support::demo().await;
        let application = support::application(&db, &orm).await;
        let card_id = support::xid(&db, "membership", "demo_card").await;
        let operator = support::xid(&db, "membership", "demo_operator").await;
        let store = support::xid(&db, "membership", "demo_participant").await;
        let currency = support::xid(&db, "base", "IDR").await;
        let person = support::xid(&db, "point_of_sale", "demo_cashier_partner").await;
        let user = UserId::new(person).unwrap();
        let day = |year: i32| Date::from_ymd(year, 6, 30).unwrap();

        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        for (at, reference, year) in [
            (store, "S-1", 2026),
            (store, "S-2", 2026),
            (store, "S-later", 2090),
            (operator, "O-1", 2026),
        ] {
            let env = company(&tx, at);
            record(&env, "membership.card", card_id)
                .call::<_, i64>(
                    &mut tx,
                    "_pos_earn_v1",
                    (reference.to_owned(), Decimal::from(50_000), currency),
                )
                .await
                .unwrap();
            named(&mut tx, &env, "membership.settlement", reference)
                .await
                .write(
                    &mut tx,
                    RawVals::new().set_cell("date", Cell::Date(day(year))),
                )
                .await
                .unwrap();
        }
        tx.commit().await.unwrap();
        drop(tx);

        let manager = ("membership", "group_member_manager");
        let finance = ("account", "group_account_manager");
        for groups in [vec![manager], vec![manager, finance]] {
            roles(&db, &orm, person, &groups, &[store, operator]).await;
            let mut tx = application.begin(user).await.unwrap();
            let env = company(&tx, store);
            let dialog = env
                .records("membership.settlement.post")
                .unwrap()
                .create(&mut tx, vec![RawVals::new()])
                .await
                .unwrap();
            assert_eq!(
                dialog.cell(&mut tx, "company_id").await.unwrap(),
                Cell::Id(store)
            );
            dialog
                .write(
                    &mut tx,
                    RawVals::new().set_cell("date_to", Cell::Date(day(2026))),
                )
                .await
                .unwrap();
            let first = dialog
                .call::<_, Value>(&mut tx, "action_post_pending", ())
                .await;
            if groups.len() == 1 {
                assert_eq!(first.unwrap_err().kind(), ErrorKind::Access);
                tx.rollback().await.unwrap();
                continue;
            }
            let Value::Json(first) = first.unwrap() else {
                panic!("missing message")
            };
            assert!(
                first["params"]["message"]
                    .as_str()
                    .unwrap()
                    .starts_with("Posted: 2."),
                "{first}"
            );
            opens(&mut tx, &env, "membership.settlement.post").await;
            tx.commit().await.unwrap();
            drop(tx);

            let count = async || -> i64 {
                db.client()
                    .await
                    .unwrap()
                    .query_one("SELECT count(*) FROM account_move", &[])
                    .await
                    .unwrap()
                    .get(0)
            };
            let entries = count().await;
            let mut tx = application.begin(user).await.unwrap();
            let again: Value = record(
                &company(&tx, store),
                "membership.settlement.post",
                dialog.int().unwrap(),
            )
            .call(&mut tx, "action_post_pending", ())
            .await
            .unwrap();
            let Value::Json(again) = again else {
                panic!("missing message")
            };
            assert!(
                again["params"]["message"]
                    .as_str()
                    .unwrap()
                    .starts_with("Posted: 0."),
                "{again}"
            );
            tx.commit().await.unwrap();
            assert_eq!(count().await, entries);
        }

        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        for (at, reference, posted) in [
            (store, "S-1", true),
            (store, "S-2", true),
            (store, "S-later", false),
            (operator, "O-1", false),
        ] {
            let env = company(&tx, at);
            let claim = named(&mut tx, &env, "membership.settlement", reference).await;
            for side in ["participant_move_id", "operator_move_id"] {
                let entry = claim.related(&mut tx, side).await.unwrap();
                assert_eq!(!entry.is_empty(), posted, "{reference} {side}");
                if posted {
                    assert_eq!(
                        entry.cell(&mut tx, "state").await.unwrap(),
                        Cell::Str("posted".into())
                    );
                }
            }
        }
        tx.rollback().await.unwrap();
    });
}

async fn scenario() {
    let (db, orm) = support::demo().await;
    let application = support::application(&db, &orm).await;
    let card_id = support::xid(&db, "membership", "demo_card").await;
    let operator = support::xid(&db, "membership", "demo_operator").await;
    let store = support::xid(&db, "membership", "demo_participant").await;
    let outsider = support::xid(&db, "base", "main_company").await;
    let currency = support::xid(&db, "base", "IDR").await;
    let other = support::xid(&db, "base", "USD").await;
    let lottery = support::xid(&db, "membership", "demo_lottery").await;
    let gift = support::xid(&db, "membership", "demo_gift").await;
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let op = company(&tx, operator);
    let card = record(&op, "membership.card", card_id);
    // The seeded closed shifts sold IDR 100,000 in Jakarta and IDR 50,000 in Bandung.
    // Ten points earned, five converted to a voucher, and five earned on the second sale.
    assert_eq!(
        card.cell(&mut tx, "balance").await.unwrap(),
        Cell::Decimal(Decimal::from(10))
    );
    let accounts = tx
        .env()
        .records("membership.settlement")
        .unwrap()
        .search(
            &mut tx,
            &Domain::field("program_id").unwrap().eq(support::xid(
                &db,
                "membership",
                "demo_program",
            )
            .await),
        )
        .await
        .unwrap();
    assert_eq!(accounts.len(), 3);
    for claim in accounts.iter() {
        let event = claim.related(&mut tx, "entry_id").await.unwrap();
        let receipt = event.related(&mut tx, "pos_order_id").await.unwrap();
        assert_eq!(receipt.len(), 1);
        assert_eq!(
            receipt.cell(&mut tx, "name").await.unwrap(),
            claim.cell(&mut tx, "name").await.unwrap()
        );
        assert_eq!(
            receipt.cell(&mut tx, "company_id").await.unwrap(),
            event.cell(&mut tx, "company_id").await.unwrap()
        );
        let posted = claim.related(&mut tx, "operator_move_id").await.unwrap();
        assert_eq!(
            posted.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("posted".into())
        );
    }
    let args = (
        "first-purchase".to_owned(),
        Decimal::from(200_000),
        currency,
    );
    let earned: i64 = card
        .call(&mut tx, "_pos_earn_v1", args.clone())
        .await
        .unwrap();
    assert_eq!(
        card.call::<_, i64>(&mut tx, "_pos_earn_v1", args)
            .await
            .unwrap(),
        earned
    );
    assert!(
        card.call::<_, i64>(&mut tx, "_pos_validate_v1", (other,))
            .await
            .is_err()
    );
    let unknown = record(&company(&tx, outsider), "membership.card", card_id);
    assert!(
        unknown
            .call::<_, i64>(&mut tx, "_pos_validate_v1", (currency,))
            .await
            .is_err()
    );

    let branch = company(&tx, store);
    let member = record(&branch, "membership.card", card_id);
    let ventry: i64 = member
        .call(&mut tx, "redeem_voucher_v1", ("CS-001".to_owned(), 5_i64))
        .await
        .unwrap();
    let voucher = record(&branch, "membership.entry", ventry)
        .related(&mut tx, "voucher_id")
        .await
        .unwrap();
    let vid = voucher.int().unwrap();
    let code: String = voucher
        .call(&mut tx, "_pos_issued_code_v1", ("CS-001".to_owned(),))
        .await
        .unwrap();
    assert!(code.starts_with("V-"));
    assert!(
        voucher
            .call::<_, String>(&mut tx, "_pos_issued_code_v1", ("unrelated".to_owned(),))
            .await
            .is_err()
    );
    assert_eq!(
        voucher.cell(&mut tx, "balance").await.unwrap(),
        Cell::Decimal(Decimal::from(500))
    );
    let wizard = branch
        .records("membership.redeem.wizard")
        .unwrap()
        .create(
            &mut tx,
            vec![
                erp_sdk::RawVals::new()
                    .set_cell("card_id", Cell::Id(card_id))
                    .set_cell("reward_id", Cell::Id(lottery))
                    .set_cell("kind", Cell::Str("reward".into()))
                    .set_cell("quantity", Cell::Int(2)),
            ],
        )
        .await
        .unwrap();
    let result: erp_fields::Value = wizard.call(&mut tx, "action_redeem", ()).await.unwrap();
    assert_eq!(
        wizard
            .call::<_, erp_fields::Value>(&mut tx, "action_redeem", ())
            .await
            .unwrap(),
        result
    );
    let erp_fields::Value::Json(result) = result else {
        panic!("missing redemption form")
    };
    assert_eq!(result["res_model"], "membership.entry");
    let raffle = result["res_id"].as_i64().unwrap();
    assert_eq!(
        record(&branch, "membership.entry", raffle)
            .related(&mut tx, "coupon_ids")
            .await
            .unwrap()
            .len(),
        2
    );
    let item: i64 = member
        .call(&mut tx, "redeem_reward_v1", ("mug".to_owned(), gift, 1_i64))
        .await
        .unwrap();
    let gift_entry = record(&branch, "membership.entry", item);
    let (): () = gift_entry
        .call(&mut tx, "action_prepare_gift_delivery", ())
        .await
        .unwrap();
    let pick = gift_entry.related(&mut tx, "picking_id").await.unwrap();
    let (): () = gift_entry
        .call(&mut tx, "action_prepare_gift_delivery", ())
        .await
        .unwrap();
    assert_eq!(
        gift_entry.cell(&mut tx, "picking_id").await.unwrap(),
        Cell::Id(pick.int().unwrap())
    );
    let (): () = pick.call(&mut tx, "button_validate", ()).await.unwrap();
    assert_eq!(
        pick.cell(&mut tx, "state").await.unwrap(),
        Cell::Str("done".into())
    );
    assert_eq!(
        member.cell(&mut tx, "balance").await.unwrap(),
        Cell::Decimal(Decimal::from(11))
    );
    tx.commit().await.unwrap();

    let cashier = support::xid(&db, "point_of_sale", "demo_cashier_partner").await;
    let bdg = support::xid(&db, "point_of_sale", "demo_register_partner").await;
    let shift = support::shift(&orm, bdg).await;
    let coffee = support::xid(&db, "point_of_sale", "demo_coffee").await;
    let partner = support::xid(&db, "membership", "demo_customer").await;
    let program = support::xid(&db, "membership", "demo_program").await;
    let clearing = support::xid(&db, "membership", "demo_voucher_clearing").await;
    let mut user = application
        .begin(erp_orm::UserId::new(cashier).unwrap())
        .await
        .unwrap();
    let user_env = company(&user, store);
    let quote = serde_json::json!({"key":"CASHIER-MEMBER","lines":[{"product_id":coffee,"qty":"1","key":"coffee"}],"member_id":card_id,"partner_id":partner,"payments":[]});
    let quote: erp_fields::Value = record(&user_env, "pos.session", shift)
        .call(&mut user, "quote_v1", (quote.to_string(),))
        .await
        .unwrap();
    let erp_fields::Value::Json(quote) = quote else {
        panic!("missing quote")
    };
    assert_eq!(
        Decimal::from_str_exact(quote["total"].as_str().unwrap()).unwrap(),
        Decimal::from(88_000)
    );
    assert_eq!(
        Decimal::from_str_exact(quote["tax"].as_str().unwrap()).unwrap(),
        Decimal::from(8_000)
    );
    let program = record(&user_env, "membership.program", program);
    assert_eq!(
        program
            .call::<_, i64>(&mut user, "_pos_voucher_clearing_v1", (store, currency))
            .await
            .unwrap(),
        clearing
    );
    assert!(
        program
            .call::<_, i64>(&mut user, "_pos_voucher_clearing_v1", (operator, currency))
            .await
            .is_err()
    );
    assert!(
        program
            .call::<_, i64>(&mut user, "_pos_voucher_clearing_v1", (store, other))
            .await
            .is_err()
    );
    assert!(
        !user
            .has_field_access(
                &user_env,
                "membership.voucher",
                "bearer_code",
                erp_orm::FieldOp::Read
            )
            .await
            .unwrap()
    );
    assert!(
        record(&user_env, "membership.card", card_id)
            .call::<_, i64>(
                &mut user,
                "redeem_voucher_v1",
                ("UNAUTHORIZED".to_owned(), 1_i64)
            )
            .await
            .is_err()
    );
    let vouchers = user_env.records("membership.voucher").unwrap();
    let lookup: i64 = vouchers
        .call(
            &mut user,
            "reserve_v1",
            (
                code.clone(),
                "Customer scan / BDG 02".to_owned(),
                "50".to_owned(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(lookup, vid);
    let (): () = vouchers
        .browse([lookup])
        .unwrap()
        .call(
            &mut user,
            "release_v1",
            ("Customer scan / BDG 02".to_owned(),),
        )
        .await
        .unwrap();
    user.commit().await.unwrap();

    // Two independent transactions overlap while the winning reservation still owns its row lock.
    let mut first = orm.begin(SUPERUSER_ID).await.unwrap();
    let env = company(&first, store);
    let vouchers = env.records("membership.voucher").unwrap();
    let reserve = (code.clone(), "CHECK-01".to_owned(), "350".to_owned());
    assert_eq!(
        vouchers
            .call::<_, i64>(&mut first, "reserve_v1", reserve.clone())
            .await
            .unwrap(),
        vid
    );
    let mut second = orm.begin(SUPERUSER_ID).await.unwrap();
    let rival = company(&second, store)
        .records("membership.voucher")
        .unwrap();
    let race = (code.clone(), "CHECK-02".to_owned(), "350".to_owned());
    assert!(
        rival
            .call::<_, i64>(&mut second, "reserve_v1", race.clone())
            .await
            .is_err()
    );
    second.rollback().await.unwrap();
    first.commit().await.unwrap();

    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let env = company(&tx, store);
    let vouchers = env.records("membership.voucher").unwrap();
    assert!(
        vouchers
            .call::<_, i64>(&mut tx, "reserve_v1", race)
            .await
            .is_err()
    );
    assert_eq!(
        vouchers
            .call::<_, i64>(&mut tx, "reserve_v1", reserve)
            .await
            .unwrap(),
        vid
    );
    let voucher = record(&env, "membership.voucher", vid);
    let pay = (
        "receipt-09".to_owned(),
        "CHECK-01".to_owned(),
        Decimal::from(350),
        currency,
    );
    let event: i64 = voucher
        .call(&mut tx, "_pos_consume_v1", pay.clone())
        .await
        .unwrap();
    assert_eq!(
        voucher
            .call::<_, i64>(&mut tx, "_pos_consume_v1", pay)
            .await
            .unwrap(),
        event
    );
    assert_eq!(
        voucher.cell(&mut tx, "balance").await.unwrap(),
        Cell::Decimal(Decimal::from(150))
    );
    let restore = (
        "return-09".to_owned(),
        "receipt-09".to_owned(),
        Decimal::from(125),
        currency,
    );
    let back: i64 = voucher
        .call(&mut tx, "_pos_restore_v1", restore.clone())
        .await
        .unwrap();
    assert_eq!(
        voucher
            .call::<_, i64>(&mut tx, "_pos_restore_v1", restore)
            .await
            .unwrap(),
        back
    );
    assert_eq!(
        voucher.cell(&mut tx, "balance").await.unwrap(),
        Cell::Decimal(Decimal::from(275))
    );
    assert!(
        voucher
            .call::<_, i64>(
                &mut tx,
                "_pos_restore_v1",
                (
                    "over".to_owned(),
                    "receipt-09".to_owned(),
                    Decimal::from(226),
                    currency
                )
            )
            .await
            .is_err()
    );

    let clear = env
        .records("membership.settlement")
        .unwrap()
        .search(&mut tx, &Domain::field("entry_id").unwrap().eq(event))
        .await
        .unwrap();
    assert_eq!(
        clear.cell(&mut tx, "amount").await.unwrap(),
        Cell::Decimal(Decimal::from(-350))
    );
    let (): () = clear.call(&mut tx, "action_post", ()).await.unwrap();
    let (): () = clear.call(&mut tx, "action_post", ()).await.unwrap();
    let mut moves = Vec::new();
    for (field, co) in [
        ("participant_move_id", store),
        ("operator_move_id", operator),
    ] {
        let m = clear.related(&mut tx, field).await.unwrap();
        moves.push(m.int().unwrap());
        assert_eq!(
            m.cell(&mut tx, "state").await.unwrap(),
            Cell::Str("posted".into())
        );
        assert_eq!(m.cell(&mut tx, "company_id").await.unwrap(), Cell::Id(co));
        let lines = m.related(&mut tx, "line_ids").await.unwrap();
        let mut amounts = lines
            .cells(&mut tx, "balance")
            .await
            .unwrap()
            .into_iter()
            .map(|c| match c {
                Cell::Decimal(d) => d,
                _ => panic!("expected a posted monetary line"),
            })
            .collect::<Vec<_>>();
        amounts.sort();
        assert_eq!(amounts, [Decimal::from(-350), Decimal::from(350)]);
    }
    assert_ne!(moves[0], moves[1]);
    let refused = tx
        .savepoint(async |tx| {
            clear
                .write(
                    tx,
                    erp_sdk::RawVals::new().set_cell("operator_move_id", Cell::Id(moves[0])),
                )
                .await
        })
        .await
        .unwrap_err();
    assert!(
        refused
            .message()
            .contains("must belong to the membership program operator")
    );
    assert_eq!(
        clear.cell(&mut tx, "operator_move_id").await.unwrap(),
        Cell::Id(moves[1])
    );
    // Simulate the earning year's close. A refund of this sale in the new year must not
    // deduct the unused points for which the operator has already recorded breakage.
    record(&op, "membership.entry", earned)
        .write(
            &mut tx,
            erp_sdk::RawVals::new().set_cell(
                "date",
                Cell::Date(erp_fields::Date::from_ymd(2020, 12, 30).unwrap()),
            ),
        )
        .await
        .unwrap();
    let past = erp_fields::Date::from_days(0);
    record(&env, "membership.card", card_id)
        .write(
            &mut tx,
            erp_sdk::RawVals::new().set_cell("cycle_year", Cell::Int(2020)),
        )
        .await
        .unwrap();
    voucher
        .write(
            &mut tx,
            erp_sdk::RawVals::new().set_cell("expires", Cell::Date(past)),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();

    let worker = support::xid(&db, "membership", "user_expiry").await;
    let mut job = application
        .begin(erp_orm::UserId::new(worker).unwrap())
        .await
        .unwrap();
    // The scheduler remains an ordinary internal account with no administration privileges.
    let admin_group = support::xid(&db, "base", "group_system").await;
    let direct_admin: bool = job
        .query(
            "SELECT EXISTS(SELECT 1 FROM res_groups_users_rel WHERE uid=$1 AND gid=$2)",
            &[&worker, &admin_group],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert!(!direct_admin);
    let sched = job.env().records("membership.program").unwrap();
    let args = erp_orm::jobs::StepArgs {
        payload: serde_json::Value::Null,
        progress: None,
        attempt: 1,
    };
    let outcome: erp_orm::jobs::StepOutcome = sched
        .call(&mut job, "_expire_due", (args.clone(),))
        .await
        .unwrap();
    assert_eq!(outcome.processed, 2);
    let again: erp_orm::jobs::StepOutcome =
        sched.call(&mut job, "_expire_due", (args,)).await.unwrap();
    assert_eq!(again.processed, 0);
    job.commit().await.unwrap();

    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let env = company(&tx, store);
    assert_eq!(
        record(&env, "membership.card", card_id)
            .cell(&mut tx, "balance")
            .await
            .unwrap(),
        Cell::Decimal(Decimal::ZERO)
    );
    let voucher = record(&env, "membership.voucher", vid);
    assert_eq!(
        voucher.cell(&mut tx, "balance").await.unwrap(),
        Cell::Decimal(Decimal::ZERO)
    );
    voucher
        .call::<_, i64>(
            &mut tx,
            "_pos_restore_v1",
            (
                "after-expiry".to_owned(),
                "receipt-09".to_owned(),
                Decimal::from(75),
                currency,
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        voucher.cell(&mut tx, "balance").await.unwrap(),
        Cell::Decimal(Decimal::from(75))
    );
    assert!(matches!(voucher.cell(&mut tx,"expires").await.unwrap(),Cell::Date(d) if d>past));
    let op = company(&tx, operator);
    let card = record(&op, "membership.card", card_id);
    let refund_args = (
        "return-after-cycle".to_owned(),
        "first-purchase".to_owned(),
        Decimal::from(200_000),
        currency,
    );
    let refund_id: i64 = card
        .call(&mut tx, "_pos_refund_v1", refund_args.clone())
        .await
        .unwrap();
    assert_eq!(
        card.call::<_, i64>(&mut tx, "_pos_refund_v1", refund_args)
            .await
            .unwrap(),
        refund_id
    );
    assert_eq!(
        card.cell(&mut tx, "balance").await.unwrap(),
        Cell::Decimal(Decimal::from(-9))
    );
    tx.commit().await.unwrap();
}
