// SPDX-License-Identifier: MIT OR Apache-2.0
//! The Asset & CIP register against the general ledger: depreciation and CIP settlement tie to
//! the cost and accumulated-depreciation accounts, as an accounting reader of the installed addons.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]
#[path = "../../erp-cli/tests/support/accounting.rs"]
mod accounting;
#[path = "asset_register/projects.rs"]
mod projects;

use accounting::*;
use erp_addon_reporting::runtime;
use erp_modules::{InitOptions, ModuleName};
use erp_sdk::expr::ExprValue;
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{Command, Context, Orm, SUPERUSER_ID};
use erp_testkit::TestDb;

struct Installed {
    _db: TestDb,
    orm: Orm,
    /// The same database asking the installed access policy.
    secured: Orm,
    reader: erp_sdk::UserId,
    company: i64,
    report: i64,
}

/// A database with `account_reporting` installed, the asset and cost center features on and the
/// monthly periods of 2024.
async fn installed() -> Installed {
    let db = TestDb::builder().pool_size(8).create().await.unwrap();
    let sys = system(&db, None);
    let init = Box::pin(sys.initialize(InitOptions::new().with_skip_auto_install(true)))
        .await
        .unwrap();
    let done = Box::pin(sys.button_immediate_install(
        &init.orm.env(SUPERUSER_ID, Context::new()),
        &[ModuleName::new("account_reporting").unwrap()],
    ))
    .await
    .unwrap();
    assert!(done.post_commit.is_clean());
    let orm = done.orm;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let company = main_company(&mut tx).await;
    let env = tx.env();
    for group in [
        erp_addon_account::COST_CENTER_GROUP,
        erp_addon_account::ASSET_CIP_GROUP,
    ] {
        erp_addon_base::ir_config_setting::toggle_group(&env, &mut tx, group, true)
            .await
            .unwrap();
    }
    let report = xml_id(&mut tx, "account_reporting", "report_asset_register").await;
    let admin = xml_id(&mut tx, "base", "group_system").await;
    user(&mut tx, "register.admin", company, &[admin]).await;
    let access = xml_id(&mut tx, "account", "group_account_readonly").await;
    let reader =
        erp_sdk::UserId::new(user(&mut tx, "register.reader", company, &[access]).await).unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    periods(&orm, company).await;
    let secured = policy_orm(&db, &orm).await;
    Installed {
        _db: db,
        orm,
        secured,
        reader,
        company,
        report,
    }
}

struct Ledger {
    journal: i64,
    bank: i64,
    fixed: i64,
    cip: i64,
    accum: i64,
    expense: i64,
}

async fn ledger_accounts(tx: &mut Transaction, company: i64) -> Ledger {
    Ledger {
        journal: journal(tx, company, "FA", "general", None).await,
        bank: account(tx, company, "101900", "asset_cash").await,
        fixed: account(tx, company, "151000", "asset_fixed").await,
        cip: account(tx, company, "159000", "asset_non_current").await,
        accum: account(tx, company, "151900", "asset_non_current").await,
        expense: account(tx, company, "681000", "expense_depreciation").await,
    }
}

/// A balanced entry of `(account, balance)` items on `date`, tagged with `asset` on the first
/// item when given; posted when `post`.
async fn entry(
    tx: &mut Transaction,
    company: i64,
    journal: i64,
    date: Date,
    items: &[(i64, &str)],
    asset: Option<i64>,
    post: bool,
) -> Records {
    let lines = items
        .iter()
        .enumerate()
        .map(|(i, (account, balance))| {
            let mut vals = RawVals::new()
                .set_cell("account_id", Cell::Id(*account))
                .set_cell("name", text("Asset entry"))
                .set_cell("balance", Cell::Decimal(num(balance)));
            if let (0, Some(asset)) = (i, asset) {
                vals = vals.set_cell("asset_id", Cell::Id(asset));
            }
            Command::create(vals)
        })
        .collect::<Vec<_>>();
    let created = moves(tx, company)
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", text("entry"))
                    .set_cell("journal_id", Cell::Id(journal))
                    .set_cell("date", Cell::Date(date))
                    .set_commands("line_ids", lines),
            ],
        )
        .await
        .unwrap();
    if post {
        created.call::<(), ()>(tx, "action_post", ()).await.unwrap();
    }
    created
}

async fn balance_of(tx: &mut Transaction, account: i64) -> Decimal {
    tx.query(
        "SELECT COALESCE(sum(l.balance), 0) FROM account_move_line l \
         JOIN account_move m ON m.id = l.move_id \
         WHERE m.state = 'posted' AND l.account_id = $1",
        &[&account],
    )
    .await
    .unwrap()[0]
        .get(0)
}

async fn category(tx: &mut Transaction, company: i64, l: &Ledger, code: &str, kind: &str) -> i64 {
    let mut vals = RawVals::new()
        .set_cell("name", text(code))
        .set_cell("code", text(code))
        .set_cell("asset_type", text(kind))
        .set_cell("journal_id", Cell::Id(l.journal))
        .set_cell("company_id", Cell::Id(company));
    vals = if kind == "cip" {
        vals.set_cell("account_asset_id", Cell::Id(l.cip))
    } else {
        vals.set_cell("method", text("linear"))
            .set_cell("method_number", Cell::Int(20))
            .set_cell("method_period", Cell::Int(12))
            .set_cell("account_asset_id", Cell::Id(l.fixed))
            .set_cell("account_depreciation_id", Cell::Id(l.accum))
            .set_cell("account_depreciation_expense_id", Cell::Id(l.expense))
    };
    tx.env()
        .with_company(company)
        .unwrap()
        .records("account.asset.category")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
        .ids()[0]
}

