// SPDX-License-Identifier: MIT OR Apache-2.0
//! Deferral schedules made from invoice and bill lines that carry a service period: the line
//! keeps its income or expense account, the schedule moves the amount to the company's deferral
//! account on the document's date and brings it back over the service period, by the policy of
//! the document's company.
use super::*;

struct Books {
    company: i64,
    general: i64,
    sales: i64,
    bills: i64,
    income: i64,
    expense: i64,
    unearned: i64,
    prepaid: i64,
    partner: i64,
}

async fn books(tx: &mut Transaction, name: &str) -> Books {
    seed_security_groups(tx).await;
    company(tx, name).await
}

async fn company(tx: &mut Transaction, name: &str) -> Books {
    let usd = ensure_currency(tx, "USD", "$").await;
    let company = make_company(tx, name, usd).await;
    make_account(tx, company, "Receivable", "121000", "asset_receivable").await;
    make_account(tx, company, "Payable", "211000", "liability_payable").await;
    let income = make_account(tx, company, "Subscriptions", "401000", "income").await;
    let expense = make_account(tx, company, "Insurance", "611000", "expense").await;
    let mut trade = Vec::new();
    for (label, code, kind, account) in [
        ("Sales", "INV1", "sale", income),
        ("Bills", "BILL1", "purchase", expense),
    ] {
        let id: i64 = tx
            .query(
                "INSERT INTO account_journal (name, code, active, type, company_id, sequence, \
                 default_account_id, refund_sequence, payment_sequence, \
                 sequence_reset, sequence_padding, color, show_on_dashboard) \
                 VALUES (jsonb_build_object('en_US', $2::text), $3::text, true, $4::text, $1, 10, \
                 $5, false, false, 'month', 4, 0, true) RETURNING id::int8",
                &[&company, &label, &code, &kind, &account],
            )
            .await
            .unwrap()[0]
            .get(0);
        trade.push(id);
    }
    let partner = co_env(tx, company)
        .records("res.partner")
        .unwrap()
        .create(
            tx,
            vec![RawVals::new().set_cell("name", Cell::Str("Counterparty".into()))],
        )
        .await
        .unwrap()
        .ids()[0];
    Books {
        company,
        general: make_journal(tx, company, "Recognition", "DEF").await,
        sales: trade[0],
        bills: trade[1],
        income,
        expense,
        unearned: make_account(tx, company, "Unearned", "215000", "liability_current").await,
        prepaid: make_account(tx, company, "Prepaid", "141200", "asset_current").await,
        partner,
    }
}

/// Opts the company in, with its deferral accounts and journal.
async fn policy(tx: &mut Transaction, b: &Books, start: &str, method: &str) {
    tx.env()
        .records("res.company")
        .unwrap()
        .browse([b.company])
        .unwrap()
        .write(
            tx,
            RawVals::new()
                .set_cell("deferral_from_lines", Cell::Bool(true))
                .set_cell("deferral_start", Cell::Str(start.into()))
                .set_cell("deferral_method", Cell::Str(method.into()))
                .set_cell("revenue_accrual_account_id", Cell::Id(b.unearned))
                .set_cell("expense_accrual_account_id", Cell::Id(b.prepaid))
                .set_cell("automatic_entry_default_journal_id", Cell::Id(b.general))
                .set_cell("allow_posted_reset", Cell::Bool(true)),
        )
        .await
        .unwrap();
}

/// A one-line invoice or bill, its line on the income or expense account.
async fn document(
    tx: &mut Transaction,
    b: &Books,
    move_type: &str,
    date: Date,
    amount: &str,
    service: (Option<Date>, Option<Date>),
) -> Records {
    let (journal, account) = if move_type.starts_with("out") {
        (b.sales, b.income)
    } else {
        (b.bills, b.expense)
    };
    let mut line = RawVals::new()
        .set_cell("name", Cell::Str("Annual cover".into()))
        .set_cell("account_id", Cell::Id(account))
        .set_cell("quantity", Cell::Decimal(Decimal::ONE))
        .set_cell("price_unit", Cell::Decimal(dec(amount)));
    if let Some(from) = service.0 {
        line = line.set_cell("service_start_date", Cell::Date(from));
    }
    if let Some(to) = service.1 {
        line = line.set_cell("service_end_date", Cell::Date(to));
    }
    let mut vals = RawVals::new()
        .set_cell("move_type", Cell::Str(move_type.into()))
        .set_cell("partner_id", Cell::Id(b.partner))
        .set_cell("journal_id", Cell::Id(journal))
        .set_cell("invoice_date", Cell::Date(date));
    vals.insert_commands("invoice_line_ids".into(), vec![Command::Create(line)]);
    co_env(tx, b.company)
        .records("account.move")
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
}

async fn post(tx: &mut Transaction, document: &Records) {
    document
        .call::<(), ()>(tx, "action_post", ())
        .await
        .unwrap();
}

#[derive(Debug)]
struct Schedule {
    id: i64,
    kind: String,
    state: String,
    method: String,
    debit: i64,
    credit: i64,
    total: Decimal,
    periods: i32,
    company: i64,
    opening: Option<i64>,
}

