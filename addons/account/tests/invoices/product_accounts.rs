// SPDX-License-Identifier: MIT OR Apache-2.0
use super::*;

async fn category(tx: &mut Transaction, name: &str, parent: Option<i64>) -> i64 {
    let mut values = RawVals::new().set_cell("name", text(name));
    if let Some(id) = parent {
        values = values.set_cell("parent_id", Cell::Id(id));
    }
    tx.env()
        .records("product.category")
        .unwrap()
        .create(tx, vec![values])
        .await
        .unwrap()
        .ids()[0]
}

async fn variant(tx: &mut Transaction, category: i64) -> (i64, i64) {
    let units = tx
        .query("SELECT id::int8 FROM uom_uom ORDER BY id LIMIT 1", &[])
        .await
        .unwrap();
    let unit: i64 = if let Some(unit) = units.first() {
        unit.get(0)
    } else {
        tx.query(
            "INSERT INTO uom_uom(name,active,relative_factor,factor,sequence)
                  VALUES (jsonb_build_object('en_US','Unit'),true,1,1,1) RETURNING id::int8",
            &[],
        )
        .await
        .unwrap()[0]
            .get(0)
    };
    let template: i64 = tx
        .query(
            "INSERT INTO product_template(name,active,type,categ_id,uom_id)
             VALUES (jsonb_build_object('en_US','Fixture'),true,'service',$1,$2)
             RETURNING id::int8",
            &[&category, &unit],
        )
        .await
        .unwrap()[0]
        .get(0);
    let product: i64 = tx
        .query(
            "INSERT INTO product_product(product_tmpl_id,active)
             VALUES ($1,true) RETURNING id::int8",
            &[&template],
        )
        .await
        .unwrap()[0]
        .get(0);
    (template, product)
}

fn line(product: i64, account: Option<i64>) -> Command {
    let mut vals = RawVals::new()
        .set_cell("name", text("Fixture service"))
        .set_cell("product_id", Cell::Id(product))
        .set_cell("quantity", Cell::Decimal(d("1")))
        .set_cell("price_unit", Cell::Decimal(d("12")))
        .set_commands("tax_ids", [Command::clear()]);
    if let Some(account) = account {
        vals = vals.set_cell("account_id", Cell::Id(account));
    }
    Command::create(vals)
}

async fn postings(doc: &Records, tx: &mut Transaction) -> Vec<i64> {
    items(doc, tx)
        .await
        .into_iter()
        .filter(|r| r.0 == "product")
        .map(|r| r.1)
        .collect()
}

