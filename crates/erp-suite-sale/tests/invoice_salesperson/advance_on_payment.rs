// SPDX-License-Identifier: MIT OR Apache-2.0
//! Advances that take effect when they are paid: a payment request books nothing, and its payment
//! makes the invoice, at the rate and in the tax month of that day.

use super::advance_rates::{
    Trade, balance, credit, day, dec, holder, invoice, order, post, realised, settlement,
    taxed_order, trade, traded, vat,
};
use super::advance_use::{bank, deducting, without};
use erp_fields::Date;

use super::*;

type Day = (i32, u32, u32);

/// Spot 16,500 from 1 February, tax rate 16,200 from 5 February.
const PAID: Day = (2024, 2, 5);
const DUE: Day = (2024, 2, 20);
/// Spot 16,300.
const MARCH: Day = (2024, 3, 5);

async fn switch(tx: &mut Transaction, t: &Trade, way: &str) {
    env_of(tx, t.f.company)
        .records("res.company")
        .unwrap()
        .browse([t.f.company])
        .unwrap()
        .write(
            tx,
            RawVals::new().set_cell("advance_recognition", text(way)),
        )
        .await
        .unwrap();
}

/// The rates of a tax that follows the tax authority: 15,800 from 8 January, 16,200 from
/// 5 February and 16,100 from 4 March.
async fn tax_rates(tx: &mut Transaction, t: &Trade, tax: i64) {
    tx.execute(
        "UPDATE account_tax SET exchange_rate = 'tax' WHERE id = $1",
        &[&tax],
    )
    .await
    .unwrap();
    tx.invalidate_model("account.tax", None).await.unwrap();
    let kind = xmlid(tx, "base", "rate_type_tax").await;
    for (date, rate) in [
        ((2024, 1, 8), "15800"),
        ((2024, 2, 5), "16200"),
        ((2024, 3, 4), "16100"),
    ] {
        tx.execute(
            "INSERT INTO res_currency_rate (name, currency_id, company_id, rate, rate_type_id) \
             SELECT $1, v.id, c.id, v.rate, $4 FROM res_company c \
             JOIN product_pricelist p ON p.id = $3 \
             CROSS JOIN LATERAL (VALUES (c.currency_id, $5::numeric), (p.currency_id, 1)) v(id, rate) \
             WHERE c.id = $2",
            &[&day(date), &t.f.company, &t.pricelist, &kind, &dec(rate)],
        )
        .await
        .unwrap();
    }
}

/// The payment request of the wizard.
async fn request(
    tx: &mut Transaction,
    t: &Trade,
    order: &Records,
    gross: &str,
) -> erp_fields::Result<Records> {
    let env = env_of(tx, t.f.company);
    let wizard = env
        .records("sale.advance.payment.inv")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("sale_order_id", Cell::Id(order.ids()[0]))
                    .set_cell("advance_payment_method", text("fixed"))
                    .set_cell("due_date", Cell::Date(day(DUE)))
                    // it has no effect on a request
                    .set_cell("confirm_excess", Cell::Bool(true))
                    .set_cell("fixed_amount", Cell::Decimal(dec(gross))),
            ],
        )
        .await?;
    let action: Value = tx
        .savepoint(async |tx| wizard.call(tx, "action_create_invoices", ()).await)
        .await?;
    Ok(opened(&env, action, "account.payment.request"))
}

/// A dialog as the web client calls it: with the defaults it was opened with.
fn as_client(wizard: &Records, field: &str, record: &Records) -> Records {
    let field = format!("default_{field}");
    wizard.with_context([
        (field.as_str(), Value::Int(record.ids()[0])),
        ("default_date", Value::Date(day(MARCH))),
        ("default_payment_date", Value::Date(day(MARCH))),
    ])
}

/// The draft invoice for a payment of everything that is left, on `paid`.
async fn prepare(
    tx: &mut Transaction,
    t: &Trade,
    request: &Records,
    bank: i64,
    paid: Day,
) -> erp_fields::Result<Records> {
    let vals = RawVals::new()
        .set_cell("payment_date", Cell::Date(day(paid)))
        .set_cell("journal_id", Cell::Id(bank));
    prepare_with(tx, t, request, vals).await
}

async fn prepare_with(
    tx: &mut Transaction,
    t: &Trade,
    request: &Records,
    vals: RawVals,
) -> erp_fields::Result<Records> {
    let env = env_of(tx, t.f.company);
    let mut vals = vals.set_cell("request_id", Cell::Id(request.ids()[0]));
    if vals.get("payment_date").is_none() {
        // booked money has its own day
        vals.insert("payment_date".into(), Cell::Date(day((2024, 6, 1))));
    }
    let wizard = tx
        .savepoint(async |tx| {
            env.records("account.payment.request.prepare")?
                .create(tx, vec![vals])
                .await
        })
        .await?;
    let action: Value = tx
        .savepoint(async |tx| {
            as_client(&wizard, "request_id", request)
                .call(tx, "action_prepare", ())
                .await
        })
        .await?;
    // the form of invoices, not the one of a plain journal entry
    let form = xmlid(tx, "account", "view_invoice_form").await;
    let Value::Json(window) = &action else {
        panic!("not a window: {action:?}");
    };
    assert_eq!(
        window["views"],
        erp_sdk::serde_json::json!([[form, "form"]])
    );
    Ok(opened(&env, action, "account.move"))
}

async fn confirm(tx: &mut Transaction, draft: &Records) -> erp_fields::Result<()> {
    let draft = draft.clone();
    tx.savepoint(async |tx| draft.call::<(), ()>(tx, "action_post", ()).await)
        .await
}

/// A request over `gross` that is paid on `paid`.
async fn paid(
    tx: &mut Transaction,
    t: &Trade,
    order: &Records,
    bank: i64,
    gross: &str,
    date: Day,
) -> (Records, Records) {
    let request = request(tx, t, order, gross).await.unwrap();
    let draft = prepare(tx, t, &request, bank, date).await.unwrap();
    confirm(tx, &draft).await.unwrap();
    (request, draft)
}

async fn undo(
    tx: &mut Transaction,
    t: &Trade,
    advance: &Records,
    date: Day,
) -> erp_fields::Result<Records> {
    let env = env_of(tx, t.f.company);
    let wizard = env
        .records("account.payment.request.undo")?
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_id", Cell::Id(advance.ids()[0]))
                    .set_cell("date", Cell::Date(day(date)))
                    .set_cell("reason", text("Wrong order")),
            ],
        )
        .await?;
    let action: Value = tx
        .savepoint(async |tx| {
            as_client(&wizard, "move_id", advance)
                .call(tx, "action_undo", ())
                .await
        })
        .await?;
    Ok(opened(&env, action, "account.move"))
}