/// The schedules made from the lines of `document`.
async fn schedules(tx: &mut Transaction, document: &Records) -> Vec<Schedule> {
    tx.query(
        "SELECT id::int8, entry_kind::text, state::text, allocation_method::text, \
                debit_account_id::int8, credit_account_id::int8, total_amount, total_periods, \
                company_id::int8, deferral_move_id::int8 \
         FROM account_recurring_entry WHERE origin_move_id = $1 ORDER BY id",
        &[&document.ids()[0]],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| Schedule {
        id: r.get(0),
        kind: r.get(1),
        state: r.get(2),
        method: r.get(3),
        debit: r.get(4),
        credit: r.get(5),
        total: r.get(6),
        periods: r.get(7),
        company: r.get(8),
        opening: r.get(9),
    })
    .collect()
}

fn record(tx: &Transaction, b: &Books, model: &str, id: i64) -> Records {
    co_env(tx, b.company)
        .records(model)
        .unwrap()
        .browse([id])
        .unwrap()
}

/// `(account, balance)` of the items of a posted journal, the debit first.
async fn items(tx: &mut Transaction, journal: i64) -> Vec<(i64, Decimal)> {
    tx.query(
        "SELECT l.account_id::int8, l.balance FROM account_move_line l \
         JOIN account_move m ON m.id = l.move_id \
         WHERE m.id = $1 AND m.state = 'posted' ORDER BY l.balance DESC",
        &[&journal],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| (r.get(0), r.get(1)))
    .collect()
}

/// `(date, amount)` of the planned and posted periods of a schedule.
async fn plan(tx: &mut Transaction, schedule: i64) -> Vec<(Date, Decimal)> {
    tx.query(
        "SELECT date, amount FROM account_recurring_period WHERE entry_id = $1 ORDER BY sequence",
        &[&schedule],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| (r.get(0), r.get(1)))
    .collect()
}

/// A service period of 91 days over four fiscal periods: 17, 29, 31 and 14 days.
fn quarter() -> (Option<Date>, Option<Date>) {
    (Some(d(2024, 1, 15)), Some(d(2024, 4, 14)))
}

