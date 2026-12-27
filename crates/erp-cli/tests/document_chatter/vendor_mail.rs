// SPDX-License-Identifier: MIT OR Apache-2.0
//! What a buyer sends a vendor from a purchase order: the request, the order and one reminder.
use std::sync::{Arc, OnceLock};

use erp_addon_base::report_job::{PrintableReport, RenderedChunk, ReportBackend, install_backend};
use erp_fields::{Cell, DateTime, Error, ErrorKind, Result, Value};
use erp_modules::{InitOptions, ModuleName};
use erp_orm::{Command, Context, Orm, RawVals, Records, SUPERUSER_ID, Transaction, UserId};
use erp_sdk::BoxFuture;
use erp_sdk::report::DocTree;
use erp_testkit::TestDb;

use super::{create, one_id, run, served_form, served_orm, system, text, user_in};

const DAY: i64 = 86_400_000_000;

/// Lays a document out as its own description, so a test can read what was attached.
struct Describe;

fn unused<T: Send + 'static>() -> BoxFuture<'static, Result<T>> {
    Box::pin(async { Err(Error::user("not part of this test")) })
}

impl ReportBackend for Describe {
    fn reports<'a>(
        &'a self,
        _tx: &'a mut Transaction,
        _model: &'a str,
    ) -> BoxFuture<'a, Result<Vec<PrintableReport>>> {
        unused()
    }
    fn check<'a>(
        &'a self,
        _tx: &'a mut Transaction,
        _report: &'a str,
        _model: &'a str,
        _ids: &'a [i64],
    ) -> BoxFuture<'a, Result<PrintableReport>> {
        unused()
    }
    fn download_url(&self, _report: &str, _ids: &[i64]) -> Result<String> {
        Err(Error::user("not part of this test"))
    }
    fn render<'a>(
        &'a self,
        _tx: &'a mut Transaction,
        _job: i64,
        _report: &'a str,
        _ids: &'a [i64],
    ) -> BoxFuture<'a, Result<RenderedChunk>> {
        unused()
    }
    fn layout(&self, document: DocTree) -> BoxFuture<'_, Result<Vec<u8>>> {
        Box::pin(async move { Ok(format!("{document:?}").into_bytes()) })
    }
    fn merge<'a>(
        &'a self,
        _tx: &'a mut Transaction,
        _job: i64,
        _name: &'a str,
        _parts: &'a [i64],
    ) -> BoxFuture<'a, Result<i64>> {
        unused()
    }
}

struct Shop {
    db: TestDb,
    orm: Orm,
    company: i64,
    buyer: i64,
    /// Has the address `sales@vendor.test`.
    vendor: i64,
    /// Has no address.
    silent: i64,
    product: i64,
}

async fn shop() -> Shop {
    static BACKEND: OnceLock<()> = OnceLock::new();
    BACKEND.get_or_init(|| install_backend(Arc::new(Describe)).unwrap());
    let db = TestDb::create().await.unwrap();
    let system = system(&db);
    let ready = Box::pin(system.initialize(InitOptions::new()))
        .await
        .unwrap();
    assert!(ready.post_commit.is_clean());
    let names = ["purchase", "mail"].map(|name| ModuleName::new(name).unwrap());
    let installed =
        Box::pin(system.button_immediate_install(&system.system_env(Context::new()), &names))
            .await
            .unwrap();
    assert!(
        installed.post_commit.is_clean(),
        "{:?}",
        installed.post_commit
    );
    let orm = installed.orm;
    super::admin_user(&orm).await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let company = one_id(
        &mut tx,
        "SELECT res_id::int8 FROM ir_model_data WHERE module = 'base' AND name = 'main_company'",
    )
    .await;
    let buyer = user_in(
        &mut tx,
        company,
        "vendor_mail_buyer",
        &["base.group_user", "purchase.group_purchase_user"],
    )
    .await;
    let vendor = RawVals::new()
        .set_cell("name", text("Vendor"))
        .set_cell("email", text("sales@vendor.test"));
    let vendor = create(&mut tx, "res.partner", vendor).await;
    let silent = RawVals::new().set_cell("name", text("No address"));
    let silent = create(&mut tx, "res.partner", silent).await;
    let template = RawVals::new().set_cell("name", text("Pallet"));
    let template = create(&mut tx, "product.template", template).await;
    let product = one_id(
        &mut tx,
        &format!("SELECT id::int8 FROM product_product WHERE product_tmpl_id = {template}"),
    )
    .await;
    tx.commit().await.unwrap();
    Shop {
        db,
        orm,
        company,
        buyer,
        vendor,
        silent,
        product,
    }
}

