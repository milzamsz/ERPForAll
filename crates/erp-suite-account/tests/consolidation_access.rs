// SPDX-License-Identifier: MIT OR Apache-2.0
//! A consolidation shows the figures of the whole group: only a user of every company reads it.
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
use erp_sdk::serde_json::json;
use erp_sdk::{Command, Context, ErrorKind, Orm, SUPERUSER_ID, UserId};
use erp_testkit::TestDb;

const MIGRATION: &str = include_str!(
    "../../../addons/account/migrations/1.51/post-hide_unconfirmed_consolidations.sql"
);

/// The list to decide on before the upgrade: accounting readers and the groups they stop seeing.
/// Every other reader who is not an accounting administrator also misses the runs from before the
/// upgrade until their companies are confirmed.
const READERS_WHO_LOSE_ACCESS: &str = "\
WITH RECURSIVE readers(gid) AS (
    SELECT res_id::int8 FROM ir_model_data
     WHERE module = 'account' AND name = 'group_account_readonly'
    UNION SELECT i.gid::int8 FROM res_groups_implied_rel i JOIN readers r ON i.hid = r.gid
)
SELECT DISTINCT u.login::text, g.code::text
  FROM res_users u
  JOIN res_groups_users_rel x ON x.uid = u.id
  JOIN readers r ON r.gid = x.gid
 CROSS JOIN account_consolidation_group g
 WHERE u.active AND EXISTS (
       SELECT 1 FROM (
              SELECT company_id FROM account_consolidation_unit WHERE group_id = g.id
              UNION SELECT l.company_id FROM account_consolidation_line l
              JOIN account_consolidation_run o ON o.id = l.run_id
              WHERE o.group_id = g.id AND l.company_id IS NOT NULL
              UNION SELECT l.trading_partner_company_id FROM account_consolidation_line l
              JOIN account_consolidation_run o ON o.id = l.run_id
              WHERE o.group_id = g.id AND l.trading_partner_company_id IS NOT NULL
              UNION SELECT l.company_id FROM account_consolidation_adjustment_line l
              JOIN account_consolidation_adjustment a ON a.id = l.adjustment_id
              JOIN account_consolidation_run o ON o.id = a.run_id
              WHERE o.group_id = g.id AND l.company_id IS NOT NULL) n
        WHERE NOT EXISTS (
              SELECT 1 FROM res_company_users_rel c
               WHERE c.user_id = u.id AND c.cid = n.company_id))
 ORDER BY 1, 2";

#[test]
fn only_a_user_of_every_company_reads_a_consolidation() {
    big_stack(access);
}

struct Books {
    parent: i64,
    sub: i64,
    group: i64,
    run: i64,
    reports: [i64; 3],
}

fn everywhere(env: &Env, companies: &[i64]) -> Env {
    let mut context = Context::new();
    context.set(
        "allowed_company_ids",
        Value::list(companies.iter().copied().map(Value::Int)),
    );
    env.with_context_replaced(context)
}

/// How many records of each consolidation model `user` finds, with `active` companies switched on.
/// Without a condition, so each model answers for itself.
async fn found(orm: &Orm, user: UserId, active: &[i64]) -> [usize; 7] {
    let mut tx = orm.begin(user).await.unwrap();
    let env = everywhere(&tx.env(), active);
    let mut out = [0; 7];
    for (index, model) in [
        "account.consolidation.group",
        "account.consolidation.account",
        "account.consolidation.run",
        "account.consolidation.adjustment",
        "account.consolidation.adjustment.line",
        "account.consolidation.line",
        "account.consolidation.acquisition",
    ]
    .into_iter()
    .enumerate()
    {
        let all = Domain::from_json(&json!([])).unwrap();
        let records = env.records(model).unwrap();
        out[index] = records.search(&mut tx, &all).await.unwrap().len();
        let counted = records.search_count(&mut tx, &all, None).await.unwrap();
        assert_eq!(usize::try_from(counted).unwrap(), out[index], "{model}");
    }
    tx.rollback().await.unwrap();
    out
}