#[tokio::test]
async fn a_posted_bill_line_with_a_service_period_is_deferred_over_it() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Deferred bill").await;
    policy(&mut tx, &b, "automatic", "daily").await;
    let bill = document(&mut tx, &b, "in_invoice", d(2024, 1, 15), "910", quarter()).await;
    post(&mut tx, &bill).await;

    let found = schedules(&mut tx, &bill).await;
    assert_eq!(found.len(), 1, "{found:?}");
    let s = &found[0];
    assert_eq!(
        (s.kind.as_str(), s.state.as_str(), s.method.as_str()),
        ("deferred_expense", "running", "daily")
    );
    assert_eq!(
        (s.debit, s.credit, s.total, s.periods, s.company),
        (b.expense, b.prepaid, dec("910"), 4, b.company)
    );
    // the bill's line stays on the expense account; the deferral entry moves it out on the
    // bill's date
    let opening = s
        .opening
        .expect("a started schedule has its deferral entry");
    assert_eq!(
        items(&mut tx, opening).await,
        vec![(b.prepaid, dec("910")), (b.expense, dec("-910"))]
    );
    let dated: Date = tx
        .query("SELECT date FROM account_move WHERE id = $1", &[&opening])
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(dated, d(2024, 1, 15));
    assert_eq!(
        plan(&mut tx, s.id).await,
        vec![
            (d(2024, 1, 31), dec("170")),
            (d(2024, 2, 29), dec("290")),
            (d(2024, 3, 31), dec("310")),
            (d(2024, 4, 14), dec("140")),
        ]
    );
    assert_eq!(
        bill.cell(&mut tx, "deferral_count").await.unwrap(),
        Cell::Int(1)
    );

    // a period brings its share back to the expense account
    let schedule = record(&tx, &b, "account.recurring.entry", s.id);
    schedule
        .call::<_, ()>(&mut tx, "action_post_next_entry", ())
        .await
        .unwrap();
    let first: i64 = tx
        .query(
            "SELECT move_id::int8 FROM account_recurring_period \
             WHERE entry_id = $1 AND sequence = 1",
            &[&s.id],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(
        items(&mut tx, first).await,
        vec![(b.expense, dec("170")), (b.prepaid, dec("-170"))]
    );

    // the bill stays posted while its schedule runs, and the deferral entry is the schedule's
    let refused = tx
        .savepoint(async |tx| bill.call::<(), ()>(tx, "button_draft", ()).await)
        .await
        .unwrap_err();
    assert!(
        refused.message().contains("recognition schedule"),
        "{}",
        refused.message()
    );
    let entry = record(&tx, &b, "account.move", opening);
    assert!(
        tx.savepoint(async |tx| entry.call::<(), ()>(tx, "button_draft", ()).await)
            .await
            .is_err()
    );
    assert!(
        tx.savepoint(async |tx| entry.call::<(), Value>(tx, "action_reverse", ()).await)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_company_that_starts_deferrals_by_hand_gets_a_draft_schedule() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Draft deferral").await;
    policy(&mut tx, &b, "draft", "equal").await;
    let year = (Some(d(2024, 1, 1)), Some(d(2024, 12, 31)));
    let invoice = document(&mut tx, &b, "out_invoice", d(2024, 1, 1), "1200", year).await;
    post(&mut tx, &invoice).await;

    let found = schedules(&mut tx, &invoice).await;
    assert_eq!(found.len(), 1, "{found:?}");
    let s = &found[0];
    assert_eq!(
        (s.kind.as_str(), s.state.as_str(), s.method.as_str()),
        ("deferred_revenue", "draft", "equal")
    );
    assert_eq!(
        (s.debit, s.credit, s.total, s.periods, s.opening),
        (b.unearned, b.income, dec("1200"), 12, None)
    );
    assert!(plan(&mut tx, s.id).await.is_empty());

    // nothing was moved yet: the invoice returns to draft and takes its draft schedule along,
    // and posting it again makes the schedule anew
    invoice
        .call::<(), ()>(&mut tx, "button_draft", ())
        .await
        .unwrap();
    assert!(schedules(&mut tx, &invoice).await.is_empty());
    post(&mut tx, &invoice).await;
    let again = schedules(&mut tx, &invoice).await;
    assert_eq!(again.len(), 1, "{again:?}");

    let schedule = record(&tx, &b, "account.recurring.entry", again[0].id);
    schedule
        .call::<_, ()>(&mut tx, "action_start", ())
        .await
        .unwrap();
    let started = &schedules(&mut tx, &invoice).await[0];
    assert_eq!(started.state, "running");
    let opening = started.opening.expect("starting posts the deferral entry");
    assert_eq!(
        items(&mut tx, opening).await,
        vec![(b.income, dec("1200")), (b.unearned, dec("-1200"))]
    );
    let planned = plan(&mut tx, started.id).await;
    assert_eq!(planned.len(), 12);
    assert!(planned.iter().all(|(_, amount)| *amount == dec("100")));
    assert_eq!(
        (planned[0].0, planned[11].0),
        (d(2024, 1, 1), d(2024, 12, 1))
    );

    // started: neither the schedule nor its invoice returns to draft
    let refused = tx
        .savepoint(async |tx| schedule.call::<_, ()>(tx, "action_reset_draft", ()).await)
        .await
        .unwrap_err();
    assert!(
        refused.message().contains("cannot return to draft"),
        "{}",
        refused.message()
    );
    assert!(
        tx.savepoint(async |tx| invoice.call::<(), ()>(tx, "button_draft", ()).await)
            .await
            .is_err()
    );
}

#[tokio::test]
async fn a_credit_note_keeps_the_service_period_and_offsets_the_deferral() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Credited deferral").await;
    policy(&mut tx, &b, "automatic", "daily").await;
    let invoice = document(&mut tx, &b, "out_invoice", d(2024, 1, 15), "910", quarter()).await;
    post(&mut tx, &invoice).await;
    let original = &schedules(&mut tx, &invoice).await[0];
    assert_eq!((original.debit, original.credit), (b.unearned, b.income));

    let wizard = co_env(&tx, b.company)
        .records("account.move.reversal")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("move_id", Cell::Id(invoice.ids()[0]))
                    .set_cell("date", Cell::Date(d(2024, 2, 10))),
            ],
        )
        .await
        .unwrap();
    let _: Value = wizard.call(&mut tx, "reverse_moves", ()).await.unwrap();
    let row = &tx
        .query(
            "SELECT m.id::int8, l.service_start_date, l.service_end_date \
             FROM account_move m JOIN account_move_line l ON l.move_id = m.id \
             WHERE m.company_id = $1 AND m.move_type = 'out_refund' AND l.display_type = 'product'",
            &[&b.company],
        )
        .await
        .unwrap()[0];
    let (from, to) = quarter();
    assert_eq!(
        (row.get::<_, Option<Date>>(1), row.get::<_, Option<Date>>(2)),
        (from, to)
    );
    let credit_note = record(&tx, &b, "account.move", row.get(0));
    post(&mut tx, &credit_note).await;

    let found = schedules(&mut tx, &credit_note).await;
    assert_eq!(found.len(), 1, "{found:?}");
    let mirror = &found[0];
    assert_eq!(
        (mirror.kind.as_str(), mirror.state.as_str()),
        ("deferred_revenue", "running")
    );
    assert_eq!((mirror.debit, mirror.credit), (b.income, b.unearned));
    assert_eq!(
        items(&mut tx, mirror.opening.unwrap()).await,
        vec![(b.unearned, dec("910")), (b.income, dec("-910"))]
    );
    // the same shares as the invoice's schedule, none dated before the credit note
    assert_eq!(
        plan(&mut tx, mirror.id).await,
        vec![
            (d(2024, 2, 10), dec("170")),
            (d(2024, 2, 29), dec("290")),
            (d(2024, 3, 31), dec("310")),
            (d(2024, 4, 14), dec("140")),
        ]
    );
    // the analysis takes the credit note off what its invoice recognizes in the same month
    let analysis: Vec<(Decimal, Decimal)> = tx
        .query(
            "SELECT SUM(net_amount), SUM(amount) FROM account_recurring_period \
             WHERE entry_kind = 'deferred_revenue' \
             GROUP BY date_trunc('month', date) ORDER BY date_trunc('month', date)",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(|r| (r.get(0), r.get(1)))
        .collect();
    assert_eq!(
        analysis,
        vec![
            (dec("170"), dec("170")),
            (dec("-170"), dec("750")),
            (dec("0"), dec("620")),
            (dec("0"), dec("280")),
        ]
    );
}