impl Shop {
    async fn begin(&self, served: &Orm) -> Transaction {
        served
            .begin(UserId::new(self.buyer).unwrap())
            .await
            .unwrap()
    }

    /// An order of ten pieces expected in `days` days, with `vals` on its head.
    async fn order(&self, tx: &mut Transaction, vendor: i64, days: i64, vals: RawVals) -> Records {
        let line = RawVals::new()
            .set_cell("product_id", Cell::Id(self.product))
            .set_cell("product_qty", Cell::Decimal(10.into()))
            .set_cell("price_unit", Cell::Decimal(1_000_000.into()))
            .set_cell(
                "date_planned",
                Cell::DateTime(DateTime::from_micros(DateTime::now().micros() + days * DAY)),
            );
        let vals = vals
            .set_cell("partner_id", Cell::Id(vendor))
            .set_cell("company_id", Cell::Id(self.company))
            .set_commands("order_line", [Command::create(line)]);
        tx.env()
            .records("purchase.order")
            .unwrap()
            .create(tx, vec![vals])
            .await
            .unwrap()
    }
}

/// Send the dialog as it opens, to `email_to` instead of the vendor's address when given.
async fn send(tx: &mut Transaction, order: &Records, email_to: Option<&str>) -> Result<()> {
    let mut vals = RawVals::new();
    if let Some(address) = email_to {
        vals = vals.set_cell("email_to", text(address));
    }
    let wizard = tx
        .env()
        .with_context([("default_order_id", Value::Int(order.ids()[0]))])
        .records("purchase.rfq.send")?
        .create(tx, vec![vals])
        .await?;
    wizard
        .call::<_, Value>(tx, "action_send_rfq", ())
        .await
        .map(drop)
}

/// Recipient, subject, body, state and attached files of every mail of an order, oldest first.
async fn mails(
    tx: &mut Transaction,
    order: &Records,
) -> Vec<(String, String, String, String, Vec<String>)> {
    tx.flush().await.unwrap();
    tx.query(
        "SELECT o.recipient::text, o.subject::text, o.body::text, o.state::text,
                ARRAY(SELECT a.filename || ' ' || a.mime_type FROM mail_outgoing_attachment a
                      WHERE a.outgoing_id = o.id ORDER BY a.id)
           FROM mail_outgoing o JOIN mail_message m ON m.id = o.message_id
          WHERE o.source_model = 'purchase.order' AND o.source_id = $1
            AND m.message_type = 'email_outgoing' ORDER BY o.id",
        &[&order.ids()[0]],
    )
    .await
    .unwrap()
    .iter()
    .map(|row| (row.get(0), row.get(1), row.get(2), row.get(3), row.get(4)))
    .collect()
}

async fn value(tx: &mut Transaction, order: &Records, field: &str) -> Cell {
    order.cell(tx, field).await.unwrap()
}

async fn name(tx: &mut Transaction, order: &Records) -> String {
    match value(tx, order, "name").await {
        Cell::Str(name) => name.to_string(),
        other => panic!("{other:?}"),
    }
}

