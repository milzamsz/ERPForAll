// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

fn credit_refused(error: &erp_fields::Error) -> bool {
    matches!(error.kind(), ErrorKind::Validation | ErrorKind::UserError)
        && error.message().to_ascii_lowercase().contains("credit")
}

// Release each writer's locks inside its own future so the other posting can finish.
async fn post(mut tx: Transaction, credit: Records) -> erp_fields::Result<()> {
    let result = credit.call::<_, ()>(&mut tx, "action_post", ()).await;
    if result.is_ok() {
        tx.commit().await?;
    } else {
        tx.rollback().await.unwrap();
    }
    result
}

async fn competing_credits(vendor: bool) {
    let f = setup().await;
    let mut seed = f.installed.begin(SUPERUSER_ID).await.unwrap();
    let (order, original) = if vendor {
        let (order, bill) = vendor_bill(&f, &mut seed, RawVals::new()).await;
        bill.call::<_, ()>(&mut seed, "action_post", ())
            .await
            .unwrap();
        (order, bill)
    } else {
        posted_invoice(&f, &mut seed).await
    };
    let env = env_of(&seed, f.company);
    let mut drafts = [0; 2];
    for id in &mut drafts {
        let action = original
            .call(&mut seed, "action_reverse", ())
            .await
            .unwrap();
        *id = opened(&env, action, "account.move").ids()[0];
    }
    assert_ne!(drafts[0], drafts[1]);
    seed.flush().await.unwrap();
    let line = order.related(&mut seed, "order_line").await.unwrap();
    assert_eq!(
        line.cell(&mut seed, "qty_invoiced").await.unwrap(),
        Cell::Decimal(Decimal::ZERO),
        "competing drafts cannot release the original units twice"
    );
    seed.commit().await.unwrap();
    drop(seed);

    let orm = policy_orm(&f.db, &f.installed).await;
    let clerk = UserId::new(f.clerk).unwrap();
    let moves = |tx: &Transaction| env_of(tx, f.company).records("account.move").unwrap();
    let mut batch = orm.begin(clerk).await.unwrap();
    let both = moves(&batch).browse(drafts).unwrap();
    let names = both.cells(&mut batch, "name").await.unwrap();
    let err = both
        .call::<_, ()>(&mut batch, "action_post", ())
        .await
        .unwrap_err();
    assert!(credit_refused(&err), "{err:?}");
    assert_eq!(both.cells(&mut batch, "name").await.unwrap(), names);
    batch.commit().await.unwrap();
    drop(batch);

    // Both transactions see the same two untouched drafts before either starts posting.
    let mut left = orm.begin(clerk).await.unwrap();
    let mut right = orm.begin(clerk).await.unwrap();
    for tx in [&mut left, &mut right] {
        let both = moves(tx).browse(drafts).unwrap();
        assert_eq!(
            both.cells(tx, "state").await.unwrap(),
            [text("draft"), text("draft")]
        );
    }
    let first = moves(&left).browse([drafts[0]]).unwrap();
    let second = moves(&right).browse([drafts[1]]).unwrap();
    let (a, b) = tokio::join!(post(left, first), post(right, second));
    let (winner, loser, error) = match (a, b) {
        (Ok(()), Err(error)) => (drafts[0], drafts[1], error),
        (Err(error), Ok(())) => (drafts[1], drafts[0], error),
        other => panic!("Exactly one credit must post: {other:?}"),
    };
    assert!(
        error.retries_transaction() || credit_refused(&error),
        "{error:?}"
    );

    let mut retry = orm.begin(clerk).await.unwrap();
    let posted = moves(&retry).browse([original.ids()[0], winner]).unwrap();
    assert_eq!(
        posted.cells(&mut retry, "state").await.unwrap(),
        [text("posted"), text("posted")]
    );
    let draft = moves(&retry).browse([loser]).unwrap();
    assert_eq!(
        draft.cell(&mut retry, "state").await.unwrap(),
        text("draft")
    );
    let err = draft
        .call::<_, ()>(&mut retry, "action_post", ())
        .await
        .unwrap_err();
    assert!(credit_refused(&err), "{err:?}");
    draft
        .call::<_, ()>(&mut retry, "button_cancel", ())
        .await
        .unwrap();
    retry.commit().await.unwrap();
    drop(retry);

    let mut verify = f.installed.begin(SUPERUSER_ID).await.unwrap();
    let line = order.related(&mut verify, "order_line").await.unwrap();
    assert_eq!(
        line.cell(&mut verify, "qty_invoiced").await.unwrap(),
        Cell::Decimal(Decimal::ZERO)
    );
    let ordered = if vendor {
        "product_qty"
    } else {
        "product_uom_qty"
    };
    assert_eq!(
        line.cell(&mut verify, "qty_to_invoice").await.unwrap(),
        line.cell(&mut verify, ordered).await.unwrap()
    );
    let partner = if vendor { f.vendor } else { f.customer };
    let rows = verify
        .query(
            "SELECT COUNT(*), SUM(l.balance) FROM account_move_line l
         JOIN account_move m ON m.id=l.move_id JOIN account_account a ON a.id=l.account_id
         WHERE m.company_id=$1 AND m.state='posted' AND l.partner_id=$2
           AND a.account_type IN ('asset_receivable','liability_payable')",
            &[&f.company, &partner],
        )
        .await
        .unwrap();
    assert_eq!(rows[0].get::<_, i64>(0), 2);
    assert_eq!(rows[0].get::<_, Decimal>(1), Decimal::ZERO);
    verify.rollback().await.unwrap();
    drop(verify);
    drop(orm);
    f.db.cleanup().await.unwrap();
}

#[test]
fn customer_credits_cannot_post_twice_in_a_batch_or_concurrently() {
    run(competing_credits(false));
}

#[test]
fn vendor_credits_cannot_post_twice_in_a_batch_or_concurrently() {
    run(competing_credits(true));
}
