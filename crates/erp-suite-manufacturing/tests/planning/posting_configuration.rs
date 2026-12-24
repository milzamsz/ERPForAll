// SPDX-License-Identifier: MIT OR Apache-2.0
//! Posting book and rule changes through the same ORM commands as the two forms.
#[path = "interim_sales.rs"]
mod interim_sales;
use super::*;
use erp_fields::Decimal;
use erp_orm::Context;

fn text(value: &str) -> Cell {
    Cell::Str(value.into())
}

async fn account(tx: &mut Transaction, company: i64, code: &str, kind: &str) -> i64 {
    create(
        tx,
        "account.account",
        RawVals::new()
            .set_cell("name", text(code))
            .set_cell("code", text(code))
            .set_cell("account_type", text(kind))
            .set_commands(
                "company_ids",
                [Command::link(RecId::from_real(company).unwrap())],
            ),
    )
    .await
    .int()
    .unwrap()
}

struct Config {
    company: i64,
    book: i64,
    item: i64,
    today: Date,
}

impl Config {
    async fn setup(tx: &mut Transaction) -> Self {
        let company = xid(tx, "base", "main_company").await;
        ensure_admin(tx, company).await;
        let today = erp_addon_base::company_calendar::business_date(tx, company)
            .await
            .unwrap();
        book(tx, company, Date::from_days(today.days() - 5), "average").await;
        let book = tx
            .query(
                "SELECT id FROM stock_posting_book WHERE company_id=$1 AND published AND purpose='primary'",
                &[&company],
            )
            .await
            .unwrap()[0]
            .get(0);
        let item = create(
            tx,
            "product.product",
            RawVals::new()
                .set_cell("name", text("Distribution sample"))
                .set_cell("type", text("consu"))
                .set_cell("is_storable", Cell::Bool(true)),
        )
        .await
        .int()
        .unwrap();
        Self {
            company,
            book,
            item,
            today,
        }
    }

    fn ledger(&self, tx: &Transaction) -> Records {
        tx.env()
            .records("stock.posting.book")
            .unwrap()
            .browse([self.book])
            .unwrap()
    }

    fn rule(&self, name: &str) -> RawVals {
        RawVals::new()
            .set_cell("name", text(name))
            .set_cell("company_id", Cell::Id(self.company))
            .set_cell("effective_from", Cell::Date(self.today))
            .set_cell("reason", text("Allocate costs by purpose"))
    }

    async fn preview(
        &self,
        tx: &mut Transaction,
        event: &str,
        loss: Option<i64>,
        day: Date,
    ) -> String {
        let record = create(
            tx,
            "stock.posting.preview",
            RawVals::new()
                .set_cell("book_id", Cell::Id(self.book))
                .set_cell("product_id", Cell::Id(self.item))
                .set_cell("accounting_date", Cell::Date(day))
                .set_cell("loss_location_id", loss.map_or(Cell::Null, Cell::Id))
                .set_cell("event", text(event)),
        )
        .await;
        let Cell::Str(message) = record.cell(tx, "result").await.unwrap() else {
            unreachable!("The posting preview should produce text")
        };
        message.to_string()
    }
}

async fn refused(tx: &mut Transaction, records: &Records, values: RawVals) {
    let result = tx
        .savepoint(async |tx| records.write(tx, values).await)
        .await;
    assert!(result.is_err());
}