#[tokio::test]
async fn each_company_follows_its_own_deferral_policy() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let on = books(&mut tx, "Defers").await;
    policy(&mut tx, &on, "automatic", "daily").await;
    let off = company(&mut tx, "Does not defer").await;

    let deferred = document(&mut tx, &on, "in_invoice", d(2024, 1, 15), "910", quarter()).await;
    post(&mut tx, &deferred).await;
    let plain = document(
        &mut tx,
        &off,
        "in_invoice",
        d(2024, 1, 15),
        "910",
        quarter(),
    )
    .await;
    post(&mut tx, &plain).await;
    let found = schedules(&mut tx, &deferred).await;
    assert_eq!(found.len(), 1, "{found:?}");
    assert_eq!(found[0].company, on.company);
    assert!(schedules(&mut tx, &plain).await.is_empty());
    assert_eq!(
        plain.cell(&mut tx, "deferral_count").await.unwrap(),
        Cell::Int(0)
    );

    // a service that ends within the fiscal period of its document defers nothing
    let month = (Some(d(2024, 1, 15)), Some(d(2024, 1, 31)));
    let short = document(&mut tx, &on, "in_invoice", d(2024, 1, 15), "100", month).await;
    post(&mut tx, &short).await;
    assert!(schedules(&mut tx, &short).await.is_empty());

    // half a service period is refused with its line named
    let open = (Some(d(2024, 1, 15)), None);
    let half = document(&mut tx, &on, "in_invoice", d(2024, 1, 15), "100", open).await;
    let refused = tx
        .savepoint(async |tx| half.call::<(), ()>(tx, "action_post", ()).await)
        .await
        .unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::Validation);
    assert!(
        refused
            .message()
            .contains("both its start and its end date"),
        "{}",
        refused.message()
    );

    // a company that opted in without its deferral account is told which one is missing
    let unset = company(&mut tx, "No deferral account").await;
    record(&tx, &unset, "res.company", unset.company)
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("deferral_from_lines", Cell::Bool(true))
                .set_cell(
                    "automatic_entry_default_journal_id",
                    Cell::Id(unset.general),
                ),
        )
        .await
        .unwrap();
    let bill = document(
        &mut tx,
        &unset,
        "in_invoice",
        d(2024, 1, 15),
        "910",
        quarter(),
    )
    .await;
    let refused = tx
        .savepoint(async |tx| bill.call::<(), ()>(tx, "action_post", ()).await)
        .await
        .unwrap_err();
    assert!(
        refused.message().contains("deferred expense account")
            && refused.message().contains("No deferral account"),
        "{}",
        refused.message()
    );
}

fn year() -> (Option<Date>, Option<Date>) {
    (Some(d(2024, 1, 1)), Some(d(2024, 12, 31)))
}

/// Changes the lines of a draft document.
async fn enter(tx: &mut Transaction, document: &Records, vals: RawVals) {
    document
        .related(tx, "invoice_line_ids")
        .await
        .unwrap()
        .write(tx, vals)
        .await
        .unwrap();
}

/// Credits `document` in full on `date` and posts the credit note.
async fn credit(tx: &mut Transaction, b: &Books, document: &Records, date: Date) -> Records {
    let note = draft_credit(tx, b, document, date).await;
    post(tx, &note).await;
    note
}

/// The draft credit note for the whole of `document`, dated `date`.
async fn draft_credit(tx: &mut Transaction, b: &Books, document: &Records, date: Date) -> Records {
    let wizard = co_env(tx, b.company)
        .records("account.move.reversal")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_id", Cell::Id(document.ids()[0]))
                    .set_cell("date", Cell::Date(date)),
            ],
        )
        .await
        .unwrap();
    let Value::Json(action) = wizard
        .call::<_, Value>(tx, "reverse_moves", ())
        .await
        .unwrap()
    else {
        panic!("the credit note opens");
    };
    record(tx, b, "account.move", action["res_id"].as_i64().unwrap())
}

async fn cost_center(tx: &mut Transaction, b: &Books, plan: i64, name: &str) -> i64 {
    co_env(tx, b.company)
        .records("account.analytic.account")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(name.into()))
                    .set_cell("company_id", Cell::Id(b.company))
                    .set_cell("plan_id", Cell::Id(plan)),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

/// `(balance, cost center)` of the items of the posted `journal` on `account`, by balance.
async fn centers(tx: &mut Transaction, journal: i64, account: i64) -> Vec<(Decimal, Option<i64>)> {
    tx.query(
        "SELECT l.balance, COALESCE(l.analytic_account_id::int8, \
                (SELECT MIN(k::int8) FROM jsonb_object_keys( \
                    CASE WHEN jsonb_typeof(l.analytic_distribution) = 'object' \
                         THEN l.analytic_distribution END) k)) \
         FROM account_move_line l JOIN account_move m ON m.id = l.move_id \
         WHERE m.id = $1 AND m.state = 'posted' AND l.account_id = $2 ORDER BY l.balance",
        &[&journal, &account],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| (r.get(0), r.get(1)))
    .collect()
}

