// SPDX-License-Identifier: MIT OR Apache-2.0
//! Consolidation runs that finish with the right figures: differences between companies stay
//! visible until the lock, partly owned partners keep the outside share, investments are
//! eliminated at every level, and changed input asks for a new execution.
use super::*;

struct Member {
    id: i64,
    partner: i64,
    journal: i64,
    cash: i64,
    receivable: i64,
    payable: i64,
    stock: i64,
    investment: i64,
    capital: i64,
    revenue: i64,
    cost: i64,
    expense: i64,
}

async fn member(tx: &mut Transaction, name: &str, currency: i64) -> Member {
    let id = make_company(tx, name, currency).await;
    let partner = tx
        .query(
            "SELECT partner_id::int8 FROM res_company WHERE id = $1",
            &[&id],
        )
        .await
        .unwrap()[0]
        .get(0);
    Member {
        id,
        partner,
        journal: make_journal(tx, id, "General", "GEN").await,
        cash: make_account(tx, id, "Cash", "1010", "asset_cash").await,
        receivable: make_account(tx, id, "Receivable", "1210", "asset_receivable").await,
        payable: make_account(tx, id, "Payable", "2110", "liability_payable").await,
        stock: make_account(tx, id, "Inventory", "1310", "asset_current").await,
        investment: make_account(tx, id, "Investment", "1510", "asset_non_current").await,
        capital: make_account(tx, id, "Capital", "3010", "equity").await,
        revenue: make_account(tx, id, "Revenue", "4010", "income").await,
        cost: make_account(tx, id, "Cost of Goods", "5010", "expense_direct_cost").await,
        expense: make_account(tx, id, "Expense", "5210", "expense").await,
    }
}

/// A posted entry on 15 June 2026: `amount` is debited to `debit` and credited to `credit`, both
/// for `partner`.
async fn book(
    tx: &mut Transaction,
    company: &Member,
    debit: i64,
    credit: i64,
    partner: Option<&Member>,
    amount: &str,
) {
    let date = d(2026, 6, 15);
    book_on(tx, date, company, (debit, credit), partner, amount).await;
}

async fn book_on(
    tx: &mut Transaction,
    date: Date,
    company: &Member,
    (debit, credit): (i64, i64),
    partner: Option<&Member>,
    amount: &str,
) {
    let side = |account: i64, amount: Decimal| {
        let mut line = RawVals::new()
            .set_cell("account_id", Cell::Id(account))
            .set_cell("name", Cell::Str("Entry".into()))
            .set_cell("balance", Cell::Decimal(amount));
        if let Some(partner) = partner {
            line.insert("partner_id".into(), Cell::Id(partner.partner));
        }
        Command::create(line)
    };
    let entry = RawVals::new()
        .set_cell("move_type", Cell::Str("entry".into()))
        .set_cell("journal_id", Cell::Id(company.journal))
        .set_cell("date", Cell::Date(date))
        .set_commands(
            "line_ids",
            vec![side(debit, dec(amount)), side(credit, -dec(amount))],
        );
    co_env(tx, company.id)
        .records("account.move")
        .unwrap()
        .create(tx, vec![entry])
        .await
        .unwrap()
        .call::<(), ()>(tx, "action_post", ())
        .await
        .unwrap();
}

fn unit(company: &Member, method: &str, ownership: &str) -> RawVals {
    RawVals::new()
        .set_cell("company_id", Cell::Id(company.id))
        .set_cell("consolidation_method", Cell::Str(method.into()))
        .set_cell("ownership_pct", Cell::Decimal(dec(ownership)))
        .set_cell("investment_account_id", Cell::Id(company.investment))
}

fn parent(company: &Member) -> RawVals {
    unit(company, "full", "100").set_cell("is_parent", Cell::Bool(true))
}

/// A group without a tolerance and its run for the first half of 2026.
async fn group_run(tx: &mut Transaction, currency: i64, units: Vec<RawVals>) -> (Records, Records) {
    let companies = units.iter().map(|unit| match unit.get("company_id") {
        Some(Cell::Id(id)) => Value::Int(*id),
        _ => unreachable!(),
    });
    let mut context = Context::new();
    context.set("allowed_company_ids", Value::list(companies));
    let env = tx.env().with_context_replaced(context);
    let groups: i64 = tx
        .query(
            "SELECT count(*)::int8 FROM account_consolidation_group",
            &[],
        )
        .await
        .unwrap()[0]
        .get(0);
    let units: Vec<Command> = units.into_iter().map(Command::create).collect();
    let group = RawVals::new()
        .set_cell("name", Cell::Str("Group".into()))
        .set_cell("code", Cell::Str(format!("GRP{groups}").into()))
        .set_cell("currency_id", Cell::Id(currency))
        .set_commands("unit_ids", units);
    let group = env
        .records("account.consolidation.group")
        .unwrap()
        .create(tx, vec![group])
        .await
        .unwrap();
    group
        .call::<(), ()>(tx, "action_bootstrap_default_chart", ())
        .await
        .unwrap();
    let run = RawVals::new()
        .set_cell("name", Cell::Str("H1 2026".into()))
        .set_cell("group_id", Cell::Id(group.ids()[0]))
        .set_cell("date_from", Cell::Date(d(2026, 1, 1)))
        .set_cell("date_to", Cell::Date(d(2026, 6, 30)));
    let run = env
        .records("account.consolidation.run")
        .unwrap()
        .create(tx, vec![run])
        .await
        .unwrap();
    (group, run)
}

async fn call(tx: &mut Transaction, records: &Records, method: &'static str) {
    records.call::<(), ()>(tx, method, ()).await.unwrap();
}

/// The message with which `method` is refused.
async fn refused(tx: &mut Transaction, records: &Records, method: &'static str) -> String {
    tx.savepoint(async |tx| records.call::<(), ()>(tx, method, ()).await)
        .await
        .unwrap_err()
        .message()
        .to_owned()
}

/// The run went back to draft, so its old figures cannot be locked. Executes it again.
async fn execute_again(tx: &mut Transaction, run: &Records) {
    assert_eq!(text_of(tx, run, "state").await, "draft");
    let message = refused(tx, run, "action_lock_run").await;
    assert!(
        message.contains("Execute the consolidation run"),
        "{message}"
    );
    call(tx, run, "action_execute_run").await;
}

/// Runs `steps` and rolls them back.
async fn undone(tx: &mut Transaction, steps: impl AsyncFnOnce(&mut Transaction)) {
    let undo = tx
        .savepoint(async |tx| {
            steps(tx).await;
            Err::<(), _>(Error::user("undo"))
        })
        .await;
    assert_eq!(undo.unwrap_err().message(), "undo");
}