fn asset_vals(company: i64, l: &Ledger, name: &str, value: &str, start: Date) -> RawVals {
    RawVals::new()
        .set_cell("name", text(name))
        .set_cell("company_id", Cell::Id(company))
        .set_cell("journal_id", Cell::Id(l.journal))
        .set_cell("account_asset_id", Cell::Id(l.fixed))
        .set_cell("account_depreciation_id", Cell::Id(l.accum))
        .set_cell("account_depreciation_expense_id", Cell::Id(l.expense))
        .set_cell("acquisition_date", Cell::Date(start))
        .set_cell("original_value", Cell::Decimal(num(value)))
}

/// `(gross, settled, depreciation, net book value)` of the register's total row and of its asset
/// class rows added up, as of `to`.
async fn register(fx: &Installed, to: &str) -> ([Decimal; 4], [Decimal; 4]) {
    let (report, company) = (fx.report, fx.company);
    let mut tx = fx.secured.begin(fx.reader).await.unwrap();
    let options = json!({"report":report,"companies":[company],"date":{"preset":"custom","to":to}});
    let output = runtime::report_lines(&tx.env(), &mut tx, &options)
        .await
        .unwrap();
    let rows = output["lines"].as_array().unwrap();
    let columns = |row: &Json| -> [Decimal; 4] {
        // columns: type, status, gross, settled, accumulated depreciation, net book value
        std::array::from_fn(|i| num(row["cells"][i + 2]["value"].as_str().unwrap()))
    };
    let (total, classes) = rows.split_last().unwrap();
    assert_eq!(total["name"], "Total Fixed Assets & CIP", "{rows:?}");
    let mut added = [Decimal::ZERO; 4];
    for class in classes {
        let expanded = runtime::report_expand(
            &tx.env(),
            &mut tx,
            &options,
            class["id"].as_str().unwrap(),
            0,
        )
        .await
        .unwrap();
        let mut details = [Decimal::ZERO; 4];
        for asset in expanded["lines"].as_array().unwrap() {
            for (sum, value) in details.iter_mut().zip(columns(asset)) {
                *sum += value;
            }
        }
        assert_eq!(details, columns(class), "asset details at {to}");
        for (sum, value) in added.iter_mut().zip(details) {
            *sum += value;
        }
    }
    tx.rollback().await.unwrap();
    assert_eq!(columns(total), added, "class totals at {to}");
    (columns(total), added)
}

#[test]
fn depreciation_and_cip_settlement_tie_the_register_to_the_ledger() {
    big_stack(tie_out);
}

async fn tie_out() {
    let fx = installed().await;
    let company = fx.company;
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let l = ledger_accounts(&mut tx, company).await;
    let assets = tx.env().with_company(company).unwrap();
    let assets = assets.records("account.asset").unwrap();

    // a straight-line asset of 1,200 over 12 months, depreciated three times
    let press = assets
        .create(
            &mut tx,
            vec![
                asset_vals(company, &l, "Press line", "1200", d(2024, 1, 31))
                    .set_cell("salvage_value", Cell::Decimal(Decimal::ZERO))
                    .set_cell("method", text("linear"))
                    .set_cell("method_number", Cell::Int(12))
                    .set_cell("method_period", Cell::Int(1)),
            ],
        )
        .await
        .unwrap();
    press
        .call::<(), ()>(&mut tx, "action_validate", ())
        .await
        .unwrap();
    entry(
        &mut tx,
        company,
        l.journal,
        d(2024, 1, 31),
        &[(l.fixed, "1200"), (l.bank, "-1200")],
        None,
        true,
    )
    .await;
    for _ in 0..3 {
        press
            .call::<(), ()>(&mut tx, "action_post_next_depreciation", ())
            .await
            .unwrap();
    }

    // a CIP asset with 30,000 of cost, 10,000 of it capitalized into a new building
    let cip_class = category(&mut tx, company, &l, "CLS-CIP", "cip").await;
    let building = category(&mut tx, company, &l, "CLS-BLDG", "normal").await;
    let cip = assets
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Wing B (CIP)"))
                    .set_cell("code", text("CIP-001"))
                    .set_cell("asset_type", text("cip"))
                    .set_cell("category_id", Cell::Id(cip_class))
                    .set_cell("acquisition_date", Cell::Date(d(2024, 2, 1)))
                    .set_cell("journal_id", Cell::Id(l.journal))
                    .set_cell("account_asset_id", Cell::Id(l.cip))
                    .set_cell("company_id", Cell::Id(company)),
            ],
        )
        .await
        .unwrap();
    cip.call::<(), ()>(&mut tx, "action_validate", ())
        .await
        .unwrap();
    entry(
        &mut tx,
        company,
        l.journal,
        d(2024, 3, 10),
        &[(l.cip, "30000"), (l.bank, "-30000")],
        Some(cip.ids()[0]),
        true,
    )
    .await;
    tx.env()
        .with_company(company)
        .unwrap()
        .records("account.asset.settlement.rule")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("asset_id", Cell::Id(cip.ids()[0]))
                    .set_cell("sequence", Cell::Int(10))
                    .set_cell("name", text("Wing B structure"))
                    .set_cell("receiver_type", text("new_asset"))
                    .set_cell("percentage", Cell::Decimal(num("100")))
                    .set_cell("target_category_id", Cell::Id(building))
                    .set_cell("auto_confirm_asset", Cell::Bool(true)),
            ],
        )
        .await
        .unwrap();
    let settlement = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("account.asset.settlement")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Capitalization"))
                    .set_cell("cip_asset_id", Cell::Id(cip.ids()[0]))
                    .set_cell("settlement_date", Cell::Date(d(2024, 4, 1)))
                    .set_cell("settlement_mode", text("partial"))
                    .set_cell("partial_amount", Cell::Decimal(num("10000"))),
            ],
        )
        .await
        .unwrap();
    settlement
        .call::<(), ()>(&mut tx, "action_post_settlement", ())
        .await
        .unwrap();
    let (cip_ledger, fixed_ledger, accum_ledger) = (
        balance_of(&mut tx, l.cip).await,
        balance_of(&mut tx, l.fixed).await,
        balance_of(&mut tx, l.accum).await,
    );
    let press_id = press.int().unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    assert_eq!(
        (cip_ledger, fixed_ledger, accum_ledger),
        (num("20000"), num("11200"), num("-300"))
    );

    let (march, _) = register(&fx, "2024-03-31").await;
    assert_eq!(
        march,
        [num("31200"), Decimal::ZERO, num("300"), num("30900")]
    );
    let (total, classes) = register(&fx, "2024-04-30").await;
    let [_gross, settled, depreciation, book_value] = total;
    assert_eq!(total, classes, "the total row is the sum of the class rows");
    // accumulated depreciation of the register is the credit balance of the ledger account
    assert_eq!(depreciation, -accum_ledger);
    assert_eq!(settled, num("10000"));
    // net book value = unsettled CIP + depreciable cost less depreciation
    assert_eq!(book_value, cip_ledger + fixed_ledger + accum_ledger);

    // A legacy asset with a NULL opening balance must unfold just like an explicit zero.
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    tx.execute(
        "UPDATE account_asset SET opening_depreciation = NULL WHERE id = $1",
        &[&press_id],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    assert_eq!(register(&fx, "2024-04-30").await, (total, classes));
}