/// Posts the next period of `schedule` and returns its journal.
async fn post_next(tx: &mut Transaction, b: &Books, schedule: i64) -> i64 {
    record(tx, b, "account.recurring.entry", schedule)
        .call::<_, ()>(tx, "action_post_next_entry", ())
        .await
        .unwrap();
    tx.query(
        "SELECT last_move_id::int8 FROM account_recurring_entry WHERE id = $1",
        &[&schedule],
    )
    .await
    .unwrap()[0]
        .get(0)
}

/// The posted balance of `account` in every month that has items on it.
async fn by_month(tx: &mut Transaction, account: i64) -> Vec<Decimal> {
    tx.query(
        "SELECT SUM(l.balance) FROM account_move_line l JOIN account_move m ON m.id = l.move_id \
         WHERE m.state = 'posted' AND l.account_id = $1 \
         GROUP BY date_trunc('month', m.date) ORDER BY date_trunc('month', m.date)",
        &[&account],
    )
    .await
    .unwrap()
    .iter()
    .map(|r| r.get(0))
    .collect()
}

/// A bill that posts its cost centers to the ledger has the cost on the items of its dimensions,
/// not on its own line. It is deferred like any other bill, and its center goes along.
#[tokio::test]
async fn a_bill_that_posts_its_dimensions_is_deferred_with_its_cost_center() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Dimensioned bill").await;
    policy(&mut tx, &b, "automatic", "equal").await;
    record(&tx, &b, "res.company", b.company)
        .write(
            &mut tx,
            RawVals::new().set_cell("native_bill_dimensions", Cell::Bool(true)),
        )
        .await
        .unwrap();
    let plan_id = make_plan(&mut tx, "Cost Center").await;
    let outlet = cost_center(&mut tx, &b, plan_id, "Outlet").await;
    let warehouse = cost_center(&mut tx, &b, plan_id, "Warehouse").await;
    let (rent, month) = (dec("120000000"), dec("10000000"));

    let bill = document(
        &mut tx,
        &b,
        "in_invoice",
        d(2024, 1, 5),
        "120000000",
        year(),
    )
    .await;
    enter(
        &mut tx,
        &bill,
        RawVals::new().set_cell("analytic_account_id", Cell::Id(outlet)),
    )
    .await;
    post(&mut tx, &bill).await;
    let found = schedules(&mut tx, &bill).await;
    assert_eq!(found.len(), 1, "{found:?}");
    let entered = &found[0];
    assert_eq!(
        (entered.state.as_str(), entered.total, entered.periods),
        ("running", rent, 12)
    );
    let planned = plan(&mut tx, entered.id).await;
    assert!(planned.iter().all(|(_, amount)| *amount == month));
    let opening = entered.opening.unwrap();
    assert_eq!(
        centers(&mut tx, opening, b.expense).await,
        vec![(-rent, Some(outlet))]
    );
    assert_eq!(
        centers(&mut tx, opening, b.prepaid).await,
        vec![(rent, None)]
    );
    let january = post_next(&mut tx, &b, entered.id).await;
    assert_eq!(
        centers(&mut tx, january, b.expense).await,
        vec![(month, Some(outlet))]
    );
    // the analytic view follows: the bill, its deferral entry and January leave January's cost
    let analytic: Decimal = tx
        .query(
            "SELECT SUM(amount) FROM account_analytic_line WHERE account_id = $1",
            &[&outlet],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(analytic, -month);

    // the credit note of the bill offsets its schedule on the same center
    let note = credit(&mut tx, &b, &bill, d(2024, 2, 10)).await;
    let found = schedules(&mut tx, &note).await;
    assert_eq!(found.len(), 1, "{found:?}");
    let mirror = &found[0];
    assert_eq!(
        (mirror.debit, mirror.credit, mirror.total, mirror.periods),
        (b.prepaid, b.expense, rent, 12)
    );
    assert_eq!(
        centers(&mut tx, mirror.opening.unwrap(), b.expense).await,
        vec![(rent, Some(outlet))]
    );

    // a default rule gives the center when the bill has none
    co_env(&tx, b.company)
        .records("account.analytic.distribution.model")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Insurance".into()))
                    .set_cell("company_id", Cell::Id(b.company))
                    .set_cell("account_prefix", Cell::Str("611".into()))
                    .set_cell("analytic_account_id", Cell::Id(warehouse)),
            ],
        )
        .await
        .unwrap();
    let bill = document(
        &mut tx,
        &b,
        "in_invoice",
        d(2024, 1, 5),
        "120000000",
        year(),
    )
    .await;
    post(&mut tx, &bill).await;
    let ruled = &schedules(&mut tx, &bill).await[0];
    assert_eq!((ruled.state.as_str(), ruled.total), ("running", rent));
    assert_eq!(
        centers(&mut tx, ruled.opening.unwrap(), b.expense).await,
        vec![(-rent, Some(warehouse))]
    );

    // such a bill posts without the cost center feature too, and so do its running schedules
    tx.execute(
        "DELETE FROM res_groups_implied_rel \
         WHERE gid = (SELECT res_id FROM ir_model_data \
                      WHERE module = 'base' AND name = 'group_user') \
           AND hid = (SELECT res_id FROM ir_model_data \
                      WHERE module = 'account' AND name = 'group_cost_center_controlling')",
        &[],
    )
    .await
    .unwrap();
    let bill = document(
        &mut tx,
        &b,
        "in_invoice",
        d(2024, 1, 5),
        "120000000",
        year(),
    )
    .await;
    enter(
        &mut tx,
        &bill,
        RawVals::new().set_cell("analytic_account_id", Cell::Id(outlet)),
    )
    .await;
    post(&mut tx, &bill).await;
    let without = &schedules(&mut tx, &bill).await[0];
    for (schedule, center) in [(without.id, outlet), (ruled.id, warehouse)] {
        let january = post_next(&mut tx, &b, schedule).await;
        assert_eq!(
            centers(&mut tx, january, b.expense).await,
            vec![(month, Some(center))]
        );
    }
}

