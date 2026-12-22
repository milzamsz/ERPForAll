// SPDX-License-Identifier: MIT OR Apache-2.0
//! Quotation acceptance edge states: each refused state leaves the quotation unsigned and
//! unconfirmed, and the customer's accept is a single action when it succeeds.
use super::*;
use erp_fields::Value;
use erp_orm::UserId;

async fn customer(tx: &mut Transaction, world: &World, login: &str) -> i64 {
    let group = xmlid(tx, "base", "group_portal").await;
    tx.env()
        .records("res.users")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str(login.into()))
                    .set_cell("login", Cell::Str(login.into()))
                    .set_cell("partner_id", Cell::Id(world.customer))
                    .set_cell("company_id", Cell::Id(world.company))
                    .set_commands("company_ids", [Command::set([id(world.company)])])
                    .set_commands("group_ids", [Command::set([id(group)])]),
            ],
        )
        .await
        .unwrap()
        .ids()[0]
}

/// A sent quotation with one service line, requiring an online signature.
async fn sent_quote(tx: &mut Transaction, world: &World, extra: RawVals) -> i64 {
    let quote = order(
        tx,
        world,
        extra.set_cell("require_signature", Cell::Bool(true)),
    )
    .await;
    let service = lines::product(tx, "Consultation", "service", "order").await;
    lines::product_line(tx, &quote, service, 1).await;
    act(tx, &quote, "action_quotation_sent").await.unwrap();
    quote.int().unwrap()
}

async fn offer(tx: &mut Transaction, id: i64) -> erp_fields::Result<Value> {
    tx.env()
        .records("sale.order")
        .unwrap()
        .call::<_, Value>(tx, "portal_quotation", (id,))
        .await
}

/// The customer's accept of the current offer, with the revision it reviewed.
async fn accept(tx: &mut Transaction, id: i64) -> erp_fields::Result<()> {
    let Value::Json(detail) = offer(tx, id).await? else {
        panic!("expected the portal offer")
    };
    let revision = detail["revision"].as_str().unwrap().to_owned();
    tx.env()
        .records("sale.order")
        .unwrap()
        .call::<_, ()>(tx, "portal_accept_quotation", (id, revision, true))
        .await
}

async fn start(orm: &Orm, uid: i64) -> Transaction {
    orm.begin(UserId::new(uid).unwrap()).await.unwrap()
}

/// Each refused edge: the accept fails and the quotation is neither signed nor confirmed.
#[test]
fn refused_accept_states_leave_the_quotation_unsigned() {
    run(async {
        let (db, installed) = cloned_sale().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut setup).await;
        let buyer = world(&mut setup).await;
        let uid = customer(&mut setup, &buyer, "Edge customer").await;
        let expired = sent_quote(
            &mut setup,
            &buyer,
            RawVals::new().set_cell(
                "validity_date",
                Cell::Date(erp_fields::Date::from_ymd(2000, 1, 1).unwrap()),
            ),
        )
        .await;
        let locked = sent_quote(&mut setup, &buyer, RawVals::new()).await;
        set_setting(
            &mut setup,
            "sale.portal_confirmation_pay",
            erp_sdk::Value::Bool(true),
        )
        .await;
        let payment = sent_quote(
            &mut setup,
            &buyer,
            RawVals::new().set_cell("require_payment", Cell::Bool(true)),
        )
        .await;
        setup.commit().await.unwrap();
        drop(setup);

        let orm = policy_orm(&db, &installed).await;
        for id in [expired, payment] {
            let mut tx = start(&orm, uid).await;
            assert!(accept(&mut tx, id).await.is_err(), "quote {id} must refuse");
            tx.rollback().await.unwrap();
        }
        // Lock the second quotation as a sales administrator would after confirmation.
        let mut staff = orm.begin(SUPERUSER_ID).await.unwrap();
        let record = staff
            .env()
            .records("sale.order")
            .unwrap()
            .browse([locked])
            .unwrap();
        act(&mut staff, &record, "action_confirm").await.unwrap();
        act(&mut staff, &record, "action_lock").await.unwrap();
        staff.commit().await.unwrap();
        drop(staff);
        let mut tx = start(&orm, uid).await;
        assert!(
            accept(&mut tx, locked).await.is_err(),
            "a locked quote must refuse"
        );
        tx.rollback().await.unwrap();

        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        for (id, state) in [(expired, "sent"), (payment, "sent"), (locked, "sale")] {
            let quote = tx
                .env()
                .records("sale.order")
                .unwrap()
                .browse([id])
                .unwrap();
            assert_eq!(text(&mut tx, &quote, "state").await, state);
            assert_eq!(quote.cell(&mut tx, "signed_on").await.unwrap(), Cell::Null);
        }
        db.cleanup().await.unwrap();
    });
}