#[test]
fn the_register_includes_the_opening_depreciation_of_an_adopted_asset() {
    big_stack(adopted);
}

async fn adopted() {
    let fx = installed().await;
    let company = fx.company;
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let l = ledger_accounts(&mut tx, company).await;
    let lathe = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("account.asset")
        .unwrap()
        .create(
            &mut tx,
            vec![
                asset_vals(company, &l, "Lathe", "1000", d(2023, 1, 1))
                    .set_cell("salvage_value", Cell::Decimal(num("100"))),
            ],
        )
        .await
        .unwrap();
    let mut refs = vec![("lathe", "account.asset", lathe.int().unwrap())];
    // the opening balance brought forward: cost 1,000 and accumulated depreciation 200
    entry(
        &mut tx,
        company,
        l.journal,
        d(2024, 1, 1),
        &[(l.fixed, "1000"), (l.accum, "-200"), (l.bank, "-800")],
        None,
        true,
    )
    .await;
    // the two installments issued by the source register, already posted
    for (name, day, value) in [
        ("first", d(2024, 1, 31), "300"),
        ("second", d(2024, 2, 29), "400"),
    ] {
        let issued = entry(
            &mut tx,
            company,
            l.journal,
            day,
            &[(l.expense, value), (l.accum, &format!("-{value}"))],
            None,
            true,
        )
        .await;
        refs.push((name, "account.move", issued.int().unwrap()));
    }
    for (name, model, id) in refs {
        tx.execute(
            "INSERT INTO ir_model_data(module, name, model, res_id, noupdate) \
             VALUES ('asset_test', $1, $2, $3, true)",
            &[&name, &model, &id],
        )
        .await
        .unwrap();
    }
    lathe
        .call::<_, ()>(
            &mut tx,
            "action_adopt_depreciation_board_with_opening",
            (
                "asset_test.lathe".to_owned(),
                vec![
                    "asset_test.charge1".to_owned(),
                    "asset_test.charge2".to_owned(),
                ],
                vec![
                    "asset_test.first".to_owned(),
                    "asset_test.second".to_owned(),
                ],
                vec!["2024-01-31".to_owned(), "2024-02-29".to_owned()],
                vec!["300".to_owned(), "400".to_owned()],
                2_i64,
                "100".to_owned(),
                "200".to_owned(),
                Vec::<String>::new(),
            ),
        )
        .await
        .unwrap();
    let accum_ledger = balance_of(&mut tx, l.accum).await;
    tx.commit().await.unwrap();
    drop(tx);
    assert_eq!(accum_ledger, num("-900"));

    for (date, depreciation, book) in [
        ("2024-01-30", "200", "800"),
        ("2024-01-31", "500", "500"),
        ("2024-02-28", "500", "500"),
    ] {
        let ([_, _, accumulated, nbv], _) = register(&fx, date).await;
        assert_eq!((accumulated, nbv), (num(depreciation), num(book)), "{date}");
    }
    let (total, _) = register(&fx, "2024-02-29").await;
    let [gross, _settled, depreciation, book_value] = total;
    assert_eq!(gross, num("1000"));
    assert_eq!(depreciation, -accum_ledger, "register against the ledger");
    assert_eq!(book_value, num("100"));
}

