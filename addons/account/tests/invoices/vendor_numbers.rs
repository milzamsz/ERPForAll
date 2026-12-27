// SPDX-License-Identifier: MIT OR Apache-2.0
//! The number on a vendor's invoice is booked once.
use super::*;

async fn bill(tx: &mut Transaction, company: i64, vendor: i64, number: Option<&str>) -> Records {
    let mut vals = invoice(
        "in_invoice",
        vendor,
        vec![product_line("1", "5000000", "0", &[])],
    );
    if let Some(number) = number {
        vals = vals.set_cell("ref", text(number));
    }
    moves(tx, company).create(tx, vec![vals]).await.unwrap()
}

async fn post(tx: &mut Transaction, bills: &Records) -> Result<()> {
    tx.savepoint(async |tx| bills.call::<(), ()>(tx, "action_post", ()).await)
        .await
}

async fn number_of(tx: &mut Transaction, entry: &Records) -> String {
    match entry.cell(tx, "name").await.unwrap() {
        Cell::Str(name) => name.to_string(),
        other => panic!("the entry has no number: {other:?}"),
    }
}

#[tokio::test]
async fn a_vendor_invoice_is_booked_once() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    posting_groups::seed(&mut tx, false).await;
    let b = books(&mut tx, "Payables").await;
    let elsewhere = books(&mut tx, "Sister").await;
    let vendor = b.customer;
    let contact = tx
        .env()
        .with_company(b.company)
        .unwrap()
        .records("res.partner")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Billing office"))
                    .set_cell("parent_id", Cell::Id(vendor)),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let first = bill(&mut tx, b.company, vendor, Some("INV-0912")).await;
    post(&mut tx, &first).await.unwrap();
    let booked = number_of(&mut tx, &first).await;

    // the same number of the same vendor, written another way and through its billing office
    let again = bill(&mut tx, b.company, contact, Some(" inv- 0912 ")).await;
    let refused = post(&mut tx, &again).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::UserError);
    assert!(refused.message().contains(&booked), "{refused:?}");
    assert_eq!(again.cell(&mut tx, "state").await.unwrap(), text("draft"));

    // another vendor, another company, another number and no number at all
    let other = partner(&mut tx, "Other vendor").await;
    for (company, vendor, number) in [
        (b.company, other, Some("INV-0912")),
        (elsewhere.company, vendor, Some("INV-0912")),
        (b.company, vendor, Some("INV-0913")),
        (b.company, vendor, None),
        (b.company, vendor, Some(" ")),
    ] {
        let bill = bill(&mut tx, company, vendor, number).await;
        post(&mut tx, &bill).await.unwrap();
    }

    // two bills that are confirmed together
    let pair = [
        bill(&mut tx, b.company, vendor, Some("INV-0914")).await,
        bill(&mut tx, b.company, vendor, Some("inv-0914")).await,
    ];
    let both = pair[0]
        .browse([pair[0].ids(), pair[1].ids()].concat())
        .unwrap();
    let refused = post(&mut tx, &both).await.unwrap_err();
    assert_eq!(refused.kind(), ErrorKind::UserError);
    assert!(refused.message().contains("inv-0914"), "{refused:?}");

    // a number that is added after posting
    let late = bill(&mut tx, b.company, vendor, None).await;
    post(&mut tx, &late).await.unwrap();
    for (number, accepted) in [("Inv-0912", false), ("INV-0915", true)] {
        let written = tx
            .savepoint(async |tx| {
                late.write(tx, RawVals::new().set_cell("ref", text(number)))
                    .await
            })
            .await;
        assert_eq!(written.is_ok(), accepted, "{number}: {written:?}");
    }

    // once the first bill is credited in full, the invoice can be entered again
    let date = first.cell(&mut tx, "date").await.unwrap();
    let form = first
        .env()
        .records("account.move.reversal")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("move_id", Cell::Id(first.ids()[0]))
                    .set_cell("date", date)
                    .set_cell("refund_method", text("cancel")),
            ],
        )
        .await
        .unwrap();
    form.call::<(), Value>(&mut tx, "reverse_moves", ())
        .await
        .unwrap();
    post(&mut tx, &again).await.unwrap();
    assert_eq!(again.cell(&mut tx, "state").await.unwrap(), text("posted"));
    let third = bill(&mut tx, b.company, vendor, Some("INV-0912")).await;
    let refused = post(&mut tx, &third).await.unwrap_err();
    let booked = number_of(&mut tx, &again).await;
    assert!(refused.message().contains(&booked), "{refused:?}");
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}