async fn text_of(tx: &mut Transaction, records: &Records, field: &str) -> String {
    match records.cell(tx, field).await.unwrap() {
        Cell::Str(text) => text.to_string(),
        Cell::Null => String::new(),
        other => panic!("{field} is {other:?}"),
    }
}

/// The consolidated balance of a group item, debit positive.
async fn item(tx: &mut Transaction, run: &Records, code: &str) -> Decimal {
    tx.query(
        "SELECT COALESCE(SUM(l.group_amount), 0) FROM account_consolidation_line l \
         JOIN account_consolidation_account f ON f.id = l.consolidation_account_id \
         WHERE l.run_id = $1 AND f.code = $2",
        &[&run.ids()[0], &code],
    )
    .await
    .unwrap()[0]
        .get(0)
}

async fn assert_items(tx: &mut Transaction, run: &Records, expected: &[(&str, &str)]) {
    for (code, amount) in expected {
        assert_eq!(item(tx, run, code).await, dec(amount), "item {code}");
    }
    assert_eq!(
        run.cell(tx, "balance_check_diff").await.unwrap(),
        Cell::Decimal(Decimal::ZERO)
    );
}

async fn fs_item(tx: &mut Transaction, group: &Records, code: &str) -> i64 {
    tx.query(
        "SELECT id::int8 FROM account_consolidation_account WHERE group_id = $1 AND code = $2",
        &[&group.ids()[0], &code],
    )
    .await
    .unwrap()[0]
        .get(0)
}

async fn map(tx: &mut Transaction, group: &Records, company: &Member, account: i64, code: &str) {
    let mapping = RawVals::new()
        .set_cell("group_id", Cell::Id(group.ids()[0]))
        .set_cell("company_id", Cell::Id(company.id))
        .set_cell("account_id", Cell::Id(account))
        .set_cell(
            "consolidation_account_id",
            Cell::Id(fs_item(tx, group, code).await),
        );
    group
        .env()
        .records("account.consolidation.account.map")
        .unwrap()
        .create(tx, vec![mapping])
        .await
        .unwrap();
}

/// A posted adjustment that debits one group item and credits another.
async fn adjust(
    tx: &mut Transaction,
    (group, run): (&Records, &Records),
    debit: &str,
    credit: &str,
    amount: &str,
) {
    let mut lines = Vec::new();
    for (code, amount) in [(debit, dec(amount)), (credit, -dec(amount))] {
        let line = RawVals::new()
            .set_cell(
                "consolidation_account_id",
                Cell::Id(fs_item(tx, group, code).await),
            )
            .set_cell("amount", Cell::Decimal(amount));
        lines.push(Command::create(line));
    }
    let adjustment = RawVals::new()
        .set_cell("name", Cell::Str("Internal sale".into()))
        .set_cell("run_id", Cell::Id(run.ids()[0]))
        .set_cell("date", Cell::Date(d(2026, 6, 30)))
        .set_commands("line_ids", lines);
    let adjustment = run
        .env()
        .records("account.consolidation.adjustment")
        .unwrap()
        .create(tx, vec![adjustment])
        .await
        .unwrap();
    call(tx, &adjustment, "action_post_adjustment").await;
}

async fn start() -> (Harness, i64) {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    seed_security_groups(&mut tx).await;
    let idr = ensure_currency(&mut tx, "IDR", "Rp").await;
    ensure_rate_type(&mut tx, "spot", "Spot").await;
    tx.commit().await.unwrap();
    drop(tx);
    (h, idr)
}