#[test]
fn a_disposed_adopted_asset_keeps_its_opening_in_accumulated_depreciation() {
    big_stack(disposed);
}

/// A disposed asset keeps its accumulated depreciation, including the opening, but its net book
/// value is zero: the register must not add the opening to the book value of a disposed asset.
async fn disposed() {
    let fx = installed().await;
    let company = fx.company;
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let l = ledger_accounts(&mut tx, company).await;
    let press = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("account.asset")
        .unwrap()
        .create(
            &mut tx,
            vec![asset_vals(company, &l, "Press", "1000", d(2023, 1, 1))],
        )
        .await
        .unwrap();
    entry(
        &mut tx,
        company,
        l.journal,
        d(2024, 1, 1),
        &[(l.fixed, "1000"), (l.accum, "-200"), (l.bank, "-800")],
        None,
        true,
    )
    .await;
    tx.execute(
        "INSERT INTO ir_model_data(module, name, model, res_id, noupdate) \
         VALUES ('asset_test', 'press', 'account.asset', $1, true)",
        &[&press.int().unwrap()],
    )
    .await
    .unwrap();
    press
        .call::<_, ()>(
            &mut tx,
            "action_adopt_depreciation_board_with_opening",
            (
                "asset_test.press".to_owned(),
                vec!["asset_test.remaining".to_owned()],
                vec![String::new()],
                vec!["2024-01-31".to_owned()],
                vec!["800".to_owned()],
                0_i64,
                "800".to_owned(),
                "200".to_owned(),
                Vec::<String>::new(),
            ),
        )
        .await
        .unwrap();
    // the disposal itself is out of scope here: only the disposed state the register reads
    tx.execute(
        "UPDATE account_asset SET state = 'disposed' WHERE id = $1",
        &[&press.int().unwrap()],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    let (total, _) = register(&fx, "2024-02-29").await;
    let [gross, _settled, depreciation, book_value] = total;
    assert_eq!(gross, num("1000"));
    assert_eq!(depreciation, num("200"), "the opening stays accumulated");
    assert_eq!(
        book_value,
        Decimal::ZERO,
        "a disposed asset has no book value"
    );
}

#[test]
fn the_register_excludes_drafts_future_assets_and_other_companies() {
    big_stack(scope);
}

/// Only the draft is excluded by state. Both other assets have an opening balance.
async fn scope() {
    let fx = installed().await;
    let company = fx.company;
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let l = ledger_accounts(&mut tx, company).await;
    let other = other_company(&mut tx, company).await;
    let assets = tx.env().with_company(company).unwrap();
    let assets = assets.records("account.asset").unwrap();
    // a draft asset: never validated, so never counted
    assets
        .create(
            &mut tx,
            vec![asset_vals(company, &l, "Draft", "1000", d(2023, 1, 1))],
        )
        .await
        .unwrap();
    // acquired after the cut-off: outside the register at 2024-02-29
    let later = assets
        .create(
            &mut tx,
            vec![asset_vals(company, &l, "Later", "1000", d(2024, 6, 1))],
        )
        .await
        .unwrap();
    // another company: not visible to this company's register, with its own ledger accounts
    let theirs = ledger_accounts(&mut tx, other).await;
    let elsewhere = tx
        .env()
        .with_company(other)
        .unwrap()
        .records("account.asset")
        .unwrap()
        .create(
            &mut tx,
            vec![asset_vals(
                other,
                &theirs,
                "Elsewhere",
                "1000",
                d(2023, 1, 1),
            )],
        )
        .await
        .unwrap();
    tx.execute(
        "UPDATE account_asset SET state = 'open', opening_depreciation = 200 WHERE id IN ($1, $2)",
        &[&later.int().unwrap(), &elsewhere.int().unwrap()],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    drop(tx);

    // none of the three contributes: the register is empty
    let (total, classes) = register(&fx, "2024-02-29").await;
    assert_eq!(
        total,
        [Decimal::ZERO; 4],
        "draft, later and other-company assets"
    );
    assert_eq!(classes, [Decimal::ZERO; 4]);
    let (total, _) = register(&fx, "2024-06-01").await;
    assert_eq!(total, [num("1000"), Decimal::ZERO, num("200"), num("800")]);
}

#[test]
fn an_adopted_asset_without_posted_depreciation_reports_its_opening_only() {
    big_stack(opening_only);
}

/// An adopted asset whose whole retained board is still unposted: the only booked depreciation is
/// the opening, so the register must report it without any posted depreciation line.
async fn opening_only() {
    let fx = installed().await;
    let company = fx.company;
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let l = ledger_accounts(&mut tx, company).await;
    let press = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("account.asset")
        .unwrap()
        .create(
            &mut tx,
            vec![
                asset_vals(company, &l, "Press", "1000", d(2023, 1, 1))
                    .set_cell("salvage_value", Cell::Decimal(num("100"))),
            ],
        )
        .await
        .unwrap();
    entry(
        &mut tx,
        company,
        l.journal,
        d(2024, 1, 1),
        &[(l.fixed, "1000"), (l.accum, "-200"), (l.bank, "-800")],
        None,
        true,
    )
    .await;
    tx.execute(
        "INSERT INTO ir_model_data(module, name, model, res_id, noupdate) \
         VALUES ('asset_test', 'press', 'account.asset', $1, true)",
        &[&press.int().unwrap()],
    )
    .await
    .unwrap();
    // one unposted installment carries the whole remaining cost less salvage and opening
    press
        .call::<_, ()>(
            &mut tx,
            "action_adopt_depreciation_board_with_opening",
            (
                "asset_test.press".to_owned(),
                vec!["asset_test.remaining".to_owned()],
                vec![String::new()],
                vec!["2024-01-31".to_owned()],
                vec!["700".to_owned()],
                0_i64,
                "800".to_owned(),
                "200".to_owned(),
                Vec::<String>::new(),
            ),
        )
        .await
        .unwrap();
    let accum_ledger = balance_of(&mut tx, l.accum).await;
    tx.commit().await.unwrap();
    drop(tx);
    assert_eq!(accum_ledger, num("-200"));

    let (total, _) = register(&fx, "2024-02-29").await;
    let [gross, _settled, depreciation, book_value] = total;
    assert_eq!(gross, num("1000"));
    assert_eq!(depreciation, -accum_ledger, "register against the ledger");
    assert_eq!(book_value, num("800"));
}

/// A straight-line asset of 1,200 over the twelve months of 2024.
fn press_vals(company: i64, l: &Ledger, name: &str) -> RawVals {
    asset_vals(company, l, name, "1200", d(2024, 1, 1))
        .set_cell("salvage_value", Cell::Decimal(Decimal::ZERO))
        .set_cell("method_number", Cell::Int(12))
        .set_cell("method_period", Cell::Int(1))
}

#[test]
fn an_accounting_user_changes_assets_through_their_actions_only() {
    big_stack(accounting_user);
}

async fn accounting_user() {
    let fx = installed().await;
    let company = fx.company;
    let mut tx = erp_testkit::begin_audited_fixture(&fx.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let l = ledger_accounts(&mut tx, company).await;
    let result = account(&mut tx, company, "690000", "expense").await;
    let building = category(&mut tx, company, &l, "CLS-BLDG", "normal").await;
    let accounting = xml_id(&mut tx, "account", "group_account_user").await;
    let clerk = user(&mut tx, "register.clerk", company, &[accounting]).await;
    tx.commit().await.unwrap();
    drop(tx);

    let clerk = erp_sdk::UserId::new(clerk).unwrap();
    let mut tx = erp_testkit::begin_audited_fixture(&fx.secured, clerk)
        .await
        .unwrap();
    let env = tx.env().with_company(company).unwrap();
    let model = |name: &str| env.records(name).unwrap();
    let assets = model("account.asset");

    // a new asset and a new run are drafts, whatever the call says
    let run = |state: &str, entries: i32| {
        RawVals::new()
            .set_cell("name", text("January"))
            .set_cell("company_id", Cell::Id(company))
            .set_cell("cutoff_date", Cell::Date(d(2024, 1, 31)))
            .set_cell("state", text(state))
            .set_cell("entries_posted", Cell::Int(entries))
    };
    let vals = || press_vals(company, &l, "Press line");
    let born_open = assets.with_context([("default_state", Value::str("open"))]);
    let runs = model("account.asset.depreciation.run");
    let allocations = model("account.cost.allocation.run");
    let settlements = model("account.asset.settlement");
    let allocation = || {
        RawVals::new()
            .set_cell("name", text("January"))
            .set_cell("state", text("posted"))
    };
    for (records, vals, expected) in [
        (
            &assets,
            vals().set_cell("state", text("open")),
            "is a draft",
        ),
        (
            &assets,
            vals().set_cell("disposal_date", Cell::Date(d(2024, 2, 1))),
            "is a draft",
        ),
        (&born_open, vals(), "default_state"),
        (&runs, run("posted", 0), "is a draft"),
        (&runs, run("draft", 7), "is a draft"),
        (&allocations, allocation(), "is a draft"),
        (
            &settlements,
            RawVals::new()
                .set_cell("name", text("Never posted"))
                .set_cell("state", text("posted")),
            "is a draft",
        ),
    ] {
        let error = tx
            .savepoint(async |tx| records.create(tx, vec![vals]).await)
            .await
            .unwrap_err();
        assert!(error.message().contains(expected), "{error}");
    }

    let press = assets
        .create(&mut tx, vec![vals().set_cell("state", text("draft"))])
        .await
        .unwrap();
    press
        .write(
            &mut tx,
            RawVals::new().set_cell("original_value", Cell::Decimal(num("1200"))),
        )
        .await
        .unwrap();
    press
        .call::<(), ()>(&mut tx, "action_validate", ())
        .await
        .unwrap();
    let january = runs.create(&mut tx, vec![run("draft", 0)]).await.unwrap();
    january
        .call::<(), ()>(&mut tx, "action_post_due_depreciations", ())
        .await
        .unwrap();

    // the run of the next month starts as a copy of the last one, without its entries
    let february = january.copy(&mut tx, None).await.unwrap();
    let new = ("draft".to_owned(), 0, Decimal::ZERO);
    let posted = ("posted".to_owned(), 1, num("100"));
    assert_eq!(run_totals(&mut tx, &february).await, new);
    // a copy made before 1.51 kept them; the upgrade makes it an ordinary draft again
    tx.execute(
        "UPDATE account_asset_depreciation_run SET entries_posted = 1, total_depreciation = 100 \
         WHERE id = $1",
        &[&february.int().unwrap()],
    )
    .await
    .unwrap();
    erp_addon_account::asset::clear_copied_run_totals(
        &mut tx,
        &erp_sdk::migrations::SemverVersion::new(1, 50, 0),
    )
    .await
    .unwrap();
    tx.invalidate_model("account.asset.depreciation.run", None)
        .await
        .unwrap();
    assert_eq!(run_totals(&mut tx, &february).await, new);
    february
        .write(
            &mut tx,
            RawVals::new().set_cell("cutoff_date", Cell::Date(d(2024, 2, 29))),
        )
        .await
        .unwrap();
    february
        .call::<(), ()>(&mut tx, "action_post_due_depreciations", ())
        .await
        .unwrap();
    for run in [&january, &february] {
        assert_eq!(run_totals(&mut tx, run).await, posted);
    }
    press
        .call::<(), ()>(&mut tx, "action_post_next_depreciation", ())
        .await
        .unwrap();

    // the terms of a running asset are fixed; its name and its disposal account are not
    for (field, value) in [
        ("original_value", Cell::Decimal(num("2000"))),
        ("account_asset_id", Cell::Id(l.cip)),
        ("method_number", Cell::Int(3)),
        ("state", text("draft")),
    ] {
        tx.savepoint(async |tx| press.write(tx, RawVals::new().set_cell(field, value)).await)
            .await
            .expect_err(field);
    }
    press
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("name", text("Press line 1"))
                .set_cell("account_disposal_gain_loss_id", Cell::Id(result)),
        )
        .await
        .unwrap();

    // the form offers what the server accepts: the disposal account and date until the disposal
    for (state, locked) in [("open", false), ("close", false), ("disposed", true)] {
        let form = erp_addon_web::metadata_test_support::test_form_readonly(
            &env,
            &mut tx,
            "account.asset",
            None,
            &[
                ("state", ExprValue::str(state)),
                ("asset_type", ExprValue::str("normal")),
                ("method", ExprValue::str("linear")),
                ("source_cip_id", ExprValue::Bool(false)),
                ("acquisition_line_ids", ExprValue::Bool(false)),
                ("opening_depreciation", ExprValue::Bool(false)),
            ],
        )
        .await
        .unwrap();
        for field in ["account_disposal_gain_loss_id", "disposal_date"] {
            assert_eq!(form[field], locked, "{field} in {state}");
        }
        assert!(form["original_value"], "the value in {state}");
    }

    // the lines of the asset ledgers are written by the actions alone
    let posted = tx
        .query(
            "SELECT id::int8 FROM account_asset_depreciation_line \
             WHERE asset_id = $1 AND state = 'posted' ORDER BY id LIMIT 1",
            &[&press.int().unwrap()],
        )
        .await
        .unwrap()[0]
        .get(0);
    let posted = model("account.asset.depreciation.line")
        .browse([posted])
        .unwrap();
    // also with elevated rights a posted installment stays as it is
    for line in [&posted, &posted.with_env(env.sudo(true))] {
        tx.savepoint(async |tx| line.unlink(tx).await)
            .await
            .unwrap_err();
        tx.savepoint(async |tx| {
            line.write(
                tx,
                RawVals::new().set_cell("amount", Cell::Decimal(Decimal::ZERO)),
            )
            .await
        })
        .await
        .unwrap_err();
    }
    let project = assets
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Wing B"))
                    .set_cell("asset_type", text("cip"))
                    .set_cell("acquisition_date", Cell::Date(d(2024, 2, 1)))
                    .set_cell("journal_id", Cell::Id(l.journal))
                    .set_cell("account_asset_id", Cell::Id(l.cip))
                    .set_cell("company_id", Cell::Id(company)),
            ],
        )
        .await
        .unwrap();
    let project_id = project.int().unwrap();
    tx.savepoint(async |tx| {
        model("account.asset.cip.line")
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("asset_id", Cell::Id(project_id))
                        .set_cell("date", Cell::Date(d(2024, 2, 1)))
                        .set_cell("name", text("Never booked"))
                        .set_cell("amount", Cell::Decimal(num("100"))),
                ],
            )
            .await
    })
    .await
    .unwrap_err();

    // the same user still books, settles and reverses a project and undoes a depreciation
    project
        .call::<(), ()>(&mut tx, "action_validate", ())
        .await
        .unwrap();
    entry(
        &mut tx,
        company,
        l.journal,
        d(2024, 3, 10),
        &[(l.cip, "300"), (l.bank, "-300")],
        Some(project_id),
        true,
    )
    .await;
    model("account.asset.settlement.rule")
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("asset_id", Cell::Id(project_id))
                    .set_cell("name", text("Wing B structure"))
                    .set_cell("receiver_type", text("new_asset"))
                    .set_cell("percentage", Cell::Decimal(num("100")))
                    .set_cell("target_category_id", Cell::Id(building)),
            ],
        )
        .await
        .unwrap();
    let settlement = settlements
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Capitalization"))
                    .set_cell("cip_asset_id", Cell::Id(project_id))
                    .set_cell("settlement_date", Cell::Date(d(2024, 4, 1)))
                    .set_cell("settlement_mode", text("full")),
            ],
        )
        .await
        .unwrap();
    settlement
        .call::<(), ()>(&mut tx, "action_post_settlement", ())
        .await
        .unwrap();
    assert_eq!(
        settlement.related(&mut tx, "line_ids").await.unwrap().len(),
        1
    );
    assert_eq!(balance_of(&mut tx, l.fixed).await, num("300"));
    let copy = settlement.copy(&mut tx, None).await.unwrap();
    tx.flush().await.unwrap();
    let copied = &tx
        .query(
            "SELECT state::text, COALESCE(total_settled, 0), move_id::int8 \
             FROM account_asset_settlement WHERE id = $1",
            &[&copy.int().unwrap()],
        )
        .await
        .unwrap()[0];
    assert_eq!(
        (copied.get(0), copied.get(1), copied.get(2)),
        ("draft", Decimal::ZERO, None::<i64>)
    );
    settlement
        .call::<(), ()>(&mut tx, "action_reverse_settlement", ())
        .await
        .unwrap();
    assert_eq!(balance_of(&mut tx, l.fixed).await, Decimal::ZERO);
    press
        .call::<(), ()>(&mut tx, "action_undo_last_depreciation", ())
        .await
        .unwrap();
    entry(
        &mut tx,
        company,
        l.journal,
        d(2024, 1, 1),
        &[(l.fixed, "1200"), (l.bank, "-1200")],
        None,
        true,
    )
    .await;
    let accum = balance_of(&mut tx, l.accum).await;
    assert_eq!(accum, num("-200"));
    let reversal = settlement
        .related(&mut tx, "reversal_move_id")
        .await
        .unwrap();
    let Cell::Date(reversed_on) = reversal.cell(&mut tx, "date").await.unwrap() else {
        panic!("Expected the dated reversal of the settlement");
    };
    tx.commit().await.unwrap();
    drop(tx);

    // Depreciation is undone on its original date. The project reversal is posted later.
    let (historical, _) = register(&fx, "2024-12-31").await;
    assert_eq!(
        historical,
        [num("1800"), num("300"), num("200"), num("1300")]
    );
    let (total, _) = register(&fx, &reversed_on.to_string()).await;
    assert_eq!(total, [num("1500"), Decimal::ZERO, num("200"), num("1300")]);
}