#[test]
fn published_book_accepts_draft_rule_commands_and_checks_the_childs_own_lock() {
    run(|| async {
        let (_db, initial) = installed(&["valuation"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let f = Config::setup(&mut tx).await;
        let ledger = f.ledger(&tx);
        let command = |cmd| RawVals::new().set_commands("rule_ids", [cmd]);
        ledger
            .write(&mut tx, command(Command::Create(f.rule("Draft"))))
            .await
            .unwrap();
        let draft = ledger.related(&mut tx, "rule_ids").await.unwrap();
        let id = RecId::from_real(draft.int().unwrap()).unwrap();
        assert_eq!(
            draft.cell(&mut tx, "published").await.unwrap(),
            Cell::Bool(false)
        );
        ledger
            .write(
                &mut tx,
                command(Command::Update(
                    id,
                    RawVals::new().set_cell("name", text("Edited")),
                )),
            )
            .await
            .unwrap();
        assert_eq!(draft.cell(&mut tx, "name").await.unwrap(), text("Edited"));
        ledger
            .write(&mut tx, command(Command::Delete(id)))
            .await
            .unwrap();
        assert!(
            ledger
                .related(&mut tx, "rule_ids")
                .await
                .unwrap()
                .is_empty()
        );
        let expense = account(&mut tx, f.company, "INV6401", "expense").await;
        ledger
            .write(
                &mut tx,
                command(Command::Create(
                    f.rule("Published")
                        .set_cell("adjustment_id", Cell::Id(expense)),
                )),
            )
            .await
            .unwrap();
        let rule = ledger.related(&mut tx, "rule_ids").await.unwrap();
        rule.call::<_, ()>(&mut tx, "action_publish", ())
            .await
            .unwrap();
        let id = RecId::from_real(rule.int().unwrap()).unwrap();
        refused(
            &mut tx,
            &ledger,
            command(Command::Update(
                id,
                RawVals::new().set_cell("variant_id", Cell::Id(f.item)),
            )),
        )
        .await;
        refused(&mut tx, &ledger, command(Command::Delete(id))).await;
        assert_eq!(rule.cell(&mut tx, "variant_id").await.unwrap(), Cell::Null);
        assert_eq!(
            ledger.cell(&mut tx, "published").await.unwrap(),
            Cell::Bool(true)
        );
        // A parent edit in the same form save must still pass the book's retirement checks.
        refused(
            &mut tx,
            &ledger,
            command(Command::Create(f.rule("Must roll back")))
                .set_cell(
                    "effective_to",
                    Cell::Date(Date::from_days(f.today.days() + 1)),
                )
                .set_cell("change_reason", text("Retirement attempt")),
        )
        .await;
        assert_eq!(ledger.related(&mut tx, "rule_ids").await.unwrap().len(), 1);
    });
}

#[test]
fn dated_changes_preserve_prior_accounts_and_immutable_history_under_real_permissions() {
    run(|| async {
        let (db, initial) = installed(&["valuation"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let f = Config::setup(&mut tx).await;
        let manager_group = xid(&mut tx, "account", "group_account_manager").await;
        let manager = staff(&mut tx, f.company, manager_group, "posting-manager").await;
        let reader_group = xid(&mut tx, "account", "group_account_readonly").await;
        let reader = staff(&mut tx, f.company, reader_group, "posting-reader").await;
        let cost = account(&mut tx, f.company, "INV6402", "expense").await;
        let work = account(&mut tx, f.company, "INV1402", "asset_current").await;
        tx.commit().await.unwrap();
        drop(tx);
        let orm = policy_orm(&db, &initial).await;
        let context = Context::new().with_company_id(f.company);
        let mut tx = orm
            .begin_with(UserId::new(reader).unwrap(), context.clone())
            .await
            .unwrap();
        let ledger = f.ledger(&tx);
        let corrected = RawVals::new()
            .set_cell("cogs_id", Cell::Id(cost))
            .set_cell("wip_id", Cell::Id(work))
            .set_cell("change_from", Cell::Date(f.today))
            .set_cell(
                "change_reason",
                text("Enable production and revise delivery expense"),
            );
        refused(&mut tx, &ledger, corrected.clone()).await;
        tx.rollback().await.unwrap();
        drop(tx);
        let mut tx = orm
            .begin_with(UserId::new(manager).unwrap(), context)
            .await
            .unwrap();
        let ledger = f.ledger(&tx);
        let guidance = ledger.cell(&mut tx, "account_guidance").await.unwrap();
        assert!(matches!(guidance, Cell::Str(ref s) if s.to_lowercase().contains("manufactur")));
        let initial_count = ledger.related(&mut tx, "revision_ids").await.unwrap().len();
        assert!(initial_count >= 2);
        refused(
            &mut tx,
            &ledger,
            RawVals::new().set_cell("name", text("No reason")),
        )
        .await;
        refused(
            &mut tx,
            &ledger,
            corrected.clone().set_cell("asset_id", Cell::Id(cost)),
        )
        .await;
        assert_eq!(
            ledger.related(&mut tx, "revision_ids").await.unwrap().len(),
            initial_count
        );
        ledger.write(&mut tx, corrected).await.unwrap();
        ledger
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("name", text("Updated cost control"))
                    .set_cell("change_reason", text("Clarify the purpose")),
            )
            .await
            .unwrap();
        assert_eq!(
            ledger.cell(&mut tx, "wip_id").await.unwrap(),
            Cell::Id(work)
        );
        assert_eq!(
            ledger.cell(&mut tx, "name").await.unwrap(),
            text("Updated cost control")
        );
        tx.flush().await.unwrap();
        let rows = tx.query(
            "SELECT id,effective_from,before_values::jsonb->>'cogs_id',after_values::jsonb->>'cogs_id',actor_id,actor_name,changed_at IS NOT NULL
             FROM stock_posting_revision WHERE book_id=$1 AND rule_id IS NULL AND reason=$2",
            &[&f.book, &"Enable production and revise delivery expense"],
        ).await.unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get::<_, Date>(1), f.today);
        assert_ne!(rows[0].get::<_, String>(2), cost.to_string());
        assert_eq!(rows[0].get::<_, String>(3), cost.to_string());
        assert_eq!(rows[0].get::<_, i64>(4), manager);
        assert!(rows[0].get::<_, String>(5).contains("posting-manager"));
        assert!(rows[0].get::<_, bool>(6));
        let revision = tx
            .env()
            .records("stock.posting.revision")
            .unwrap()
            .browse([rows[0].get::<_, i64>(0)])
            .unwrap();
        refused(
            &mut tx,
            &revision,
            RawVals::new().set_cell("reason", text("Overwrite")),
        )
        .await;
        assert!(
            tx.savepoint(async |tx| revision.unlink(tx).await)
                .await
                .is_err()
        );
        tx.commit().await.unwrap();
        drop(tx);
        let mut tx = initial.begin(SUPERUSER_ID).await.unwrap();
        let old = f
            .preview(
                &mut tx,
                "delivery",
                None,
                Date::from_days(f.today.days() - 1),
            )
            .await;
        assert!(old.contains("INV6100"), "{old}");
        let new = f.preview(&mut tx, "delivery", None, f.today).await;
        assert!(new.contains("INV6402"), "{new}");
    });
}

impl Config {
    async fn purchase(&self, tx: &mut Transaction) -> (Records, Records) {
        let supplier = create(
            tx,
            "res.partner",
            RawVals::new().set_cell("name", text("Stock vendor")),
        )
        .await;
        let order = create(
            tx,
            "purchase.order",
            RawVals::new()
                .set_cell("company_id", Cell::Id(self.company))
                .set_cell("partner_id", Cell::Id(supplier.int().unwrap()))
                .set_commands(
                    "order_line",
                    [Command::Create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(self.item))
                            .set_cell("product_qty", Cell::Decimal(8.into()))
                            .set_cell("price_unit", Cell::Decimal(15.into())),
                    )],
                ),
        )
        .await;
        let order = order.with_env(tx.env().with_company(self.company).unwrap());
        order.call::<_, ()>(tx, "button_confirm", ()).await.unwrap();
        let incoming = order.related(tx, "direct_receipt_id").await.unwrap();
        (order, incoming)
    }

    async fn publish(&self, tx: &mut Transaction, values: RawVals) -> Records {
        let rule = create(
            tx,
            "stock.posting.rule",
            values.set_cell("book_id", Cell::Id(self.book)),
        )
        .await;
        rule.call::<_, ()>(tx, "action_publish", ()).await.unwrap();
        rule
    }

    async fn transfer(&self, tx: &mut Transaction, operation: Cell, src: i64, dst: i64) -> Records {
        let doc = create(
            tx,
            "stock.picking",
            RawVals::new()
                .set_cell("company_id", Cell::Id(self.company))
                .set_cell("picking_type_id", operation)
                .set_cell("location_id", Cell::Id(src))
                .set_cell("location_dest_id", Cell::Id(dst))
                .set_commands(
                    "move_ids",
                    [Command::Create(
                        RawVals::new()
                            .set_cell("product_id", Cell::Id(self.item))
                            .set_cell("product_uom_qty", Cell::Decimal(Decimal::ONE)),
                    )],
                ),
        )
        .await;
        doc.call::<_, ()>(tx, "action_assign", ()).await.unwrap();
        doc.call::<_, ()>(tx, "button_validate", ()).await.unwrap();
        doc
    }

    async fn counterpart(&self, tx: &mut Transaction, event: &str) -> i64 {
        tx.query(
            "SELECT counterpart_account_id FROM stock_cost_distribution
             WHERE book_id=$1 AND product_id=$2 AND event=$3 ORDER BY id DESC LIMIT 1",
            &[&self.book, &self.item, &event],
        )
        .await
        .unwrap()[0]
            .get(0)
    }

    async fn purpose(&self, tx: &mut Transaction, name: &str) -> i64 {
        create(
            tx,
            "stock.location",
            RawVals::new()
                .set_cell("name", text(name))
                .set_cell("company_id", Cell::Id(self.company))
                .set_cell("usage", text("inventory")),
        )
        .await
        .int()
        .unwrap()
    }
}