async fn amount(tx: &mut Transaction, record: &Records, field: &str) -> Decimal {
    match record.cell(tx, field).await.unwrap() {
        Cell::Decimal(value) => value.normalize(),
        other => panic!("{field} is {other:?}"),
    }
}

async fn status(tx: &mut Transaction, record: &Records) -> String {
    match record.cell(tx, "state").await.unwrap() {
        Cell::Str(value) => value.to_string(),
        other => panic!("the status is {other:?}"),
    }
}

async fn posted(tx: &mut Transaction) -> i64 {
    tx.query(
        "SELECT count(*)::int8 FROM account_move WHERE state = 'posted'",
        &[],
    )
    .await
    .unwrap()[0]
        .get(0)
}

fn refused<T>(result: erp_fields::Result<T>, part: &str) {
    match result {
        Ok(_) => panic!("accepted, although: {part}"),
        Err(error) => assert!(error.to_string().contains(part), "{error}"),
    }
}

/// The table of the RFC, without the payment on another day than the document.
#[test]
fn an_advance_takes_the_rates_of_its_payment() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let (tax, owed) = vat(tx, t).await;
        tax_rates(tx, t, tax).await;
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let order = taxed_order(tx, t, true, &["100"], &[tax]).await;
        let before = posted(tx).await;
        let request = request(tx, t, &order, "33").await.unwrap();
        assert_eq!(posted(tx).await, before);
        assert_eq!(amount(tx, &request, "amount_total").await, dec("33"));
        assert_eq!(amount(tx, &request, "amount_untaxed").await, dec("30"));
        assert_eq!(amount(tx, &order, "advance_requested").await, dec("33"));
        assert_eq!(amount(tx, &order, "advance_invoiced").await, Decimal::ZERO);

        let draft = prepare(tx, t, &request, bank, PAID).await.unwrap();
        assert_eq!(amount(tx, &request, "amount_prepared").await, dec("33"));
        assert_eq!(amount(tx, &request, "amount_left").await, Decimal::ZERO);
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        confirm(tx, &draft).await.unwrap();

        // 30 at 16,500, tax of 3 at 16,200, and the difference of the tax only
        assert_eq!(balance(tx, account).await, dec("-495000"));
        assert_eq!(balance(tx, owed).await, dec("-48600"));
        assert_eq!(realised(tx, t).await, dec("-900"));
        assert_eq!(settlement(tx, &draft).await, dec("544500"));
        assert_eq!(amount(tx, &draft, "amount_residual").await, Decimal::ZERO);
        assert_eq!(status(tx, &request).await, "done");
        assert_eq!(amount(tx, &request, "amount_booked").await, dec("33"));
        assert_eq!(amount(tx, &order, "advance_paid").await, dec("33"));

        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &last, MARCH).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        // 30 at 16,500 and 70 at 16,300
        assert_eq!(balance(tx, t.revenue).await, dec("-1636000"));
    });
}

/// The month is what matters in the currency of the company, and an ordinary company keeps the way
/// it had.
#[test]
fn an_advance_in_company_currency_waits_for_its_payment() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let (tax, owed) = vat(tx, t).await;
        let bank = bank(tx, t.f.company).await;
        let order = taxed_order(tx, t, false, &["100"], &[tax]).await;
        let old = invoice(tx, t, &order, "fixed", "11").await.unwrap();
        assert_eq!(
            old.cell(tx, "payment_request_id").await.unwrap(),
            Cell::Null
        );

        switch(tx, t, "payment").await;
        let request = request(tx, t, &order, "33").await.unwrap();
        // the advance from before the change still goes its own way
        post(tx, &old, (2024, 1, 10)).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-10"));
        let draft = prepare(tx, t, &request, bank, PAID).await.unwrap();
        assert_eq!(balance(tx, owed).await, dec("-1"));
        // and a request keeps its rules when the company goes back
        switch(tx, t, "document").await;
        confirm(tx, &draft).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-40"));
        assert_eq!(balance(tx, owed).await, dec("-4"));
        assert_eq!(draft.cell(tx, "date").await.unwrap(), Cell::Date(day(PAID)));
        assert_eq!(amount(tx, &draft, "amount_residual").await, Decimal::ZERO);
    });
}

/// Nobody can post the draft without its payment, or book one of both.
#[test]
fn a_draft_is_booked_with_its_payment_or_not_at_all() {
    traded(async |tx, t| {
        let (tax, _) = vat(tx, t).await;
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let order = taxed_order(tx, t, true, &["100"], &[tax]).await;
        let request = request(tx, t, &order, "33").await.unwrap();
        let draft = prepare(tx, t, &request, bank, PAID).await.unwrap();
        refused(
            tx.savepoint(async |tx| erp_addon_account::moves::post_moves(tx, &draft).await)
                .await,
            "Confirm it on its own",
        );
        // another day needs another preparation
        draft
            .write(
                tx,
                RawVals::new().set_cell("invoice_date", Cell::Date(day(MARCH))),
            )
            .await
            .unwrap();
        refused(confirm(tx, &draft).await, "prepare the payment again");
        draft
            .write(
                tx,
                RawVals::new().set_cell("invoice_date", Cell::Date(day(PAID))),
            )
            .await
            .unwrap();
        // the payment cannot be booked: the document is not either
        let before = posted(tx).await;
        tx.execute(
            "UPDATE account_payment_method_line SET payment_account_id = NULL WHERE journal_id = $1",
            &[&bank],
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE res_company SET transfer_account_id = NULL WHERE id = $1",
            &[&t.f.company],
        )
        .await
        .unwrap();
        refused(confirm(tx, &draft).await, "No outstanding account");
        assert_eq!(posted(tx).await, before);
        assert_eq!(status(tx, &draft).await, "draft");
        // cancelled, the draft gives its amount back
        draft.call::<(), ()>(tx, "button_cancel", ()).await.unwrap();
        assert_eq!(amount(tx, &request, "amount_left").await, dec("33"));
        assert_eq!(status(tx, &request).await, "open");
        request
            .call::<(), ()>(tx, "action_cancel_rest", ())
            .await
            .unwrap();
        assert_eq!(status(tx, &request).await, "cancel");
        assert_eq!(amount(tx, &order, "advance_requested").await, Decimal::ZERO);
        refused(
            prepare(tx, t, &request, bank, PAID).await,
            "Nothing is left",
        );
    });
}

