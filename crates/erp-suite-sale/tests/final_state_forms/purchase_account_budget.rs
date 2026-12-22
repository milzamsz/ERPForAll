// SPDX-License-Identifier: MIT OR Apache-2.0
//! A budget kept by G/L account counts purchase requests and orders before their bill arrives.
use super::{create, installed, policy_orm, run};
use erp_sdk::prelude::*;
use erp_sdk::{Command, Context, ErrorKind, SUPERUSER_ID, UserId};

struct Shop {
    env: Env,
    vendor: i64,
    unit: i64,
    budget_line: i64,
}

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

fn amount(value: i64) -> Cell {
    Cell::Decimal(value.into())
}

impl Shop {
    async fn product(&self, tx: &mut Transaction, name: &str, kind: &str, vals: RawVals) -> i64 {
        create(
            tx,
            &self.env,
            "product.product",
            vals.set_cell("name", text(name))
                .set_cell("type", text(kind))
                .set_cell("uom_id", Cell::Id(self.unit)),
        )
        .await
        .ids()[0]
    }

    async fn order(&self, tx: &mut Transaction, product: i64, price: i64) -> Records {
        create(
            tx,
            &self.env,
            "purchase.order",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(self.vendor))
                .set_commands(
                    "order_line",
                    [Command::create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(product))
                            .set_cell("name", text("Budgeted item"))
                            .set_cell("product_qty", amount(1))
                            .set_cell("price_unit", amount(price)),
                    )],
                ),
        )
        .await
    }

    /// Reserved, committed and actual amounts of the budget line.
    async fn assert_budget(&self, tx: &mut Transaction, expected: (i64, i64, i64), step: &str) {
        tx.flush().await.unwrap();
        let row = tx
            .query(
                "SELECT reserved_amount, committed_amount, practical_amount \
                 FROM account_budget_line WHERE id = $1",
                &[&self.budget_line],
            )
            .await
            .unwrap()
            .remove(0);
        let actual: (Decimal, Decimal, Decimal) = (row.get(0), row.get(1), row.get(2));
        assert_eq!(
            actual,
            (expected.0.into(), expected.1.into(), expected.2.into()),
            "{step}"
        );
    }
}

async fn confirm(tx: &mut Transaction, order: &Records) -> Result<()> {
    tx.savepoint(async |tx| order.call::<(), ()>(tx, "button_confirm", ()).await)
        .await
}

/// A user with accounting manager rights and no Purchase rights.
async fn accounting_manager(orm: &erp_orm::Orm) -> i64 {
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let env = tx.env();
    let mut ids = Vec::new();
    for (module, name) in [
        ("base", "main_company"),
        ("base", "group_user"),
        ("account", "group_account_manager"),
    ] {
        let id: i64 = tx
            .query(
                "SELECT res_id::int8 FROM ir_model_data WHERE module = $1 AND name = $2",
                &[&module, &name],
            )
            .await
            .unwrap()[0]
            .get(0);
        ids.push(id);
    }
    let link = |id: i64| RecId::from_real(id).unwrap();
    let user = create(
        &mut tx,
        &env,
        "res.users",
        RawVals::new()
            .set_cell("name", text("Budget manager"))
            .set_cell("login", text("account-budget-manager"))
            .set_cell("company_id", Cell::Id(ids[0]))
            .set_commands("company_ids", [Command::set([link(ids[0])])])
            .set_commands("group_ids", [Command::set([link(ids[1]), link(ids[2])])]),
    )
    .await
    .ids()[0];
    tx.commit().await.unwrap();
    user
}