#[test]
fn a_vendor_is_emailed_the_request_the_order_and_one_reminder() {
    run(async {
        let shop = shop().await;
        let served = served_orm(&shop.orm, &shop.db).await;
        let mut tx = shop.begin(&served).await;
        let order = shop.order(&mut tx, shop.vendor, 5, RawVals::new()).await;
        let number = name(&mut tx, &order).await;

        // a wrong address sends nothing, and the request is not marked as sent
        let refused = send(&mut tx, &order, Some("not-an-address")).await;
        assert_eq!(refused.unwrap_err().kind(), ErrorKind::Validation);
        assert_eq!(value(&mut tx, &order, "state").await, text("draft"));
        assert_eq!(mails(&mut tx, &order).await, []);

        send(&mut tx, &order, None).await.unwrap();
        assert_eq!(value(&mut tx, &order, "state").await, text("sent"));
        let sent = mails(&mut tx, &order).await;
        let [(recipient, subject, body, state, files)] = sent.as_slice() else {
            panic!("{sent:?}")
        };
        assert_eq!(recipient, "sales@vendor.test");
        assert_eq!(*subject, format!("Request for Quotation {number}"));
        assert!(body.contains("our Request for Quotation"), "{body}");
        assert!(
            !body.contains("10,000,000"),
            "our estimate stays ours: {body}"
        );
        assert_eq!(state, "pending");
        assert_eq!(
            *files,
            [format!("Quotation request - {number}.pdf application/pdf")]
        );
        let content: Vec<u8> = tx
            .query("SELECT content FROM mail_outgoing_attachment", &[])
            .await
            .unwrap()[0]
            .get(0);
        assert!(String::from_utf8(content).unwrap().contains(&number));

        let () = order.call(&mut tx, "button_confirm", ()).await.unwrap();
        send(&mut tx, &order, None).await.unwrap();
        let sent = mails(&mut tx, &order).await;
        assert_eq!(sent.len(), 2, "{sent:?}");
        assert_eq!(sent[1].1, format!("Purchase Order {number}"));
        assert_eq!(
            sent[1].4,
            [format!("Purchase Order - {number}.pdf application/pdf")]
        );
        assert_eq!(value(&mut tx, &order, "state").await, text("purchase"));

        // the button reminds once
        let remind = "action_send_receipt_reminder";
        let _: Value = order.call(&mut tx, remind, ()).await.unwrap();
        let sent = mails(&mut tx, &order).await;
        assert_eq!(sent.len(), 3, "{sent:?}");
        assert_eq!(sent[2].0, "sales@vendor.test");
        assert!(sent[2].1.contains(&number), "{sent:?}");
        let expected: String = tx
            .query(
                "SELECT (o.date_planned AT TIME ZONE 'UTC' AT TIME ZONE c.tz)::date::text
                   FROM purchase_order o JOIN res_company c ON c.id = o.company_id WHERE o.id = $1",
                &[&order.ids()[0]],
            )
            .await
            .unwrap()[0]
            .get(0);
        assert!(sent[2].2.contains(&expected), "{sent:?}");
        assert_eq!(sent[2].4, Vec::<String>::new());
        let reminded = "mail_reminder_confirmed";
        assert_eq!(value(&mut tx, &order, reminded).await, Cell::Bool(true));
        let again = order.call::<_, Value>(&mut tx, remind, ()).await;
        assert_eq!(again.unwrap_err().kind(), ErrorKind::UserError);
        assert_eq!(mails(&mut tx, &order).await.len(), 3);

        // without an address there is no reminder, and the order does not say there was one
        let order = shop.order(&mut tx, shop.silent, 5, RawVals::new()).await;
        let () = order.call(&mut tx, "button_confirm", ()).await.unwrap();
        let refused = order.call::<_, Value>(&mut tx, remind, ()).await;
        let refused = refused.unwrap_err();
        assert!(refused.message().contains("email address"), "{refused:?}");
        assert_eq!(value(&mut tx, &order, reminded).await, Cell::Bool(false));
        assert_eq!(mails(&mut tx, &order).await, []);
        tx.rollback().await.unwrap();
        drop(tx);

        let form = "purchase.purchase_order_form";
        let form = served_form(&shop.orm, &shop.db, shop.buyer, "purchase.order", form)
            .await
            .to_string();
        for shown in ["action_open_rfq_send", remind, "receipt_reminder_email"] {
            assert!(form.contains(shown), "{shown}");
        }
        drop(served);
        drop(shop.orm);
        shop.db.cleanup().await.unwrap();
    });
}

const REMINDER: &str = "purchase_mail.receipt_reminder";

/// Run every due reminder job once, as the server's job runner does.
async fn run_reminders(served: &Orm) -> usize {
    let runner = erp_orm::jobs::JobRunner::builder(
        served.clone(),
        erp_security::jobs::SecurityJobPrincipalResolver,
    )
    .exclude_elevated()
    .build()
    .unwrap();
    let mut ran = 0;
    for job in runner.claim(16).await.unwrap() {
        if job.kind().name == REMINDER {
            runner.run_claimed(job).await.unwrap();
            ran += 1;
        }
    }
    ran
}