#[tokio::test]
async fn new_postings_follow_company_product_and_nearest_category_without_rewriting_history() {
    let h = native_models()
        .policy(
            erp_testkit::FieldPolicy::new()
                .member(90211, ["base.group_user"])
                .member(1, ["base.group_user", "account.group_account_user"]),
        )
        .schema_sync_options(erp_testkit::SchemaSyncOptions::inline().lifecycle(true))
        .build()
        .await
        .unwrap();
    let mut tx = h.begin().await.unwrap();
    posting_groups::seed(&mut tx, false).await;
    let a = books(&mut tx, "Atlas").await;
    let b = books(&mut tx, "Brook").await;
    let root = category(&mut tx, "Root", None).await;
    let child = category(&mut tx, "Child", Some(root)).await;
    let leaf = category(&mut tx, "Leaf", Some(child)).await;
    let (template, product) = variant(&mut tx, leaf).await;
    let a_env = tx.env().with_company(a.company).unwrap();
    let b_env = tx.env().with_company(b.company).unwrap();
    let a_product = a_env
        .records("product.template")
        .unwrap()
        .browse([template])
        .unwrap();
    let rc = |env: &Env, id| {
        env.records("product.category")
            .unwrap()
            .browse([id])
            .unwrap()
    };
    let ap = account(&mut tx, a.company, "401101", "income_other").await;
    let ac = account(&mut tx, a.company, "400108", "income").await;
    let ar = account(&mut tx, a.company, "403001", "income").await;
    let be = account(&mut tx, b.company, "520110", "asset_prepayments").await;
    rc(&a_env, root)
        .write(
            &mut tx,
            RawVals::new().set_cell("property_account_income_categ_id", Cell::Id(ar)),
        )
        .await
        .unwrap();
    rc(&a_env, child)
        .write(
            &mut tx,
            RawVals::new().set_cell("property_account_income_categ_id", Cell::Id(ac)),
        )
        .await
        .unwrap();
    a_product
        .write(
            &mut tx,
            RawVals::new().set_cell("property_account_income_id", Cell::Id(ap)),
        )
        .await
        .unwrap();
    rc(&b_env, root)
        .write(
            &mut tx,
            RawVals::new().set_cell("property_account_expense_categ_id", Cell::Id(be)),
        )
        .await
        .unwrap();
    let sale = moves(&tx, a.company)
        .create(
            &mut tx,
            vec![invoice(
                "out_invoice",
                a.customer,
                vec![line(product, None), line(product, Some(ar))],
            )],
        )
        .await
        .unwrap();
    let original = items(&sale, &mut tx).await;
    assert!(original.contains(&("product".into(), ap, -d("12"))));
    assert!(original.contains(&("product".into(), ar, -d("12"))));
    sale.call::<(), ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    let bill = moves(&tx, b.company)
        .create(
            &mut tx,
            vec![invoice("in_invoice", b.customer, vec![line(product, None)])],
        )
        .await
        .unwrap();
    assert_eq!(postings(&bill, &mut tx).await, [be]);
    a_product
        .write(
            &mut tx,
            RawVals::new().set_cell("property_account_income_id", Cell::Null),
        )
        .await
        .unwrap();
    let credit = moves(&tx, a.company)
        .create(
            &mut tx,
            vec![invoice("out_refund", a.customer, vec![line(product, None)])],
        )
        .await
        .unwrap();
    assert_eq!(postings(&credit, &mut tx).await, [ac]);
    assert_eq!(items(&sale, &mut tx).await, original);
    let foreign = tx
        .savepoint(async |tx| {
            a_product
                .write(
                    tx,
                    RawVals::new().set_cell("property_account_income_id", Cell::Id(be)),
                )
                .await
        })
        .await
        .unwrap_err();
    assert_eq!(foreign.kind(), ErrorKind::Validation);
    let reserved = tx
        .savepoint(async |tx| {
            a_product
                .write(
                    tx,
                    RawVals::new().set_cell("property_account_income_id", Cell::Id(a.receivable)),
                )
                .await
        })
        .await
        .unwrap_err();
    assert_eq!(reserved.kind(), ErrorKind::Validation);
    let outsider = a_env
        .with_user(90211)
        .sudo(false)
        .records("product.template")
        .unwrap()
        .browse([template])
        .unwrap();
    let denied = outsider
        .write(
            &mut tx,
            RawVals::new().set_cell("property_account_income_id", Cell::Null),
        )
        .await
        .unwrap_err();
    assert_eq!(denied.kind(), ErrorKind::Access, "{denied}");
    tx.execute(
        "UPDATE account_account SET active=false WHERE id=$1",
        &[&ac],
    )
    .await
    .unwrap();
    let archived = tx
        .savepoint(async |tx| {
            moves(tx, a.company)
                .create(
                    tx,
                    vec![invoice(
                        "out_invoice",
                        a.customer,
                        vec![line(product, None)],
                    )],
                )
                .await
        })
        .await
        .unwrap_err();
    assert_eq!(archived.kind(), ErrorKind::Validation);
    assert_eq!(items(&sale, &mut tx).await, original);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn company_defaults_are_dated_and_an_empty_role_preserves_the_journal_fallback() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Coastal").await;
    tx.execute(
        "INSERT INTO account_default_role(key) VALUES ('income'),('expense') ON CONFLICT(key) DO NOTHING",
        &[],
    )
    .await
    .unwrap();
    let env = tx.env().with_company(b.company).unwrap();
    let co = env
        .records("res.company")
        .unwrap()
        .browse([b.company])
        .unwrap();
    let income = account(&mut tx, b.company, "481123", "income_other").await;
    let expense = account(&mut tx, b.company, "571234", "expense_direct_cost").await;
    co.write(
        &mut tx,
        RawVals::new()
            .set_cell("income_account_id", Cell::Id(income))
            .set_cell("expense_account_id", Cell::Id(expense)),
    )
    .await
    .unwrap();
    assert_eq!(
        co.cell(&mut tx, "income_account_id").await.unwrap(),
        Cell::Id(income)
    );
    assert_eq!(
        co.cell(&mut tx, "expense_account_id").await.unwrap(),
        Cell::Id(expense)
    );
    let rejected = tx
        .savepoint(async |tx| {
            co.write(
                tx,
                RawVals::new()
                    .set_cell("income_account_id", Cell::Null)
                    .set_cell("expense_account_id", Cell::Id(b.receivable)),
            )
            .await
        })
        .await
        .unwrap_err();
    assert_eq!(rejected.kind(), ErrorKind::UserError);
    assert_eq!(
        co.cell(&mut tx, "income_account_id").await.unwrap(),
        Cell::Id(income)
    );
    assert_eq!(
        co.cell(&mut tx, "expense_account_id").await.unwrap(),
        Cell::Id(expense)
    );
    let c = category(&mut tx, "Unconfigured", None).await;
    let (_, prod) = variant(&mut tx, c).await;
    let today = erp_addon_base::company_calendar::business_date(&mut tx, b.company)
        .await
        .unwrap();
    for (kind, account) in [("out_invoice", income), ("in_refund", expense)] {
        let doc = moves(&tx, b.company)
            .create(
                &mut tx,
                vec![
                    invoice(kind, b.customer, vec![line(prod, None)])
                        .set_cell("invoice_date", Cell::Date(today)),
                ],
            )
            .await
            .unwrap();
        assert_eq!(postings(&doc, &mut tx).await, [account]);
    }
    // The initial chart revision covers all dates. Committing it lets the normal setter
    // create a new dated revision; historical dates still resolve to the original account.
    tx.commit().await.unwrap();
    let mut tx = h.begin().await.unwrap();
    let co = tx
        .env()
        .with_company(b.company)
        .unwrap()
        .records("res.company")
        .unwrap()
        .browse([b.company])
        .unwrap();
    co.write(
        &mut tx,
        RawVals::new().set_cell("income_account_id", Cell::Null),
    )
    .await
    .unwrap();
    let old = moves(&tx, b.company)
        .create(
            &mut tx,
            vec![
                invoice("out_invoice", b.customer, vec![line(prod, None)]).set_cell(
                    "invoice_date",
                    Cell::Date(Date::parse_odoo("2000-02-02").unwrap()),
                ),
            ],
        )
        .await
        .unwrap();
    assert_eq!(postings(&old, &mut tx).await, [income]);
    let doc = moves(&tx, b.company)
        .create(
            &mut tx,
            vec![
                invoice("out_invoice", b.customer, vec![line(prod, None)])
                    .set_cell("invoice_date", Cell::Date(today)),
            ],
        )
        .await
        .unwrap();
    assert_eq!(postings(&doc, &mut tx).await, [b.income]);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

#[tokio::test]
async fn direct_line_batch_fetches_catalog_accounts_once_per_scope() {
    let h = harness().await;
    let mut setup = h.begin().await.unwrap();
    let b = books(&mut setup, "Batch").await;
    let c = category(&mut setup, "Services", None).await;
    let expected = account(&mut setup, b.company, "401145", "income").await;
    setup
        .env()
        .with_company(b.company)
        .unwrap()
        .records("product.category")
        .unwrap()
        .browse([c])
        .unwrap()
        .write(
            &mut setup,
            RawVals::new().set_cell("property_account_income_categ_id", Cell::Id(expected)),
        )
        .await
        .unwrap();
    let mut products = Vec::new();
    for _ in 0..24 {
        products.push(variant(&mut setup, c).await.1);
    }
    let draft = moves(&setup, b.company)
        .create(&mut setup, vec![invoice("out_invoice", b.customer, vec![])])
        .await
        .unwrap()
        .ids()[0];
    setup.commit().await.unwrap();
    let mut counts = Vec::new();
    for (manual, distinct) in [(true, true), (false, false), (false, true)] {
        let mut tx = h.begin().await.unwrap();
        let lines = tx
            .env()
            .with_company(b.company)
            .unwrap()
            .records("account.move.line")
            .unwrap();
        let rows = products
            .iter()
            .map(|product| {
                let mut row = RawVals::new()
                    .set_cell("name", text("Direct service"))
                    .set_cell("move_id", Cell::Id(draft))
                    .set_cell("display_type", text("product"))
                    .set_cell(
                        "product_id",
                        Cell::Id(if distinct { *product } else { products[0] }),
                    )
                    .set_cell("balance", Cell::Decimal(Decimal::ZERO));
                if manual {
                    row = row.set_cell("account_id", Cell::Id(expected));
                }
                row
            })
            .collect();
        let before = tx.query_count();
        let result = lines.create(&mut tx, rows).await.unwrap();
        counts.push(tx.query_count() - before);
        assert_eq!(
            result.cells(&mut tx, "account_id").await.unwrap(),
            vec![Cell::Id(expected); products.len()]
        );
        tx.rollback().await.unwrap();
    }
    assert!(
        counts[2] <= counts[1] + 4,
        "catalog SQL grew with distinct variants: {counts:?}"
    );
    assert!(
        counts[2] <= counts[0] + 24,
        "unbounded account-resolution overhead: {counts:?}"
    );
    eprintln!("24-line SQL counts for manual, repeated and distinct products: {counts:?}");
    let mut tx = h.begin().await.unwrap();
    let lines = tx
        .env()
        .with_company(b.company)
        .unwrap()
        .records("account.move.line")
        .unwrap()
        .with_context([("default_product_id", Value::Int(products[0]))]);
    let direct = RawVals::new()
        .set_cell("name", text("Line from a form default"))
        .set_cell("move_id", Cell::Id(draft))
        .set_cell("balance", Cell::Decimal(Decimal::ZERO));
    for (model, row, expected_account) in [
        (lines.clone(), direct.clone(), expected),
        (
            lines.clone(),
            direct.clone().set_cell("product_id", Cell::Null),
            b.income,
        ),
        (
            lines.with_context([("default_account_id", Value::Int(b.income))]),
            direct.clone(),
            b.income,
        ),
    ] {
        let record = model.create(&mut tx, vec![row]).await.unwrap();
        assert_eq!(
            record.cell(&mut tx, "account_id").await.unwrap(),
            Cell::Id(expected_account)
        );
    }
    let blank = tx
        .savepoint(async |tx| {
            lines
                .create(tx, vec![direct.set_cell("account_id", Cell::Null)])
                .await
        })
        .await;
    assert!(
        blank.is_err(),
        "An explicitly empty accountable line must require an account"
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Another product on a line moves it to that product's account, in the open form and on save. An
/// account given with the product, or a product that was there already, keeps the choice.
#[tokio::test]
async fn another_product_moves_the_line_to_its_account() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Harbour").await;
    let env = tx.env().with_company(b.company).unwrap();
    let services = category(&mut tx, "Services", None).await;
    let mut products = Vec::new();
    for digit in 1..=2 {
        let (template, product) = variant(&mut tx, services).await;
        let expense = account(&mut tx, b.company, &format!("60100{digit}"), "expense").await;
        let income = account(&mut tx, b.company, &format!("40100{digit}"), "income").await;
        env.records("product.template")
            .unwrap()
            .browse([template])
            .unwrap()
            .write(
                &mut tx,
                RawVals::new()
                    .set_cell("property_account_expense_id", Cell::Id(expense))
                    .set_cell("property_account_income_id", Cell::Id(income)),
            )
            .await
            .unwrap();
        products.push((product, expense, income));
    }
    let [
        (freight, freight_expense, _),
        (rent, rent_expense, rent_income),
    ] = products[..]
    else {
        unreachable!()
    };
    let lines = env.records("account.move.line").unwrap();
    let [shown] = onchange::onchange(
        &lines,
        &mut tx,
        vec![
            (
                "move_id",
                onchange::dict(vec![
                    ("id", Value::False),
                    ("move_type", Value::str("in_invoice")),
                    ("company_id", Value::Int(b.company)),
                    ("journal_id", Value::Int(b.purchase)),
                    ("partner_id", Value::Int(b.customer)),
                ]),
            ),
            ("display_type", Value::str("product")),
            ("product_id", Value::Int(rent)),
            ("account_id", Value::Int(freight_expense)),
        ],
        "product_id",
        ["account_id"],
    )
    .await;
    assert_eq!(shown, Some(Value::Int(rent_expense)));

    let model = moves(&tx, b.company);
    let bill = model
        .create(
            &mut tx,
            vec![invoice("in_invoice", b.customer, vec![line(freight, None)])],
        )
        .await
        .unwrap();
    assert_eq!(postings(&bill, &mut tx).await, [freight_expense]);
    let bill_line = bill
        .related(&mut tx, "invoice_line_ids")
        .await
        .unwrap()
        .ids()[0];
    for (product, given, expected) in [
        (rent, None, rent_expense),
        (freight, Some(b.expense), b.expense),
        (freight, None, b.expense),
    ] {
        let mut vals = RawVals::new().set_cell("product_id", Cell::Id(product));
        if let Some(account) = given {
            vals = vals.set_cell("account_id", Cell::Id(account));
        }
        bill.write(
            &mut tx,
            RawVals::new()
                .set_commands("invoice_line_ids", [Command::update(rec(bill_line), vals)]),
        )
        .await
        .unwrap();
        assert_eq!(postings(&bill, &mut tx).await, [expected]);
        assert_eq!(decimal(&bill, &mut tx, "amount_total").await, d("12"));
    }

    // one write over a bill and a customer invoice takes the account of each side
    let sale = model
        .create(
            &mut tx,
            vec![invoice(
                "out_invoice",
                b.customer,
                vec![line(freight, None)],
            )],
        )
        .await
        .unwrap();
    let sale_line = sale
        .related(&mut tx, "invoice_line_ids")
        .await
        .unwrap()
        .ids()[0];
    lines
        .browse([bill_line, sale_line])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new()
                .set_cell("product_id", Cell::Id(rent))
                .set_commands("tax_ids", [Command::clear()]),
        )
        .await
        .unwrap();
    assert_eq!(postings(&bill, &mut tx).await, [rent_expense]);
    assert_eq!(postings(&sale, &mut tx).await, [rent_income]);
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// The account mapping of a fiscal position replaces the account that a line would get by default,
/// for the partners of that position and on both sides. An account that was chosen stays.
#[tokio::test]
async fn a_fiscal_position_maps_the_default_account() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Exporters").await;
    let env = tx.env().with_company(b.company).unwrap();
    let services = category(&mut tx, "Services", None).await;
    let (_, product) = variant(&mut tx, services).await;
    let (_, second) = variant(&mut tx, services).await;
    let export_sales = account(&mut tx, b.company, "400300", "income").await;
    let import_costs = account(&mut tx, b.company, "600300", "expense").await;
    let mapping = |from: i64, to: i64| {
        Command::create(
            RawVals::new()
                .set_cell("account_src_id", Cell::Id(from))
                .set_cell("account_dest_id", Cell::Id(to)),
        )
    };
    let position = env
        .records("account.fiscal.position")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_cell("name", text("Abroad"))
                    .set_cell("company_id", Cell::Id(b.company))
                    .set_commands(
                        "account_ids",
                        [
                            mapping(b.income, export_sales),
                            mapping(b.expense, import_costs),
                        ],
                    ),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    let abroad = partner(&mut tx, "Buyer abroad").await;
    env.records("res.partner")
        .unwrap()
        .browse([abroad])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("property_account_position_id", Cell::Id(position)),
        )
        .await
        .unwrap();
    let model = moves(&tx, b.company);
    for (kind, partner, chosen, expected) in [
        ("out_invoice", abroad, None, export_sales),
        ("in_invoice", abroad, None, import_costs),
        ("out_invoice", abroad, Some(b.income), b.income),
        ("out_invoice", b.customer, None, b.income),
    ] {
        let doc = model
            .create(
                &mut tx,
                vec![invoice(kind, partner, vec![line(product, chosen)])],
            )
            .await
            .unwrap();
        assert_eq!(postings(&doc, &mut tx).await, [expected], "{kind}");
        // the same for the product that replaces the first one
        let lines = doc.related(&mut tx, "invoice_line_ids").await.unwrap();
        lines
            .write(
                &mut tx,
                RawVals::new().set_cell("product_id", Cell::Id(second)),
            )
            .await
            .unwrap();
        let expected = if chosen.is_some() {
            export_sales
        } else {
            expected
        };
        assert_eq!(postings(&doc, &mut tx).await, [expected], "{kind}");
    }
    let lines = env.records("account.move.line").unwrap();
    for (partner, expected) in [(abroad, export_sales), (b.customer, b.income)] {
        let [shown] = onchange::onchange(
            &lines,
            &mut tx,
            vec![
                (
                    "move_id",
                    onchange::dict(vec![
                        ("id", Value::False),
                        ("move_type", Value::str("out_invoice")),
                        ("company_id", Value::Int(b.company)),
                        ("journal_id", Value::Int(b.sale)),
                        ("partner_id", Value::Int(partner)),
                    ]),
                ),
                ("display_type", Value::str("product")),
                ("product_id", Value::Int(product)),
            ],
            "product_id",
            ["account_id"],
        )
        .await;
        assert_eq!(shown, Some(Value::Int(expected)));
    }
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}

