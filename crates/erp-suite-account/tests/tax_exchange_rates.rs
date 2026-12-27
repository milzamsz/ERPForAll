// SPDX-License-Identifier: MIT OR Apache-2.0
//! Accountants enter the official tax rates of their company, Accounting managers also its ordinary
//! rates. Every other exchange rate, also one that all companies share, stays with administrators.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration fixture")]

#[allow(dead_code, reason = "shared installation fixture")]
mod installed;
use erp_addon_web::metadata_test_support::{
    test_get_views, test_load_action_views, test_load_menus,
};
use erp_sdk::serde_json::{Value as Json, json, to_value};
use erp_sdk::{ErrorKind, Orm, SUPERUSER_ID, UserId, prelude::*};
use erp_testkit::TestDb;
use installed::*;

const BYTES: usize = 32 * 1024 * 1024;

struct World {
    _db: TestDb,
    orm: Orm,
    company: i64,
    branch: i64,
    other: i64,
    currency: i64,
    tax: i64,
    spot: i64,
    /// Tax rates of 3 November: one of all companies, one of `other`.
    shared: i64,
    elsewhere: i64,
    accountant: i64,
    branch_accountant: i64,
    reader: i64,
    employee: i64,
    administrator: i64,
    manager: i64,
    branch_manager: i64,
}

fn rate(currency: i64, day: u32, value: i64) -> RawVals {
    RawVals::new()
        .set_cell("name", Cell::Date(Date::from_ymd(2026, 11, day).unwrap()))
        .set_cell("currency_id", Cell::Id(currency))
        .set_cell("inverse_rate", Cell::Decimal(Decimal::from(value)))
}

async fn world() -> World {
    let (db, orm) = install("account").await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let company = xml_id(&mut tx, "base", "main_company").await;
    let other = installed::company(&mut tx, company, "Another company").await;
    let env = tx.env();
    let branch = env.records("res.company").unwrap();
    let vals = RawVals::new()
        .set_cell("name", text("Branch"))
        .set_cell("parent_id", Cell::Id(company));
    let branch = branch.create(&mut tx, vec![vals]).await.unwrap().ids()[0];
    let currency = env.records("res.currency").unwrap();
    let vals = RawVals::new()
        .set_cell("name", text("XEU"))
        .set_cell("symbol", text("XEU"))
        .set_cell("rounding", Cell::Decimal("0.01".parse().unwrap()));
    let currency = currency.create(&mut tx, vec![vals]).await.unwrap().ids()[0];
    let tax = xml_id(&mut tx, "base", "rate_type_tax").await;
    let spot = xml_id(&mut tx, "base", "rate_type_spot").await;
    let rates = env.records("res.currency.rate").unwrap();
    let of = |company: Cell| {
        rate(currency, 3, 16_000)
            .set_cell("rate_type_id", Cell::Id(tax))
            .set_cell("company_id", company)
    };
    let seeded = rates
        .create(&mut tx, vec![of(Cell::Null), of(Cell::Id(other))])
        .await
        .unwrap()
        .ids();
    let mut users = Vec::new();
    for (name, company, module, group) in [
        ("accountant", company, "account", "group_account_user"),
        ("branch", branch, "account", "group_account_user"),
        ("reader", company, "account", "group_account_readonly"),
        ("employee", company, "base", "group_user"),
        ("administrator", company, "base", "group_system"),
        ("manager", company, "account", "group_account_manager"),
        ("branch manager", branch, "account", "group_account_manager"),
    ] {
        let group = xml_id(&mut tx, module, group).await;
        users.push(user(&mut tx, company, group, name).await);
    }
    tx.commit().await.unwrap();
    drop(tx);
    World {
        orm: policy_orm(&db, &orm).await,
        _db: db,
        company,
        branch,
        other,
        currency,
        tax,
        spot,
        shared: seeded[0],
        elsewhere: seeded[1],
        accountant: users[0],
        branch_accountant: users[1],
        reader: users[2],
        employee: users[3],
        administrator: users[4],
        manager: users[5],
        branch_manager: users[6],
    }
}