#[tokio::test]
async fn a_missing_bill_stays_visible_and_refuses_only_the_lock() {
    let (h, idr) = start().await;
    let mut tx = h.begin().await.unwrap();
    let holding = member(&mut tx, "Holding", idr).await;
    let plant = member(&mut tx, "Plant", idr).await;
    book(
        &mut tx,
        &holding,
        holding.receivable,
        holding.revenue,
        Some(&plant),
        "50000",
    )
    .await;
    let units = vec![parent(&holding), unit(&plant, "full", "100")];
    let (group, run) = group_run(&mut tx, idr, units).await;

    // The receivable and the revenue cancel out on the variance item, and still both count.
    call(&mut tx, &run, "action_execute_run").await;
    assert_items(
        &mut tx,
        &run,
        &[("1250", "0"), ("4150", "0"), ("5900", "0")],
    )
    .await;
    let notes = text_of(&mut tx, &run, "review_notes").await;
    let message = refused(&mut tx, &run, "action_lock_run").await;
    for text in [&notes, &message] {
        assert!(
            text.contains("Holding and Plant differ by 50000 in receivables and payables")
                && text.contains("Holding and Plant differ by 50000 in revenue and cost"),
            "{text}"
        );
    }

    // An adjustment that was taken back explains nothing; one with both sides explains the bill.
    undone(&mut tx, async |tx| {
        let scope = (&group, &run);
        adjust(tx, scope, "5900", "5200", "50000").await;
        adjust(tx, scope, "5200", "5900", "50000").await;
        call(tx, &run, "action_execute_run").await;
        let message = refused(tx, &run, "action_lock_run").await;
        assert!(
            message.contains("not explained by adjustments: 100000"),
            "{message}"
        );
        adjust(tx, scope, "5900", "5900", "50000").await;
        call(tx, &run, "action_execute_run").await;
        call(tx, &run, "action_lock_run").await;
    })
    .await;

    book(
        &mut tx,
        &plant,
        plant.expense,
        plant.payable,
        Some(&holding),
        "50000",
    )
    .await;
    call(&mut tx, &run, "action_execute_run").await;
    assert_eq!(text_of(&mut tx, &run, "review_notes").await, "");
    call(&mut tx, &run, "action_lock_run").await;
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn an_internal_sale_of_goods_is_settled_with_an_adjustment() {
    let (h, idr) = start().await;
    let mut tx = h.begin().await.unwrap();
    let plant = member(&mut tx, "Plant", idr).await;
    let shop = member(&mut tx, "Shop", idr).await;
    // The plant sells two lots to the shop: one for 100 that cost 80, which the shop sells for 150,
    // and one for 50 that cost 40, which stays in the shop's stock.
    let (from, to) = (Some(&shop), Some(&plant));
    let (stock, capital) = (plant.stock, plant.capital);
    book(&mut tx, &plant, stock, capital, None, "120").await;
    let (receivable, revenue) = (plant.receivable, plant.revenue);
    book(&mut tx, &plant, receivable, revenue, from, "150").await;
    book(&mut tx, &plant, plant.cost, plant.stock, None, "120").await;
    book(&mut tx, &shop, shop.stock, shop.payable, to, "150").await;
    book(&mut tx, &shop, shop.cash, shop.revenue, None, "150").await;
    book(&mut tx, &shop, shop.cost, shop.stock, None, "100").await;
    let units = vec![parent(&plant), unit(&shop, "full", "100")];
    let (group, run) = group_run(&mut tx, idr, units).await;
    let scope = (&group, &run);
    call(&mut tx, &run, "action_execute_run").await;
    let before = [
        ("1300", "50"),
        ("4150", "0"),
        ("5100", "220"),
        ("5900", "-150"),
    ];
    assert_items(&mut tx, &run, &before).await;
    let message = refused(&mut tx, &run, "action_lock_run").await;
    assert!(
        message.contains("Plant and Shop differ by 150 in revenue and cost"),
        "{message}"
    );

    // Neither the wrong direction helps, nor its reversal, nor an amount that is too large.
    undone(&mut tx, async |tx| {
        adjust(tx, scope, "5100", "5900", "150").await;
        call(tx, &run, "action_execute_run").await;
        refused(tx, &run, "action_lock_run").await;
        adjust(tx, scope, "5900", "5100", "150").await;
        call(tx, &run, "action_execute_run").await;
        assert_items(tx, &run, &before).await;
        let message = refused(tx, &run, "action_lock_run").await;
        assert!(
            message.contains("not explained by adjustments: 150"),
            "{message}"
        );
        assert_ne!(text_of(tx, &run, "review_notes").await, "");
    })
    .await;
    undone(&mut tx, async |tx| {
        adjust(tx, scope, "5900", "5100", "1500").await;
        call(tx, &run, "action_execute_run").await;
        let message = refused(tx, &run, "action_lock_run").await;
        assert!(
            message.contains("the adjustments leave 1350 on Intercompany"),
            "{message}"
        );
        // The part that is too much can be taken back.
        adjust(tx, scope, "5100", "5900", "1350").await;
        call(tx, &run, "action_execute_run").await;
        call(tx, &run, "action_lock_run").await;
    })
    .await;

    // The full price of the sold lot, the plant's cost and profit of the lot in stock.
    adjust(&mut tx, scope, "5900", "5100", "140").await;
    adjust(&mut tx, scope, "5900", "1300", "10").await;
    call(&mut tx, &run, "action_execute_run").await;
    let after = [
        ("1300", "40"),
        ("4100", "-150"),
        ("5100", "80"),
        ("5900", "0"),
    ];
    assert_items(&mut tx, &run, &after).await;
    assert_eq!(text_of(&mut tx, &run, "review_notes").await, "");
    // When the difference is gone, the adjustment stands alone on the variance item.
    undone(&mut tx, async |tx| {
        book(tx, &shop, shop.expense, shop.cash, to, "150").await;
        call(tx, &run, "action_execute_run").await;
        let message = refused(tx, &run, "action_lock_run").await;
        assert!(
            message.contains("the adjustments leave 150 on Intercompany"),
            "{message}"
        );
    })
    .await;
    // Differences within the tolerance may be adjusted too, also when several add up to more.
    undone(&mut tx, async |tx| {
        book(tx, &plant, plant.cash, plant.receivable, from, "150").await;
        adjust(tx, scope, "5900", "1100", "150").await;
        let tolerance = RawVals::new().set_cell("ic_tolerance", Cell::Decimal(dec("150")));
        group.write(tx, tolerance).await.unwrap();
        call(tx, &run, "action_execute_run").await;
        call(tx, &run, "action_lock_run").await;
    })
    .await;
    call(&mut tx, &run, "action_lock_run").await;
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn invoices_to_joint_ventures_and_associates_keep_the_outside_share() {
    let (h, idr) = start().await;
    let mut tx = h.begin().await.unwrap();
    let holding = member(&mut tx, "Holding", idr).await;
    let venture = member(&mut tx, "Venture", idr).await;
    let associate = member(&mut tx, "Associate", idr).await;
    for partner in [&venture, &associate] {
        let (debit, credit) = (holding.receivable, holding.revenue);
        book(&mut tx, &holding, debit, credit, Some(partner), "100").await;
        let (debit, credit) = (partner.expense, partner.payable);
        book(&mut tx, partner, debit, credit, Some(&holding), "100").await;
    }
    let (debit, credit) = (holding.investment, holding.cash);
    book(&mut tx, &holding, debit, credit, Some(&associate), "30").await;
    let units = vec![
        parent(&holding),
        unit(&venture, "proportional", "50"),
        unit(&associate, "equity", "30"),
    ];
    let (_, run) = group_run(&mut tx, idr, units).await;
    call(&mut tx, &run, "action_execute_run").await;
    let expected = [
        ("1200", "150"), // 50 of the venture's other owners, 100 of the associate
        ("1250", "0"),
        ("1550", "30"),
        ("2100", "0"),
        ("2150", "0"),
        ("4100", "-150"),
        ("4150", "0"),
        ("5150", "0"),
        ("5200", "0"),
        ("5900", "0"),
    ];
    assert_items(&mut tx, &run, &expected).await;
    call(&mut tx, &run, "action_lock_run").await;
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn changed_input_asks_for_a_new_execution_before_the_lock() {
    let (h, idr) = start().await;
    let mut tx = h.begin().await.unwrap();
    let holding = member(&mut tx, "Holding", idr).await;
    book(
        &mut tx,
        &holding,
        holding.stock,
        holding.capital,
        None,
        "1000",
    )
    .await;
    let (group, run) = group_run(&mut tx, idr, vec![parent(&holding)]).await;
    call(&mut tx, &run, "action_execute_run").await;

    adjust(&mut tx, (&group, &run), "5100", "1300", "50").await;
    execute_again(&mut tx, &run).await;
    assert_eq!(
        run.cell(&mut tx, "total_assets").await.unwrap(),
        Cell::Decimal(dec("950"))
    );

    // The upgrade to 1.51 asks for a new execution, and leaves a locked run alone.
    undone(&mut tx, async |tx| {
        let from = erp_sdk::migrations::SemverVersion::new(1, 50, 0);
        for (state, expected) in [("executed", "draft"), ("locked", "locked")] {
            tx.execute("UPDATE account_consolidation_run SET state = $1", &[&state])
                .await
                .unwrap();
            erp_addon_account::consolidation::engine::reopen_executed_runs(tx, &from)
                .await
                .unwrap();
            let states = tx
                .query("SELECT state::text FROM account_consolidation_run", &[])
                .await
                .unwrap();
            assert_eq!(states.len(), 1);
            assert_eq!(states[0].get::<_, String>(0), expected);
        }
    })
    .await;

    // The rest is what an accountant may do, over the form or over the API.
    tx.execute(
        "INSERT INTO res_users (id, name, login, active, share) \
         VALUES (447755, 'Accountant', 'accountant', true, false)",
        &[],
    )
    .await
    .unwrap();
    let accountant = run.with_user(447755);
    let other_end = RawVals::new().set_cell("date_to", Cell::Date(d(2026, 7, 31)));
    accountant.write(&mut tx, other_end).await.unwrap();
    assert_eq!(text_of(&mut tx, &run, "state").await, "draft");
    refused(&mut tx, &run, "action_lock_run").await;
    let copied = tx
        .query(
            "SELECT count(*)::int8 FROM account_consolidation_adjustment WHERE run_id = $1",
            &[&run.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    assert_eq!(copied, 1);
    let (other_group, other_run) = {
        let mut unit = parent(&holding);
        unit.insert("is_parent".into(), Cell::Bool(false));
        group_run(&mut tx, idr, vec![unit]).await
    };
    for (vals, expected) in [
        (
            RawVals::new().set_cell("total_assets", Cell::Decimal(dec("5000"))),
            "calculated by Execute Consolidation",
        ),
        (
            RawVals::new().set_cell("group_id", Cell::Id(other_group.ids()[0])),
            "has adjustments",
        ),
    ] {
        let message = tx
            .savepoint(async |tx| accountant.write(tx, vals).await)
            .await
            .unwrap_err()
            .message()
            .to_owned();
        assert!(message.contains(expected), "{message}");
    }

    call(&mut tx, &run, "action_execute_run").await;
    // The set-up of the group decides on the figures too.
    let plant = member(&mut tx, "Plant", idr).await;
    let added = unit(&plant, "full", "100").set_cell("group_id", Cell::Id(group.ids()[0]));
    let units = run.env().records("account.consolidation.unit").unwrap();
    let added = units.create(&mut tx, vec![added]).await.unwrap();
    execute_again(&mut tx, &run).await;
    let share = RawVals::new().set_cell("ownership_pct", Cell::Decimal(dec("80")));
    added.write(&mut tx, share).await.unwrap();
    execute_again(&mut tx, &run).await;
    added.unlink(&mut tx).await.unwrap();
    execute_again(&mut tx, &run).await;
    let rate = |code: &'static str| {
        RawVals::new().set_cell("closing_rate_type_code", Cell::Str(code.into()))
    };
    group.write(&mut tx, rate("spot")).await.unwrap();
    execute_again(&mut tx, &run).await;
    let item = fs_item(&mut tx, &group, "4150").await;
    let items = run.env().records("account.consolidation.account").unwrap();
    let role = RawVals::new().set_cell("ic_role", Cell::Str("none".into()));
    let item = items.browse([item]).unwrap();
    item.write(&mut tx, role).await.unwrap();
    execute_again(&mut tx, &run).await;
    let name = RawVals::new().set_cell("name", Cell::Str("Internal Revenue".into()));
    item.write(&mut tx, name).await.unwrap();
    assert_eq!(text_of(&mut tx, &run, "state").await, "executed");

    let copy = accountant.copy(&mut tx, None).await.unwrap();
    assert_eq!(text_of(&mut tx, &copy, "state").await, "draft");
    assert_eq!(
        copy.cell(&mut tx, "total_assets").await.unwrap(),
        Cell::Null
    );
    call(&mut tx, &run, "action_lock_run").await;
    group.write(&mut tx, rate("closing")).await.unwrap();
    assert_eq!(text_of(&mut tx, &run, "state").await, "locked");

    // A locked run keeps its currency, its sections and its adjustments.
    let usd = ensure_currency(&mut tx, "USD", "$").await;
    let stock = fs_item(&mut tx, &group, "1300").await;
    let stock = items.browse([stock]).unwrap();
    let posted = tx
        .query(
            "SELECT id::int8 FROM account_consolidation_adjustment WHERE run_id = $1",
            &[&run.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    let line = RawVals::new()
        .set_cell("consolidation_account_id", Cell::Id(stock.ids()[0]))
        .set_cell("amount", Cell::Decimal(dec("30")));
    let draft = RawVals::new()
        .set_cell("name", Cell::Str("Second sale".into()))
        .set_cell("run_id", Cell::Id(copy.ids()[0]))
        .set_cell("date", Cell::Date(d(2026, 6, 30)))
        .set_commands("line_ids", [Command::create(line)]);
    let drafts = copy.env().records("account.consolidation.adjustment");
    let draft = drafts.unwrap().create(&mut tx, vec![draft]).await.unwrap();
    let line = draft.related(&mut tx, "line_ids").await.unwrap();
    let id = |name: &'static str, id: i64| RawVals::new().set_cell(name, Cell::Id(id));
    let section = RawVals::new().set_cell("section", Cell::Str("asset_non_current".into()));
    for (records, vals, expected) in [
        (&group, id("currency_id", usd), "Create a new group"),
        (&stock, section, "Locked runs show"),
        (&line, id("adjustment_id", posted), "cannot move"),
        (&draft, id("run_id", run.ids()[0]), "locked run"),
        (
            &draft,
            id("run_id", other_run.ids()[0]),
            "same consolidation group",
        ),
    ] {
        let message = tx
            .savepoint(async |tx| records.write(tx, vals).await)
            .await
            .unwrap_err()
            .message()
            .to_owned();
        assert!(message.contains(expected), "{message}");
    }
    assert_eq!(
        run.cell(&mut tx, "currency_id").await.unwrap(),
        Cell::Id(idr)
    );
    // Values that stay the same and a new name are no change of the locked figures.
    let same = id("currency_id", idr);
    group.write(&mut tx, same).await.unwrap();
    let name = RawVals::new()
        .set_cell("name", Cell::Str("Stock".into()))
        .set_cell("section", Cell::Str("asset_current".into()));
    stock.write(&mut tx, name).await.unwrap();
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn earnings_of_a_subsidiary_are_not_eliminated_as_share_capital() {
    let (h, idr) = start().await;
    let mut tx = h.begin().await.unwrap();
    let holding = member(&mut tx, "Holding", idr).await;
    let plant = member(&mut tx, "Plant", idr).await;
    let earnings = make_account(&mut tx, plant.id, "Laba Ditahan", "3020", "equity").await;
    let (debit, credit) = (holding.investment, holding.capital);
    book(&mut tx, &holding, debit, credit, Some(&plant), "1200").await;
    book(&mut tx, &plant, plant.cash, plant.capital, None, "1000").await;
    book(&mut tx, &plant, plant.cash, earnings, None, "300").await;
    let units = vec![parent(&holding), unit(&plant, "full", "100")];
    let (group, run) = group_run(&mut tx, idr, units).await;
    call(&mut tx, &group, "action_auto_map_units").await;
    let message = refused(&mut tx, &run, "action_execute_run").await;
    assert!(
        message.contains("3010 Capital, 3020 Laba Ditahan (Plant)"),
        "{message}"
    );

    for (account, code) in [(plant.capital, "3100"), (earnings, "3200")] {
        map(&mut tx, &group, &plant, account, code).await;
    }
    call(&mut tx, &run, "action_execute_run").await;
    let expected = [
        ("1550", "0"),
        ("1600", "200"),
        ("3100", "-1200"),
        ("3200", "-300"),
    ];
    assert_items(&mut tx, &run, &expected).await;
    assert_eq!(text_of(&mut tx, &run, "review_notes").await, "");

    // A mapping that an earlier release wrote by itself looks like a choice: the run says so.
    let mapping = tx
        .query(
            "SELECT id::int8 FROM account_consolidation_account_map WHERE account_id = $1",
            &[&earnings],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    for (code, goodwill, reserves) in [("3100", "0", "-100"), ("3200", "200", "-300")] {
        let vals = RawVals::new().set_cell(
            "consolidation_account_id",
            Cell::Id(fs_item(&mut tx, &group, code).await),
        );
        let command = Command::update(RecId::from_real(mapping).unwrap(), vals);
        group
            .write(
                &mut tx,
                RawVals::new().set_commands("mapping_ids", vec![command]),
            )
            .await
            .unwrap();
        execute_again(&mut tx, &run).await;
        assert_items(&mut tx, &run, &[("1600", goodwill), ("3200", reserves)]).await;
        let notes = text_of(&mut tx, &run, "review_notes").await;
        let named = notes.contains("share capital of Plant: 3010 Capital, 3020 Laba Ditahan");
        assert_eq!(named, code == "3100", "{notes}");
    }
    call(&mut tx, &run, "action_lock_run").await;
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn investments_are_eliminated_at_every_level_of_the_group() {
    let (h, idr) = start().await;
    let mut tx = h.begin().await.unwrap();
    let holding = member(&mut tx, "Holding", idr).await;
    let middle = member(&mut tx, "Middle", idr).await;
    let plant = member(&mut tx, "Plant", idr).await;
    let venture = member(&mut tx, "Venture", idr).await;
    // Holding pays 550 for Middle and 100 for half of Venture; Middle pays 300 for Plant.
    book(
        &mut tx,
        &holding,
        holding.cash,
        holding.capital,
        None,
        "1000",
    )
    .await;
    let (debit, credit) = (holding.investment, holding.cash);
    book(&mut tx, &holding, debit, credit, Some(&middle), "550").await;
    book(&mut tx, &holding, debit, credit, Some(&venture), "100").await;
    book(&mut tx, &middle, middle.cash, middle.capital, None, "500").await;
    let (debit, credit) = (middle.investment, middle.cash);
    book(&mut tx, &middle, debit, credit, Some(&plant), "300").await;
    book(&mut tx, &plant, plant.cash, plant.capital, None, "300").await;
    book(
        &mut tx,
        &venture,
        venture.cash,
        venture.capital,
        None,
        "200",
    )
    .await;

    let units = |middle_share: &str| {
        vec![
            parent(&holding),
            unit(&middle, "full", middle_share),
            unit(&plant, "full", middle_share),
            unit(&venture, "proportional", "50"),
        ]
    };
    let (_, run) = group_run(&mut tx, idr, units("100")).await;
    call(&mut tx, &run, "action_execute_run").await;
    let expected = [
        ("1100", "950"), // 350 + 200 + 300 + half of 200
        ("1550", "0"),
        ("1600", "50"),
        ("3100", "-1000"),
    ];
    assert_items(&mut tx, &run, &expected).await;
    assert_eq!(text_of(&mut tx, &run, "review_notes").await, "");
    call(&mut tx, &run, "action_lock_run").await;

    // Outside owners of Middle share its investment: that part is left to an adjustment.
    let mut second = units("80");
    second.remove(3);
    let (_, run) = group_run(&mut tx, idr, second).await;
    call(&mut tx, &run, "action_execute_run").await;
    let notes = text_of(&mut tx, &run, "review_notes").await;
    assert!(
        notes.contains("The investment of Middle in Plant (300) is not eliminated"),
        "{notes}"
    );
    // An investment without a partner is not taken for Plant, which Middle holds.
    let (debit, credit) = (holding.investment, holding.cash);
    book(&mut tx, &holding, debit, credit, None, "40").await;
    call(&mut tx, &run, "action_execute_run").await;
    // 40 without a partner, 300 of Middle and 100 in Venture, which is outside this group.
    assert_items(&mut tx, &run, &[("1550", "440")]).await;
    let notes = text_of(&mut tx, &run, "review_notes").await;
    assert!(
        notes.contains("An investment of Holding (40) has no partner"),
        "{notes}"
    );

    // Without a parent nobody holds the investments.
    let units = vec![unit(&holding, "full", "100"), unit(&middle, "full", "100")];
    let (_, run) = group_run(&mut tx, idr, units).await;
    let message = refused(&mut tx, &run, "action_execute_run").await;
    assert!(message.contains("Parent Entity"), "{message}");
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

/// An IDR rate per USD that starts on `date`.
async fn idr_rate(tx: &mut Transaction, company: &Member, kind: &str, date: Date, rate: &str) {
    let idr = ensure_currency(tx, "IDR", "Rp").await;
    let kind = ensure_rate_type(tx, kind, kind).await;
    let rate = RawVals::new()
        .set_cell("currency_id", Cell::Id(idr))
        .set_cell("company_id", Cell::Id(company.id))
        .set_cell("rate_type_id", Cell::Id(kind))
        .set_cell("name", Cell::Date(date))
        .set_cell("rate", Cell::Decimal(dec(rate)));
    co_env(tx, company.id)
        .records("res.currency.rate")
        .unwrap()
        .create(tx, vec![rate])
        .await
        .unwrap();
}

/// The next run of the group of `run`, executed.
async fn run_of(tx: &mut Transaction, run: &Records, from: Date, to: Date) -> Records {
    let period = [("date_from", from), ("date_to", to)];
    let period = period.map(|(name, date)| (name.to_owned(), Value::Date(date)));
    let next = run
        .copy(tx, Some(period.into_iter().collect()))
        .await
        .unwrap();
    call(tx, &next, "action_execute_run").await;
    next
}

#[tokio::test]
async fn amounts_keep_the_exchange_rate_of_their_month_and_day() {
    let (h, idr) = start().await;
    let mut tx = h.begin().await.unwrap();
    let usd = ensure_currency(&mut tx, "USD", "$").await;
    let holding = member(&mut tx, "Holding", usd).await;
    let plant = member(&mut tx, "Plant", idr).await;
    // Capital is paid in twice, each time at the rate of its day, for USD 100,000.
    let paid = (d(2026, 1, 10), d(2026, 9, 1));
    idr_rate(&mut tx, &holding, "historical", paid.0, "14000").await;
    idr_rate(&mut tx, &holding, "closing", d(2026, 1, 1), "16500").await;
    for (day, amount) in [(paid.0, "1400000000"), (paid.1, "1600000000")] {
        let sides = (holding.investment, holding.capital);
        book_on(&mut tx, day, &holding, sides, Some(&plant), "100000").await;
        let sides = (plant.cash, plant.capital);
        book_on(&mut tx, day, &plant, sides, None, amount).await;
    }
    idr_rate(&mut tx, &holding, "historical", paid.1, "16000").await;
    // Revenue of USD 100,000 in January and in November.
    let sold = (plant.cash, plant.revenue);
    for (month, last, rate) in [(1, 31, "14500"), (11, 30, "16000")] {
        idr_rate(
            &mut tx,
            &holding,
            "monthly_average",
            d(2026, month, last),
            rate,
        )
        .await;
        let amount = (dec(rate) * dec("100000")).to_string();
        book_on(&mut tx, d(2026, month, 12), &plant, sold, None, &amount).await;
    }
    let units = vec![parent(&holding), unit(&plant, "full", "100")];
    let (group, draft) = group_run(&mut tx, usd, units).await;
    let run = run_of(&mut tx, &draft, d(2026, 1, 1), d(2026, 11, 30)).await;
    let expected = [
        ("1550", "0"),
        ("1600", "0"),
        ("3100", "-200000"),
        ("4100", "-200000"),
    ];
    assert_items(&mut tx, &run, &expected).await;
    assert_eq!(
        run.cell(&mut tx, "group_net_profit").await.unwrap(),
        Cell::Decimal(dec("200000"))
    );
    assert_eq!(text_of(&mut tx, &run, "review_notes").await, "");

    // The next year starts with the profit that the run of this year showed.
    idr_rate(
        &mut tx,
        &holding,
        "monthly_average",
        d(2027, 1, 31),
        "17000",
    )
    .await;
    book_on(&mut tx, d(2027, 1, 5), &plant, sold, None, "1700000000").await;
    book_on(&mut tx, d(2027, 2, 5), &plant, sold, None, "170000000").await;
    let next = run_of(&mut tx, &draft, d(2027, 1, 1), d(2027, 2, 28)).await;
    let expected = [
        ("1600", "0"),
        ("3100", "-200000"),
        ("3200", "-200000"),
        ("4100", "-110000"),
    ];
    assert_items(&mut tx, &next, &expected).await;
    let notes = text_of(&mut tx, &next, "review_notes").await;
    assert!(notes.contains("nearest rate: IDR 2027-02."), "{notes}");

    // One average for the year, dated at its end, still counts for all its months.
    tx.execute(
        "DELETE FROM res_currency_rate r USING res_currency_rate_type t \
         WHERE t.id = r.rate_type_id AND t.code = 'monthly_average' AND r.name < '2026-11-01'",
        &[],
    )
    .await
    .unwrap();
    let run = run_of(&mut tx, &draft, d(2026, 1, 1), d(2026, 11, 30)).await;
    // 3,050 million at 16,000
    assert_items(&mut tx, &run, &[("4100", "-190625")]).await;
    let notes = text_of(&mut tx, &run, "review_notes").await;
    assert!(notes.contains("nearest rate: IDR 2026-01."), "{notes}");

    // Without any average the group asks for one, unless it accepts spot rates.
    tx.execute(
        "DELETE FROM res_currency_rate WHERE name = '2026-11-30'",
        &[],
    )
    .await
    .unwrap();
    let strict = RawVals::new().set_cell("fallback_to_spot", Cell::Bool(false));
    group.write(&mut tx, strict).await.unwrap();
    let message = refused(&mut tx, &run, "action_execute_run").await;
    assert!(
        message.contains("monthly_average is valid for IDR on 2026-01-31"),
        "{message}"
    );
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn an_invoice_to_an_address_of_a_group_company_is_intercompany() {
    let (h, idr) = start().await;
    let mut tx = h.begin().await.unwrap();
    let holding = member(&mut tx, "Holding", idr).await;
    let mut plant = member(&mut tx, "Plant", idr).await;
    let contacts = co_env(&tx, holding.id).records("res.partner").unwrap();
    let address = RawVals::new()
        .set_cell("name", Cell::Str("Plant - Finance".into()))
        .set_cell("type", Cell::Str("invoice".into()))
        .set_cell("parent_id", Cell::Id(plant.partner));
    let address = contacts.create(&mut tx, vec![address]).await.unwrap();
    let own = std::mem::replace(&mut plant.partner, address.ids()[0]);
    let (debit, credit) = (holding.receivable, holding.revenue);
    book(&mut tx, &holding, debit, credit, Some(&plant), "100").await;
    plant.partner = own;
    let (debit, credit) = (plant.expense, plant.payable);
    book(&mut tx, &plant, debit, credit, Some(&holding), "100").await;
    let tagged = tx
        .query(
            "SELECT count(*)::int8 FROM account_move_line \
             WHERE company_id = $1 AND trading_partner_company_id = $2",
            &[&holding.id, &plant.id],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    assert_eq!(tagged, 2);

    let units = vec![parent(&holding), unit(&plant, "full", "100")];
    let (_, run) = group_run(&mut tx, idr, units).await;
    let settled = [
        ("1200", "0"),
        ("1250", "0"),
        ("2150", "0"),
        ("4100", "0"),
        ("4150", "0"),
    ];
    call(&mut tx, &run, "action_execute_run").await;
    assert_items(&mut tx, &run, &settled).await;
    assert_eq!(text_of(&mut tx, &run, "review_notes").await, "");

    // Entries of earlier versions have no tag. A link on the contact itself comes first.
    tx.execute(
        "UPDATE account_move_line SET trading_partner_company_id = NULL",
        &[],
    )
    .await
    .unwrap();
    call(&mut tx, &run, "action_execute_run").await;
    assert_items(&mut tx, &run, &settled).await;
    let link = RawVals::new().set_cell("trading_partner_company_id", Cell::Id(holding.id));
    address.write(&mut tx, link).await.unwrap();
    call(&mut tx, &run, "action_execute_run").await;
    let outside = [("1200", "100"), ("4100", "-100")];
    assert_items(&mut tx, &run, &outside).await;

    // The items of a document carry the firm of the contact that its header names, and the link of
    // that contact still comes first.
    let changed = tx
        .execute(
            "WITH document AS (UPDATE account_move SET partner_id = $1 WHERE company_id = $2 RETURNING id) \
             UPDATE account_move_line l SET partner_id = $3 FROM document WHERE l.move_id = document.id",
            &[&address.ids()[0], &holding.id, &plant.partner],
        )
        .await
        .unwrap();
    assert_eq!(changed, 2);
    call(&mut tx, &run, "action_execute_run").await;
    assert_items(&mut tx, &run, &outside).await;
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_run_includes_the_branches_of_its_entities() {
    let (h, idr) = start().await;
    let mut tx = h.begin().await.unwrap();
    let holding = member(&mut tx, "Holding", idr).await;
    let plant = member(&mut tx, "Plant", idr).await;
    let companies = tx.env().records("res.company").unwrap();
    let below = RawVals::new()
        .set_cell("name", Cell::Str("Plant Surabaya".into()))
        .set_cell("currency_id", Cell::Id(idr))
        .set_cell("parent_id", Cell::Id(plant.id));
    let below = companies.create(&mut tx, vec![below]).await.unwrap();
    let id = below.ids()[0];
    let partner = tx
        .query(
            "SELECT partner_id::int8 FROM res_company WHERE id = $1",
            &[&id],
        )
        .await
        .unwrap()[0]
        .get(0);
    // The branch posts on the accounts of its company.
    let branch = Member {
        id,
        partner,
        journal: make_journal(&mut tx, id, "Branch", "BRA").await,
        ..plant
    };
    let (debit, credit) = (plant.cash, plant.revenue);
    book(&mut tx, &plant, debit, credit, None, "1000").await;
    book(&mut tx, &branch, debit, credit, None, "400").await;
    let (debit, credit) = (holding.receivable, holding.revenue);
    book(&mut tx, &holding, debit, credit, Some(&branch), "100").await;
    let (debit, credit) = (branch.expense, branch.payable);
    book(&mut tx, &branch, debit, credit, Some(&holding), "100").await;

    let units = vec![parent(&holding), unit(&plant, "full", "100")];
    let (group, run) = group_run(&mut tx, idr, units).await;
    let refusal = refused(&mut tx, &run.with_user(447755), "action_execute_run").await;
    assert!(
        refusal.contains("Plant Surabaya, a branch of Plant"),
        "{refusal}"
    );
    call(&mut tx, &run, "action_execute_run").await;
    // Reading the run needs the branch too, as executing it does.
    let held: i64 = tx
        .query(
            "SELECT count(*)::int8 FROM account_consolidation_run_company_rel \
             WHERE run_id = $1 AND company_id = $2",
            &[&run.ids()[0], &id],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(held, 1);
    let expected = [("1100", "1400"), ("1250", "0"), ("4100", "-1400")];
    assert_items(&mut tx, &run, &expected).await;
    assert_eq!(text_of(&mut tx, &run, "review_notes").await, "");

    // Dealings with the own branch are eliminated once the branch is an entity.
    let (debit, credit) = (plant.receivable, plant.revenue);
    book(&mut tx, &plant, debit, credit, Some(&branch), "30").await;
    let (debit, credit) = (branch.expense, branch.payable);
    book(&mut tx, &branch, debit, credit, Some(&plant), "30").await;
    call(&mut tx, &run, "action_execute_run").await;
    assert_items(&mut tx, &run, &[("1200", "30"), ("2100", "-30")]).await;
    let notes = text_of(&mut tx, &run, "review_notes").await;
    assert!(notes.contains("between Plant and its branches"), "{notes}");
    let added = unit(&branch, "full", "100").set_cell("group_id", Cell::Id(group.ids()[0]));
    let units = run.env().records("account.consolidation.unit").unwrap();
    units.create(&mut tx, vec![added]).await.unwrap();
    call(&mut tx, &group, "action_auto_map_units").await;
    let mapped = tx
        .query(
            "SELECT count(*)::int8 FROM account_consolidation_account_map WHERE company_id = $1",
            &[&branch.id],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    assert_eq!(mapped, 9);
    call(&mut tx, &run, "action_execute_run").await;
    let expected = [
        ("1100", "1400"),
        ("1200", "0"),
        ("2100", "0"),
        ("4100", "-1400"),
    ];
    assert_items(&mut tx, &run, &expected).await;
    assert_eq!(text_of(&mut tx, &run, "review_notes").await, "");
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn a_loan_between_companies_is_reported_until_its_accounts_are_mapped() {
    let (h, idr) = start().await;
    let mut tx = h.begin().await.unwrap();
    let holding = member(&mut tx, "Holding", idr).await;
    let plant = member(&mut tx, "Plant", idr).await;
    let (kind, name) = ("asset_non_current", "Piutang Afiliasi");
    let lent = make_account(&mut tx, holding.id, name, "1520", kind).await;
    let (kind, name) = ("liability_non_current", "Utang Afiliasi");
    let owed = make_account(&mut tx, plant.id, name, "2510", kind).await;
    book(&mut tx, &holding, lent, holding.cash, Some(&plant), "500").await;
    book(&mut tx, &plant, plant.cash, owed, Some(&holding), "500").await;
    let units = vec![parent(&holding), unit(&plant, "full", "100")];
    let (group, run) = group_run(&mut tx, idr, units).await;
    call(&mut tx, &group, "action_auto_map_units").await;
    call(&mut tx, &run, "action_execute_run").await;
    assert_items(&mut tx, &run, &[("1500", "500"), ("2500", "-500")]).await;
    let notes = text_of(&mut tx, &run, "review_notes").await;
    assert!(
        notes.contains("Plant owes Holding 500 on 2510 Utang Afiliasi, which is not eliminated"),
        "{notes}"
    );

    tx.execute(
        "DELETE FROM account_consolidation_account_map WHERE account_id IN ($1, $2)",
        &[&lent, &owed],
    )
    .await
    .unwrap();
    map(&mut tx, &group, &holding, lent, "1250").await;
    map(&mut tx, &group, &plant, owed, "2150").await;
    execute_again(&mut tx, &run).await;
    let expected = [("1250", "0"), ("1500", "0"), ("2150", "0"), ("2500", "0")];
    assert_items(&mut tx, &run, &expected).await;
    assert_eq!(text_of(&mut tx, &run, "review_notes").await, "");
    call(&mut tx, &run, "action_lock_run").await;
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn adjustments_of_a_locked_run_are_carried_into_the_next_one() {
    let (h, idr) = start().await;
    let mut tx = h.begin().await.unwrap();
    let holding = member(&mut tx, "Holding", idr).await;
    let plant = member(&mut tx, "Plant", idr).await;
    // Holding pays 900 for a company with 500 capital and 300 earlier profit, that earned 60 before.
    let (debit, credit) = (holding.investment, holding.capital);
    book(&mut tx, &holding, debit, credit, Some(&plant), "900").await;
    let day = d(2025, 6, 1);
    let sold = (plant.cash, plant.revenue);
    let paid = (plant.cash, plant.capital);
    book_on(&mut tx, day, &plant, paid, None, "500").await;
    book_on(&mut tx, day, &plant, sold, None, "300").await;
    book(&mut tx, &plant, sold.0, sold.1, None, "60").await;
    let units = vec![parent(&holding), unit(&plant, "full", "100")];
    let (group, run) = group_run(&mut tx, idr, units).await;
    call(&mut tx, &run, "action_execute_run").await;
    assert_items(&mut tx, &run, &[("1600", "400"), ("3200", "-300")]).await;

    let mut lines = Vec::new();
    for (code, amount) in [("3200", "300"), ("4100", "60"), ("1600", "-360")] {
        let item = fs_item(&mut tx, &group, code).await;
        let line = RawVals::new()
            .set_cell("consolidation_account_id", Cell::Id(item))
            .set_cell("company_id", Cell::Id(plant.id))
            .set_cell("amount", Cell::Decimal(dec(amount)));
        lines.push(Command::create(line));
    }
    let bought = RawVals::new()
        .set_cell("name", Cell::Str("Profit before the purchase".into()))
        .set_cell("run_id", Cell::Id(run.ids()[0]))
        .set_cell("date", Cell::Date(d(2026, 6, 30)))
        .set_commands("line_ids", lines);
    let adjustments = run
        .env()
        .records("account.consolidation.adjustment")
        .unwrap();
    let bought = adjustments.create(&mut tx, vec![bought]).await.unwrap();
    call(&mut tx, &bought, "action_post_adjustment").await;
    // An internal sale within the year has no effect on the next one.
    adjust(&mut tx, (&group, &run), "4200", "5200", "25").await;
    call(&mut tx, &run, "action_execute_run").await;
    let expected = [("1600", "40"), ("3200", "0"), ("4100", "0")];
    assert_items(&mut tx, &run, &expected).await;

    let next = run_of(&mut tx, &run, d(2027, 1, 1), d(2027, 6, 30)).await;
    let message = refused(&mut tx, &next, "action_carry_adjustments").await;
    assert!(message.contains("no locked run"), "{message}");
    call(&mut tx, &run, "action_lock_run").await;
    let message = refused(&mut tx, &run, "action_carry_adjustments").await;
    assert!(message.contains("locked run"), "{message}");
    call(&mut tx, &next, "action_carry_adjustments").await;
    let carried = tx
        .query(
            "SELECT a.id::int8, a.state::text, f.code::text, l.amount, l.company_id::int8 \
             FROM account_consolidation_adjustment a \
             JOIN account_consolidation_adjustment_line l ON l.adjustment_id = a.id \
             JOIN account_consolidation_account f ON f.id = l.consolidation_account_id \
             WHERE a.run_id = $1 ORDER BY f.code",
            &[&next.ids()[0]],
        )
        .await
        .unwrap();
    let shown: Vec<(String, String, Decimal, i64)> = carried
        .iter()
        .map(|row| (row.get(1), row.get(2), row.get(3), row.get(4)))
        .collect();
    let line = |code: &str, amount: &str| {
        let state = "draft".to_owned();
        (state, code.to_owned(), dec(amount), plant.id)
    };
    assert_eq!(shown, [line("1600", "-360"), line("3200", "360")]);
    let message = refused(&mut tx, &next, "action_carry_adjustments").await;
    assert!(
        message.contains("no posted adjustments left to carry forward"),
        "{message}"
    );
    let copy = adjustments.browse([carried[0].get::<_, i64>(0)]).unwrap();
    call(&mut tx, &copy, "action_post_adjustment").await;
    call(&mut tx, &next, "action_execute_run").await;
    assert_items(&mut tx, &next, &[("1600", "40"), ("3200", "0")]).await;

    // Within the same year profit and loss stays what it is.
    let vals = [("date_from", d(2026, 1, 1)), ("date_to", d(2026, 12, 31))];
    let vals = vals.map(|(name, date)| (name.to_owned(), Value::Date(date)));
    let year = run.copy(&mut tx, Some(vals.into_iter().collect())).await;
    let year = year.unwrap();
    call(&mut tx, &year, "action_carry_adjustments").await;
    let posted = tx
        .query(
            "SELECT id::int8 FROM account_consolidation_adjustment WHERE run_id = $1",
            &[&year.ids()[0]],
        )
        .await
        .unwrap();
    assert_eq!(posted.len(), 2);
    for row in posted {
        let copy = adjustments.browse([row.get::<_, i64>(0)]).unwrap();
        call(&mut tx, &copy, "action_post_adjustment").await;
    }
    call(&mut tx, &year, "action_execute_run").await;
    let expected = [
        ("1600", "40"),
        ("4100", "0"),
        ("4200", "25"),
        ("5200", "-25"),
    ];
    assert_items(&mut tx, &year, &expected).await;
    tx.rollback().await.unwrap();
    drop(tx);
    h.cleanup().await.unwrap();
}