/// Another unit on the line brings the product's price for it. The price agreed on an order and a
/// typed price of a product without one stay, and a unit of another kind is refused.
#[tokio::test]
async fn another_unit_brings_its_own_price() {
    let h = harness().await;
    let mut tx = h.begin().await.unwrap();
    let b = books(&mut tx, "Wholesale").await;
    let env = tx.env().with_company(b.company).unwrap();
    let drinks = category(&mut tx, "Drinks", None).await;
    // The schema-only invoice harness has no unit reference guard triggers.
    // Seed the same stored factors as the product fixture above.
    let rows = tx
        .query(
            "INSERT INTO uom_uom (name, active, relative_factor, factor, sequence)
         VALUES (jsonb_build_object('en_US','Bottle'),true,1,1,1),
                (jsonb_build_object('en_US','Kilogram'),true,1,1,2)
         RETURNING id::int8",
            &[],
        )
        .await
        .unwrap();
    let bottle: i64 = rows[0].get(0);
    let kilogram: i64 = rows[1].get(0);
    let carton: i64 = tx
        .query(
            "INSERT INTO uom_uom (name, active, relative_uom_id, relative_factor, factor, sequence)
         VALUES (jsonb_build_object('en_US','Carton of 24'),true,$1,24,24,3)
         RETURNING id::int8",
            &[&bottle],
        )
        .await
        .unwrap()[0]
        .get(0);
    tx.execute(
        "UPDATE uom_uom
            SET parent_path = CASE WHEN id = $3 THEN $1::int8::text || '/' ELSE '' END
                              || id::text || '/'
          WHERE id IN ($1, $2, $3)",
        &[&bottle, &kilogram, &carton],
    )
    .await
    .unwrap();
    let (_, water) = variant(&mut tx, drinks).await;
    let (_, unpriced) = variant(&mut tx, drinks).await;
    tx.execute(
        "UPDATE product_product SET lst_price = 3000, \
         standard_price = jsonb_build_object($2::int8::text, '2000'::text) WHERE id = $1",
        &[&water, &b.company],
    )
    .await
    .unwrap();
    let home = match env
        .records("res.company")
        .unwrap()
        .browse([b.company])
        .unwrap()
        .cell(&mut tx, "currency_id")
        .await
        .unwrap()
    {
        Cell::Id(id) => id,
        other => panic!("company currency is {other:?}"),
    };
    let foreign = foreign_currency(&mut tx, b.company, &[("2026-01-01", "0.01168")]).await;
    let lines = env.records("account.move.line").unwrap();
    let values = |kind: &str, currency, origin: &str, product, unit, price: &str| {
        vec![
            (
                "move_id",
                onchange::dict(vec![
                    ("id", Value::False),
                    ("move_type", Value::str(kind)),
                    ("company_id", Value::Int(b.company)),
                    ("currency_id", Value::Int(currency)),
                    (
                        "invoice_date",
                        Value::Date(Date::parse_odoo("2026-11-16").unwrap()),
                    ),
                    ("invoice_origin", Value::str(origin)),
                ]),
            ),
            ("display_type", Value::str("product")),
            ("product_id", Value::Int(product)),
            ("quantity", Value::Decimal(d("10"))),
            ("price_unit", Value::Decimal(d(price))),
            ("product_uom_id", Value::Int(unit)),
        ]
    };
    for (kind, currency, origin, product, unit, before, price, subtotal) in [
        (
            "out_invoice",
            home,
            "",
            water,
            carton,
            "3000",
            Some("72000"),
            "720000",
        ),
        (
            "out_invoice",
            home,
            "",
            water,
            bottle,
            "72000",
            Some("3000"),
            "30000",
        ),
        (
            "in_invoice",
            home,
            "",
            water,
            carton,
            "2000",
            Some("48000"),
            "480000",
        ),
        // 72,000 at 0.01168, rounded once
        (
            "out_invoice",
            foreign,
            "",
            water,
            carton,
            "35.04",
            Some("840.96"),
            "8409.6",
        ),
        (
            "out_invoice",
            home,
            "S00012",
            water,
            carton,
            "2500",
            None,
            "25000",
        ),
        (
            "out_invoice",
            home,
            "",
            unpriced,
            carton,
            "500",
            None,
            "5000",
        ),
    ] {
        let [shown, total] = onchange::onchange(
            &lines,
            &mut tx,
            values(kind, currency, origin, product, unit, before),
            "product_uom_id",
            ["price_unit", "price_subtotal"],
        )
        .await;
        let decimal = |value: &str| Value::Decimal(d(value));
        assert_eq!(shown, price.map(decimal), "{kind} {before}");
        assert_eq!(total, Some(decimal(subtotal)), "{kind} {before}");
    }
    let mut form = values("out_invoice", home, "", water, kilogram, "3000");
    form.retain(|(field, _)| *field != "quantity");
    let refused = lines
        .web_call(
            &mut tx,
            "onchange",
            &onchange::dict(vec![
                ("values", onchange::dict(form)),
                ("field_names", Value::list([Value::str("product_uom_id")])),
                (
                    "fields_spec",
                    onchange::dict(vec![("price_unit", onchange::dict(vec![]))]),
                ),
            ]),
        )
        .await
        .unwrap_err();
    assert!(
        refused.message().contains("of the same kind"),
        "{refused:?}"
    );
    tx.rollback().await.unwrap();
    h.cleanup().await.unwrap();
}