async fn stock_fixture() -> (erp_testkit::TestDb, Config, Transaction) {
    let (db, initial) = installed(&["valuation", "purchase_stock"], false).await;
    let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
        .await
        .unwrap();
    let f = Config::setup(&mut tx).await;
    let system = xid(&mut tx, "base", "group_system").await;
    let operator = staff(&mut tx, f.company, system, "inventory-operator").await;
    let internal = xid(&mut tx, "base", "group_user").await;
    let locations = xid(&mut tx, "stock", "group_stock_multi_locations").await;
    tx.env()
        .records("res.groups")
        .unwrap()
        .browse([internal])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_commands(
                "implied_ids",
                [Command::link(RecId::from_real(locations).unwrap())],
            ),
        )
        .await
        .unwrap();
    tx.commit().await.unwrap();
    drop(tx);
    let orm = policy_orm(&db, &initial).await;
    let tx = orm
        .begin_with(
            UserId::new(operator).unwrap(),
            Context::new().with_company_id(f.company),
        )
        .await
        .unwrap();
    (db, f, tx)
}

#[test]
fn posting_rules_share_loss_destinations_across_transfers_scrap_returns_and_counts() {
    run(|| async {
        let (_db, f, mut tx) = stock_fixture().await;
        let supplies = f.purpose(&mut tx, "Internal use").await;
        let samples = f.purpose(&mut tx, "Samples").await;
        let unmatched = f.purpose(&mut tx, "Other losses").await;
        let internal = account(&mut tx, f.company, "INV6501", "expense").await;
        let campaign = account(&mut tx, f.company, "INV6502", "expense").await;
        for (name, location, expense) in [
            ("Use in office", supplies, internal),
            ("Free sample", samples, campaign),
        ] {
            f.publish(
                &mut tx,
                f.rule(name)
                    .set_cell("loss_location_id", Cell::Id(location))
                    .set_cell("adjustment_id", Cell::Id(expense)),
            )
            .await;
            let preview = f
                .preview(&mut tx, "inventory_loss", Some(location), f.today)
                .await;
            assert!(preview.contains(name), "{preview}");
        }
        let fallback = f
            .preview(&mut tx, "inventory_loss", Some(unmatched), f.today)
            .await;
        assert!(fallback.contains("INV6200"), "{fallback}");
        // A product-specific rule takes precedence over a more general destination rule.
        let later = Date::from_days(f.today.days() + 1);
        f.publish(
            &mut tx,
            f.rule("Product exception")
                .set_cell("effective_from", Cell::Date(later))
                .set_cell("variant_id", Cell::Id(f.item))
                .set_cell("event", text("inventory_loss"))
                .set_cell("adjustment_id", Cell::Id(internal)),
        )
        .await;
        let matched = f
            .preview(&mut tx, "inventory_loss", Some(samples), later)
            .await;
        assert!(matched.contains("Product exception"), "{matched}");
        let customer = xid(&mut tx, "stock", "stock_location_customers").await;
        let invalid = f
            .rule("Not an inventory loss location")
            .set_cell("book_id", Cell::Id(f.book))
            .set_cell("loss_location_id", Cell::Id(customer));
        let rules = tx.env().records("stock.posting.rule").unwrap();
        assert!(
            tx.savepoint(async |tx| rules.create(tx, vec![invalid]).await)
                .await
                .is_err()
        );
        let ledger = f.ledger(&tx);
        let default_loss = ledger
            .related(&mut tx, "adjustment_id")
            .await
            .unwrap()
            .int()
            .unwrap();
        let (_, receipt) = f.purchase(&mut tx).await;
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let source = receipt.related(&mut tx, "location_dest_id").await.unwrap();
        let stock = source.int().unwrap();
        let warehouse = source.related(&mut tx, "warehouse_id").await.unwrap();
        let out = warehouse.cell(&mut tx, "out_type_id").await.unwrap();
        let incoming = receipt.cell(&mut tx, "picking_type_id").await.unwrap();
        f.transfer(&mut tx, out.clone(), stock, supplies).await;
        assert_eq!(f.counterpart(&mut tx, "inventory_loss").await, internal);
        f.transfer(&mut tx, incoming, supplies, stock).await;
        assert_eq!(f.counterpart(&mut tx, "inventory_gain").await, internal);
        f.transfer(&mut tx, out, stock, samples).await;
        assert_eq!(f.counterpart(&mut tx, "inventory_loss").await, campaign);
        let scrap = create(
            &mut tx,
            "stock.scrap",
            RawVals::new()
                .set_cell("company_id", Cell::Id(f.company))
                .set_cell("product_id", Cell::Id(f.item))
                .set_cell("location_id", Cell::Id(stock))
                .set_cell("scrap_location_id", Cell::Id(supplies))
                .set_cell("scrap_qty", Cell::Decimal(Decimal::ONE)),
        )
        .await;
        scrap
            .call::<_, ()>(&mut tx, "action_validate", ())
            .await
            .unwrap();
        assert_eq!(f.counterpart(&mut tx, "inventory_loss").await, internal);
        let quant_id: i64 = tx
            .query(
                "SELECT id FROM stock_quant WHERE product_id=$1 AND location_id=$2 AND quantity=6",
                &[&f.item, &stock],
            )
            .await
            .unwrap()[0]
            .get(0);
        let quant = tx
            .env()
            .records("stock.quant")
            .unwrap()
            .browse([quant_id])
            .unwrap();
        quant
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("inventory_quantity", Cell::Decimal(5.into()))
                    .set_cell("inventory_quantity_set", Cell::Bool(true))
                    .set_cell("inventory_note", text("One missing from the shelf")),
            )
            .await
            .unwrap();
        quant
            .call::<_, ()>(&mut tx, "action_apply_inventory", ())
            .await
            .unwrap();
        assert_eq!(f.counterpart(&mut tx, "inventory_loss").await, default_loss);
        let destinations = tx
            .query(
                "SELECT id FROM stock_location WHERE company_id=$1 AND is_count_location",
                &[&f.company],
            )
            .await
            .unwrap();
        assert_eq!(destinations.len(), 1);
        assert!(![supplies, samples, unmatched].contains(&destinations[0].get(0)));
    });
}

