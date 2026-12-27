// SPDX-License-Identifier: MIT OR Apache-2.0
//! Several credit notes of one document, and documents without a total.
use super::*;

async fn state(entry: &Records, tx: &mut Transaction) -> (Cell, Decimal) {
    (
        entry.cell(tx, "payment_state").await.unwrap(),
        decimal(entry, tx, "amount_residual").await,
    )
}

/// The tax is rounded on every document, so the last credit note takes the rest of the original.
#[tokio::test]
async fn partial_credits_add_up_to_the_original_to_the_cent() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    posting_groups::seed(&mut tx, false).await;
    let b = books(&mut tx, "Credits").await;
    let other = account(&mut tx, b.company, "253000", "liability_current").await;
    let mut taxes = Vec::new();
    for (included, name) in [(false, "VAT 11%"), (true, "VAT 11% included")] {
        for use_ in ["sale", "purchase"] {
            let tax = tax_row(&mut tx, b.company, name, use_, "percent", "11", included).await;
            for document in ["invoice", "refund"] {
                let parts = [("60", b.sale_tax_account), ("40", other)];
                repartition(&mut tx, tax, b.company, document, &parts).await;
            }
            taxes.push(tax);
        }
    }
    let model = moves(&tx, b.company);
    for (kind, tax, units, prices, credits) in [
        // The tax of the second line adds up, but not its split over the two accounts.
        (
            "out_invoice",
            taxes[0],
            "3",
            &[("12350", "5"), ("9984", "0")][..],
            &[("1", "24105.32"), ("1", "24105.32"), ("1", "24105.31")][..],
        ),
        (
            "in_invoice",
            taxes[1],
            "3",
            &[("12350", "5")][..],
            &[("1", "13023.08"), ("1", "13023.08"), ("1", "13023.07")][..],
        ),
        (
            "out_invoice",
            taxes[2],
            "10",
            &[("10000", "0")][..],
            &[("5", "50000"), ("5", "50000")][..],
        ),
        (
            "in_invoice",
            taxes[3],
            "10",
            &[("10000", "0")][..],
            &[("5", "50000"), ("5", "50000")][..],
        ),
    ] {
        let lines = prices
            .iter()
            .map(|(price, discount)| product_line(units, price, discount, &[tax]))
            .collect();
        let document = model
            .create(&mut tx, vec![invoice(kind, b.customer, lines)])
            .await
            .unwrap();
        document
            .call::<(), ()>(&mut tx, "action_post", ())
            .await
            .unwrap();
        let mut documents = document.ids();
        for (units, total) in credits {
            let credit = reversed(&mut tx, &document).await;
            edit(&mut tx, &credit, "quantity", units).await;
            if *total == "13023.07" {
                // a price of the user's own is no rounding
                edit(&mut tx, &credit, "price_unit", "10000").await;
                assert_eq!(decimal(&credit, &mut tx, "amount_total").await, d("10545"));
                edit(&mut tx, &credit, "price_unit", "12350").await;
            }
            credit
                .call::<(), ()>(&mut tx, "action_post", ())
                .await
                .unwrap();
            assert_eq!(
                decimal(&credit, &mut tx, "amount_total").await,
                d(total),
                "{kind} {prices:?}"
            );
            documents.extend(credit.ids());
        }
        let open = left_open(&mut tx, &documents).await;
        assert!(open.is_empty(), "{kind} {prices:?} leaves a rest: {open:?}");
        let more = tx
            .savepoint(async |tx| document.call::<(), Value>(tx, "action_reverse", ()).await)
            .await
            .unwrap_err();
        assert!(more.message().contains("No eligible lines"), "{more:?}");

        // the last credit note gives back exactly what it took, and so does the next reversal
        let mut last = model.browse(documents.pop()).unwrap();
        for full in [kind == "in_invoice", false] {
            let back = if full {
                let date = last.cell(&mut tx, "date").await.unwrap();
                let form = last
                    .env()
                    .records("account.move.reversal")
                    .unwrap()
                    .create(
                        &mut tx,
                        vec![
                            RawVals::new()
                                .set_cell("move_id", Cell::Id(last.ids()[0]))
                                .set_cell("date", date)
                                .set_cell("refund_method", text("cancel")),
                        ],
                    )
                    .await
                    .unwrap();
                form.call::<(), Value>(&mut tx, "reverse_moves", ())
                    .await
                    .unwrap();
                let rows = tx
                    .query(
                        "SELECT id::int8 FROM account_move WHERE full_reversal_of_id = $1",
                        &[&last.ids()[0]],
                    )
                    .await
                    .unwrap();
                model.browse([rows[0].get::<_, i64>(0)]).unwrap()
            } else {
                let back = reversed(&mut tx, &last).await;
                back.call::<(), ()>(&mut tx, "action_post", ())
                    .await
                    .unwrap();
                back
            };
            assert_eq!(
                decimal(&back, &mut tx, "amount_total").await,
                decimal(&last, &mut tx, "amount_total").await,
                "{kind} {prices:?}"
            );
            let pair = [last.ids(), back.ids()].concat();
            let open = left_open(&mut tx, &pair).await;
            assert!(open.is_empty(), "{kind} {prices:?} reversed: {open:?}");
            last = back;
        }
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The draft that Reverse Entry makes.
async fn reversed(tx: &mut Transaction, document: &Records) -> Records {
    let action: Value = document.call(tx, "action_reverse", ()).await.unwrap();
    let Value::Map(action) = action else {
        panic!("a credit note action")
    };
    let Some(Value::Int(credit)) = action.get("res_id") else {
        panic!("a credit note")
    };
    document.browse([*credit]).unwrap()
}

/// Change all lines of a draft on its form.
async fn edit(tx: &mut Transaction, document: &Records, field: &'static str, value: &str) {
    let lines = document.related(tx, "invoice_line_ids").await.unwrap();
    let changes = lines.ids().into_iter().map(|line| {
        Command::update(
            rec(line),
            RawVals::new().set_cell(field, Cell::Decimal(d(value))),
        )
    });
    document
        .write(
            tx,
            RawVals::new().set_commands("invoice_line_ids", changes.collect::<Vec<_>>()),
        )
        .await
        .unwrap();
}

/// The accounts that `documents` together do not bring to zero.
async fn left_open(tx: &mut Transaction, documents: &[i64]) -> Vec<(i64, Decimal)> {
    tx.query(
        "SELECT account_id::int8, SUM(balance) FROM account_move_line WHERE move_id = ANY($1) \
         GROUP BY account_id HAVING SUM(balance) <> 0",
        &[&documents],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1)))
    .collect()
}