/// An 11% purchase tax whose tax goes to `account`, or stays with the cost of its line.
async fn purchase_tax(tx: &mut Transaction, b: &Books, country: i64, account: Option<i64>) -> i64 {
    let tax: i64 = tx
        .query(
            "WITH g AS (INSERT INTO account_tax_group (name, sequence, company_id) \
                        VALUES (jsonb_build_object('en_US', 'VAT'), 10, $1) RETURNING id) \
             INSERT INTO account_tax (name, type_tax_use, amount_type, active, company_id, \
                 root_company_id, sequence, amount, include_base_amount, is_base_affected, \
                 tax_group_id, country_id, repartition_serial, analytic) \
             SELECT jsonb_build_object('en_US', $3::text), 'purchase', 'percent', true, $1, $1, \
                    1, 11, false, true, g.id, $2, 0, false FROM g RETURNING id::int8",
            &[&b.company, &country, &format!("VAT 11% {account:?}")],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.execute(
        "INSERT INTO account_tax_repartition_line (factor_percent, repartition_type, \
             document_type, account_id, tax_id, company_id, sequence, use_in_tax_closing) \
         SELECT 100, part.kind, doc.kind, CASE WHEN part.kind = 'tax' THEN $3::int8 END, $1, $2, \
                part.seq, part.kind = 'tax' \
         FROM (VALUES ('base', 1), ('tax', 2)) part(kind, seq), \
              (VALUES ('invoice'), ('refund')) doc(kind)",
        &[&tax, &b.company, &account],
    )
    .await
    .unwrap();
    tax
}

fn taxed(tax: i64) -> RawVals {
    RawVals::new().set_commands("tax_ids", [Command::set([RecId::from_real(tax).unwrap()])])
}

/// VAT that is not creditable is part of the cost of the service, so it is spread with it.
#[tokio::test]
async fn a_tax_that_stays_a_cost_is_deferred_with_its_line() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Taxed bill").await;
    policy(&mut tx, &b, "automatic", "equal").await;
    let creditable = make_account(&mut tx, b.company, "VAT in", "131000", "asset_current").await;
    let country = tx
        .env()
        .records("res.country")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Testland".into()))
                    .set_cell("code", Cell::Str("TL".into())),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let cost_tax = purchase_tax(&mut tx, &b, country, None).await;

    let bill = document(
        &mut tx,
        &b,
        "in_invoice",
        d(2024, 1, 5),
        "120000000",
        year(),
    )
    .await;
    enter(&mut tx, &bill, taxed(cost_tax)).await;
    post(&mut tx, &bill).await;
    let s = &schedules(&mut tx, &bill).await[0];
    assert_eq!((s.total, s.periods), (dec("133200000"), 12));
    assert!(
        plan(&mut tx, s.id)
            .await
            .iter()
            .all(|(_, amount)| *amount == dec("11100000"))
    );
    post_next(&mut tx, &b, s.id).await;
    assert_eq!(by_month(&mut tx, b.expense).await, vec![dec("11100000")]);
    // the credit note takes back the same amount
    let note = credit(&mut tx, &b, &bill, d(2024, 1, 20)).await;
    let mirror = &schedules(&mut tx, &note).await[0];
    assert_eq!(
        (mirror.debit, mirror.credit, mirror.total),
        (b.prepaid, b.expense, dec("133200000"))
    );

    // a tax with its own account is not a cost
    let own = purchase_tax(&mut tx, &b, country, Some(creditable)).await;
    let bill = document(
        &mut tx,
        &b,
        "in_invoice",
        d(2024, 1, 5),
        "120000000",
        year(),
    )
    .await;
    enter(&mut tx, &bill, taxed(own)).await;
    post(&mut tx, &bill).await;
    assert_eq!(schedules(&mut tx, &bill).await[0].total, dec("120000000"));

    // two lines share one tax item, and one of them has a service period: only its share is
    // deferred, and the cost center of the line stays on the line's own amount
    let plan_id = make_plan(&mut tx, "Cost Center").await;
    let outlet = cost_center(&mut tx, &b, plan_id, "Outlet").await;
    let start = d(2024, 2, 1);
    let bill = document(
        &mut tx,
        &b,
        "in_invoice",
        start,
        "1000",
        (Some(start), Some(d(2024, 4, 30))),
    )
    .await;
    enter(
        &mut tx,
        &bill,
        taxed(cost_tax).set_cell("analytic_account_id", Cell::Id(outlet)),
    )
    .await;
    let repair = RawVals::new()
        .set_cell("name", Cell::Str("Repair".into()))
        .set_cell("account_id", Cell::Id(b.expense))
        .set_cell("quantity", Cell::Decimal(Decimal::ONE))
        .set_cell("price_unit", Cell::Decimal(dec("500")))
        .set_commands(
            "tax_ids",
            [Command::set([RecId::from_real(cost_tax).unwrap()])],
        );
    bill.write(
        &mut tx,
        RawVals::new().set_commands("invoice_line_ids", [Command::create(repair)]),
    )
    .await
    .unwrap();
    post(&mut tx, &bill).await;
    let shared: i64 = tx
        .query(
            "SELECT count(*) FROM account_move_line WHERE move_id = $1 AND display_type = 'tax' \
             AND balance = 165",
            &[&bill.ids()[0]],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert_eq!(shared, 1);
    let found = schedules(&mut tx, &bill).await;
    assert_eq!(found.len(), 1, "{found:?}");
    let s = &found[0];
    assert_eq!((s.total, s.periods), (dec("1110"), 3));
    assert_eq!(
        centers(&mut tx, s.opening.unwrap(), b.expense).await,
        vec![(dec("-1000"), Some(outlet)), (dec("-110"), None)]
    );
    // the shares are rounded on the running total, so the last period leaves nothing behind
    let mut recognized = Vec::new();
    for _ in 0..3 {
        let journal = post_next(&mut tx, &b, s.id).await;
        recognized.extend(centers(&mut tx, journal, b.expense).await);
    }
    assert_eq!(
        recognized,
        vec![
            (dec("36.67"), None),
            (dec("333.33"), Some(outlet)),
            (dec("36.66"), None),
            (dec("333.34"), Some(outlet)),
            (dec("36.67"), None),
            (dec("333.33"), Some(outlet)),
        ]
    );
}

/// The credit note follows the schedule of its invoice, not what the company defers by now.
#[tokio::test]
async fn a_credit_note_offsets_a_running_deferral_after_the_policy_changed() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Policy changed").await;
    policy(&mut tx, &b, "automatic", "equal").await;
    let invoice = document(&mut tx, &b, "out_invoice", d(2024, 1, 1), "1200", year()).await;
    post(&mut tx, &invoice).await;
    let original = schedules(&mut tx, &invoice).await[0].id;
    let elsewhere = make_account(&mut tx, b.company, "Other", "215900", "liability_current").await;
    record(&tx, &b, "res.company", b.company)
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("deferral_from_lines", Cell::Bool(false))
                .set_cell("deferral_start", Cell::Str("draft".into()))
                .set_cell("deferral_method", Cell::Str("daily".into()))
                .set_cell("revenue_accrual_account_id", Cell::Id(elsewhere)),
        )
        .await
        .unwrap();

    let note = credit(&mut tx, &b, &invoice, d(2024, 3, 1)).await;
    let found = schedules(&mut tx, &note).await;
    assert_eq!(found.len(), 1, "{found:?}");
    let mirror = &found[0];
    assert_eq!(
        (
            mirror.state.as_str(),
            mirror.method.as_str(),
            mirror.debit,
            mirror.credit,
            mirror.total,
            mirror.periods
        ),
        ("running", "equal", b.income, b.unearned, dec("1200"), 12)
    );
    for _ in 0..12 {
        post_next(&mut tx, &b, original).await;
        post_next(&mut tx, &b, mirror.id).await;
    }
    // March takes back January and February; nothing is earned after it
    let mut expected = vec![dec("-100"), dec("-100"), dec("200")];
    expected.resize(12, Decimal::ZERO);
    assert_eq!(by_month(&mut tx, b.income).await, expected);
    let left: Decimal = by_month(&mut tx, b.unearned).await.into_iter().sum();
    assert_eq!(left, Decimal::ZERO);

    // an invoice posted now is not deferred, and neither is its credit note once the policy is
    // back: March earned all of it, so April takes all of it back
    let plain = document(&mut tx, &b, "out_invoice", d(2024, 3, 1), "1200", year()).await;
    post(&mut tx, &plain).await;
    assert!(schedules(&mut tx, &plain).await.is_empty());
    policy(&mut tx, &b, "automatic", "equal").await;
    let note = credit(&mut tx, &b, &plain, d(2024, 4, 10)).await;
    assert!(schedules(&mut tx, &note).await.is_empty());
    expected[2] -= dec("1200");
    expected[3] += dec("1200");
    assert_eq!(by_month(&mut tx, b.income).await, expected);
}