/// Hours until the reminder job of an order runs, and none when it has no job.
async fn next_look(tx: &mut Transaction, order: &Records) -> Option<f64> {
    let key = format!("order:{}", order.ids()[0]);
    let rows = tx
        .query(
            "SELECT (extract(epoch FROM run_after - clock_timestamp()) / 3600)::float8
               FROM erp_job WHERE kind = $1 AND dedup_key = $2 AND state <> 'dead'",
            &[&REMINDER, &key],
        )
        .await
        .unwrap();
    assert!(rows.len() < 2, "one job per order");
    rows.first().map(|row| row.get(0))
}

#[test]
fn an_order_that_asks_for_it_reminds_its_vendor_once_before_the_goods_are_due() {
    run(async {
        let shop = shop().await;
        let served = served_orm(&shop.orm, &shop.db).await;
        let ask = |days: i32| {
            RawVals::new()
                .set_cell("receipt_reminder_email", Cell::Bool(true))
                .set_cell("reminder_date_before_receipt", Cell::Int(days))
        };
        let mut tx = shop.begin(&served).await;
        let due = shop.order(&mut tx, shop.vendor, 2, ask(3)).await;
        let early = shop.order(&mut tx, shop.vendor, 10, ask(3)).await;
        let late = shop.order(&mut tx, shop.vendor, -2, ask(3)).await;
        let silent = shop.order(&mut tx, shop.silent, 2, ask(3)).await;
        let received = shop.order(&mut tx, shop.vendor, 2, ask(3)).await;
        let unasked = shop.order(&mut tx, shop.vendor, 2, RawVals::new()).await;
        for order in [&due, &early, &late, &silent, &received, &unasked] {
            assert_eq!(next_look(&mut tx, order).await, None);
            let () = order.call(&mut tx, "button_confirm", ()).await.unwrap();
        }
        assert_eq!(next_look(&mut tx, &unasked).await, None);
        let lines = received.related(&mut tx, "order_line").await.unwrap();
        tx.execute(
            "UPDATE purchase_order_line SET qty_received = product_qty WHERE id = ANY($1)",
            &[&lines.ids()],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        assert_eq!(run_reminders(&served).await, 5);
        // the due reminder is gone; the others were looked at and are not due again today
        assert_eq!(run_reminders(&served).await, 0);

        let mut tx = shop.begin(&served).await;
        let env = tx.env();
        let again = |order: &Records| {
            env.records("purchase.order")
                .unwrap()
                .browse(order.ids())
                .unwrap()
        };
        let reminded = "mail_reminder_confirmed";
        for (order, mailed, waits) in [
            (&due, 1, false),
            (&early, 0, true),
            (&late, 0, true),
            (&silent, 0, true),
            (&received, 0, false),
            (&unasked, 0, false),
        ] {
            let order = again(order);
            assert_eq!(mails(&mut tx, &order).await.len(), mailed);
            let flag = value(&mut tx, &order, reminded).await;
            assert_eq!(flag, Cell::Bool(mailed == 1));
            let next = next_look(&mut tx, &order).await;
            assert_eq!(next.is_some(), waits);
            assert!(next.is_none_or(|hours| hours > 23.0), "{next:?}");
            // a second look sends nothing more
            let look: bool = order.call(&mut tx, "_remind_when_due", ()).await.unwrap();
            assert_eq!(look, waits);
            assert_eq!(mails(&mut tx, &order).await.len(), mailed);
        }
        // asked for after the confirmation, and brought forward
        for order in [&unasked, &early] {
            let order = again(order);
            order.write(&mut tx, ask(12)).await.unwrap();
            let next = next_look(&mut tx, &order).await.unwrap();
            assert!(next < 1.0, "{next}");
        }
        tx.commit().await.unwrap();
        drop(tx);
        assert_eq!(run_reminders(&served).await, 2);
        let mut tx = shop.begin(&served).await;
        for order in [&unasked, &early] {
            assert_eq!(mails(&mut tx, order).await.len(), 1);
        }
        tx.rollback().await.unwrap();
        drop(tx);
        drop(served);
        drop(shop.orm);
        shop.db.cleanup().await.unwrap();
    });
}