/// Whether `user` can open the run by its number, and the lines of the balance sheet, the profit
/// and loss and the intercompany matrix.
async fn opened(orm: &Orm, user: UserId, active: &[i64], b: &Books) -> (bool, [usize; 3]) {
    let mut tx = orm.begin(user).await.unwrap();
    let env = everywhere(&tx.env(), active);
    let run = env
        .records("account.consolidation.run")
        .unwrap()
        .browse([b.run])
        .unwrap();
    let read = tx
        .savepoint(async |tx| run.cell(tx, "total_assets").await)
        .await;
    if let Err(refused) = &read {
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
        assert!(!refused.to_string().contains("Other"), "{refused}");
    }
    let mut lines = [0; 3];
    for (index, report) in b.reports.into_iter().enumerate() {
        let selection = json!({
            "report": report, "companies": active,
            "date": {"preset": "custom", "from": "2024-01-01", "to": "2024-12-31"}
        });
        let options = runtime::report_options(&env, &mut tx, report, &selection)
            .await
            .unwrap()["options"]
            .clone();
        lines[index] = runtime::report_lines(&env, &mut tx, &options)
            .await
            .unwrap()["lines"]
            .as_array()
            .unwrap()
            .len();
    }
    tx.rollback().await.unwrap();
    (read.is_ok(), lines)
}

/// Whether `user` finds the run.
async fn sees(orm: &Orm, user: UserId, active: &[i64], b: &Books) -> bool {
    let mut tx = orm.begin(user).await.unwrap();
    let only = Domain::from_json(&json!([["id", "=", b.run]])).unwrap();
    let runs = everywhere(&tx.env(), active)
        .records("account.consolidation.run")
        .unwrap()
        .search(&mut tx, &only)
        .await
        .unwrap();
    tx.rollback().await.unwrap();
    runs.len() == 1
}

async fn unit(tx: &mut Transaction, b: &Books, company: i64) -> Records {
    tx.env()
        .records("account.consolidation.unit")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("group_id", Cell::Id(b.group))
                    .set_cell("company_id", Cell::Id(company))
                    .set_cell("consolidation_method", text("full"))
                    .set_cell("ownership_pct", Cell::Decimal(num("100"))),
            ],
        )
        .await
        .unwrap()
}

async fn members(tx: &mut Transaction, run: i64) -> Vec<i64> {
    tx.query(
        "SELECT company_id::int8 FROM account_consolidation_run_company_rel \
         WHERE run_id = $1 ORDER BY 1",
        &[&run],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| row.get(0))
    .collect()
}

async fn install(db: &TestDb) -> Orm {
    let sys = system(db, None);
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
    done.orm
}

