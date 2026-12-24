// SPDX-License-Identifier: MIT OR Apache-2.0

use super::*;
use serde_json::Value as Json;

async fn card(tx: &mut Transaction, team: &Records, field: &str) -> Json {
    let Cell::Str(document) = team.cell(tx, field).await.unwrap() else {
        panic!("team dashboard must return text");
    };
    serde_json::from_str(&document).unwrap()
}

fn amount(value: &Json) -> Decimal {
    value.as_str().unwrap().parse().unwrap()
}

#[test]
fn sales_dashboard_nets_actual_posted_amounts_and_uses_identical_month_bounds_for_drilldown() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company).with_context([("tz", Value::str("Asia/Jakarta"))]);
        let team_id = create(
            &mut tx,
            f.company,
            "crm.team",
            RawVals::new()
                .set_cell("name", text("Dashboard team"))
                .set_cell("company_id", Cell::Id(f.company)),
        )
        .await;
        let team = env.records("crm.team").unwrap().browse([team_id]).unwrap();
        let current = confirmed_sale(&mut tx, f.company, f.customer, f.seller, f.desk).await;
        let action = current
            .call(&mut tx, "action_create_draft_invoice", ())
            .await
            .unwrap();
        let invoice = opened(&env, action, "account.move");
        let item = invoice.related(&mut tx, "invoice_line_ids").await.unwrap();
        item.write(
            &mut tx,
            RawVals::new()
                .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                .set_cell("price_unit", Cell::Decimal(Decimal::from(70))),
        )
        .await
        .unwrap();
        invoice
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();

        let delivered_product = create(
            &mut tx,
            f.company,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Delivered service"))
                .set_cell("type", text("service"))
                .set_cell("invoice_policy", text("delivery")),
        )
        .await;
        let delivery =
            confirmed_sale(&mut tx, f.company, f.customer, f.seller, delivered_product).await;
        delivery
            .related(&mut tx, "order_line")
            .await
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("qty_delivered", Cell::Decimal(Decimal::ONE)),
            )
            .await
            .unwrap();
        let prior = confirmed_sale(&mut tx, f.company, f.customer, f.seller, f.desk).await;
        let future = confirmed_sale(&mut tx, f.company, f.customer, f.seller, f.desk).await;
        tx.flush().await.unwrap();
        // Put two orders at the first local instant, one just before and one at next month's start.
        let ids = [
            current.ids()[0],
            delivery.ids()[0],
            prior.ids()[0],
            future.ids()[0],
        ];
        tx.execute("WITH m AS (SELECT date_trunc('month',timezone('Asia/Jakarta',CURRENT_TIMESTAMP)) AS start)
            UPDATE sale_order SET team_id=$1,date_order=timezone('UTC',timezone('Asia/Jakarta', m.start +
            CASE WHEN id=$3 THEN interval '-1 second' WHEN id=$4 THEN interval '1 month' ELSE interval '0' END))
            FROM m WHERE id=ANY($2)", &[&team_id, &ids.as_slice(), &ids[2], &ids[3]]).await.unwrap();
        tx.invalidate_all().await.unwrap();
        for (field, count, outstanding, label) in [
            ("sale_dashboard_card", 2, 230, "This Month"),
            ("sale_dashboard_all_periods_card", 4, 630, "All Periods"),
        ] {
            let card = card(&mut tx, &team, field).await;
            let stats = card["stats"].as_array().unwrap();
            assert_eq!(stats[1]["count"], count);
            assert_eq!(stats[2]["count"], count);
            assert_eq!(amount(&stats[1]["amount"]), Decimal::from(200 * count));
            assert_eq!(amount(&stats[2]["amount"]), Decimal::from(outstanding));
            assert_eq!(
                amount(&card["chart"]["points"][0]["value"]),
                amount(&stats[1]["amount"])
            );
            assert!(card["chart"]["label"].as_str().unwrap().contains(label));
            for stat in stats {
                let domain = erp_sdk::Domain::from_json(&stat["domain"]).unwrap();
                let orders = env
                    .records("sale.order")
                    .unwrap()
                    .search(&mut tx, &domain)
                    .await
                    .unwrap();
                assert_eq!(orders.len() as u64, stat["count"].as_u64().unwrap());
                if count == 2 && !orders.is_empty() {
                    assert!(orders.ids().iter().all(|id| ids[..2].contains(id)));
                    assert_eq!(stat["domain"].as_array().unwrap().last().unwrap()[1], "<");
                }
            }
        }
        let action = invoice.call(&mut tx, "action_reverse", ()).await.unwrap();
        let credit = opened(&env, action, "account.move");
        tx.invalidate_all().await.unwrap();
        assert_eq!(
            amount(&card(&mut tx, &team, "sale_dashboard_card").await["stats"][2]["amount"]),
            Decimal::from(230)
        );
        credit
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        tx.invalidate_all().await.unwrap();
        assert_eq!(
            amount(&card(&mut tx, &team, "sale_dashboard_card").await["stats"][2]["amount"]),
            Decimal::from(300)
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn sales_dashboard_keeps_selected_companies_and_personal_rules_in_the_drilldown() {
    run(async {
        let f = setup().await;
        let mut setup = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&setup, f.company);
        let currency = env
            .records("res.company")
            .unwrap()
            .browse([f.company])
            .unwrap()
            .cell(&mut setup, "currency_id")
            .await
            .unwrap();
        let other = create(
            &mut setup,
            f.company,
            "res.company",
            RawVals::new()
                .set_cell("name", text("Second sales company"))
                .set_cell("currency_id", currency),
        )
        .await;
        env.records("res.users")
            .unwrap()
            .browse([f.seller])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new()
                    .set_commands("company_ids", [Command::set([id(f.company), id(other)])]),
            )
            .await
            .unwrap();
        let team = create(
            &mut setup,
            f.company,
            "crm.team",
            RawVals::new()
                .set_cell("name", text("Shared dashboard team"))
                .set_cell("company_id", Cell::Null),
        )
        .await;
        let first = confirmed_sale(&mut setup, f.company, f.customer, f.seller, f.desk).await;
        let second = confirmed_sale(&mut setup, other, f.customer, f.seller, f.desk).await;
        let hidden = confirmed_sale(&mut setup, f.company, f.customer, f.clerk, f.desk).await;
        setup.flush().await.unwrap();
        let orders = vec![first.ids()[0], second.ids()[0], hidden.ids()[0]];
        setup
            .execute(
                "UPDATE sale_order SET team_id=$1 WHERE id=ANY($2)",
                &[&team, &orders],
            )
            .await
            .unwrap();
        setup.commit().await.unwrap();
        let orm = policy_orm(&f.db, &f.installed).await;
        let mut tx = orm.begin(UserId::new(f.seller).unwrap()).await.unwrap();
        for (companies, expected) in [
            (vec![f.company], vec![orders[0]]),
            (vec![other], vec![orders[1]]),
            (vec![f.company, other], vec![orders[0], orders[1]]),
        ] {
            let env = tx.env().with_context([(
                "allowed_company_ids",
                Value::list(companies.into_iter().map(Value::Int)),
            )]);
            let team = env.records("crm.team").unwrap().browse([team]).unwrap();
            let card = card(&mut tx, &team, "sale_dashboard_all_periods_card").await;
            for index in [1, 2] {
                let stat = &card["stats"][index];
                assert_eq!(stat["count"], expected.len());
                assert_eq!(
                    amount(&stat["amount"]),
                    Decimal::from(200 * expected.len() as u32)
                );
                let domain = erp_sdk::Domain::from_json(&stat["domain"]).unwrap();
                let mut actual = env
                    .records("sale.order")
                    .unwrap()
                    .search(&mut tx, &domain)
                    .await
                    .unwrap()
                    .ids();
                actual.sort_unstable();
                assert_eq!(actual, expected);
            }
        }
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}

#[test]
fn missing_rates_keep_counts_without_partial_amounts_and_recover_after_rate_entry() {
    run(async {
        let f = setup().await;
        let mut tx = f.installed.begin(SUPERUSER_ID).await.unwrap();
        let env = env_of(&tx, f.company);
        let home = env
            .records("res.company")
            .unwrap()
            .browse([f.company])
            .unwrap()
            .related(&mut tx, "currency_id")
            .await
            .unwrap()
            .int()
            .unwrap();
        let eur = xmlid(&mut tx, "base", "EUR").await;
        let foreign = if home == eur {
            xmlid(&mut tx, "base", "USD").await
        } else {
            eur
        };
        env.records("res.currency")
            .unwrap()
            .browse([foreign])
            .unwrap()
            .write(&mut tx, RawVals::new().set_cell("active", Cell::Bool(true)))
            .await
            .unwrap();
        let team_id = create(
            &mut tx,
            f.company,
            "crm.team",
            RawVals::new()
                .set_cell("name", text("Mixed currency"))
                .set_cell("company_id", Cell::Id(f.company))
                .set_cell("invoiced_target", Cell::Decimal(Decimal::from(400))),
        )
        .await;
        let team = env.records("crm.team").unwrap().browse([team_id]).unwrap();
        let a = confirmed_sale(&mut tx, f.company, f.customer, f.seller, f.desk).await;
        let b = confirmed_sale(&mut tx, f.company, f.customer, f.seller, f.desk).await;
        tx.flush().await.unwrap();
        // Simulate historical orders that predate a rate import.
        tx.execute("UPDATE sale_order SET team_id=$1, currency_id=CASE WHEN id=$2 THEN $3 ELSE currency_id END WHERE id IN ($2,$4)",
            &[&team_id,&a.ids()[0],&foreign,&b.ids()[0]]).await.unwrap();
        tx.invalidate_all().await.unwrap();
        let field = "sale_dashboard_all_periods_card";
        let incomplete = card(&mut tx, &team, field).await;
        for stat in &incomplete["stats"].as_array().unwrap()[1..] {
            assert_eq!(stat["count"], 2);
            assert_eq!(stat["amount"], Json::Null);
            assert_eq!(stat["currency_id"], Json::Null);
            assert!(stat["label"].as_str().unwrap().contains("Missing rate"));
            assert_eq!(stat["tone"], "warning");
            let domain = erp_sdk::Domain::from_json(&stat["domain"]).unwrap();
            assert_eq!(
                env.records("sale.order")
                    .unwrap()
                    .search(&mut tx, &domain)
                    .await
                    .unwrap()
                    .len(),
                2
            );
        }
        assert_eq!(amount(&incomplete["stats"][0]["amount"]), Decimal::ZERO);
        assert!(incomplete["chart"].is_null());
        let yesterday = erp_fields::Date::from_days(env.context_today().unwrap().days() - 1);
        for (currency, rate) in [(home, 1), (foreign, 2)] {
            create(
                &mut tx,
                f.company,
                "res.currency.rate",
                RawVals::new()
                    .set_cell("name", Cell::Date(yesterday))
                    .set_cell("currency_id", Cell::Id(currency))
                    .set_cell("rate", Cell::Decimal(Decimal::from(rate)))
                    .set_cell("company_id", Cell::Id(f.company)),
            )
            .await;
        }
        tx.flush().await.unwrap();
        tx.invalidate_all().await.unwrap();
        let complete = card(&mut tx, &team, field).await;
        assert_eq!(amount(&complete["stats"][1]["amount"]), Decimal::from(300));
        assert_eq!(complete["stats"][1]["currency_id"], home);
        assert_eq!(
            amount(&complete["chart"]["points"][0]["value"]),
            Decimal::from(300)
        );
        tx.rollback().await.unwrap();
        drop(tx);
        f.db.cleanup().await.unwrap();
    });
}