#[tokio::test]
async fn a_document_without_a_total_is_paid_once_it_is_posted() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    posting_groups::seed(&mut tx, false).await;
    let b = books(&mut tx, "Samples").await;
    tx.execute(
        "UPDATE res_company SET allow_posted_reset = true WHERE id = $1",
        &[&b.company],
    )
    .await
    .unwrap();
    tx.invalidate_model("res.company", None).await.unwrap();
    let documents = moves(&tx, b.company)
        .create(
            &mut tx,
            ["100", "0"]
                .map(|discount| {
                    let line = product_line("2", "100", discount, &[b.sale_tax]);
                    invoice("out_invoice", b.customer, vec![line])
                })
                .to_vec(),
        )
        .await
        .unwrap();
    let [free, normal] = documents.ids()[..] else {
        panic!("two invoices")
    };
    let free = documents.browse([free]).unwrap();
    let normal = documents.browse([normal]).unwrap();
    documents
        .call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    assert_eq!(state(&free, &mut tx).await, (text("paid"), d("0")));
    assert_eq!(state(&normal, &mut tx).await, (text("not_paid"), d("230")));

    // a draft owes its later total again
    free.call::<(), ()>(&mut tx, "button_draft", ())
        .await
        .unwrap();
    assert_eq!(state(&free, &mut tx).await, (text("not_paid"), d("0")));
    free.call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    assert_eq!(state(&free, &mut tx).await, (text("paid"), d("0")));

    // the upgrade corrects the documents that were posted before
    tx.execute(
        "UPDATE account_move SET payment_state = 'not_paid' WHERE id = ANY($1)",
        &[&documents.ids()],
    )
    .await
    .unwrap();
    erp_addon_account::moves::settle_zero_documents(
        &mut tx,
        &erp_sdk::migrations::SemverVersion::new(1, 50, 0),
    )
    .await
    .unwrap();
    tx.invalidate_model("account.move", None).await.unwrap();
    assert_eq!(state(&free, &mut tx).await, (text("paid"), d("0")));
    assert_eq!(state(&normal, &mut tx).await, (text("not_paid"), d("230")));
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}
