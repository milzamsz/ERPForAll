// SPDX-License-Identifier: MIT OR Apache-2.0
//! The chart opens with headings derived from the existing account classifications.
#![allow(clippy::unwrap_used, clippy::panic, reason = "integration fixture")]

#[allow(dead_code, reason = "shared installation fixture")]
mod installed;

use erp_addon_web::metadata_test_support::{test_get_views, test_load_action_views};
use erp_orm::WebReadGroup;
use erp_sdk::{
    Cell, Command, Date, Decimal, Domain, Env, Operator, RawVals, Records, SUPERUSER_ID,
    Transaction, Value, serde_json::json,
};
use erp_views::wire::ViewNode;
use installed::{account, big_stack, company, install, periods, rec, text, xml_id};

const ACTIVATE: &str = "action_activate_chart_template";

async fn create(tx: &mut Transaction, env: &Env, model: &str, vals: RawVals) -> i64 {
    env.records(model)
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap()
        .int()
        .unwrap()
}

/// Select `template` for the company and press the button.
async fn activate(tx: &mut Transaction, company: &Records, template: &str) -> erp_sdk::Result<()> {
    let company = company.clone();
    let vals = RawVals::new().set_cell("chart_template_selection", text(template));
    tx.savepoint(async move |tx| {
        company.write(tx, vals).await?;
        company.call::<_, ()>(tx, ACTIVATE, ()).await
    })
    .await
}

/// The rows of `sql` for one company, their columns joined with a space.
async fn rows(tx: &mut Transaction, sql: &str, company: i64) -> Vec<String> {
    tx.flush().await.unwrap();
    tx.query(sql, &[&company])
        .await
        .unwrap()
        .iter()
        .map(|row| row.get(0))
        .collect()
}

/// The codes of the active accounts of type `kind` (a LIKE pattern) that a company owns.
async fn codes(tx: &mut Transaction, company: i64, kind: &str) -> Vec<String> {
    rows(
        tx,
        &format!(
            "SELECT m.code::text FROM account_account a \
             JOIN account_account_code m ON m.account_id = a.id \
             JOIN account_account_res_company_rel r ON r.account_account_id = a.id \
             WHERE r.res_company_id = $1 AND a.active AND a.account_type LIKE '{kind}' \
             ORDER BY m.code"
        ),
        company,
    )
    .await
}

const CHART: &str = "SELECT concat_ws(' ', m.code, a.name->>'en_US', a.account_type, a.reconcile) \
     FROM account_account a JOIN account_account_code m ON m.account_id = a.id \
     JOIN account_account_res_company_rel r ON r.account_account_id = a.id \
     WHERE r.res_company_id = $1 ORDER BY m.code";
const JOURNALS: &str = "SELECT concat_ws(' ', j.type, j.name->>'en_US', m.code) \
     FROM account_journal j LEFT JOIN account_account_code m ON m.account_id = j.default_account_id \
     WHERE j.company_id = $1 ORDER BY j.id";
const ROLES: &str = "SELECT concat_ws(' ', c.chart_template, t.code, s.code, g.code, l.code) \
     FROM res_company c \
     JOIN account_account_code t ON t.account_id = c.transfer_account_id \
     JOIN account_account_code s ON s.account_id = c.account_journal_suspense_account_id \
     JOIN account_account_code g ON g.account_id = c.income_currency_exchange_account_id \
     JOIN account_account_code l ON l.account_id = c.expense_currency_exchange_account_id \
     WHERE c.id = $1";
const ITEMS: &str = "SELECT concat_ws(' ', m.code, l.debit::float8, l.credit::float8) \
     FROM account_move_line l JOIN account_account_code m ON m.account_id = l.account_id \
     WHERE l.move_id = $1 ORDER BY m.code";

