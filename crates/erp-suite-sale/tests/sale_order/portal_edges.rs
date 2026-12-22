// SPDX-License-Identifier: MIT OR Apache-2.0
//! Quotation acceptance edge states: each refused state leaves the quotation unsigned and
//! unconfirmed, and the customer's accept is a single action when it succeeds. A refused accept is
//! committed, not rolled back, so what it left behind is what the later reads see.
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

/// The accept method itself, with a revision the customer reviewed earlier.
async fn accept_revision(tx: &mut Transaction, id: i64, revision: &str) -> erp_fields::Result<()> {
    tx.env()
        .records("sale.order")
        .unwrap()
        .call::<_, ()>(
            tx,
            "portal_accept_quotation",
            (id, revision.to_owned(), true),
        )
        .await
}

async fn revision(tx: &mut Transaction, id: i64) -> String {
    let Value::Json(detail) = offer(tx, id).await.unwrap() else {
        panic!("expected the portal offer")
    };
    detail["revision"].as_str().unwrap().to_owned()
}

async fn listed(tx: &mut Transaction) -> Vec<i64> {
    let Value::Json(page) = tx
        .env()
        .records("sale.order")
        .unwrap()
        .call::<_, Value>(tx, "portal_quotations", (0_i64,))
        .await
        .unwrap()
    else {
        panic!("expected the quotation list")
    };
    page["items"]
        .as_array()
        .unwrap()
        .iter()
        .map(|row| row["id"].as_i64().unwrap())
        .collect()
}

/// Accepts, expects a refusal of `kind` that says `message`, and commits.
async fn refuse(orm: &Orm, uid: i64, id: i64, revision: &str, kind: ErrorKind, message: &str) {
    let mut tx = start(orm, uid).await;
    let refused = accept_revision(&mut tx, id, revision).await.unwrap_err();
    assert_eq!(refused.kind(), kind, "quote {id}: {refused}");
    assert!(
        refused.to_string().contains(message),
        "quote {id}: {refused}"
    );
    tx.commit().await.unwrap();
}