async fn begin(w: &World, user: i64) -> Transaction {
    w.orm.begin(UserId::new(user).unwrap()).await.unwrap()
}

/// The rates as the screen opens them: its action makes every new one a rate of `kind`.
fn screen(tx: &Transaction, kind: i64, company: i64) -> Records {
    tx.env()
        .with_company(company)
        .unwrap()
        .with_context([("default_rate_type_id", Value::Int(kind))])
        .records("res.currency.rate")
        .unwrap()
}

fn assert_refused<T>(result: Result<T>, what: &str) {
    let Err(error) = result else {
        panic!("{what} was allowed");
    };
    assert_eq!(error.kind(), ErrorKind::Access, "{what}: {error}");
}

async fn create_refused(tx: &mut Transaction, rates: &Records, vals: RawVals, what: &str) {
    let rates = rates.clone();
    let result = tx
        .savepoint(async move |tx| rates.create(tx, vec![vals]).await)
        .await;
    assert_refused(result, what);
}

async fn write_refused(tx: &mut Transaction, record: &Records, vals: RawVals, what: &str) {
    let record = record.clone();
    let result = tx
        .savepoint(async move |tx| record.write(tx, vals).await)
        .await;
    assert_refused(result, what);
}

async fn unlink_refused(tx: &mut Transaction, record: &Records, what: &str) {
    let record = record.clone();
    let result = tx.savepoint(async move |tx| record.unlink(tx).await).await;
    assert_refused(result, what);
}

#[test]
fn accountants_keep_the_tax_rates_of_their_company_and_no_other_rate() {
    big_stack(rights);
}

async fn rights() {
    let w = world().await;
    let published = |value| rate(w.currency, 10, value);
    let value =
        |value: i64| RawVals::new().set_cell("inverse_rate", Cell::Decimal(Decimal::from(value)));
    // a branch uses the rates of its main company, so its accountant enters them there
    for (user, company) in [(w.accountant, w.company), (w.branch_accountant, w.branch)] {
        let mut tx = begin(&w, user).await;
        let rates = screen(&tx, w.tax, company);
        let own = rates
            .create(&mut tx, vec![published(16_300)])
            .await
            .unwrap();
        own.write(&mut tx, value(16_400)).await.unwrap();
        for (field, expected) in [
            ("rate_type_id", Cell::Id(w.tax)),
            ("company_id", Cell::Id(w.company)),
            ("inverse_rate", Cell::Decimal(Decimal::from(16_400))),
        ] {
            assert_eq!(own.cell(&mut tx, field).await.unwrap(), expected, "{field}");
        }

        for (field, cell, what) in [
            ("rate_type_id", Cell::Id(w.spot), "an ordinary rate"),
            ("company_id", Cell::Null, "a rate for all companies"),
            ("company_id", Cell::Id(w.other), "a rate of another company"),
        ] {
            let vals = published(1).set_cell(field, cell.clone());
            create_refused(&mut tx, &rates, vals, &format!("entering {what}")).await;
            let vals = RawVals::new().set_cell(field, cell);
            write_refused(&mut tx, &own, vals, &format!("turning a rate into {what}")).await;
        }
        for (id, what) in [
            (w.shared, "the shared rate"),
            (w.elsewhere, "a foreign rate"),
        ] {
            let rate = rates.browse([id]).unwrap();
            write_refused(&mut tx, &rate, value(1), &format!("changing {what}")).await;
            unlink_refused(&mut tx, &rate, &format!("deleting {what}")).await;
        }
        let types = tx.env().records("res.currency.rate.type").unwrap();
        let vals = RawVals::new().set_cell("code", text("spot"));
        let tax = types.browse([w.tax]).unwrap();
        write_refused(&mut tx, &tax, vals, "changing a rate type").await;

        own.unlink(&mut tx).await.unwrap();
        tx.rollback().await.unwrap();
    }
    for user in [w.reader, w.employee] {
        let mut tx = begin(&w, user).await;
        let rates = screen(&tx, w.tax, w.company);
        create_refused(&mut tx, &rates, published(1), "entering a rate as a reader").await;
        let shared = rates.browse([w.shared]).unwrap();
        let read = shared.cell(&mut tx, "inverse_rate").await.unwrap();
        assert_eq!(read, Cell::Decimal(Decimal::from(16_000)));
        tx.rollback().await.unwrap();
    }
    // administrators enter and change every rate, as before
    let mut tx = begin(&w, w.administrator).await;
    let rates = screen(&tx, w.tax, w.company);
    let vals = published(16_300).set_cell("company_id", Cell::Null);
    let any = rates.create(&mut tx, vec![vals]).await.unwrap();
    let vals = RawVals::new()
        .set_cell("rate_type_id", Cell::Id(w.spot))
        .set_cell("company_id", Cell::Id(w.company));
    any.write(&mut tx, vals).await.unwrap();
    tx.rollback().await.unwrap();
}