/// Requests and advances together never exceed the goods that are still to bill.
#[test]
fn a_request_leaves_room_for_its_deduction() {
    traded(async |tx, t| {
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let order = order(tx, t, true, &["70", "30"]).await;
        refused(request(tx, t, &order, "101").await, "exceed the order");
        let request_60 = request(tx, t, &order, "60").await.unwrap();
        refused(request(tx, t, &order, "41").await, "exceed the order");

        // billing everything would leave a request that nothing can use, billing 30 does not
        let all = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        refused(post(tx, &all, PAID).await, "are left to bill");
        without(tx, &all, "70").await;
        post(tx, &all, PAID).await.unwrap();
        assert_eq!(amount(tx, &all, "amount_total").await, dec("30"));
        request_60
            .call::<(), ()>(tx, "action_cancel_rest", ())
            .await
            .unwrap();
        let (_, advance) = paid(tx, t, &order, bank, "30", PAID).await;
        assert_eq!(amount(tx, &advance, "amount_total").await, dec("30"));
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &last, MARCH).await.unwrap();
        assert_eq!(amount(tx, &order, "advance_open").await, Decimal::ZERO);
    });
}

/// A credit note takes the advance back at its original values and leaves the money open. The match
/// of the payment stays, and nobody can remove it another way.
#[test]
fn an_undo_leaves_the_money_with_the_partner() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let (tax, owed) = vat(tx, t).await;
        tax_rates(tx, t, tax).await;
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let order = taxed_order(tx, t, true, &["100"], &[tax]).await;
        let (request, advance) = paid(tx, t, &order, bank, "33", PAID).await;
        let matches = tx
            .query(
                "SELECT p.id::int8 FROM account_partial_reconcile p \
                 JOIN account_move_line l ON l.id IN (p.debit_move_id, p.credit_move_id) \
                 WHERE l.move_id = $1",
                &[&advance.ids()[0]],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get::<_, i64>(0))
            .collect::<Vec<_>>();
        assert_eq!(matches.len(), 1);
        let partials = env_of(tx, t.f.company)
            .records("account.partial.reconcile")
            .unwrap()
            .browse(matches.clone())
            .unwrap();
        refused(
            tx.savepoint(async |tx| {
                erp_addon_account::reconcile::unreconcile_partials(tx, &partials).await
            })
            .await,
            "Use Undo Payment",
        );

        let note = undo(tx, t, &advance, MARCH).await.unwrap();
        assert_eq!(status(tx, &note).await, "posted");
        assert_eq!(note.cell(tx, "date").await.unwrap(), Cell::Date(day(MARCH)));
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(balance(tx, owed).await, Decimal::ZERO);
        assert_eq!(realised(tx, t).await, Decimal::ZERO);
        // the receipt of 33 at 16,500 is owed to the customer
        assert_eq!(settlement(tx, &note).await, dec("-544500"));
        assert_eq!(amount(tx, &note, "amount_residual").await, dec("33"));
        assert_eq!(status(tx, &request).await, "open");
        assert_eq!(amount(tx, &request, "amount_left").await, dec("33"));
        // its tax goes back in the month of the undo
        let months = tx
            .query(
                "SELECT tax_date, sum(tax_amount) FROM account_move_tax_amount \
                 WHERE move_id = ANY($1) GROUP BY 1 ORDER BY 1",
                &[&vec![advance.ids()[0], note.ids()[0]]],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| (row.get::<_, Date>(0), row.get::<_, Decimal>(1).normalize()))
            .collect::<Vec<_>>();
        assert_eq!(
            months,
            [(day(PAID), dec("48600")), (day(MARCH), dec("-48600"))]
        );
        refused(undo(tx, t, &advance, MARCH).await, "already deducted");
        refused(undo(tx, t, &note, MARCH).await, "Only a confirmed advance");
    });
}

/// A used or refunded advance cannot be undone, and neither can one on a closed tax return.
#[test]
fn an_undo_needs_the_whole_advance_and_an_open_tax_month() {
    traded(async |tx, t| {
        let (tax, _) = vat(tx, t).await;
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let order_1 = taxed_order(tx, t, true, &["100"], &[tax]).await;
        let (_, used) = paid(tx, t, &order_1, bank, "33", PAID).await;
        let last = invoice(tx, t, &order_1, "delivered", "0").await.unwrap();
        refused(undo(tx, t, &used, MARCH).await, "already deducted");
        post(tx, &last, MARCH).await.unwrap();
        refused(undo(tx, t, &used, MARCH).await, "already deducted");

        let order_2 = taxed_order(tx, t, true, &["100"], &[tax]).await;
        let (_, refunded) = paid(tx, t, &order_2, bank, "33", PAID).await;
        credit(tx, t, &refunded, MARCH).await;
        refused(undo(tx, t, &refunded, MARCH).await, "already deducted");

        let order_3 = taxed_order(tx, t, true, &["100"], &[tax]).await;
        let (_, closed) = paid(tx, t, &order_3, bank, "33", PAID).await;
        env_of(tx, t.f.company)
            .records("res.company")
            .unwrap()
            .browse([t.f.company])
            .unwrap()
            .write(
                tx,
                RawVals::new().set_cell("tax_lock_date", Cell::Date(day((2024, 2, 29)))),
            )
            .await
            .unwrap();
        refused(
            undo(tx, t, &closed, MARCH).await,
            "tax return that is closed",
        );
        // a payment of that month cannot become an advance either
        let order_4 = taxed_order(tx, t, true, &["100"], &[tax]).await;
        let request = request(tx, t, &order_4, "33").await.unwrap();
        let draft = prepare(tx, t, &request, bank, PAID).await.unwrap();
        refused(confirm(tx, &draft).await, "locked for tax");
    });
}