/// State, number of entries and total of a depreciation run.
async fn run_totals(tx: &mut Transaction, run: &Records) -> (String, i32, Decimal) {
    tx.flush().await.unwrap();
    let row = &tx
        .query(
            "SELECT state::text, entries_posted, COALESCE(total_depreciation, 0) \
             FROM account_asset_depreciation_run WHERE id = $1",
            &[&run.int().unwrap()],
        )
        .await
        .unwrap()[0];
    (row.get(0), row.get(1), row.get(2))
}

#[test]
fn a_new_asset_gets_one_board_that_a_rebuild_keeps() {
    big_stack(one_board);
}

async fn one_board() {
    let fx = installed().await;
    let company = fx.company;
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let l = ledger_accounts(&mut tx, company).await;
    tx.commit().await.unwrap();
    drop(tx);
    for second in ["action_compute_depreciation_board", "action_validate"] {
        let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
        let env = tx.env().with_company(company).unwrap();
        let press = env
            .records("account.asset")
            .unwrap()
            .create(&mut tx, vec![press_vals(company, &l, second)])
            .await
            .unwrap()
            .int()
            .unwrap();
        tx.commit().await.unwrap();
        drop(tx);

        let mut one = fx.orm.begin(SUPERUSER_ID).await.unwrap();
        let mut two = fx.orm.begin(SUPERUSER_ID).await.unwrap();
        // both read before either writes
        two.query("SELECT 1 FROM account_asset", &[]).await.unwrap();
        let press_in = |tx: &Transaction| {
            tx.env()
                .with_company(company)
                .unwrap()
                .records("account.asset")
                .unwrap()
                .browse([press])
                .unwrap()
        };
        press_in(&one)
            .call::<(), ()>(&mut one, "action_compute_depreciation_board", ())
            .await
            .unwrap();
        one.commit().await.unwrap();
        drop(one);
        let late = press_in(&two)
            .call::<(), ()>(&mut two, second, ())
            .await
            .unwrap_err();
        assert_eq!(late.sqlstate(), Some("40001"), "{late}");
        two.rollback().await.unwrap();
        drop(two);

        // the repeated call builds the one board
        let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
        press_in(&tx)
            .call::<(), ()>(&mut tx, second, ())
            .await
            .unwrap();
        let row = &tx
            .query(
                "SELECT count(*), sum(amount) FROM account_asset_depreciation_line \
                 WHERE asset_id = $1",
                &[&press],
            )
            .await
            .unwrap()[0];
        assert_eq!(
            (row.get::<_, i64>(0), row.get::<_, Decimal>(1)),
            (12, num("1200"))
        );
        tx.rollback().await.unwrap();
    }

    // pro-rata: a year ends with the fiscal year, a month with the month
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let env = tx.env().with_company(company).unwrap();
    let assets = env.records("account.asset").unwrap();
    let mut boards = Vec::new();
    for (value, start, periods, months) in [
        ("240000000", d(2024, 10, 16), 5, 12),
        ("1200", d(2024, 1, 16), 12, 1),
    ] {
        let asset = assets
            .create(
                &mut tx,
                vec![
                    asset_vals(company, &l, "Prorated", value, start)
                        .set_cell("salvage_value", Cell::Decimal(Decimal::ZERO))
                        .set_cell("method_number", Cell::Int(periods))
                        .set_cell("method_period", Cell::Int(months))
                        .set_cell("prorata_temporis", Cell::Bool(true)),
                ],
            )
            .await
            .unwrap();
        asset
            .call::<(), ()>(&mut tx, "action_validate", ())
            .await
            .unwrap();
        let first = installments(&mut tx, asset.int().unwrap()).await;
        asset
            .call::<(), ()>(&mut tx, "action_post_next_depreciation", ())
            .await
            .unwrap();
        asset
            .call::<(), ()>(&mut tx, "action_compute_depreciation_board", ())
            .await
            .unwrap();
        let rebuilt = installments(&mut tx, asset.int().unwrap()).await;
        assert_eq!(rebuilt, first, "the rebuilt board keeps dates and amounts");
        boards.push(first);
    }
    let amounts = |board: &[(Date, Decimal)]| board.iter().map(|line| line.1).collect::<Vec<_>>();
    let year = num("48000000");
    assert_eq!(
        amounts(&boards[0]),
        [num("10000000"), year, year, year, year, num("38000000")]
    );
    let mut months = vec![num("100"); 13];
    (months[0], months[12]) = (num("50"), num("50"));
    assert_eq!(amounts(&boards[1]), months);
    assert_eq!(boards[1][12].0, d(2025, 1, 16));
    tx.rollback().await.unwrap();
}

