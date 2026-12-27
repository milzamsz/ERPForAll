// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

fn number(value: i64) -> Cell {
    Cell::Decimal(Decimal::from(value))
}

pub(super) async fn wizard(
    tx: &mut Transaction,
    source: &Records,
    method: &str,
) -> erp_fields::Result<Value> {
    let values = RawVals::new()
        .set_cell("move_id", Cell::Id(source.int()?))
        .set_cell("date", source.cell(tx, "date").await?)
        .set_cell("refund_method", text(method));
    let form = source
        .env()
        .records("account.move.reversal")?
        .create(tx, vec![values])
        .await?;
    form.call(tx, "reverse_moves", ()).await
}

async fn quantities(tx: &mut Transaction, line: &Records, billed: i64, available: i64) {
    tx.flush().await.unwrap();
    assert_eq!(line.cell(tx, "qty_invoiced").await.unwrap(), number(billed));
    assert_eq!(
        line.cell(tx, "qty_to_invoice").await.unwrap(),
        number(available)
    );
}

async fn reset_blocked(tx: &mut Transaction, source: &Records) {
    assert_eq!(
        source.cell(tx, "reset_blocked").await.unwrap(),
        Cell::Bool(true)
    );
    let error = source
        .call::<_, ()>(tx, "button_draft", ())
        .await
        .unwrap_err();
    assert!(
        matches!(error.kind(), ErrorKind::UserError | ErrorKind::Validation),
        "{error:?}"
    );
    assert_eq!(source.cell(tx, "state").await.unwrap(), text("posted"));
}

async fn post(tx: &mut Transaction, note: &Records, amount: i64) {
    note.call::<_, ()>(tx, "action_post", ()).await.unwrap();
    assert_eq!(note.cell(tx, "state").await.unwrap(), text("posted"));
    assert_eq!(note.cell(tx, "amount_total").await.unwrap(), number(amount));
}

async fn partial(tx: &mut Transaction, source: &Records, line: &Records, units: i64, price: i64) {
    assert_eq!(
        source.cell(tx, "reset_blocked").await.unwrap(),
        Cell::Bool(false)
    );
    let action = wizard(tx, source, "refund").await.unwrap();
    let cancelled = opened(source.env(), action, "account.move");
    reset_blocked(tx, source).await;
    cancelled
        .call::<_, ()>(tx, "button_cancel", ())
        .await
        .unwrap();
    assert_eq!(
        source.cell(tx, "reset_blocked").await.unwrap(),
        Cell::Bool(false)
    );
    let both = source
        .browse([source.ids()[0], cancelled.ids()[0]])
        .unwrap();
    assert!(both.call::<_, ()>(tx, "button_draft", ()).await.is_err());
    cancelled
        .call::<_, ()>(tx, "button_draft", ())
        .await
        .unwrap();
    reset_blocked(tx, source).await;
    cancelled
        .call::<_, ()>(tx, "button_cancel", ())
        .await
        .unwrap();
    let action = wizard(tx, source, "refund").await.unwrap();
    let first = opened(source.env(), action, "account.move");
    first
        .related(tx, "invoice_line_ids")
        .await
        .unwrap()
        .write(tx, RawVals::new().set_cell("quantity", number(1)))
        .await
        .unwrap();
    quantities(tx, line, units - 1, 1).await;
    reset_blocked(tx, source).await;
    post(tx, &first, price).await;
    reset_blocked(tx, source).await;
    quantities(tx, line, units - 1, 1).await;
    let error = wizard(tx, source, "cancel").await.unwrap_err();
    assert!(
        error.message().to_ascii_lowercase().contains("credit"),
        "{error:?}"
    );

    let action = source.call(tx, "action_reverse", ()).await.unwrap();
    let last = opened(source.env(), action, "account.move");
    let item = last.related(tx, "invoice_line_ids").await.unwrap();
    assert_eq!(item.cell(tx, "quantity").await.unwrap(), number(units - 1));
    // More units at a low price and a higher amount at the correct quantity must each fail.
    for (quantity, unit_price) in [(units, 1), (units - 1, price + 1)] {
        let error = tx
            .savepoint(async |tx| {
                item.write(
                    tx,
                    RawVals::new()
                        .set_cell("quantity", number(quantity))
                        .set_cell("price_unit", number(unit_price)),
                )
                .await?;
                last.call::<_, ()>(tx, "action_post", ()).await
            })
            .await
            .unwrap_err();
        assert!(
            error.message().to_ascii_lowercase().contains("credit"),
            "{error:?}"
        );
        assert_eq!(last.cell(tx, "state").await.unwrap(), text("draft"));
    }
    post(tx, &last, (units - 1) * price).await;
    let err = source
        .call::<_, Value>(tx, "action_reverse", ())
        .await
        .unwrap_err();
    assert!(
        err.message().to_ascii_lowercase().contains("credit"),
        "{err:?}"
    );
    quantities(tx, line, 0, units).await;
}