/// A claim without a condition is an advance on its due date, and a later payment settles it.
#[test]
fn an_unconditional_claim_is_an_advance_on_its_due_date() {
    traded(async |tx, t| {
        const LATE: Day = (2024, 3, 10);
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let (tax, _) = vat(tx, t).await;
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let order_1 = order(tx, t, true, &["100"]).await;
        let request_1 = request(tx, t, &order_1, "30").await.unwrap();
        refused(
            prepare(tx, t, &request_1, bank, LATE).await,
            "whether the claim had no condition",
        );
        let judge = |claim: &str| {
            RawVals::new()
                .set_cell("claim", text(claim))
                .set_cell("claim_reason", text("Contract, article 7"))
        };
        request_1.write(tx, judge("unconditional")).await.unwrap();
        refused(
            prepare(tx, t, &request_1, bank, LATE).await,
            "Post the claim of that day first",
        );
        let action: Value = request_1.call(tx, "action_post_claim", ()).await.unwrap();
        let claim = opened(&env_of(tx, t.f.company), action, "account.move");
        assert_eq!(claim.cell(tx, "date").await.unwrap(), Cell::Date(day(DUE)));
        assert_eq!(balance(tx, account).await, dec("-495000"));
        assert_eq!(amount(tx, &claim, "amount_residual").await, dec("30"));
        assert_eq!(status(tx, &request_1).await, "done");
        // it can be deducted before it is paid
        let last = invoice(tx, t, &order_1, "delivered", "0").await.unwrap();
        post(tx, &last, LATE).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(balance(tx, t.revenue).await, dec("-1636000"));
        assert_eq!(amount(tx, &last, "amount_residual").await, dec("70"));

        let order_2 = order(tx, t, true, &["100"]).await;
        let request_2 = request(tx, t, &order_2, "30").await.unwrap();
        request_2.write(tx, judge("conditional")).await.unwrap();
        refused(
            request_2
                .call::<_, Value>(tx, "action_post_claim", ())
                .await,
            "Mark the claim",
        );
        let late = prepare(tx, t, &request_2, bank, LATE).await.unwrap();
        confirm(tx, &late).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-489000"));
        // what is booked fits the judgement, so neither of them can change alone
        for (request, claim) in [(&request_1, "conditional"), (&request_2, "unconditional")] {
            refused(
                tx.savepoint(async |tx| request.write(tx, judge(claim)).await)
                    .await,
                "Undo it first",
            );
        }
        // nor can the judgement go, or the due date move past the payment to do without it
        for vals in [
            RawVals::new().set_cell("claim", Cell::Null),
            RawVals::new().set_cell("due_date", Cell::Date(day((2024, 3, 11)))),
        ] {
            refused(
                tx.savepoint(async |tx| request_2.write(tx, vals).await)
                    .await,
                "Undo it first",
            );
        }
        // a value that does not change is not refused, also among requests that do change
        let order_4 = order(tx, t, true, &["100"]).await;
        let request_4 = request(tx, t, &order_4, "30").await.unwrap();
        let earlier = RawVals::new().set_cell("due_date", Cell::Date(day((2024, 2, 19))));
        request_4.write(tx, earlier).await.unwrap();
        request_2
            .browse([request_2.ids()[0], request_4.ids()[0]])
            .unwrap()
            .write(
                tx,
                RawVals::new().set_cell("due_date", Cell::Date(day(DUE))),
            )
            .await
            .unwrap();
        // a payment in time has no judgement, and the due date cannot move before it
        let (in_time, _) = {
            let order = order(tx, t, true, &["100"]).await;
            paid(tx, t, &order, bank, "30", PAID).await
        };
        refused(
            tx.savepoint(async |tx| {
                in_time
                    .write(
                        tx,
                        RawVals::new().set_cell("due_date", Cell::Date(day((2024, 2, 1)))),
                    )
                    .await
            })
            .await,
            "Undo it first",
        );
        assert_eq!(balance(tx, account).await, dec("-984000"));
        undo(tx, t, &late, LATE).await.unwrap();
        assert_eq!(
            late.cell(tx, "request_undone").await.unwrap(),
            Cell::Bool(true)
        );
        request_2.write(tx, judge("unconditional")).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-495000"));

        let order_3 = taxed_order(tx, t, true, &["100"], &[tax]).await;
        let request_3 = request(tx, t, &order_3, "33").await.unwrap();
        request_3.write(tx, judge("unconditional")).await.unwrap();
        refused(
            request_3
                .call::<_, Value>(tx, "action_post_claim", ())
                .await,
            "the day of its taxes is not settled",
        );
    });
}

/// The books of the month of the payment are closed, but not for tax: the entries move, and their
/// amounts stay those of the payment day.
#[test]
fn a_closed_month_moves_the_entries_and_not_the_rate() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let order = order(tx, t, true, &["100"]).await;
        let request = request(tx, t, &order, "30").await.unwrap();
        let draft = prepare(tx, t, &request, bank, PAID).await.unwrap();
        let company = env_of(tx, t.f.company)
            .records("res.company")
            .unwrap()
            .browse([t.f.company])
            .unwrap();
        company
            .write(
                tx,
                RawVals::new().set_cell("fiscalyear_lock_date", Cell::Date(day((2024, 2, 29)))),
            )
            .await
            .unwrap();
        confirm(tx, &draft).await.unwrap();
        let Cell::Date(moved) = draft.cell(tx, "date").await.unwrap() else {
            panic!("no accounting date");
        };
        assert!(moved > day((2024, 2, 29)), "{moved}");
        assert_eq!(balance(tx, account).await, dec("-495000"));
        assert_eq!(realised(tx, t).await, Decimal::ZERO);
        assert_eq!(amount(tx, &draft, "amount_residual").await, Decimal::ZERO);
    });
}

/// The table of rule 7: each payment has a document of its own, at its own rate.
#[test]
fn each_part_payment_is_an_advance_of_its_own() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let order = order(tx, t, true, &["100"]).await;
        let request = request(tx, t, &order, "30").await.unwrap();
        let part = |amount: &str, date: Day| {
            RawVals::new()
                .set_cell("payment_date", Cell::Date(day(date)))
                .set_cell("journal_id", Cell::Id(bank))
                .set_cell("amount", Cell::Decimal(dec(amount)))
        };
        refused(
            prepare_with(tx, t, &request, part("30.01", PAID)).await,
            "not more than what is left",
        );
        let first = prepare_with(tx, t, &request, part("20", PAID))
            .await
            .unwrap();
        confirm(tx, &first).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-330000"));
        assert_eq!(amount(tx, &request, "amount_left").await, dec("10"));
        assert_eq!(status(tx, &request).await, "open");
        // the second part comes after the due date, when the customer could still cancel
        request
            .write(tx, RawVals::new().set_cell("claim", text("conditional")))
            .await
            .unwrap();
        let second = prepare_with(tx, t, &request, part("10", MARCH))
            .await
            .unwrap();
        confirm(tx, &second).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-493000"));
        assert_eq!(status(tx, &request).await, "done");
        assert_eq!(realised(tx, t).await, Decimal::ZERO);

        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        post(tx, &last, MARCH).await.unwrap();
        assert_eq!(balance(tx, account).await, Decimal::ZERO);
        assert_eq!(balance(tx, t.revenue).await, dec("-1634000"));
    });
}

/// Whatever part is paid first, the last document takes the rest of the tax and of the base.
#[test]
fn part_payments_leave_no_cent_of_tax() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let (tax, owed) = vat(tx, t).await;
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let order = taxed_order(tx, t, false, &["100"], &[tax]).await;
        let request = request(tx, t, &order, "33").await.unwrap();
        let vals = RawVals::new()
            .set_cell("payment_date", Cell::Date(day(PAID)))
            .set_cell("journal_id", Cell::Id(bank))
            .set_cell("amount", Cell::Decimal(dec("10.03")));
        let first = prepare_with(tx, t, &request, vals).await.unwrap();
        confirm(tx, &first).await.unwrap();
        let second = prepare(tx, t, &request, bank, DUE).await.unwrap();
        confirm(tx, &second).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-30"));
        assert_eq!(balance(tx, owed).await, dec("-3"));
        assert_eq!(status(tx, &request).await, "done");
    });
}