/// `(date, amount)` of the board of `asset`, posted installments included.
async fn installments(tx: &mut Transaction, asset: i64) -> Vec<(Date, Decimal)> {
    tx.query(
        "SELECT depreciation_date, amount FROM account_asset_depreciation_line \
         WHERE asset_id = $1 ORDER BY sequence",
        &[&asset],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1)))
    .collect()
}

#[test]
fn a_draft_opening_balance_skips_the_periods_already_booked() {
    big_stack(draft_opening);
}

async fn draft_opening() {
    let fx = installed().await;
    let company = fx.company;
    let mut tx = fx.orm.begin(SUPERUSER_ID).await.unwrap();
    let l = ledger_accounts(&mut tx, company).await;
    entry(
        &mut tx,
        company,
        l.journal,
        d(2024, 1, 1),
        &[(l.fixed, "480"), (l.accum, "-120"), (l.bank, "-360")],
        None,
        true,
    )
    .await;
    let assets = tx
        .env()
        .with_company(company)
        .unwrap()
        .records("account.asset")
        .unwrap();
    let vals = asset_vals(company, &l, "Vehicle", "480", d(2022, 1, 1))
        .set_cell("method_number", Cell::Int(96))
        .set_cell("method_period", Cell::Int(1))
        .set_cell("opening_depreciation", Cell::Decimal(num("120")))
        .set_cell("first_depreciation_date", Cell::Date(d(2024, 1, 1)));
    for invalid in [
        vals.clone()
            .set_cell("opening_depreciation", Cell::Decimal(num("-5"))),
        vals.clone()
            .set_cell("opening_depreciation", Cell::Decimal(num("481"))),
        vals.clone().set_cell("first_depreciation_date", Cell::Null),
    ] {
        let error = tx
            .savepoint(async |tx| assets.create(tx, vec![invalid]).await)
            .await
            .unwrap_err();
        assert!(error.message().contains("opening depreciation"), "{error}");
    }
    let asset = assets.create(&mut tx, vec![vals]).await.unwrap();
    let id = asset.int().unwrap();
    for action in ["action_compute_depreciation_board", "action_validate"] {
        asset.call::<_, ()>(&mut tx, action, ()).await.unwrap();
        let board = installments(&mut tx, id).await;
        assert_eq!(board.len(), 72);
        assert_eq!(board[0].0, d(2024, 1, 1));
        assert_eq!(board[71].0, d(2029, 12, 1));
        assert!(board.iter().all(|(_, amount)| *amount == num("5")));
    }
    assert_eq!(balance_of(&mut tx, l.accum).await, num("-120"));
    assert!(
        tx.savepoint(async |tx| asset
            .write(
                tx,
                RawVals::new().set_cell("opening_depreciation", Cell::Decimal(num("124")))
            )
            .await)
            .await
            .is_err()
    );
    asset
        .call::<_, ()>(&mut tx, "action_post_next_depreciation", ())
        .await
        .unwrap();
    assert_eq!(
        asset.cell(&mut tx, "value_residual").await.unwrap(),
        Cell::Decimal(num("355"))
    );
    asset
        .call::<_, ()>(&mut tx, "action_compute_depreciation_board", ())
        .await
        .unwrap();
    let board = installments(&mut tx, id).await;
    assert_eq!(board.len(), 72);
    assert_eq!(board[1], (d(2024, 2, 1), num("5")));
    assert_eq!(balance_of(&mut tx, l.accum).await, num("-125"));
    tx.commit().await.unwrap();
    let (total, _) = register(&fx, "2024-01-31").await;
    assert_eq!(total, [num("480"), Decimal::ZERO, num("125"), num("355")]);
}