async fn price_only(
    tx: &mut Transaction,
    source: &Records,
    line: &Records,
    units: i64,
    price: i64,
) {
    let action = wizard(tx, source, "price").await.unwrap();
    let note = opened(source.env(), action, "account.move");
    assert_eq!(
        note.cell(tx, "price_only_credit").await.unwrap(),
        Cell::Bool(true)
    );
    let item = note.related(tx, "invoice_line_ids").await.unwrap();
    for field in ["quantity", "price_unit"] {
        assert_eq!(item.cell(tx, field).await.unwrap(), number(0));
    }
    let over = number(units * price + 1);
    item.write(tx, RawVals::new().set_cell("price_unit", over))
        .await
        .unwrap();
    let err = note.call::<_, ()>(tx, "action_post", ()).await.unwrap_err();
    assert!(err.message().contains("credit"), "{err:?}");
    item.write(tx, RawVals::new().set_cell("price_unit", number(6)))
        .await
        .unwrap();
    quantities(tx, line, units, 0).await;
    post(tx, &note, 6).await;
    quantities(tx, line, units, 0).await;
    let action = wizard(tx, source, "refund").await.unwrap();
    let rest = opened(source.env(), action, "account.move");
    let original = units * price;
    post(tx, &rest, original - 6).await;
    quantities(tx, line, 0, units).await;
}

async fn check_credits(correction: bool) {
    let f = setup().await;
    let mut seed = f.installed.begin(SUPERUSER_ID).await.unwrap();
    seed.execute(
        "UPDATE res_company SET allow_posted_reset=true WHERE id=$1",
        &[&f.company],
    )
    .await
    .unwrap();
    let (sale, invoice) = posted_invoice(&f, &mut seed).await;
    let (purchase, bill) = vendor_bill(&f, &mut seed, RawVals::new()).await;
    bill.call::<_, ()>(&mut seed, "action_post", ())
        .await
        .unwrap();
    seed.commit().await.unwrap();
    drop(seed);

    let orm = policy_orm(&f.db, &f.installed).await;
    let mut tx = orm.begin(UserId::new(f.clerk).unwrap()).await.unwrap();
    let env = env_of(&tx, f.company);
    for (order, original, units, price) in [(sale, invoice, 2, 100), (purchase, bill, 3, 40)] {
        let source = original.with_env(env.clone());
        // Only the order observer needs access beyond the accounting clerk's permissions.
        let line = order
            .with_env(env.sudo(true))
            .related(&mut tx, "order_line")
            .await
            .unwrap();
        if correction {
            price_only(&mut tx, &source, &line, units, price).await;
        } else {
            partial(&mut tx, &source, &line, units, price).await;
        }
    }
    tx.rollback().await.unwrap();
    drop(tx);
    drop(orm);
    f.db.cleanup().await.unwrap();
}

#[test]
fn partial_credits_exhaust_the_source_and_protect_it_from_reset() {
    run(check_credits(false));
}

#[test]
fn price_corrections_keep_the_billed_units_on_both_orders() {
    run(check_credits(true));
}