#[test]
fn purchases_count_against_a_budget_kept_by_account() {
    run(async {
        let (db, orm, _) = installed().await;
        let manager = accounting_manager(&orm).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let ids: Vec<i64> = tx
            .query(
                "SELECT res_id::int8 FROM ir_model_data WHERE (module, name) IN \
                 (('base', 'main_company'), ('uom', 'product_uom_unit')) ORDER BY module",
                &[],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get(0))
            .collect();
        let (company, unit) = (ids[0], ids[1]);
        let env = tx.env().with_company(company).unwrap();
        erp_addon_base::ir_config_setting::toggle_group(
            &env,
            &mut tx,
            erp_addon_account::BUDGET_AVC_GROUP,
            true,
        )
        .await
        .unwrap();
        let mut accounts = Vec::new();
        for (code, kind) in [
            ("AB2100", "liability_payable"),
            ("AB6100", "expense"),
            ("AB6200", "expense"),
        ] {
            accounts.push(
                create(
                    &mut tx,
                    &env,
                    "account.account",
                    RawVals::new()
                        .set_cell("name", text(code))
                        .set_cell("code", text(code))
                        .set_cell("account_type", text(kind)),
                )
                .await
                .ids()[0],
            );
        }
        let (services, travel) = (accounts[1], accounts[2]);
        create(
            &mut tx,
            &env,
            "account.journal",
            RawVals::new()
                .set_cell("name", text("Vendor bills"))
                .set_cell("code", text("ABB"))
                .set_cell("type", text("purchase"))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("default_account_id", Cell::Id(travel)),
        )
        .await;
        let vendor = create(
            &mut tx,
            &env,
            "res.partner",
            RawVals::new().set_cell("name", text("Office services supplier")),
        )
        .await
        .ids()[0];
        let profile = create(
            &mut tx,
            &env,
            "account.budget.profile",
            RawVals::new()
                .set_cell("name", text("Hard stop"))
                .set_cell("code", text("ABHARD"))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("avc_mode", text("hard_stop")),
        )
        .await
        .ids()[0];
        let (from, to) = (
            Cell::Date(Date::from_ymd(2000, 1, 1).unwrap()),
            Cell::Date(Date::from_ymd(2099, 12, 31).unwrap()),
        );
        let budget = create(
            &mut tx,
            &env,
            "account.budget",
            RawVals::new()
                .set_cell("name", text("Office services"))
                .set_cell("company_id", Cell::Id(company))
                .set_cell("profile_id", Cell::Id(profile))
                .set_cell("date_from", from.clone())
                .set_cell("date_to", to.clone()),
        )
        .await;
        let budget_line = create(
            &mut tx,
            &env,
            "account.budget.line",
            RawVals::new()
                .set_cell("name", text("Services"))
                .set_cell("budget_id", Cell::Id(budget.ids()[0]))
                .set_cell("account_id", Cell::Id(services))
                .set_cell("date_from", from.clone())
                .set_cell("date_to", to.clone())
                .set_cell("planned_amount", amount(5000)),
        )
        .await
        .ids()[0];
        let travel_line = create(
            &mut tx,
            &env,
            "account.budget.line",
            RawVals::new()
                .set_cell("name", text("Travel"))
                .set_cell("budget_id", Cell::Id(budget.ids()[0]))
                .set_cell("account_id", Cell::Id(travel))
                .set_cell("date_from", from.clone())
                .set_cell("date_to", to.clone())
                .set_cell("planned_amount", amount(20000)),
        )
        .await
        .ids()[0];
        budget
            .call::<(), ()>(&mut tx, "action_budget_validate", ())
            .await
            .unwrap();
        let shop = Shop {
            env: env.clone(),
            vendor,
            unit,
            budget_line,
        };
        let on_services =
            || RawVals::new().set_cell("property_account_expense_id", Cell::Id(services));
        let cleaning = shop
            .product(&mut tx, "Cleaning", "service", on_services())
            .await;

        // Two orders of 3,000 against 5,000: the second is refused before the vendor delivers.
        let first = shop.order(&mut tx, cleaning, 3000).await;
        confirm(&mut tx, &first).await.unwrap();
        shop.assert_budget(&mut tx, (0, 3000, 0), "first order")
            .await;
        let second = shop.order(&mut tx, cleaning, 3000).await;
        let refused = confirm(&mut tx, &second).await.unwrap_err();
        assert!(refused.message().contains("Services"), "{refused}");
        shop.assert_budget(&mut tx, (0, 3000, 0), "refused order")
            .await;

        // The order keeps its account when the product moves to another one.
        let set_account = |account: i64| {
            RawVals::new().set_cell("property_account_expense_id", Cell::Id(account))
        };
        let product = env
            .records("product.product")
            .unwrap()
            .browse([cleaning])
            .unwrap();
        product.write(&mut tx, set_account(travel)).await.unwrap();
        first
            .related(&mut tx, "order_line")
            .await
            .unwrap()
            .write(&mut tx, RawVals::new().set_cell("price_unit", amount(2500)))
            .await
            .unwrap();
        shop.assert_budget(&mut tx, (0, 2500, 0), "edited order")
            .await;
        product.write(&mut tx, set_account(services)).await.unwrap();

        // The bill turns the commitment into an actual on the same line.
        let Value::Json(action) = first
            .call::<(), Value>(&mut tx, "action_create_vendor_bill", ())
            .await
            .unwrap()
        else {
            panic!("expected the vendor bill")
        };
        let bill = env
            .records("account.move")
            .unwrap()
            .browse([action["res_id"].as_i64().unwrap()])
            .unwrap();
        let today = erp_addon_base::company_calendar::business_date(&mut tx, company)
            .await
            .unwrap();
        bill.write(
            &mut tx,
            RawVals::new().set_cell("invoice_date", Cell::Date(today)),
        )
        .await
        .unwrap();
        bill.call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        shop.assert_budget(&mut tx, (0, 0, 2500), "posted bill")
            .await;

        // The category's account applies when the product has none.
        let category = create(
            &mut tx,
            &env,
            "product.category",
            RawVals::new()
                .set_cell("name", text("Office upkeep"))
                .set_cell("property_account_expense_categ_id", Cell::Id(services)),
        )
        .await
        .ids()[0];
        let repair = shop
            .product(
                &mut tx,
                "Repair",
                "service",
                RawVals::new().set_cell("categ_id", Cell::Id(category)),
            )
            .await;
        let third = shop.order(&mut tx, repair, 1000).await;
        confirm(&mut tx, &third).await.unwrap();
        shop.assert_budget(&mut tx, (0, 1000, 2500), "category account")
            .await;
        third
            .call::<(), ()>(&mut tx, "button_cancel", ())
            .await
            .unwrap();
        shop.assert_budget(&mut tx, (0, 0, 2500), "cancelled order")
            .await;

        // The purchase journal's account is the last resort, as on the bill: another budget.
        let training = shop
            .product(&mut tx, "Training", "service", RawVals::new())
            .await;
        let elsewhere = shop.order(&mut tx, training, 9000).await;
        confirm(&mut tx, &elsewhere).await.unwrap();
        let on_travel = Shop {
            env: env.clone(),
            vendor,
            unit,
            budget_line: travel_line,
        };
        on_travel
            .assert_budget(&mut tx, (0, 9000, 0), "journal account")
            .await;
        // A stocked product is billed to goods received, not to the expense.
        let paper = shop
            .product(
                &mut tx,
                "Paper",
                "consu",
                on_services().set_cell("is_storable", Cell::Bool(true)),
            )
            .await;
        let stocked = shop.order(&mut tx, paper, 9000).await;
        confirm(&mut tx, &stocked).await.unwrap();
        shop.assert_budget(&mut tx, (0, 0, 2500), "other purchases")
            .await;

        // An approved request reserves on the same line, up to what is left.
        for (price, fits) in [(2000, true), (1000, false)] {
            let request = create(
                &mut tx,
                &env,
                "purchase.request",
                RawVals::new().set_cell("vendor_id", Cell::Id(vendor)),
            )
            .await;
            create(
                &mut tx,
                &env,
                "purchase.request.line",
                RawVals::new()
                    .set_cell("request_id", Cell::Id(request.ids()[0]))
                    .set_cell("product_id", Cell::Id(cleaning))
                    .set_cell("price_unit", amount(price))
                    .set_cell("product_qty", amount(1)),
            )
            .await;
            request
                .call::<(), ()>(&mut tx, "action_submit", ())
                .await
                .unwrap();
            let approved = tx
                .savepoint(async |tx| request.call::<(), Value>(tx, "action_approve", ()).await)
                .await;
            assert_eq!(approved.is_ok(), fits, "request of {price}");
            shop.assert_budget(&mut tx, (2000, 0, 2500), "approved request")
                .await;
        }
        // The product's account changes after the request is approved: the order follows the bill.
        let request_line = tx
            .query(
                "SELECT id::int8 FROM purchase_request_line WHERE product_id = $1 AND price_unit = 2000",
                &[&cleaning],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        product.write(&mut tx, set_account(travel)).await.unwrap();
        let moved = shop.order(&mut tx, cleaning, 2000).await;
        tx.execute(
            "UPDATE purchase_order_line SET request_line_id = $1 WHERE order_id = $2",
            &[&request_line, &moved.ids()[0]],
        )
        .await
        .unwrap();
        tx.invalidate_all().await.unwrap();
        confirm(&mut tx, &moved).await.unwrap();
        shop.assert_budget(&mut tx, (0, 0, 2500), "reservation released")
            .await;
        on_travel
            .assert_budget(&mut tx, (0, 11000, 0), "order on the bill's account")
            .await;
        moved
            .call::<(), ()>(&mut tx, "button_cancel", ())
            .await
            .unwrap();
        shop.assert_budget(&mut tx, (2000, 0, 2500), "reservation back")
            .await;
        product.write(&mut tx, set_account(services)).await.unwrap();

        // A line taken on for nothing is recorded, so a later price meets the hard stop.
        let free = shop.order(&mut tx, cleaning, 0).await;
        confirm(&mut tx, &free).await.unwrap();
        let free_line = free.related(&mut tx, "order_line").await.unwrap();
        let raise = |price: i64| RawVals::new().set_cell("price_unit", amount(price));
        let refused = tx
            .savepoint(async |tx| free_line.write(tx, raise(9000)).await)
            .await
            .unwrap_err();
        assert!(refused.message().contains("Services"), "{refused}");
        free_line.write(&mut tx, raise(100)).await.unwrap();
        shop.assert_budget(&mut tx, (2000, 100, 2500), "priced free line")
            .await;
        free_line.write(&mut tx, raise(0)).await.unwrap();
        shop.assert_budget(&mut tx, (2000, 0, 2500), "free line again")
            .await;

        // Another product on a confirmed order moves its commitment to that product's account.
        let fourth = shop.order(&mut tx, cleaning, 300).await;
        confirm(&mut tx, &fourth).await.unwrap();
        shop.assert_budget(&mut tx, (2000, 300, 2500), "fourth order")
            .await;
        let line = fourth.related(&mut tx, "order_line").await.unwrap();
        for (product, services_open, travel_open) in [(training, 0, 9300), (cleaning, 300, 9000)] {
            line.write(
                &mut tx,
                RawVals::new()
                    .set_cell("product_id", Cell::Id(product))
                    .set_cell("price_unit", amount(300)),
            )
            .await
            .unwrap();
            shop.assert_budget(&mut tx, (2000, services_open, 2500), "changed product")
                .await;
            on_travel
                .assert_budget(
                    &mut tx,
                    (0, travel_open, 0),
                    "changed product, other account",
                )
                .await;
        }

        // Purchases from before the rule have no recorded account. An edit does not count them.
        for table in [
            "account_budget_reservation",
            "account_budget_commitment",
            "account_budget_source",
        ] {
            tx.execute(&format!("DELETE FROM {table}"), &[])
                .await
                .unwrap();
        }
        tx.invalidate_all().await.unwrap();
        budget
            .call::<(), ()>(&mut tx, "action_refresh_practical", ())
            .await
            .unwrap();
        line.write(&mut tx, RawVals::new().set_cell("price_unit", amount(250)))
            .await
            .unwrap();
        shop.assert_budget(&mut tx, (0, 0, 2500), "edited earlier order")
            .await;
        tx.commit().await.unwrap();
        drop(tx);

        // An accounting manager without Purchase rights reads the effect, then applies it.
        let secured = policy_orm(&db, &orm).await;
        let mut tx = secured
            .begin_with(
                UserId::new(manager).unwrap(),
                Context::new().with_company_id(company),
            )
            .await
            .unwrap();
        let budget = tx
            .env()
            .records("account.budget")
            .unwrap()
            .browse([budget.ids()[0]])
            .unwrap();
        let Value::Json(action) = budget
            .call::<(), Value>(&mut tx, "action_count_open_purchases", ())
            .await
            .unwrap()
        else {
            panic!("expected the preview")
        };
        assert_eq!(action["res_model"], "purchase.budget.recount");
        shop.assert_budget(&mut tx, (0, 0, 2500), "a preview keeps nothing")
            .await;
        let kept: i64 = tx
            .query("SELECT count(*) FROM account_budget_source", &[])
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(kept, 0, "a preview records no account");
        let preview = tx
            .env()
            .records("purchase.budget.recount")
            .unwrap()
            .browse([action["res_id"].as_i64().unwrap()])
            .unwrap();
        let Cell::Str(effect) = preview.cell(&mut tx, "effect").await.unwrap() else {
            panic!("expected the effect")
        };
        let lines: Vec<&str> = effect.lines().collect();
        assert_eq!(
            lines.iter().filter(|line| line.contains('→')).count(),
            2,
            "both budget lines are shown: {effect}"
        );
        assert!(
            lines[2..].iter().any(|line| line.contains("threshold")),
            "the warnings of the count are shown: {effect}"
        );
        assert!(
            lines[0].contains("Services: 0") && lines[0].contains("→ 2250"),
            "{effect}"
        );
        assert!(
            lines[1].contains("Travel: 0") && lines[1].contains("→ 9000"),
            "{effect}"
        );
        // A manager cannot write an effect of their own.
        let forged = tx
            .savepoint(async |tx| {
                preview
                    .write(
                        tx,
                        RawVals::new().set_cell("effect", text("No budget line changes.")),
                    )
                    .await
            })
            .await
            .unwrap_err();
        assert_eq!(forged.kind(), ErrorKind::Access, "{forged}");
        assert_eq!(
            preview.cell(&mut tx, "request_count").await.unwrap(),
            Cell::Int(1)
        );
        preview
            .call::<(), ()>(&mut tx, "action_apply", ())
            .await
            .unwrap();
        shop.assert_budget(&mut tx, (2000, 250, 2500), "applied count")
            .await;
        // The same effect cannot be applied twice.
        let again = tx
            .savepoint(async |tx| preview.call::<(), ()>(tx, "action_apply", ()).await)
            .await
            .unwrap_err();
        assert!(again.message().contains("changed since"), "{again}");
        shop.assert_budget(&mut tx, (2000, 250, 2500), "repeated count")
            .await;
        tx.rollback().await.unwrap();
    });
}