/// A customer invoice of one product line that names neither a journal nor an account.
async fn invoice(tx: &mut Transaction, env: &Env, amount: i64) -> Records {
    let customer = create(
        tx,
        env,
        "res.partner",
        RawVals::new().set_cell("name", text("Customer")),
    )
    .await;
    let product = create(
        tx,
        env,
        "product.product",
        RawVals::new().set_cell("name", text("Service")),
    )
    .await;
    let day = Date::from_ymd(2024, 3, 11).unwrap();
    env.records("account.move")
        .unwrap()
        .create(
            tx,
            vec![
                RawVals::new()
                    .set_cell("move_type", text("out_invoice"))
                    .set_cell("partner_id", Cell::Id(customer))
                    .set_cell("invoice_date", Cell::Date(day))
                    .set_commands(
                        "invoice_line_ids",
                        [Command::create(
                            RawVals::new()
                                .set_cell("product_id", Cell::Id(product))
                                .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                                .set_cell("price_unit", Cell::Decimal(Decimal::from(amount))),
                        )],
                    ),
            ],
        )
        .await
        .unwrap()
}

fn headings(result: Value, field: &str) -> Vec<(Value, Value)> {
    let Value::List(groups) = result.dict().unwrap().get("groups").unwrap() else {
        panic!("expected account groups");
    };
    groups
        .iter()
        .map(|group| {
            let row = group.dict().unwrap();
            (row.get(field).unwrap(), row.get("__count").unwrap())
        })
        .collect()
}