/// A quotation edited after the customer reviewed it is refused with the changed-terms message.
#[test]
fn accept_refuses_a_quotation_edited_after_review() {
    run(async {
        let (db, installed) = cloned_sale().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut setup).await;
        let buyer = world(&mut setup).await;
        let uid = customer(&mut setup, &buyer, "Review customer").await;
        let quote = sent_quote(&mut setup, &buyer, RawVals::new()).await;
        setup.commit().await.unwrap();
        drop(setup);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = start(&orm, uid).await;
        let Value::Json(reviewed) = offer(&mut tx, quote).await.unwrap() else {
            panic!("expected the reviewed offer")
        };
        let stale = reviewed["revision"].as_str().unwrap().to_owned();
        tx.rollback().await.unwrap();

        let mut staff = orm.begin(SUPERUSER_ID).await.unwrap();
        let record = staff
            .env()
            .records("sale.order")
            .unwrap()
            .browse([quote])
            .unwrap();
        record
            .write(
                &mut staff,
                RawVals::new().set_cell("note", Cell::Str("Revised terms".into())),
            )
            .await
            .unwrap();
        staff.commit().await.unwrap();
        drop(staff);

        let mut tx = start(&orm, uid).await;
        let refused = tx
            .env()
            .records("sale.order")
            .unwrap()
            .call::<_, ()>(&mut tx, "portal_accept_quotation", (quote, stale, true))
            .await
            .unwrap_err();
        assert!(
            refused.to_string().contains("has changed"),
            "the stale review is refused: {refused}"
        );
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

/// With the online signature setting off, the customer cannot accept even a current offer.
#[test]
fn accept_refuses_when_online_signature_is_off() {
    run(async {
        let (db, installed) = cloned_sale().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut setup).await;
        let buyer = world(&mut setup).await;
        let uid = customer(&mut setup, &buyer, "Signature-off customer").await;
        let quote = sent_quote(&mut setup, &buyer, RawVals::new()).await;
        set_setting(
            &mut setup,
            "sale.portal_confirmation_sign",
            erp_sdk::Value::Bool(false),
        )
        .await;
        setup.commit().await.unwrap();
        drop(setup);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = start(&orm, uid).await;
        assert!(accept(&mut tx, quote).await.is_err());
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

/// A quotation cancelled after it was sent is no longer offered, so the customer cannot list or
/// accept it.
#[test]
fn a_cancelled_sent_quotation_is_withdrawn_from_the_customer() {
    run(async {
        let (db, installed) = cloned_sale().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut setup).await;
        let buyer = world(&mut setup).await;
        let uid = customer(&mut setup, &buyer, "Cancelled-offer customer").await;
        let quote = sent_quote(&mut setup, &buyer, RawVals::new()).await;
        let record = setup
            .env()
            .records("sale.order")
            .unwrap()
            .browse([quote])
            .unwrap();
        act(&mut setup, &record, "action_cancel").await.unwrap();
        setup.commit().await.unwrap();
        drop(setup);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = start(&orm, uid).await;
        assert!(offer(&mut tx, quote).await.is_err());
        assert!(accept(&mut tx, quote).await.is_err());
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

/// A portal user whose group is removed loses the quotation at its next call, and so does an
/// archived portal user.
#[test]
fn a_customer_without_portal_group_or_archived_is_refused() {
    run(async {
        let (db, installed) = cloned_sale().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut setup).await;
        let buyer = world(&mut setup).await;
        let ungrouped = customer(&mut setup, &buyer, "Ungrouped customer").await;
        let archived = customer(&mut setup, &buyer, "Archived customer").await;
        let quote = sent_quote(&mut setup, &buyer, RawVals::new()).await;
        let portal = xmlid(&mut setup, "base", "group_portal").await;
        setup
            .env()
            .records("res.users")
            .unwrap()
            .browse([ungrouped])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_commands("group_ids", [Command::Unlink(id(portal))]),
            )
            .await
            .unwrap();
        setup
            .env()
            .records("res.users")
            .unwrap()
            .browse([archived])
            .unwrap()
            .write(
                &mut setup,
                RawVals::new().set_cell("active", Cell::Bool(false)),
            )
            .await
            .unwrap();
        setup.commit().await.unwrap();
        drop(setup);

        let orm = policy_orm(&db, &installed).await;
        for uid in [ungrouped, archived] {
            // An archived user is refused when the transaction begins; an ungrouped one at the
            // quotation. Both are refusals, and neither may reach the offer.
            match orm.begin(UserId::new(uid).unwrap()).await {
                Err(_) => {}
                Ok(mut tx) => {
                    assert!(
                        offer(&mut tx, quote).await.is_err(),
                        "user {uid} must be refused"
                    );
                    tx.rollback().await.unwrap();
                }
            }
        }
        db.cleanup().await.unwrap();
    });
}

/// Two accepts of the same offer on separate connections. Each connection ends its own transaction,
/// so the loser of the row lock sees the committed winner: it may fail to serialise or find the
/// quotation signed, but a retry succeeds and nothing is signed twice.
#[test]
fn concurrent_accepts_confirm_and_sign_exactly_once() {
    run(async {
        let (db, installed) = cloned_sale().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut setup).await;
        let buyer = world(&mut setup).await;
        let uid = customer(&mut setup, &buyer, "Racing customer").await;
        let quote = sent_quote(&mut setup, &buyer, RawVals::new()).await;
        setup.commit().await.unwrap();
        drop(setup);

        let orm = policy_orm(&db, &installed).await;
        let attempt = async || {
            let mut tx = start(&orm, uid).await;
            let result = accept(&mut tx, quote).await;
            match result {
                Ok(()) => tx.commit().await.is_ok(),
                Err(_) => {
                    tx.rollback().await.unwrap();
                    false
                }
            }
        };
        let (a, b) = tokio::join!(attempt(), attempt());
        assert!(a || b, "at least one accept succeeds");
        assert!(attempt().await, "a retry of a signed quotation succeeds");

        let mut staff = orm.begin(SUPERUSER_ID).await.unwrap();
        let record = staff
            .env()
            .records("sale.order")
            .unwrap()
            .browse([quote])
            .unwrap();
        assert_eq!(text(&mut staff, &record, "state").await, "sale");
        let signatures: i64 = staff
            .query(
                "SELECT count(*) FROM mail_message WHERE model='sale.order' AND res_id=$1
                 AND body LIKE '%digitally signed%'",
                &[&quote],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert_eq!(signatures, 1, "exactly one signature message");
        db.cleanup().await.unwrap();
    });
}