/// A cancelled draft can leave an amount whose tax no single document has: 9.99 with 9.09 before tax.
/// Taking it at once is refused, and paying it in two parts adds up to what was asked for.
#[test]
fn a_rest_that_no_document_has_is_paid_in_two_parts() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let (tax, owed) = vat(tx, t).await;
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let order = taxed_order(tx, t, true, &["100"], &[tax]).await;
        let request = request(tx, t, &order, "10.05").await.unwrap();
        assert_eq!(amount(tx, &request, "amount_untaxed").await, dec("9.14"));
        let part = |amount: &str| {
            RawVals::new()
                .set_cell("payment_date", Cell::Date(day(PAID)))
                .set_cell("journal_id", Cell::Id(bank))
                .set_cell("amount", Cell::Decimal(dec(amount)))
        };
        let dropped = prepare_with(tx, t, &request, part("0.01")).await.unwrap();
        let first = prepare_with(tx, t, &request, part("0.06")).await.unwrap();
        confirm(tx, &first).await.unwrap();
        dropped
            .call::<(), ()>(tx, "button_cancel", ())
            .await
            .unwrap();
        refused(
            prepare(tx, t, &request, bank, PAID).await,
            "cannot be used later",
        );
        let second = prepare_with(tx, t, &request, part("0.01")).await.unwrap();
        confirm(tx, &second).await.unwrap();
        let last = prepare(tx, t, &request, bank, PAID).await.unwrap();
        confirm(tx, &last).await.unwrap();
        assert_eq!(status(tx, &request).await, "done");
        tx.flush().await.unwrap();
        for (account, total) in [(account, "-9.14"), (owed, "-0.91")] {
            let sum: Decimal = tx
                .query(
                    "SELECT SUM(amount_currency) FROM account_move_line \
                     WHERE account_id = $1 AND parent_state = 'posted'",
                    &[&account],
                )
                .await
                .unwrap()[0]
                .get(0);
            assert_eq!(sum.normalize(), dec(total));
        }
    });
}

/// A payment of the customer on its account, without a document. Returns its open item.
async fn received(tx: &mut Transaction, t: &Trade, bank: i64, amount: &str, date: Day) -> i64 {
    let env = env_of(tx, t.f.company);
    let methods = env
        .records("account.journal")
        .unwrap()
        .browse([bank])
        .unwrap()
        .related(tx, "payment_method_line_ids")
        .await
        .unwrap();
    let mut inbound = 0;
    for (id, kind) in methods
        .ids()
        .into_iter()
        .zip(methods.cells(tx, "payment_type").await.unwrap())
    {
        if kind == text("inbound") {
            inbound = id;
        }
    }
    let foreign = tx
        .query(
            "SELECT currency_id::int8 FROM product_pricelist WHERE id = $1",
            &[&t.pricelist],
        )
        .await
        .unwrap()[0]
        .get::<_, i64>(0);
    let payment = env
        .records("account.payment")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("date", Cell::Date(day(date)))
                    .set_cell("company_id", Cell::Id(t.f.company))
                    .set_cell("currency_id", Cell::Id(foreign))
                    .set_cell("journal_id", Cell::Id(bank))
                    .set_cell("payment_method_line_id", Cell::Id(inbound))
                    .set_cell("amount", Cell::Decimal(dec(amount)))
                    .set_cell("payment_type", text("inbound"))
                    .set_cell("partner_type", text("customer"))
                    .set_cell("partner_id", Cell::Id(t.f.customer)),
            ],
        )
        .await
        .unwrap();
    erp_addon_account::payment::post_payments(tx, &payment)
        .await
        .unwrap();
    open_item(
        tx,
        "SELECT move_id FROM account_payment WHERE id = $1",
        payment.ids()[0],
    )
    .await
}

/// The item on the receivable account of the entry that `sql` finds for `id`.
async fn open_item(tx: &mut Transaction, sql: &str, id: i64) -> i64 {
    tx.query(
        &format!(
            "SELECT l.id::int8 FROM account_move_line l \
             JOIN account_account a ON a.id = l.account_id AND a.account_type = 'asset_receivable' \
             WHERE l.move_id = ({sql})"
        ),
        &[&id],
    )
    .await
    .unwrap()[0]
        .get(0)
}

fn booked(item: i64) -> RawVals {
    RawVals::new().set_cell("item_id", Cell::Id(item))
}

/// Money that came before its document gives the day, also when the books of that day are closed for
/// good. One receipt can pay for several requests.
#[test]
fn money_that_is_already_booked_gives_the_day() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let item = received(tx, t, bank, "50", PAID).await;
        // the list to choose from shows the entry, its day and its amount
        let choice = env_of(tx, t.f.company)
            .records("account.move.line")
            .unwrap()
            .browse([item])
            .unwrap();
        let Cell::Str(shown) = choice.cell(tx, "display_name").await.unwrap() else {
            panic!("no display name");
        };
        assert!(shown.contains(" 2024-02-05 50 "), "{shown}");
        // and it is found by the number that it shows
        let number = shown.split(' ').next().unwrap();
        let found = choice.browse([]).unwrap().name_search(tx, number).await;
        assert!(found.unwrap().iter().any(|(id, _)| *id == item));
        let order_1 = order(tx, t, true, &["100"]).await;
        let request_1 = request(tx, t, &order_1, "30").await.unwrap();
        env_of(tx, t.f.company)
            .records("res.company")
            .unwrap()
            .browse([t.f.company])
            .unwrap()
            .write(
                tx,
                RawVals::new().set_cell("hard_lock_date", Cell::Date(day((2024, 2, 29)))),
            )
            .await
            .unwrap();
        let draft = prepare_with(tx, t, &request_1, booked(item)).await.unwrap();
        assert_eq!(amount(tx, &draft, "amount_total").await, dec("30"));
        assert_eq!(
            draft.cell(tx, "request_payment_date").await.unwrap(),
            Cell::Date(day(PAID))
        );
        let before = posted(tx).await;
        confirm(tx, &draft).await.unwrap();
        // the invoice only: no payment and no exchange entry
        assert_eq!(posted(tx).await, before + 1);
        let Cell::Date(moved) = draft.cell(tx, "date").await.unwrap() else {
            panic!("no accounting date");
        };
        assert!(moved > day((2024, 2, 29)), "{moved}");
        assert_eq!(balance(tx, account).await, dec("-495000"));
        assert_eq!(amount(tx, &draft, "amount_residual").await, Decimal::ZERO);

        // the rest of the receipt pays a part of another request
        let order_2 = order(tx, t, true, &["100"]).await;
        let request_2 = request(tx, t, &order_2, "25").await.unwrap();
        refused(
            prepare_with(
                tx,
                t,
                &request_2,
                booked(item).set_cell("amount", Cell::Decimal(dec("25"))),
            )
            .await,
            "Only 20 of the booked money is still open",
        );
        let draft = prepare_with(tx, t, &request_2, booked(item)).await.unwrap();
        assert_eq!(amount(tx, &draft, "amount_total").await, dec("20"));
        confirm(tx, &draft).await.unwrap();
        assert_eq!(balance(tx, account).await, dec("-825000"));
        assert_eq!(realised(tx, t).await, Decimal::ZERO);
        refused(
            prepare_with(tx, t, &request_2, booked(item)).await,
            "Choose an open payment",
        );
        // a new payment on that day is a date the user chose
        let draft = prepare(tx, t, &request_2, bank, PAID).await.unwrap();
        refused(confirm(tx, &draft).await, "hard lock date");
    });
}