#[test]
fn stock_on_hand_blocks_asset_changes_but_a_later_expense_change_preserves_the_journal() {
    run(|| async {
        let (_db, f, mut tx) = stock_fixture().await;
        // Two local dates in one test transaction, without sleeping or backdating journals.
        let company = tx
            .env()
            .records("res.company")
            .unwrap()
            .browse([f.company])
            .unwrap();
        company
            .write(
                &mut tx,
                RawVals::new().set_cell("tz", text("Pacific/Pago_Pago")),
            )
            .await
            .unwrap();
        tx.flush().await.unwrap();
        let first_day = erp_addon_base::company_calendar::business_date(&mut tx, f.company)
            .await
            .unwrap();
        let (_, receipt) = f.purchase(&mut tx).await;
        receipt
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        let stock = receipt.related(&mut tx, "location_dest_id").await.unwrap();
        let out = stock
            .related(&mut tx, "warehouse_id")
            .await
            .unwrap()
            .cell(&mut tx, "out_type_id")
            .await
            .unwrap();
        let customer = xid(&mut tx, "stock", "stock_location_customers").await;
        let delivery = f
            .transfer(&mut tx, out.clone(), stock.int().unwrap(), customer)
            .await;
        let original = f.counterpart(&mut tx, "delivery").await;
        let ledger = f.ledger(&tx);
        let asset = account(&mut tx, f.company, "INV1502", "asset_current").await;
        let cost = account(&mut tx, f.company, "INV6503", "expense_direct_cost").await;
        company
            .write(
                &mut tx,
                RawVals::new().set_cell("tz", text("Pacific/Kiritimati")),
            )
            .await
            .unwrap();
        tx.flush().await.unwrap();
        let tomorrow = erp_addon_base::company_calendar::business_date(&mut tx, f.company)
            .await
            .unwrap();
        assert!(tomorrow > first_day);
        let edit = RawVals::new()
            .set_cell("change_from", Cell::Date(tomorrow))
            .set_cell("change_reason", text("New account from next day"));
        refused(
            &mut tx,
            &ledger,
            edit.clone().set_cell("asset_id", Cell::Id(asset)),
        )
        .await;
        ledger
            .write(&mut tx, edit.set_cell("cogs_id", Cell::Id(cost)))
            .await
            .unwrap();
        let past = f.preview(&mut tx, "delivery", None, first_day).await;
        let next = f.preview(&mut tx, "delivery", None, tomorrow).await;
        assert!(past.contains("INV6100"), "{past}");
        assert!(next.contains("INV6503"), "{next}");
        assert_eq!(f.counterpart(&mut tx, "delivery").await, original);
        let rows = tx
            .query(
                "SELECT l.account_id FROM stock_cost_distribution d
             JOIN account_move_line l ON l.move_id=d.account_move_id
             WHERE d.book_id=$1 AND d.product_id=$2 AND d.event='delivery' AND l.debit>0",
                &[&f.book, &f.item],
            )
            .await
            .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].get::<_, i64>(0), original);
        f.transfer(&mut tx, out, stock.int().unwrap(), customer)
            .await;
        assert_eq!(f.counterpart(&mut tx, "delivery").await, cost);
        let action: Value = delivery.call(&mut tx, "action_return", ()).await.unwrap();
        let Value::Map(result) = action else {
            unreachable!("Return form expected")
        };
        let Some(Value::Int(id)) = result.get("res_id") else {
            unreachable!("Return transfer expected")
        };
        let reversal = delivery.browse([*id]).unwrap();
        reversal
            .call::<_, ()>(&mut tx, "action_return_all", ())
            .await
            .unwrap();
        reversal
            .call::<_, ()>(&mut tx, "action_assign", ())
            .await
            .unwrap();
        reversal
            .call::<_, ()>(&mut tx, "button_validate", ())
            .await
            .unwrap();
        assert_eq!(f.counterpart(&mut tx, "customer_return").await, original);
    });
}