/// The accountant may change the terms of a draft schedule before it starts. The credit note
/// offsets the schedule as it runs, not as the service period would have planned it.
#[tokio::test]
async fn a_credit_note_takes_the_terms_of_the_schedule_it_offsets() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Edited terms").await;
    policy(&mut tx, &b, "draft", "equal").await;
    let invoice = document(&mut tx, &b, "out_invoice", d(2024, 1, 1), "1200", year()).await;
    post(&mut tx, &invoice).await;
    let original = schedules(&mut tx, &invoice).await[0].id;
    let schedule = record(&tx, &b, "account.recurring.entry", original);
    schedule
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("start_date", Cell::Date(d(2024, 2, 1)))
                .set_cell("total_periods", Cell::Int(3))
                .set_cell("period_months", Cell::Int(2))
                .set_cell("total_amount", Cell::Decimal(dec("600"))),
        )
        .await
        .unwrap();
    schedule
        .call::<_, ()>(&mut tx, "action_start", ())
        .await
        .unwrap();
    let note = credit(&mut tx, &b, &invoice, d(2024, 3, 10)).await;
    let mirror = &schedules(&mut tx, &note).await[0];
    assert_eq!(
        (mirror.state.as_str(), mirror.total, mirror.periods),
        ("running", dec("600"), 3)
    );
    assert_eq!(
        plan(&mut tx, mirror.id).await,
        vec![
            (d(2024, 3, 10), dec("200")),
            (d(2024, 4, 1), dec("200")),
            (d(2024, 6, 1), dec("200")),
        ]
    );
    for _ in 0..3 {
        post_next(&mut tx, &b, original).await;
        post_next(&mut tx, &b, mirror.id).await;
    }
    // January keeps the 600 that is not deferred, February earns 200, March takes both back
    assert_eq!(
        by_month(&mut tx, b.income).await,
        vec![
            dec("-600"),
            dec("-200"),
            dec("800"),
            Decimal::ZERO,
            Decimal::ZERO
        ]
    );

    // while the original waits as a draft its credit note waits too, whatever the policy is now
    let waiting = document(&mut tx, &b, "out_invoice", d(2024, 1, 1), "1200", year()).await;
    post(&mut tx, &waiting).await;
    policy(&mut tx, &b, "automatic", "equal").await;
    let note = credit(&mut tx, &b, &waiting, d(2024, 3, 10)).await;
    let drafts = [
        &schedules(&mut tx, &waiting).await[0],
        &schedules(&mut tx, &note).await[0],
    ]
    .map(|s| (s.state.clone(), s.opening));
    assert_eq!(
        drafts,
        [("draft".to_owned(), None), ("draft".to_owned(), None)]
    );

    // a credit for the second half of the year has a service period of its own
    let cancelled = document(&mut tx, &b, "out_invoice", d(2024, 1, 1), "1200", year()).await;
    post(&mut tx, &cancelled).await;
    let note = draft_credit(&mut tx, &b, &cancelled, d(2024, 3, 10)).await;
    enter(
        &mut tx,
        &note,
        RawVals::new()
            .set_cell("price_unit", Cell::Decimal(dec("600")))
            .set_cell("service_start_date", Cell::Date(d(2024, 7, 1))),
    )
    .await;
    post(&mut tx, &note).await;
    let half = &schedules(&mut tx, &note).await[0];
    assert_eq!((half.state.as_str(), half.total), ("running", dec("600")));
    let planned = plan(&mut tx, half.id).await;
    assert_eq!(
        (planned.len(), planned[0]),
        (6, (d(2024, 7, 1), dec("100")))
    );
}

