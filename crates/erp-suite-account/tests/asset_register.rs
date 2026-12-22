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

use accounting::*;
use erp_addon_reporting::runtime;
use erp_modules::{InitOptions, ModuleName};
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