#[test]
fn receipt_rules_supply_bill_clearing_both_before_and_after_the_goods_arrive() {
    run(|| async {
        let (_db, f, mut tx) = stock_fixture().await;
        account(&mut tx, f.company, "211000", "liability_payable").await;
        let expense = account(&mut tx, f.company, "600000", "expense").await;
        create(
            &mut tx,
            "account.journal",
            RawVals::new()
                .set_cell("name", text("Supplier bills"))
                .set_cell("type", text("purchase"))
                .set_cell("company_id", Cell::Id(f.company))
                .set_cell("code", text("BILL"))
                .set_cell("default_account_id", Cell::Id(expense)),
        )
        .await;
        let clearing = account(&mut tx, f.company, "INV2201", "liability_current").await;
        let rule = f
            .publish(
                &mut tx,
                f.rule("Inbound clearing")
                    .set_cell("event", text("receipt"))
                    .set_cell("grni_id", Cell::Id(clearing)),
            )
            .await;
        let preview = f.preview(&mut tx, "receipt", None, f.today).await;
        assert!(
            preview.contains("INV2201") && preview.contains("Inbound clearing"),
            "{preview}"
        );
        let item = tx
            .env()
            .records("product.product")
            .unwrap()
            .browse([f.item])
            .unwrap();
        item.write(
            &mut tx,
            RawVals::new().set_cell("purchase_method", text("purchase")),
        )
        .await
        .unwrap();
        for first_bill in [true, false] {
            let (order, receipt) = f.purchase(&mut tx).await;
            if !first_bill {
                receipt
                    .call::<_, ()>(&mut tx, "button_validate", ())
                    .await
                    .unwrap();
            }
            let result: Value = order
                .call(&mut tx, "action_create_vendor_bill", ())
                .await
                .unwrap();
            let Value::Json(action) = result else {
                unreachable!("Expected a vendor bill action")
            };
            let id = action["res_id"].as_i64().unwrap();
            let bill = tx
                .env()
                .with_company(f.company)
                .unwrap()
                .records("account.move")
                .unwrap()
                .browse([id])
                .unwrap();
            bill.call::<_, ()>(&mut tx, "action_post", ())
                .await
                .unwrap();
            if first_bill {
                receipt
                    .call::<_, ()>(&mut tx, "button_validate", ())
                    .await
                    .unwrap();
            }
            let rows = tx.query(
                "SELECT c.account_id,d.grni_account_id,l.account_id FROM stock_cost_bill_clearing c
                 JOIN stock_cost_distribution d ON d.purchase_line_id=c.purchase_line_id AND d.event='receipt'
                 JOIN account_move_line l ON l.id=c.bill_line_id
                 WHERE c.bill_id=$1 AND d.book_id=$2",
                &[&id,&f.book],
            ).await.unwrap();
            assert_eq!(rows.len(), 1);
            for column in 0..3 {
                assert_eq!(rows[0].get::<_, i64>(column), clearing);
            }
        }
        let replacement = account(&mut tx, f.company, "INV2202", "liability_current").await;
        let tomorrow = Date::from_days(f.today.days() + 1);
        rule.write(
            &mut tx,
            RawVals::new()
                .set_cell("grni_id", Cell::Id(replacement))
                .set_cell(
                    "change_reason",
                    text("Use the new clearing account for new lines"),
                )
                .set_cell("change_from", Cell::Date(tomorrow)),
        )
        .await
        .unwrap();
        let old = f.preview(&mut tx, "receipt", None, f.today).await;
        let new = f.preview(&mut tx, "receipt", None, tomorrow).await;
        assert!(old.contains("INV2201") && new.contains("INV2202"));
        let historical = tx
            .query(
                "SELECT DISTINCT account_id FROM stock_cost_bill_clearing WHERE product_id=$1",
                &[&f.item],
            )
            .await
            .unwrap();
        assert_eq!(historical.len(), 1);
        assert_eq!(historical[0].get::<_, i64>(0), clearing);
    });
}