#[test]
fn accounting_managers_keep_the_ordinary_rates_of_their_company() {
    big_stack(ordinary_rates);
}

async fn ordinary_rates() {
    let w = world().await;
    let on = Date::from_ymd(2026, 11, 12).unwrap();
    let mut tx = erp_testkit::begin_audited_fixture(&w.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let vals = |company| {
        rate(w.currency, 3, 15_000)
            .set_cell("rate_type_id", Cell::Id(w.spot))
            .set_cell("company_id", company)
    };
    let seeded = screen(&tx, w.spot, w.company)
        .create(&mut tx, vec![vals(Cell::Null), vals(Cell::Id(w.other))])
        .await
        .unwrap()
        .ids();
    let closing = xml_id(&mut tx, "base", "rate_type_closing").await;
    tx.commit().await.unwrap();
    // a branch uses the rates of its main company, so its manager enters them there
    for (user, company) in [(w.manager, w.company), (w.branch_manager, w.branch)] {
        let mut tx = begin(&w, user).await;
        let rates = screen(&tx, w.spot, company);
        let published = |value| rate(w.currency, 10, value);
        let own = rates
            .create(&mut tx, vec![published(16_500)])
            .await
            .unwrap();
        let value = RawVals::new().set_cell("inverse_rate", Cell::Decimal(Decimal::from(16_000)));
        own.write(&mut tx, value.clone()).await.unwrap();
        for (field, expected) in [
            ("rate_type_id", Cell::Id(w.spot)),
            ("company_id", Cell::Id(w.company)),
        ] {
            assert_eq!(own.cell(&mut tx, field).await.unwrap(), expected, "{field}");
        }
        // documents of that day convert at it
        let env = tx.env().with_company(company).unwrap();
        let home = env.records("res.company").unwrap();
        // The branch uses the same currency but its manager cannot read the parent company.
        let home = home.browse([company]).unwrap();
        let home = home.related(&mut tx, "currency_id").await.unwrap();
        let foreign = env.records("res.currency").unwrap();
        let (amount, _): (Decimal, String) = foreign
            .browse([w.currency])
            .unwrap()
            .call(
                &mut tx,
                "_convert_with_factor",
                (
                    home.rec_ids()[0],
                    RecId::from_real(company).unwrap(),
                    on,
                    Decimal::from(100),
                ),
            )
            .await
            .unwrap();
        assert_eq!(amount, Decimal::from(1_600_000));

        for (field, cell, what) in [
            ("rate_type_id", Cell::Id(closing), "a closing rate"),
            ("company_id", Cell::Null, "a rate for all companies"),
            ("company_id", Cell::Id(w.other), "a rate of another company"),
        ] {
            let vals = published(1).set_cell(field, cell.clone());
            create_refused(&mut tx, &rates, vals, &format!("entering {what}")).await;
            let vals = RawVals::new().set_cell(field, cell);
            write_refused(&mut tx, &own, vals, &format!("turning a rate into {what}")).await;
        }
        for (id, what) in seeded.iter().zip(["the shared rate", "a foreign rate"]) {
            let rate = rates.browse([*id]).unwrap();
            write_refused(&mut tx, &rate, value.clone(), &format!("changing {what}")).await;
        }
        unlink_refused(&mut tx, &own, "deleting an ordinary rate").await;
        tx.rollback().await.unwrap();
    }
}

#[test]
fn the_accounting_menus_open_the_rates_for_entry() {
    big_stack(opened);
}

async fn opened() {
    let w = world().await;
    for (user, kind, has_menu, may_enter, may_delete) in [
        (w.accountant, "tax_", true, true, true),
        (w.reader, "tax_", true, false, false),
        (w.employee, "tax_", false, false, false),
        (w.manager, "", true, true, false),
        (w.accountant, "", false, false, false),
    ] {
        let mut tx = begin(&w, user).await;
        let env = tx.env().with_company(w.company).unwrap();
        let menu = format!("menu_{kind}exchange_rates");
        let menu = xml_id(&mut tx, "account", &menu).await;
        let action = format!("action_{kind}exchange_rates");
        let action = xml_id(&mut tx, "account", &action).await;
        let tree = test_load_menus(&env, &mut tx, BYTES).await.unwrap();
        let tree = to_value(tree).unwrap();
        let node = tree["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|node| node["id"] == menu);
        assert_eq!(node.is_some(), has_menu, "{tree}");
        let Some(node) = node else {
            tx.rollback().await.unwrap();
            continue;
        };
        assert_eq!(node["action_id"], action);

        let screen = test_load_action_views(&env, &mut tx, action, BYTES).await;
        let screen = to_value(screen.unwrap()).unwrap();
        let mut ids = Vec::new();
        let prefix = kind;
        for kind in ["list", "form"] {
            let name = format!("view_{prefix}exchange_rate_{kind}");
            ids.push(json!({"id": xml_id(&mut tx, "account", &name).await, "type": kind}));
        }
        assert_eq!(screen["action"]["views"], Json::Array(ids));
        let views = screen["views"]["views"].as_array().unwrap();
        assert_eq!(views.len(), 2);
        for view in views {
            for (command, allowed) in [
                ("create", may_enter),
                ("edit", may_enter),
                ("delete", may_delete),
            ] {
                let shown = view["nodes"][0][command] != false;
                assert_eq!(shown, allowed, "{command}: {view}");
            }
        }

        // the screen lists the rates of its type only, and every rate entered on it is one
        let stored = tx
            .query(
                "SELECT domain, context FROM ir_act_window WHERE id = $1",
                &[&action],
            )
            .await
            .unwrap();
        let stored: [String; 2] = [stored[0].get(0), stored[0].get(1)];
        let (code, id) = if kind.is_empty() {
            ("spot", w.spot)
        } else {
            ("tax", w.tax)
        };
        let expected = [
            format!("[('rate_type_id.code', '=', '{code}')]"),
            format!("{{'default_rate_type_id': {id}}}"),
        ];
        assert_eq!(stored, expected);

        // Settings and the currency form keep their own list, which shows every type
        let general = vec![Value::list([Value::False, Value::str("list")])];
        let general = test_get_views(&env, &mut tx, "res.currency.rate", general, BYTES);
        let general = to_value(general.await.unwrap()).unwrap();
        let expected = xml_id(&mut tx, "base", "settings_currency_rates_list").await;
        assert_eq!(general["views"][0]["identity"]["id"], expected);
        tx.rollback().await.unwrap();
    }
}