/// Two companies of one group, an entry in the subsidiary and an executed run with an adjustment.
async fn books(orm: &Orm) -> Books {
    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let env = tx.env();
    erp_addon_base::ir_config_setting::toggle_group(
        &env,
        &mut tx,
        erp_addon_account::CONSOLIDATION_GROUP,
        true,
    )
    .await
    .unwrap();
    let parent = main_company(&mut tx).await;
    let sub = other_company(&mut tx, parent).await;
    let mut reports = [0; 3];
    for (index, name) in [
        "report_consolidated_bs",
        "report_consolidated_pl",
        "report_ic_reconciliation",
    ]
    .into_iter()
    .enumerate()
    {
        reports[index] = xml_id(&mut tx, "account_reporting", name).await;
    }
    tx.commit().await.unwrap();
    periods(orm, sub).await;

    let mut tx = erp_testkit::begin_audited_fixture(orm, SUPERUSER_ID)
        .await
        .unwrap();
    let bank = account(&mut tx, sub, "101900", "asset_cash").await;
    let equity = account(&mut tx, sub, "300100", "equity").await;
    let general = journal(&mut tx, sub, "GRPX", "general", None).await;
    let line = |account: i64, balance: &str| {
        Command::create(
            RawVals::new()
                .set_cell("account_id", Cell::Id(account))
                .set_cell("name", text("Capital"))
                .set_cell("balance", Cell::Decimal(num(balance))),
        )
    };
    let entry = moves(&tx, sub)
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", text("entry"))
                    .set_cell("journal_id", Cell::Id(general))
                    .set_cell("date", Cell::Date(d(2024, 2, 1)))
                    .set_commands("line_ids", vec![line(bank, "100"), line(equity, "-100")]),
            ],
        )
        .await
        .unwrap();
    entry
        .call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    let currency: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM res_company WHERE id = $1",
            &[&parent],
        )
        .await
        .unwrap()[0]
        .get(0);
    let env = everywhere(&tx.env(), &[parent, sub]);
    let member = |company: i64, parent: bool| {
        Command::create(
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("is_parent", Cell::Bool(parent))
                .set_cell("consolidation_method", text("full"))
                .set_cell("ownership_pct", Cell::Decimal(num("100"))),
        )
    };
    let group = env
        .records("account.consolidation.group")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Group"))
                    .set_cell("code", text("GRP"))
                    .set_cell("currency_id", Cell::Id(currency))
                    .set_commands("unit_ids", vec![member(parent, true), member(sub, false)]),
            ],
        )
        .await
        .unwrap();
    for action in ["action_bootstrap_default_chart", "action_auto_map_units"] {
        group.call::<(), ()>(&mut tx, action, ()).await.unwrap();
    }
    let group = group.ids()[0];
    let run = env
        .records("account.consolidation.run")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("FY2024"))
                    .set_cell("group_id", Cell::Id(group))
                    .set_cell("date_from", Cell::Date(d(2024, 1, 1)))
                    .set_cell("date_to", Cell::Date(d(2024, 12, 31))),
            ],
        )
        .await
        .unwrap();
    let items: Vec<i64> = tx
        .query(
            "SELECT id::int8 FROM account_consolidation_account \
             WHERE group_id = $1 AND section IN ('asset_current', 'equity_retained') ORDER BY id",
            &[&group],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    let part = |item: i64, amount: &str| {
        Command::create(
            RawVals::new()
                .set_cell("consolidation_account_id", Cell::Id(item))
                .set_cell("amount", Cell::Decimal(num(amount))),
        )
    };
    let adjustment = env
        .records("account.consolidation.adjustment")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Top side"))
                    .set_cell("run_id", Cell::Id(run.ids()[0]))
                    .set_cell("date", Cell::Date(d(2024, 12, 31)))
                    .set_commands(
                        "line_ids",
                        vec![part(items[0], "5"), part(*items.last().unwrap(), "-5")],
                    ),
            ],
        )
        .await
        .unwrap();
    adjustment
        .call::<(), ()>(&mut tx, "action_post_adjustment", ())
        .await
        .unwrap();
    run.call::<(), ()>(&mut tx, "action_execute_run", ())
        .await
        .unwrap();
    let b = Books {
        parent,
        sub,
        group,
        run: run.ids()[0],
        reports,
    };
    assert_eq!(members(&mut tx, b.run).await, [parent, sub]);
    tx.commit().await.unwrap();
    b
}