#[test]
fn neither_the_preview_nor_the_rule_accepts_a_vendor_bill_event() {
    run(|| async {
        let (_db, initial) = installed(&["valuation"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let f = Config::setup(&mut tx).await;
        for (model, values) in [
            ("stock.posting.rule", f.rule("Unreachable rule")),
            (
                "stock.posting.preview",
                RawVals::new()
                    .set_cell("product_id", Cell::Id(f.item))
                    .set_cell("accounting_date", Cell::Date(f.today)),
            ),
        ] {
            let values = values
                .set_cell("book_id", Cell::Id(f.book))
                .set_cell("event", text("vendor_bill"));
            let records = tx.env().records(model).unwrap();
            let result = tx
                .savepoint(async |tx| records.create(tx, vec![values]).await)
                .await;
            assert!(
                result.is_err(),
                "{model} still permits the unused vendor bill event"
            );
        }
    });
}

#[test]
fn upgrade_retires_existing_vendor_bill_rules_without_widening_their_scope() {
    run(|| async {
        let (db, initial) = installed(&["valuation"], false).await;
        let mut tx = erp_testkit::begin_audited_fixture(&initial, SUPERUSER_ID)
            .await
            .unwrap();
        let f = Config::setup(&mut tx).await;
        let account = account(&mut tx, f.company, "INV2203", "liability_current").await;
        let old = f
            .publish(
                &mut tx,
                f.rule("Legacy clearing")
                    .set_cell("event", text("receipt"))
                    .set_cell("grni_id", Cell::Id(account)),
            )
            .await;
        let id = old.int().unwrap();
        tx.flush().await.unwrap();
        tx.execute(
            "UPDATE stock_posting_rule SET event='vendor_bill' WHERE id=$1",
            &[&id],
        )
        .await
        .unwrap();
        tx.execute(
            "UPDATE ir_module_module SET latest_version='1.9.0' WHERE name='valuation'",
            &[],
        )
        .await
        .unwrap();
        tx.commit().await.unwrap();
        drop(tx);
        drop(old);
        drop(initial);
        let system = crate::common::module_system(&db);
        let upgraded = Box::pin(system.button_immediate_upgrade(
            &system.system_env(Context::new()),
            &[erp_modules::ModuleName::new("valuation").unwrap()],
        ))
        .await
        .unwrap();
        assert!(upgraded.post_commit.is_clean());
        let mut tx = upgraded.orm.begin(SUPERUSER_ID).await.unwrap();
        let retired = tx
            .env()
            .records("stock.posting.rule")
            .unwrap()
            .browse([id])
            .unwrap();
        assert_eq!(
            retired.cell(&mut tx, "retired_vendor_bill").await.unwrap(),
            Cell::Bool(true)
        );
        assert_eq!(
            retired.cell(&mut tx, "published").await.unwrap(),
            Cell::Bool(false)
        );
        assert!(
            retired
                .call::<_, ()>(&mut tx, "action_publish", ())
                .await
                .is_err()
        );
        for event in ["receipt", "delivery"] {
            let selected = f.preview(&mut tx, event, None, f.today).await;
            assert!(!selected.contains("INV2203"), "{selected}");
        }
    });
}