async fn unsigned(orm: &Orm, id: i64, state: &str) {
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let quote = tx
        .env()
        .records("sale.order")
        .unwrap()
        .browse([id])
        .unwrap();
    assert_eq!(text(&mut tx, &quote, "state").await, state);
    assert_eq!(quote.cell(&mut tx, "signed_on").await.unwrap(), Cell::Null);
    tx.rollback().await.unwrap();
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
        let confirmed = sent_quote(&mut setup, &buyer, RawVals::new()).await;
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
        let mut tx = start(&orm, uid).await;
        let mut reviewed = Vec::new();
        for id in [expired, payment, locked, confirmed] {
            reviewed.push(revision(&mut tx, id).await);
        }
        tx.rollback().await.unwrap();
        let online = "cannot be confirmed online";
        refuse(
            &orm,
            uid,
            expired,
            &reviewed[0],
            ErrorKind::UserError,
            online,
        )
        .await;
        refuse(
            &orm,
            uid,
            payment,
            &reviewed[1],
            ErrorKind::UserError,
            online,
        )
        .await;

        // No action locks an order that is still a quotation, so the lock is set directly. The
        // revision covers it: the customer reviews the locked offer and still cannot accept it.
        let mut staff = orm.begin(SUPERUSER_ID).await.unwrap();
        staff
            .execute(
                "UPDATE sale_order SET locked = true WHERE id = $1",
                &[&locked],
            )
            .await
            .unwrap();
        // Staff confirmed this one without a signature: it is no longer an offer.
        let record = staff
            .env()
            .records("sale.order")
            .unwrap()
            .browse([confirmed])
            .unwrap();
        act(&mut staff, &record, "action_confirm").await.unwrap();
        staff.commit().await.unwrap();
        drop(staff);
        let mut tx = start(&orm, uid).await;
        let current = revision(&mut tx, locked).await;
        assert!(!listed(&mut tx).await.contains(&confirmed));
        tx.rollback().await.unwrap();
        refuse(&orm, uid, locked, &current, ErrorKind::UserError, online).await;
        refuse(
            &orm,
            uid,
            confirmed,
            &reviewed[3],
            ErrorKind::Access,
            "unavailable",
        )
        .await;

        for id in [expired, payment, locked] {
            unsigned(&orm, id, "sent").await;
        }
        unsigned(&orm, confirmed, "sale").await;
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
        let current = revision(&mut tx, quote).await;
        tx.rollback().await.unwrap();
        let disabled = "signatures are disabled";
        refuse(&orm, uid, quote, &current, ErrorKind::UserError, disabled).await;
        unsigned(&orm, quote, "sent").await;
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
        setup.commit().await.unwrap();
        drop(setup);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = start(&orm, uid).await;
        let reviewed = revision(&mut tx, quote).await;
        assert_eq!(listed(&mut tx).await, [quote]);
        tx.rollback().await.unwrap();

        let mut staff = orm.begin(SUPERUSER_ID).await.unwrap();
        let record = staff
            .env()
            .records("sale.order")
            .unwrap()
            .browse([quote])
            .unwrap();
        act(&mut staff, &record, "action_cancel").await.unwrap();
        staff.commit().await.unwrap();
        drop(staff);

        let mut tx = start(&orm, uid).await;
        assert!(listed(&mut tx).await.is_empty());
        let refused = offer(&mut tx, quote).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
        tx.rollback().await.unwrap();
        refuse(
            &orm,
            uid,
            quote,
            &reviewed,
            ErrorKind::Access,
            "unavailable",
        )
        .await;
        unsigned(&orm, quote, "cancel").await;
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

/// A customer of two companies reads and accepts a quotation in the company that sent it, and only
/// while the user is a member of that company.
#[test]
fn a_second_company_quotation_follows_the_selected_company_and_membership() {
    run(async {
        let (db, installed) = cloned_sale().await;
        let mut setup = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        admin(&mut setup).await;
        let buyer = world(&mut setup).await;
        let uid = customer(&mut setup, &buyer, "Two-company customer").await;
        let currency = xmlid(&mut setup, "base", "USD").await;
        let other = setup
            .env()
            .records("res.company")
            .unwrap()
            .create(
                &mut setup,
                vec![
                    RawVals::new()
                        .set_cell("name", Cell::Str("Other sales company".into()))
                        .set_cell("currency_id", Cell::Id(currency)),
                ],
            )
            .await
            .unwrap()
            .ids()[0];
        // The other company is the default one; the quotation belongs to the second.
        let user = setup
            .env()
            .records("res.users")
            .unwrap()
            .browse([uid])
            .unwrap();
        user.write(
            &mut setup,
            RawVals::new()
                .set_cell("company_id", Cell::Id(other))
                .set_commands("company_ids", [Command::link(id(other))]),
        )
        .await
        .unwrap();
        let quote = sent_quote(&mut setup, &buyer, RawVals::new()).await;
        setup.commit().await.unwrap();
        drop(setup);

        let orm = policy_orm(&db, &installed).await;
        let session = async |company: i64| {
            orm.begin_opts(
                erp_orm::BeginOptions::new(UserId::new(uid).unwrap())
                    .context(Context::new().with_company_id(company)),
            )
            .await
            .unwrap()
        };
        let mut tx = session(other).await;
        assert!(listed(&mut tx).await.is_empty());
        let refused = offer(&mut tx, quote).await.unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
        tx.rollback().await.unwrap();
        let mut tx = session(buyer.company).await;
        assert_eq!(listed(&mut tx).await, [quote]);
        let reviewed = revision(&mut tx, quote).await;
        tx.rollback().await.unwrap();

        let mut staff = erp_testkit::begin_audited_fixture(&installed, SUPERUSER_ID)
            .await
            .unwrap();
        staff
            .env()
            .records("res.users")
            .unwrap()
            .browse([uid])
            .unwrap()
            .write(
                &mut staff,
                RawVals::new().set_commands("company_ids", [Command::Unlink(id(buyer.company))]),
            )
            .await
            .unwrap();
        staff.commit().await.unwrap();
        drop(staff);

        let orm = policy_orm(&db, &installed).await;
        let mut tx = orm
            .begin_opts(
                erp_orm::BeginOptions::new(UserId::new(uid).unwrap())
                    .context(Context::new().with_company_id(buyer.company)),
            )
            .await
            .unwrap();
        for refused in [
            offer(&mut tx, quote).await.unwrap_err(),
            accept_revision(&mut tx, quote, &reviewed)
                .await
                .unwrap_err(),
        ] {
            assert_eq!(refused.kind(), ErrorKind::Access, "{refused}");
        }
        tx.rollback().await.unwrap();
        unsigned(&orm, quote, "sent").await;
        db.cleanup().await.unwrap();
    });
}