/// Stopping the schedule of an invoice recognizes the rest at once, so a later credit note has
/// nothing to defer.
#[tokio::test]
async fn a_stopped_deferral_recognizes_the_rest_and_its_credit_note_at_once() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Stopped deferral").await;
    policy(&mut tx, &b, "automatic", "equal").await;
    let service = (Some(d(2024, 1, 1)), Some(d(2033, 12, 31)));
    let invoice = document(&mut tx, &b, "out_invoice", d(2024, 1, 1), "1200", service).await;
    post(&mut tx, &invoice).await;
    let id = schedules(&mut tx, &invoice).await[0].id;
    let schedule = record(&tx, &b, "account.recurring.entry", id);
    schedule
        .call::<_, ()>(&mut tx, "action_stop", ())
        .await
        .unwrap();
    let rest = plan(&mut tx, id).await;
    assert_eq!(rest.len(), 1, "{rest:?}");
    let (today, amount) = rest[0];
    assert!(today > d(2024, 1, 1));
    assert_eq!(amount, dec("1200"));
    post_next(&mut tx, &b, id).await;
    assert_eq!(schedules(&mut tx, &invoice).await[0].state, "done");
    let left: Decimal = by_month(&mut tx, b.unearned).await.into_iter().sum();
    assert_eq!(left, Decimal::ZERO);

    let note = credit(&mut tx, &b, &invoice, today).await;
    assert!(schedules(&mut tx, &note).await.is_empty());
    let earned: Decimal = by_month(&mut tx, b.income).await.into_iter().sum();
    assert_eq!(earned, Decimal::ZERO);
}