async fn access() {
    let db = TestDb::builder().pool_size(32).create().await.unwrap();
    let orm = install(&db).await;
    let b = books(&orm).await;
    let both = [b.parent, b.sub];

    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let third = other_company(&mut tx, b.parent).await;
    tx.env()
        .records("res.company")
        .unwrap()
        .browse([third])
        .unwrap()
        .write(&mut tx, RawVals::new().set_cell("name", text("Third")))
        .await
        .unwrap();
    let admin = xml_id(&mut tx, "base", "group_system").await;
    user(&mut tx, "group.admin", b.parent, &[admin]).await;
    let mut people = Vec::new();
    for (login, group, companies) in [
        ("group.reader", "group_account_readonly", &both[..]),
        ("sub.reader", "group_account_readonly", &both[1..]),
        ("sub.accountant", "group_account_user", &both[1..]),
        ("parent.manager", "group_account_manager", &both[..1]),
        ("group.accountant", "group_account_user", &both[..]),
        (
            "group.manager",
            "group_account_manager",
            &[b.parent, b.sub, third][..],
        ),
        (
            "all.reader",
            "group_account_readonly",
            &[b.parent, b.sub, third][..],
        ),
    ] {
        let group = xml_id(&mut tx, "account", group).await;
        let id = user(&mut tx, login, companies[0], &[group]).await;
        tx.env()
            .records("res.users")
            .unwrap()
            .browse([id])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "company_ids",
                    vec![Command::set(companies.iter().map(|id| rec(*id)))],
                ),
            )
            .await
            .unwrap();
        people.push(UserId::new(id).unwrap());
    }
    let losing: Vec<(String, String)> = tx
        .query(READERS_WHO_LOSE_ACCESS, &[])
        .await
        .unwrap()
        .iter()
        .map(|row| (row.get(0), row.get(1)))
        .filter(|(login, _): &(String, String)| login.contains('.') && login != "group.admin")
        .collect();
    assert_eq!(
        losing,
        ["parent.manager", "sub.accountant", "sub.reader"]
            .map(|login| (login.to_owned(), "GRP".to_owned()))
    );
    tx.execute(
        "INSERT INTO account_consolidation_acquisition \
             (run_id, currency_id, company_id, local_currency_id, acquisition_date) \
         SELECT r.id, r.currency_id, c.id, c.currency_id, r.date_from \
         FROM account_consolidation_run r CROSS JOIN res_company c WHERE r.id = $1 AND c.id = $2",
        &[&b.run, &b.sub],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    let [
        reader,
        sub_reader,
        sub_accountant,
        parent_manager,
        accountant,
        manager,
        all_reader,
    ] = people[..]
    else {
        panic!("seven users");
    };
    let secured = policy_orm(&db, &orm).await;

    // a user of every company, whichever is switched on
    for active in [&both[..], &both[..1], &both[1..]] {
        let seen = found(&secured, reader, active).await;
        assert!(seen.iter().all(|count| *count > 0), "{active:?}: {seen:?}");
        assert!(opened(&secured, reader, active, &b).await.0, "{active:?}");
    }
    assert!(opened(&secured, reader, &both, &b).await.1[0] > 0);
    // everybody else finds nothing: list, number and report
    for (user, active) in [
        (sub_reader, &both[1..]),
        (sub_accountant, &both[1..]),
        (parent_manager, &both[..1]),
    ] {
        assert_eq!(found(&secured, user, active).await, [0; 7]);
        assert_eq!(opened(&secured, user, active, &b).await, (false, [0; 3]));
    }

    // writing still needs every company switched on
    let mut tx = erp_testkit::begin_audited_fixture(&secured, accountant)
        .await
        .unwrap();
    let run = |env: Env| {
        env.records("account.consolidation.run")
            .unwrap()
            .browse([b.run])
            .unwrap()
    };
    let one = run(everywhere(&tx.env(), &both[..1]));
    let refused = try_call(&one, &mut tx, "action_execute_run")
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
    let all = run(everywhere(&tx.env(), &both));
    try_call(&all, &mut tx, "action_execute_run").await.unwrap();
    // nobody edits the stored companies
    for vals in [
        RawVals::new().set_commands("member_company_ids", vec![Command::set([rec(b.parent)])]),
        RawVals::new().set_cell("members_to_confirm", Cell::Bool(true)),
    ] {
        tx.savepoint(async |tx| all.write(tx, vals).await)
            .await
            .unwrap_err();
    }
    tx.commit().await.unwrap();

    // the figures of an adjustment and of a copy do not lose their companies
    let mut tx = erp_testkit::begin_audited_fixture(&secured, accountant)
        .await
        .unwrap();
    let env = everywhere(&tx.env(), &both);
    let period = |name: &str| {
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("group_id", Cell::Id(b.group))
            .set_cell("date_from", Cell::Date(d(2024, 1, 1)))
            .set_cell("date_to", Cell::Date(d(2024, 6, 30)))
    };
    let runs = env.records("account.consolidation.run").unwrap();
    let [early, later] = [
        runs.create(&mut tx, vec![period("Early")]).await.unwrap(),
        runs.create(&mut tx, vec![period("Later")]).await.unwrap(),
    ];
    assert_eq!(members(&mut tx, early.ids()[0]).await, [0; 0]);
    let adjustments = env.records("account.consolidation.adjustment").unwrap();
    let adjustment = adjustments
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Before the first execution"))
                    .set_cell("run_id", Cell::Id(early.ids()[0]))
                    .set_cell("date", Cell::Date(d(2024, 6, 30))),
            ],
        )
        .await
        .unwrap();
    assert_eq!(members(&mut tx, early.ids()[0]).await, both);
    adjustment
        .write(
            &mut tx,
            RawVals::new().set_cell("run_id", Cell::Id(later.ids()[0])),
        )
        .await
        .unwrap();
    assert_eq!(members(&mut tx, later.ids()[0]).await, both);
    // a line cannot reach a posted adjustment, and a new amount counts the group of its day
    let item: i64 = tx
        .query(
            "SELECT min(id)::int8 FROM account_consolidation_account WHERE group_id = $1",
            &[&b.group],
        )
        .await
        .unwrap()[0]
        .get(0);
    let line = env
        .records("account.consolidation.adjustment.line")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("adjustment_id", Cell::Id(adjustment.ids()[0]))
                    .set_cell("consolidation_account_id", Cell::Id(item)),
            ],
        )
        .await
        .unwrap();
    let posted: i64 = tx
        .query(
            "SELECT id::int8 FROM account_consolidation_adjustment WHERE state = 'posted'",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let refused = tx
        .savepoint(async |tx| {
            line.write(
                tx,
                RawVals::new().set_cell("adjustment_id", Cell::Id(posted)),
            )
            .await
        })
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("posted"), "{refused}");
    tx.execute("DELETE FROM account_consolidation_run_company_rel", &[])
        .await
        .unwrap();
    line.write(
        &mut tx,
        RawVals::new().set_cell("amount", Cell::Decimal(num("7"))),
    )
    .await
    .unwrap();
    assert_eq!(members(&mut tx, later.ids()[0]).await, both);
    let copy = run(env.clone()).copy(&mut tx, None).await.unwrap();
    for field in ["total_assets", "total_liabilities_equity"] {
        assert!(!decimal(&all, &mut tx, field).await.is_zero(), "{field}");
        assert!(decimal(&copy, &mut tx, field).await.is_zero(), "{field}");
    }
    for (key, value) in [
        ("default_total_assets", Value::Int(1)),
        ("default_members_to_confirm", Value::Bool(true)),
        ("default_state", Value::str("executed")),
    ] {
        let env = env.with_context([(key, value)]);
        let runs = env.records("account.consolidation.run").unwrap();
        let refused = tx
            .savepoint(async |tx| runs.create(tx, vec![period("Forged")]).await)
            .await
            .unwrap_err();
        assert!(refused.to_string().contains(key), "{refused}");
    }
    tx.rollback().await.unwrap();

    // an administrator of every company adds a group with its companies in one go
    let mut tx = erp_testkit::begin_audited_fixture(&secured, manager)
        .await
        .unwrap();
    let currency: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM res_company WHERE id = $1",
            &[&b.parent],
        )
        .await
        .unwrap()[0]
        .get(0);
    let entity = |company: i64| {
        Command::create(
            RawVals::new()
                .set_cell("company_id", Cell::Id(company))
                .set_cell("consolidation_method", text("full"))
                .set_cell("ownership_pct", Cell::Decimal(num("100"))),
        )
    };
    let second = everywhere(&tx.env(), &both)
        .records("account.consolidation.group")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Second"))
                    .set_cell("code", text("SEC"))
                    .set_cell("currency_id", Cell::Id(currency))
                    .set_commands("unit_ids", both.map(entity)),
            ],
        )
        .await
        .unwrap();
    assert_eq!(string(&second, &mut tx, "code").await, "SEC");
    tx.rollback().await.unwrap();

    // an adjustment cannot lose a line while another transaction posts it
    let mut tx = erp_testkit::begin_audited_fixture(&secured, accountant)
        .await
        .unwrap();
    let env = everywhere(&tx.env(), &both);
    let items: Vec<i64> = tx
        .query(
            "SELECT id::int8 FROM account_consolidation_account WHERE group_id = $1 \
             ORDER BY id LIMIT 2",
            &[&b.group],
        )
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect();
    let part = |item: i64, amount: &str| {
        Command::create(
            RawVals::new()
                .set_cell("consolidation_account_id", Cell::Id(item))
                .set_cell("amount", Cell::Decimal(num(amount))),
        )
    };
    let shared = env
        .records("account.consolidation.adjustment")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Shared"))
                    .set_cell("run_id", Cell::Id(b.run))
                    .set_cell("date", Cell::Date(d(2024, 12, 31)))
                    .set_commands("line_ids", vec![part(items[0], "3"), part(items[1], "-3")]),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    tx.commit().await.unwrap();
    let adjustment = |env: Env| {
        env.records("account.consolidation.adjustment")
            .unwrap()
            .browse([shared])
            .unwrap()
    };
    let mut late = erp_testkit::begin_audited_fixture(&secured, accountant)
        .await
        .unwrap();
    late.query("SELECT 1 FROM account_consolidation_adjustment", &[])
        .await
        .unwrap();
    let mut tx = erp_testkit::begin_audited_fixture(&secured, accountant)
        .await
        .unwrap();
    let mine = adjustment(everywhere(&tx.env(), &both));
    let lines = mine.related(&mut tx, "line_ids").await.unwrap();
    let first = lines.iter().next().unwrap();
    first.unlink(&mut tx).await.unwrap();
    tx.commit().await.unwrap();
    let theirs = adjustment(everywhere(&late.env(), &both));
    let refused = theirs
        .call::<(), ()>(&mut late, "action_post_adjustment", ())
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Concurrency, "{refused}");
    drop(late);
    let mut tx = erp_testkit::begin_audited_fixture(&secured, accountant)
        .await
        .unwrap();
    let mine = adjustment(everywhere(&tx.env(), &both));
    mine.unlink(&mut tx).await.unwrap();
    tx.commit().await.unwrap();

    // a third company in the group takes effect at once, also for an earlier run
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let joined = unit(&mut tx, &b, third).await;
    tx.commit().await.unwrap();
    assert!(!sees(&secured, reader, &both, &b).await);
    assert!(sees(&secured, manager, &[b.parent, b.sub, third], &b).await);

    // a company that leaves does not open the run that holds it, nor a later comparison
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    joined.clone().unlink(&mut tx).await.unwrap();
    tx.execute(
        "DELETE FROM account_consolidation_unit WHERE group_id = $1 AND company_id = $2",
        &[&b.group, &b.sub],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    assert_eq!(
        opened(&secured, parent_manager, &both[..1], &b).await,
        (false, [0; 3])
    );
    assert!(sees(&secured, reader, &both, &b).await);
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let run = run(everywhere(&tx.env(), &both));
    let _: Value = run
        .call(&mut tx, "action_compare_historical_rates", ())
        .await
        .unwrap();
    let other: i64 = tx
        .query(
            "SELECT id::int8 FROM account_consolidation_run WHERE compared_run_id = $1",
            &[&b.run],
        )
        .await
        .unwrap()[0]
        .get(0);
    for run in [b.run, other] {
        assert_eq!(
            members(&mut tx, run).await,
            both,
            "the adjustment can be about the company that left"
        );
    }
    tx.commit().await.unwrap();
    let seen = found(&secured, parent_manager, &both[..1]).await;
    assert_eq!(seen[2..], [0; 5], "the run, its adjustment and comparison");

    // a run from before the companies were stored waits for an accounting administrator
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    unit(&mut tx, &b, b.sub).await;
    tx.execute("DELETE FROM account_consolidation_run_company_rel", &[])
        .await
        .unwrap();
    tx.execute(
        "UPDATE account_consolidation_adjustment_line SET company_id = $1",
        &[&b.sub],
    )
    .await
    .unwrap();
    tx.execute(
        "UPDATE account_consolidation_run SET state = 'locked' WHERE id = $1",
        &[&b.run],
    )
    .await
    .unwrap();
    for _ in 0..2 {
        tx.execute(MIGRATION, &[]).await.unwrap();
    }
    assert_eq!(
        members(&mut tx, b.run).await.len(),
        3,
        "every company there is"
    );
    tx.commit().await.unwrap();
    let every = [b.parent, b.sub, third];
    assert!(!sees(&secured, reader, &both, &b).await);
    assert!(
        !sees(&secured, all_reader, &every, &b).await,
        "not confirmed yet"
    );
    assert!(sees(&secured, manager, &every, &b).await);
    let mut tx = erp_testkit::begin_audited_fixture(&secured, manager)
        .await
        .unwrap();
    let list = |companies: &[i64]| {
        RawVals::new().set_commands(
            "member_company_ids",
            vec![Command::set(companies.iter().map(|id| rec(*id)))],
        )
    };
    // an adjustment that arrives meanwhile stops a confirmation that could not see it
    let mut late = erp_testkit::begin_audited_fixture(&secured, manager)
        .await
        .unwrap();
    late.query("SELECT 1 FROM account_consolidation_run", &[])
        .await
        .unwrap();
    tx.execute(
        "UPDATE account_consolidation_run SET state = 'executed' WHERE id = $1",
        &[&b.run],
    )
    .await
    .unwrap();
    everywhere(&tx.env(), &every)
        .records("account.consolidation.adjustment")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Meanwhile"))
                    .set_cell("run_id", Cell::Id(b.run))
                    .set_cell("date", Cell::Date(d(2024, 12, 31))),
            ],
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    let stale = everywhere(&late.env(), &every)
        .records("account.consolidation.run")
        .unwrap()
        .browse([b.run])
        .unwrap();
    let refused = stale.write(&mut late, list(&both)).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Concurrency, "{refused}");
    drop(late);
    let mut tx = erp_testkit::begin_audited_fixture(&secured, manager)
        .await
        .unwrap();
    let run = everywhere(&tx.env(), &every)
        .records("account.consolidation.run")
        .unwrap()
        .browse([b.run])
        .unwrap();
    let refused = tx
        .savepoint(async |tx| run.write(tx, list(&both[..1])).await)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("holds figures"), "{refused}");
    run.write(&mut tx, list(&both)).await.unwrap();
    assert_eq!(members(&mut tx, b.run).await, both);
    let refused = tx
        .savepoint(async |tx| run.write(tx, list(&every)).await)
        .await
        .unwrap_err();
    assert!(refused.to_string().contains("stored when"), "{refused}");
    tx.commit().await.unwrap();
    assert!(sees(&secured, reader, &both, &b).await);
    assert!(!sees(&secured, sub_reader, &both[1..], &b).await);
}