/// After an undo the money pays for the right order, at the rate of its first day. Another credit of
/// the customer is no payment.
#[test]
fn undone_money_keeps_its_day_for_the_right_order() {
    traded(async |tx, t| {
        let account = holder(tx, t, "customer_deposit_account_id").await;
        let bank = bank(tx, t.f.company).await;
        let sold = order(tx, t, true, &["40"]).await;
        let goods = invoice(tx, t, &sold, "delivered", "0").await.unwrap();
        post(tx, &goods, PAID).await.unwrap();
        switch(tx, t, "payment").await;
        let wrong = order(tx, t, true, &["100"]).await;
        let (_, advance) = paid(tx, t, &wrong, bank, "30", PAID).await;
        let note = undo(tx, t, &advance, MARCH).await.unwrap();
        let item = open_item(tx, "SELECT $1::int8", note.ids()[0]).await;

        let right = order(tx, t, true, &["100"]).await;
        let request = request(tx, t, &right, "30").await.unwrap();
        let draft = prepare_with(tx, t, &request, booked(item)).await.unwrap();
        confirm(tx, &draft).await.unwrap();
        assert_eq!(draft.cell(tx, "date").await.unwrap(), Cell::Date(day(PAID)));
        assert_eq!(balance(tx, account).await, dec("-495000"));
        assert_eq!(amount(tx, &note, "amount_residual").await, Decimal::ZERO);
        assert_eq!(realised(tx, t).await, Decimal::ZERO);

        credit(tx, t, &goods, MARCH).await;
        let credited = tx
            .query(
                "SELECT max(id)::int8 FROM account_move WHERE move_type = 'out_refund'",
                &[],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        let item = open_item(tx, "SELECT $1::int8", credited).await;
        let next = order(tx, t, true, &["100"]).await;
        let request = self::request(tx, t, &next, "30").await.unwrap();
        refused(
            prepare_with(tx, t, &request, booked(item)).await,
            "Choose an open payment",
        );
    });
}

/// What was decided at the preparation is looked at again when the draft is confirmed: the judgement
/// about the claim, the amounts per tax and the goods that are left.
#[test]
fn a_draft_is_checked_again_when_it_is_confirmed() {
    traded(async |tx, t| {
        const LATE: Day = (2024, 3, 10);
        let (tax, _) = vat(tx, t).await;
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let judge = |claim: &str| {
            RawVals::new()
                .set_cell("claim", text(claim))
                .set_cell("claim_reason", text("Contract, article 7"))
        };
        let order_1 = order(tx, t, true, &["100"]).await;
        let request_1 = request(tx, t, &order_1, "30").await.unwrap();
        request_1.write(tx, judge("conditional")).await.unwrap();
        let draft = prepare(tx, t, &request_1, bank, LATE).await.unwrap();
        request_1.write(tx, judge("unconditional")).await.unwrap();
        refused(
            confirm(tx, &draft).await,
            "Post the claim of that day first",
        );

        // the draft has the right total, but not the taxes that were asked for
        let order_2 = taxed_order(tx, t, true, &["100"], &[tax]).await;
        let request_2 = request(tx, t, &order_2, "33").await.unwrap();
        let draft = prepare(tx, t, &request_2, bank, PAID).await.unwrap();
        let line = draft.related(tx, "invoice_line_ids").await.unwrap();
        line.write(
            tx,
            RawVals::new()
                .set_cell("price_unit", Cell::Decimal(dec("33")))
                .set_commands("tax_ids", [Command::clear()]),
        )
        .await
        .unwrap();
        refused(confirm(tx, &draft).await, "again");
        // the request still counts what was prepared
        assert_eq!(amount(tx, &request_2, "amount_prepared").await, dec("33"));
        assert_eq!(amount(tx, &request_2, "amount_left").await, Decimal::ZERO);
        refused(
            request_2
                .write(tx, RawVals::new().set_cell("due_date", Cell::Null))
                .await,
            "until which the customer",
        );
        draft.call::<(), ()>(tx, "button_cancel", ()).await.unwrap();
        assert_eq!(amount(tx, &request_2, "amount_left").await, dec("33"));

        // an edited draft does not free the order either
        let order_4 = order(tx, t, true, &["100"]).await;
        let request_4 = request(tx, t, &order_4, "60").await.unwrap();
        let draft = prepare(tx, t, &request_4, bank, PAID).await.unwrap();
        let line = draft.related(tx, "invoice_line_ids").await.unwrap();
        line.write(
            tx,
            RawVals::new().set_cell("price_unit", Cell::Decimal(dec("10"))),
        )
        .await
        .unwrap();
        refused(request(tx, t, &order_4, "90").await, "exceed the order");

        // a refund that is only a draft gives no room to bill the goods it was for
        let order_3 = order(tx, t, true, &["100"]).await;
        let (_, advance) = paid(tx, t, &order_3, bank, "60", PAID).await;
        advance
            .call::<_, Value>(tx, "action_reverse", ())
            .await
            .unwrap();
        let all = invoice(tx, t, &order_3, "delivered", "0").await.unwrap();
        refused(post(tx, &all, MARCH).await, "are left to bill");

        // a draft of goods does not stop the payment that its deduction waits for
        let order_5 = order(tx, t, true, &["70", "30"]).await;
        let request_5 = request(tx, t, &order_5, "60").await.unwrap();
        let goods = invoice(tx, t, &order_5, "delivered", "0").await.unwrap();
        without(tx, &goods, "30").await;
        refused(post(tx, &goods, MARCH).await, "are left to bill");
        let draft = prepare(tx, t, &request_5, bank, PAID).await.unwrap();
        confirm(tx, &draft).await.unwrap();
    });
}

/// Two invoices of one unit round their tax down and together miss the order by a cent: the last one
/// still deducts all of the advance.
#[test]
fn the_last_invoice_deducts_the_cent_of_its_rounding() {
    traded(async |tx, t| {
        let (tax, _) = vat(tx, t).await;
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let line = RawVals::new()
            .set_cell("product_id", Cell::Id(t.f.desk))
            .set_cell("product_uom_qty", Cell::Decimal(dec("2")))
            .set_cell("price_unit", Cell::Decimal(dec("10.04")))
            .set_commands("tax_ids", [Command::set([id(tax)])]);
        let order = create(
            tx,
            t.f.company,
            "sale.order",
            RawVals::new()
                .set_cell("partner_id", Cell::Id(t.f.customer))
                .set_cell("company_id", Cell::Id(t.f.company))
                .set_cell("user_id", Cell::Id(t.f.seller))
                .set_cell("pricelist_id", Cell::Id(t.pricelist))
                .set_commands("order_line", [Command::create(line)]),
        )
        .await;
        let order = env_of(tx, t.f.company)
            .records("sale.order")
            .unwrap()
            .browse([order])
            .unwrap();
        order
            .call::<(), ()>(tx, "action_confirm", ())
            .await
            .unwrap();
        assert_eq!(amount(tx, &order, "amount_total").await, dec("22.09"));
        paid(tx, t, &order, bank, "11.05", PAID).await;
        // the share of one unit
        let first = deducting(tx, t, &order, "5.52").await;
        tx.flush().await.unwrap();
        let goods = tx
            .query(
                "SELECT id::int8 FROM account_move_line WHERE move_id = $1 AND price_total > 0 \
                 AND display_type = 'product'",
                &[&first.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        let one = RawVals::new().set_cell("quantity", Cell::Decimal(Decimal::ONE));
        first
            .write(
                tx,
                RawVals::new().set_commands("invoice_line_ids", [Command::update(id(goods), one)]),
            )
            .await
            .unwrap();
        assert_eq!(amount(tx, &first, "amount_total").await, dec("5.52"));
        post(tx, &first, MARCH).await.unwrap();
        assert_eq!(amount(tx, &order, "advance_open").await, dec("5.53"));
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        assert_eq!(amount(tx, &last, "amount_total").await, dec("5.51"));
        post(tx, &last, MARCH).await.unwrap();
        assert_eq!(amount(tx, &order, "advance_open").await, Decimal::ZERO);
    });
}

/// Two users confirm one draft at the same time: one payment is booked, and the other user has to
/// look again. Neither of them needs rights on the order.
#[test]
fn a_draft_is_confirmed_once() {
    run(async {
        let f = setup().await;
        let installed = f.installed.clone();
        let mut seed = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let t = trade(&mut seed, f).await;
        let bank = bank(&mut seed, t.f.company).await;
        switch(&mut seed, &t, "payment").await;
        let order = order(&mut seed, &t, true, &["100"]).await;
        let request = request(&mut seed, &t, &order, "30").await.unwrap();
        let draft = prepare(&mut seed, &t, &request, bank, PAID).await.unwrap();
        seed.commit().await.unwrap();
        drop(seed);

        let orm = policy_orm(&t.f.db, &installed).await;
        let clerk = UserId::new(t.f.clerk).unwrap();
        let mut both = Vec::new();
        for _ in 0..2 {
            let mut tx = orm.begin(clerk).await.unwrap();
            let mine = env_of(&tx, t.f.company)
                .records("account.move")
                .unwrap()
                .browse(draft.ids())
                .unwrap();
            assert_eq!(mine.cell(&mut tx, "state").await.unwrap(), text("draft"));
            both.push(async move {
                let result = mine.call::<_, ()>(&mut tx, "action_post", ()).await;
                match result {
                    Ok(()) => tx.commit().await,
                    Err(error) => {
                        tx.rollback().await.unwrap();
                        Err(error)
                    }
                }
            });
        }
        let second = both.pop().unwrap();
        let (a, b) = tokio::join!(both.pop().unwrap(), second);
        assert_eq!(
            [&a, &b].iter().filter(|result| result.is_ok()).count(),
            1,
            "{a:?} {b:?}"
        );
        let mut check = installed.begin(SUPERUSER_ID).await.unwrap();
        let payments = check
            .query("SELECT count(*)::int8 FROM account_payment", &[])
            .await
            .unwrap()[0]
            .get::<_, i64>(0);
        assert_eq!(payments, 1);
        check.rollback().await.unwrap();
        drop(check);
        drop(orm);
        t.f.db.cleanup().await.unwrap();
    });
}

/// While a draft waits for its approval, the money can be used and the tax month can be closed. The
/// approval does not book the advance or its undo then, and nothing is left half done.
#[test]
fn an_approval_does_not_replace_the_checks_of_the_confirmation() {
    run(async {
        let f = setup_with(true).await;
        let installed = f.installed.clone();
        let mut seed = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let t = trade(&mut seed, f).await;
        let tx = &mut seed;
        let bank = bank(tx, t.f.company).await;
        let (tax, _) = vat(tx, &t).await;
        let sold = order(tx, &t, true, &["40"]).await;
        let goods = invoice(tx, &t, &sold, "delivered", "0").await.unwrap();
        post(tx, &goods, PAID).await.unwrap();
        switch(tx, &t, "payment").await;
        let item = received(tx, &t, bank, "30", PAID).await;
        let order_1 = order(tx, &t, true, &["100"]).await;
        let request_1 = request(tx, &t, &order_1, "30").await.unwrap();
        let waiting = prepare_with(tx, &t, &request_1, booked(item))
            .await
            .unwrap();
        let order_2 = taxed_order(tx, &t, false, &["100"], &[tax]).await;
        let (_, advance) = paid(tx, &t, &order_2, bank, "33", PAID).await;
        let managers = xmlid(tx, "account", "group_account_manager").await;
        let internal = xmlid(tx, "base", "group_user").await;
        let manager = user(tx, t.f.company, "advance-reviewer", &[internal, managers]).await;
        let steps = erp_sdk::serde_json::json!([
            {"name": "Accounting", "user_ids": [manager], "group_ids": []}
        ]);
        create(
            tx,
            t.f.company,
            "ir.approval.policy",
            RawVals::new()
                .set_cell("name", text("Invoices and credit notes"))
                .set_cell("company_id", Cell::Id(t.f.company))
                .set_cell("principal_kind", text("user"))
                .set_cell("effect", text("write"))
                .set_cell("model", text("account.move"))
                .set_cell("method", text("action_post"))
                .set_cell("outcome", text("approve"))
                .set_cell("review_mode", text("workflow"))
                .set_cell("applies_when", text(r#"[["move_type","!=","entry"]]"#))
                .set_cell("review_steps", Cell::Json(std::sync::Arc::new(steps))),
        )
        .await;
        seed.commit().await.unwrap();
        drop(seed);

        let orm = policy_orm(&t.f.db, &installed).await;
        let clerk = UserId::new(t.f.clerk).unwrap();
        let moves = |tx: &Transaction| env_of(tx, t.f.company).records("account.move").unwrap();
        let mut tx = orm.begin(clerk).await.unwrap();
        let mine = moves(&tx).browse(waiting.ids()).unwrap();
        mine.call::<_, ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        assert_eq!(status(&mut tx, &mine).await, "draft");
        let note = undo(&mut tx, &t, &advance, MARCH).await.unwrap();
        assert_eq!(status(&mut tx, &note).await, "draft");
        tx.commit().await.unwrap();

        // the money pays for the goods, and the month of the other advance is closed for tax
        let mut tx = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        let owed = open_item(&mut tx, "SELECT $1::int8", goods.ids()[0]).await;
        let items = env_of(&tx, t.f.company)
            .records("account.move.line")
            .unwrap()
            .browse([owed, item])
            .unwrap();
        erp_addon_account::reconcile::reconcile_lines(&mut tx, &items)
            .await
            .unwrap();
        env_of(&tx, t.f.company)
            .records("res.company")
            .unwrap()
            .browse([t.f.company])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new().set_cell("tax_lock_date", Cell::Date(day((2024, 2, 29)))),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();

        for document in [&waiting, &note] {
            let mut tx = orm.begin(UserId::new(manager).unwrap()).await.unwrap();
            let theirs = moves(&tx).browse(document.ids()).unwrap();
            erp_addon_approvals::documents::decide(&mut tx, &theirs, true, "Checked")
                .await
                .unwrap();
            tx.commit().await.unwrap();
        }
        for (document, reason) in [
            (&waiting, "Choose an open payment"),
            (&note, "tax return that is closed"),
        ] {
            let mut tx = orm.begin(clerk).await.unwrap();
            let before = posted(&mut tx).await;
            let mine = moves(&tx).browse(document.ids()).unwrap();
            refused(confirm(&mut tx, &mine).await, reason);
            assert_eq!(status(&mut tx, &mine).await, "draft");
            assert_eq!(posted(&mut tx).await, before);
            tx.rollback().await.unwrap();
        }
        drop(orm);
        t.f.db.cleanup().await.unwrap();
    });
}

/// The label of a journal item follows its entry through the posting, also in one transaction.
#[test]
fn a_journal_item_is_named_after_the_number_of_its_entry() {
    traded(async |tx, t| {
        let sold = order(tx, t, true, &["40"]).await;
        let goods = invoice(tx, t, &sold, "delivered", "0").await.unwrap();
        let line = goods.related(tx, "invoice_line_ids").await.unwrap();
        let label = async |tx: &mut Transaction| match line.cell(tx, "display_name").await {
            Ok(Cell::Str(label)) => label.to_string(),
            other => panic!("no label: {other:?}"),
        };
        assert!(label(tx).await.starts_with("Draft"));
        post(tx, &goods, PAID).await.unwrap();
        let Cell::Str(number) = goods.cell(tx, "name").await.unwrap() else {
            panic!("no number");
        };
        let shown = label(tx).await;
        assert!(shown.starts_with(&*number), "{shown}");
    });
}

/// Two payments that a lock date moved to one day: the one that was made first is used first.
#[test]
fn the_payment_day_decides_which_advance_is_used_first() {
    traded(async |tx, t| {
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let order = order(tx, t, true, &["50", "50"]).await;
        let later = received(tx, t, bank, "20", PAID).await;
        let first = received(tx, t, bank, "20", (2024, 1, 15)).await;
        env_of(tx, t.f.company)
            .records("res.company")
            .unwrap()
            .browse([t.f.company])
            .unwrap()
            .write(
                tx,
                RawVals::new().set_cell("fiscalyear_lock_date", Cell::Date(day((2024, 2, 29)))),
            )
            .await
            .unwrap();
        let request = request(tx, t, &order, "40").await.unwrap();
        let mut made = Vec::new();
        for item in [later, first] {
            let draft = prepare_with(tx, t, &request, booked(item)).await.unwrap();
            confirm(tx, &draft).await.unwrap();
            made.push(draft);
        }
        // by accounting date the later payment would come first
        let mut dates = Vec::new();
        for advance in &made {
            let Cell::Date(date) = advance.cell(tx, "date").await.unwrap() else {
                panic!("no accounting date");
            };
            dates.push(date);
        }
        assert!(dates[0] <= dates[1], "{dates:?}");
        let last = invoice(tx, t, &order, "delivered", "0").await.unwrap();
        tx.flush().await.unwrap();
        let used = tx
            .query(
                "SELECT advance_move_id::int8 FROM account_move_line \
                 WHERE move_id = $1 AND price_total < 0 ORDER BY id",
                &[&last.ids()[0]],
            )
            .await
            .unwrap()
            .iter()
            .map(|row| row.get::<_, i64>(0))
            .collect::<Vec<_>>();
        assert_eq!(used, [made[1].ids()[0], made[0].ids()[0]]);
        // neither of them is a payment on another day than its document
        for advance in &made {
            assert_eq!(
                advance.cell(tx, "advance_paid_date").await.unwrap(),
                Cell::Null
            );
        }
    });
}

/// The amounts and the payment of a request come from its order and its buttons only.
#[test]
fn nobody_edits_a_request_by_hand() {
    traded(async |tx, t| {
        let bank = bank(tx, t.f.company).await;
        switch(tx, t, "payment").await;
        let order = order(tx, t, true, &["100"]).await;
        let request = request(tx, t, &order, "30").await.unwrap();
        let draft = prepare(tx, t, &request, bank, PAID).await.unwrap();
        let env = tx.env().with_user(t.f.clerk);
        let env = env.with_company(t.f.company).unwrap();
        let mine = env
            .records("account.payment.request")
            .unwrap()
            .browse(request.ids())
            .unwrap();
        refused(
            tx.savepoint(async |tx| {
                mine.write(tx, RawVals::new().set_cell("state", text("done")))
                    .await
            })
            .await,
            "with its buttons",
        );
        refused(
            tx.savepoint(async |tx| {
                draft
                    .write(
                        tx,
                        RawVals::new().set_cell("request_payment_date", Cell::Date(day(MARCH))),
                    )
                    .await
            })
            .await,
            "Only a payment request",
        );
    });
}