#[test]
fn chart_groups_accounts_by_category_then_type_without_parent_accounts() {
    big_stack(|| async {
        let (_db, orm) = install("account").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let company = xml_id(&mut tx, "base", "main_company").await;
        let env = tx.env().with_company(company).unwrap();
        let action = xml_id(&mut tx, "account", "action_account_form").await;
        let search = xml_id(&mut tx, "account", "view_account_search").await;
        let chart = test_load_action_views(&env, &mut tx, action, 32 * 1024 * 1024)
            .await
            .unwrap();
        assert_eq!(json!(chart.action.search_view_id), search);
        let context = json!(chart.action.context);
        let defaults = context["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|node| node["value"]["value"].as_str())
            .collect::<Vec<_>>();
        assert_eq!(
            defaults,
            [
                "search_default_groupby_group",
                "1",
                "search_default_groupby_type",
                "1"
            ]
        );
        let views = test_get_views(
            &env,
            &mut tx,
            "account.account",
            vec![Value::list([Value::Int(search), Value::str("search")])],
            32 * 1024 * 1024,
        )
        .await
        .unwrap();
        assert!(views.views[0].nodes.iter().any(|node| matches!(node,
            ViewNode::SearchField { field, .. } if field.name == "code"
        )));
        for (filter, field) in [
            ("groupby_group", "internal_group"),
            ("groupby_type", "account_type"),
            ("groupby_parent", "parent_id"),
        ] {
            assert!(
                views.views[0].nodes.iter().any(|node| matches!(node,
                    ViewNode::SearchFilter { name, context: Some(ctx), .. }
                    if name == filter && json!(ctx)["nodes"][1]["value"]["value"] == field
                )),
                "missing grouping {filter}"
            );
        }

        for (code, kind) in [
            ("3000", "equity"),
            ("2000", "liability_current"),
            ("1200", "asset_current"),
            ("1100", "asset_cash"),
        ] {
            account(&mut tx, company, code, kind).await;
        }
        let accounts = env.records("account.account").unwrap();
        let groups = accounts
            .web_read_group(
                &mut tx,
                WebReadGroup::new(Domain::TRUE, ["internal_group", "account_type"]),
            )
            .await
            .unwrap();
        assert_eq!(
            headings(groups, "internal_group"),
            [
                (Value::str("asset"), Value::Int(2)),
                (Value::str("liability"), Value::Int(1)),
                (Value::str("equity"), Value::Int(1)),
            ]
        );
        let assets = Domain::condition("internal_group", Operator::Eq, "asset").unwrap();
        let types = accounts
            .web_read_group(&mut tx, WebReadGroup::new(assets, ["account_type"]))
            .await
            .unwrap();
        assert_eq!(
            headings(types, "account_type"),
            [
                (Value::str("asset_cash"), Value::Int(1)),
                (Value::str("asset_current"), Value::Int(1)),
            ]
        );
        tx.rollback().await.unwrap();
    });
}

#[test]
fn a_company_tree_shares_one_chart() {
    big_stack(company_tree_chart);
}

async fn company_tree_chart() {
    let (_db, orm) = install("account").await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let main = xml_id(&mut tx, "base", "main_company").await;
    let root = company(&mut tx, main, "Root").await;
    let env = tx.env().with_company(root).unwrap();
    let currency: i64 = tx
        .query(
            "SELECT currency_id::int8 FROM res_company WHERE id = $1",
            &[&root],
        )
        .await
        .unwrap()[0]
        .get(0);
    let company = |name: &str, parent: Option<i64>| {
        let vals = RawVals::new()
            .set_cell("name", Cell::Str(name.into()))
            .set_cell("currency_id", Cell::Id(currency));
        match parent {
            Some(parent) => vals.set_cell("parent_id", Cell::Id(parent)),
            None => vals,
        }
    };
    let companies = env.records("res.company").unwrap();
    // a branch uses the accounts of its root company
    let branch = create(&mut tx, &env, "res.company", company("Branch", Some(root))).await;
    for id in [root, branch] {
        let company = companies.browse([id]).unwrap();
        company.call::<_, ()>(&mut tx, ACTIVATE, ()).await.unwrap();
    }
    tx.flush().await.unwrap();
    let shared: bool = tx
        .query(
            "SELECT b.transfer_account_id = r.transfer_account_id AND NOT EXISTS ( \
                 SELECT 1 FROM account_account_res_company_rel WHERE res_company_id = b.id) \
             FROM res_company b JOIN res_company r ON r.id = b.parent_id WHERE b.id = $1",
            &[&branch],
        )
        .await
        .unwrap()[0]
        .get(0);
    assert!(shared);

    // a bank journal creates an account of its own company, with a code the tree does not use
    for (owner, code) in [(root, "102001"), (branch, "102002")] {
        let journal = create(
            &mut tx,
            &env.with_company(owner).unwrap(),
            "account.journal",
            RawVals::new()
                .set_cell("name", Cell::Str("Bank".into()))
                .set_cell("code", Cell::Str("BNK".into()))
                .set_cell("type", Cell::Str("bank".into())),
        )
        .await;
        tx.flush().await.unwrap();
        let rows = tx
            .query(
                "SELECT m.code::text, m.company_id::int8, r.res_company_id::int8 \
                 FROM account_journal j \
                 JOIN account_account_code m ON m.account_id = j.default_account_id \
                 JOIN account_account_res_company_rel r ON r.account_account_id = m.account_id \
                 WHERE j.id = $1",
                &[&journal],
            )
            .await
            .unwrap();
        let rows: Vec<(String, i64, i64)> = rows
            .iter()
            .map(|row| (row.get(0), row.get(1), row.get(2)))
            .collect();
        assert_eq!(rows, [(code.to_owned(), root, owner)]);
    }

    // an account of a branch alone never becomes a default account of its root company
    let other = create(&mut tx, &env, "res.company", company("Other", None)).await;
    let own = create(&mut tx, &env, "res.company", company("Own", Some(other))).await;
    let own = companies.browse([own]).unwrap();
    own.call::<_, ()>(&mut tx, ACTIVATE, ()).await.unwrap();
    let other = companies.browse([other]).unwrap();
    let error = tx
        .savepoint(async |tx| other.call::<_, ()>(tx, ACTIVATE, ()).await)
        .await
        .unwrap_err();
    assert!(
        error
            .message()
            .contains("Another account of this company tree already uses this code."),
        "{error:?}"
    );
    tx.rollback().await.unwrap();
}

#[test]
fn a_new_company_invoices_and_collects_right_after_activation() {
    big_stack(first_invoice);
}

async fn first_invoice() {
    let (_db, orm) = install("account").await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let main = xml_id(&mut tx, "base", "main_company").await;
    let id = company(&mut tx, main, "PT Baru").await;
    let companies = tx.env().records("res.company").unwrap();
    let new = companies.browse([id]).unwrap();
    activate(&mut tx, &new, "id_sak").await.unwrap();
    let journals = [
        "sale Faktur Penjualan 411000",
        "purchase Tagihan Pembelian 511000",
        "bank Bank 111200",
        "cash Kas 111100",
        "general Jurnal Umum",
    ];
    assert_eq!(rows(&mut tx, JOURNALS, id).await, journals);
    // the exchange differences have their journal and the first tax finds a group
    let ready = "SELECT concat_ws(' ', j.type, g.name->>'en_US', g.country_id) FROM res_company c \
         JOIN account_journal j ON j.id = c.currency_exchange_journal_id \
         JOIN account_tax_group g ON g.company_id = c.id WHERE c.id = $1";
    assert_eq!(rows(&mut tx, ready, id).await, ["general Pajak"]);
    let accounts = codes(&mut tx, id, "%").await;
    tx.commit().await.unwrap();
    periods(&orm, id).await;

    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let env = tx.env().with_company(id).unwrap();
    let document = invoice(&mut tx, &env, 1_000_000).await;
    document
        .call::<_, ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    let move_id = document.int().unwrap();
    assert_eq!(
        rows(&mut tx, ITEMS, move_id).await,
        ["112100 1000000 0", "411000 0 1000000"]
    );
    let payment = env
        .records("account.payment.register")
        .unwrap()
        .create(
            &mut tx,
            vec![
                RawVals::new()
                    .set_commands("invoice_ids", vec![Command::set(vec![rec(move_id)])])
                    .set_cell(
                        "payment_date",
                        Cell::Date(Date::from_ymd(2024, 3, 20).unwrap()),
                    ),
            ],
        )
        .await
        .unwrap();
    payment
        .call::<_, Value>(&mut tx, "action_create_payments", ())
        .await
        .unwrap();
    assert_eq!(
        document.cell(&mut tx, "payment_state").await.unwrap(),
        text("paid")
    );

    // a second press adds nothing, and a branch works with the chart and journals of its root
    let branch = create(
        &mut tx,
        &env,
        "res.company",
        RawVals::new()
            .set_cell("name", text("Cabang"))
            .set_cell("parent_id", Cell::Id(id)),
    )
    .await;
    for company in [id, branch] {
        let company = companies.browse([company]).unwrap();
        company.call::<_, ()>(&mut tx, ACTIVATE, ()).await.unwrap();
    }
    assert_eq!(rows(&mut tx, JOURNALS, id).await, journals);
    assert_eq!(codes(&mut tx, id, "%").await, accounts);
    assert!(rows(&mut tx, JOURNALS, branch).await.is_empty());
    assert!(codes(&mut tx, branch, "%").await.is_empty());
    let shared = "SELECT b.chart_template FROM res_company b JOIN res_company r ON r.id = b.parent_id \
         WHERE b.id = $1 AND b.currency_exchange_journal_id = r.currency_exchange_journal_id";
    assert_eq!(rows(&mut tx, shared, branch).await, ["id_sak"]);

    // An installation upgraded from a chart without retained earnings. A branch
    // activates first. The parent can still add the shared account and retry.
    let retained: i64 = tx
        .query(
            "SELECT account_id::int8 FROM account_account_code WHERE company_id=$1 AND code='321000'",
            &[&id],
        )
        .await
        .unwrap()[0]
        .get(0);
    env.records("account.account")
        .unwrap()
        .browse([retained])
        .unwrap()
        .unlink(&mut tx)
        .await
        .unwrap();
    assert_eq!(codes(&mut tx, id, "equity").await, ["311000"]);
    for owner in [branch, id, id, branch] {
        companies
            .browse([owner])
            .unwrap()
            .call::<_, ()>(&mut tx, ACTIVATE, ())
            .await
            .unwrap();
        assert!(codes(&mut tx, branch, "%").await.is_empty());
    }
    assert_eq!(codes(&mut tx, id, "%").await, accounts);
    assert_eq!(rows(&mut tx, JOURNALS, id).await, journals);
    assert_eq!(
        rows(&mut tx, ITEMS, move_id).await,
        ["112100 1000000 0", "411000 0 1000000"]
    );
    tx.rollback().await.unwrap();
}

#[test]
fn another_chart_replaces_an_unused_one_and_never_a_used_one() {
    big_stack(replace_chart);
}

async fn replace_chart() {
    let (_db, orm) = install("account").await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let main = xml_id(&mut tx, "base", "main_company").await;
    let id = company(&mut tx, main, "PT Ganti").await;
    let companies = tx.env().records("res.company").unwrap();
    let target = companies.browse([id]).unwrap();
    // an Indonesian user activates the first chart, an English one the second
    let languages = tx
        .env()
        .with_context([("active_test", Value::Bool(false))])
        .records("res.lang")
        .unwrap()
        .search(
            &mut tx,
            &Domain::condition("code", Operator::Eq, "id_ID").unwrap(),
        )
        .await
        .unwrap();
    languages
        .write(&mut tx, RawVals::new().set_cell("active", Cell::Bool(true)))
        .await
        .unwrap();
    let indonesian = target.with_context([("lang", Value::str("id_ID"))]);
    activate(&mut tx, &indonesian, "generic_coa").await.unwrap();
    assert_eq!(codes(&mut tx, id, "equity").await, ["301000", "302000"]);
    let env = tx.env().with_company(id).unwrap();
    let branch = create(
        &mut tx,
        &env,
        "res.company",
        RawVals::new()
            .set_cell("name", text("Cabang"))
            .set_cell("parent_id", Cell::Id(id)),
    )
    .await;
    let branch = companies.browse([branch]).unwrap();
    branch.call::<_, ()>(&mut tx, ACTIVATE, ()).await.unwrap();
    tx.commit().await.unwrap();
    periods(&orm, id).await;

    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let env = tx.env().with_company(id).unwrap();
    let draft = invoice(&mut tx, &env, 250_000).await;
    let draft_id = draft.int().unwrap();
    assert_eq!(
        rows(&mut tx, ITEMS, draft_id).await,
        ["110000 250000 0", "400000 0 250000"]
    );
    // without posted entries the other chart takes the place of the first one: no second
    // receivable account, and settings, journals, drafts and the branch follow
    activate(&mut tx, &target, "id_sak").await.unwrap();
    let fresh = company(&mut tx, main, "PT Langsung").await;
    let direct = companies.browse([fresh]).unwrap();
    activate(&mut tx, &direct, "id_sak").await.unwrap();
    let chart = rows(&mut tx, CHART, id).await;
    assert_eq!(chart.len(), 17);
    assert_eq!(codes(&mut tx, id, "equity").await, ["311000", "321000"]);
    assert_eq!(chart, rows(&mut tx, CHART, fresh).await);
    let names = "SELECT a.name->>'id_ID' FROM account_account a \
         JOIN account_account_res_company_rel r ON r.account_account_id = a.id \
         WHERE r.res_company_id = $1 AND a.account_type LIKE '%able' ORDER BY 1";
    assert_eq!(
        rows(&mut tx, names, id).await,
        ["Piutang Usaha", "Utang Usaha"]
    );
    assert_eq!(codes(&mut tx, id, "asset_receivable").await, ["112100"]);
    assert_eq!(codes(&mut tx, id, "liability_payable").await, ["211100"]);
    assert_eq!(
        rows(&mut tx, ROLES, id).await,
        ["id_sak 116100 115100 421000 621000"]
    );
    assert_eq!(
        rows(&mut tx, JOURNALS, id).await[0],
        "sale Customer Invoices 411000"
    );
    assert_eq!(
        branch.cell(&mut tx, "chart_template").await.unwrap(),
        text("id_sak")
    );
    draft
        .call::<_, ()>(&mut tx, "action_post", ())
        .await
        .unwrap();
    assert_eq!(
        rows(&mut tx, ITEMS, draft_id).await,
        ["112100 250000 0", "411000 0 250000"]
    );

    let error = activate(&mut tx, &target, "generic_coa").await.unwrap_err();
    assert!(
        error
            .message()
            .contains("Posted entries already use the Indonesian SAK Chart of Accounts"),
        "{error}"
    );
    assert_eq!(codes(&mut tx, id, "asset_receivable").await, ["112100"]);
    assert_eq!(
        rows(&mut tx, ROLES, id).await,
        ["id_sak 116100 115100 421000 621000"]
    );
    tx.rollback().await.unwrap();
}

#[test]
fn activation_keeps_the_accounts_of_an_imported_chart() {
    big_stack(imported_chart);
}

async fn imported_chart() {
    let (_db, orm) = install("account").await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let main = xml_id(&mut tx, "base", "main_company").await;
    let id = company(&mut tx, main, "PT Impor").await;
    account(&mut tx, id, "1130", "asset_receivable").await;
    account(&mut tx, id, "2110", "liability_payable").await;
    // these codes are also in the generic chart, for a receivable and for an expense account
    account(&mut tx, id, "110000", "asset_cash").await;
    account(&mut tx, id, "600000", "expense").await;
    let income = account(&mut tx, id, "4110", "income").await;
    let env = tx.env().with_company(id).unwrap();
    create(
        &mut tx,
        &env,
        "account.journal",
        RawVals::new()
            .set_cell("name", text("Penjualan"))
            .set_cell("type", text("sale"))
            .set_cell("company_id", Cell::Id(id))
            .set_cell("default_account_id", Cell::Id(income)),
    )
    .await;
    let target = env.records("res.company").unwrap().browse([id]).unwrap();
    // the other package renames only the accounts that the first one created
    for template in ["generic_coa", "id_sak"] {
        activate(&mut tx, &target, template).await.unwrap();
        let chart = rows(&mut tx, CHART, id).await;
        for own in [
            "110000 110000 asset_cash f",
            "1130 1130 asset_receivable t",
            "2110 2110 liability_payable t",
            "4110 4110 income f",
            "600000 600000 expense f",
        ] {
            assert!(chart.iter().any(|row| row == own), "{own}: {chart:?}");
        }
    }
    assert_eq!(codes(&mut tx, id, "asset_receivable").await, ["1130"]);
    assert_eq!(codes(&mut tx, id, "liability_payable").await, ["2110"]);
    assert_eq!(
        codes(&mut tx, id, "expense%").await,
        ["511000", "600000", "611000", "621000", "622000"]
    );
    assert_eq!(
        rows(&mut tx, JOURNALS, id).await[..2],
        ["sale Penjualan 4110", "purchase Vendor Bills 511000"]
    );
    // the only receivable account and the income account of the own journal are used
    let document = invoice(&mut tx, &env, 90_000).await;
    assert_eq!(
        rows(&mut tx, ITEMS, document.int().unwrap()).await,
        ["1130 90000 0", "4110 0 90000"]
    );
    tx.rollback().await.unwrap();
}

#[test]
fn activation_passes_over_archived_and_retyped_accounts() {
    big_stack(unfit_accounts);
}

async fn unfit_accounts() {
    let (_db, orm) = install("account").await;
    let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
        .await
        .unwrap();
    let main = xml_id(&mut tx, "base", "main_company").await;
    let id = company(&mut tx, main, "PT Campur").await;
    account(&mut tx, id, "111200", "asset_current").await;
    let income = account(&mut tx, id, "411000", "income").await;
    let transfer = account(&mut tx, id, "116100", "asset_current").await;
    let env = tx.env().with_company(id).unwrap();
    env.records("account.account")
        .unwrap()
        .browse([income, transfer])
        .unwrap()
        .write(
            &mut tx,
            RawVals::new().set_cell("active", Cell::Bool(false)),
        )
        .await
        .unwrap();
    let target = env.records("res.company").unwrap().browse([id]).unwrap();
    // the bank journal gets an account of its own, and a second press changes nothing
    for _ in 0..2 {
        activate(&mut tx, &target, "id_sak").await.unwrap();
        assert_eq!(
            rows(&mut tx, JOURNALS, id).await,
            [
                "sale Faktur Penjualan",
                "purchase Tagihan Pembelian 511000",
                "bank Bank 102001",
                "cash Kas 111100",
                "general Jurnal Umum",
            ]
        );
        assert_eq!(codes(&mut tx, id, "asset_cash").await, ["102001", "111100"]);
        for role in ["income_account_id", "transfer_account_id"] {
            assert_eq!(
                target.cell(&mut tx, role).await.unwrap(),
                Cell::Null,
                "{role}"
            );
        }
    }
    // back in use, the income account becomes the default with the next press
    env.records("account.account")
        .unwrap()
        .browse([income])
        .unwrap()
        .write(&mut tx, RawVals::new().set_cell("active", Cell::Bool(true)))
        .await
        .unwrap();
    activate(&mut tx, &target, "id_sak").await.unwrap();
    let document = invoice(&mut tx, &env, 75_000).await;
    assert_eq!(
        rows(&mut tx, ITEMS, document.int().unwrap()).await,
        ["112100 75000 0", "411000 0 75000"]
    );
    tx.rollback().await.unwrap();
}
