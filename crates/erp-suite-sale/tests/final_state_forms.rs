// SPDX-License-Identifier: MIT OR Apache-2.0
//! The form and the server agree on records in a final state: for each guarded model and each of
//! its final states, every field of the compiled form outside the server's allow-list is read-only,
//! and every allow-listed field on the form is not. The allow-lists are the constants the server
//! guards use, so the two layers cannot drift apart unnoticed.
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "integration assertions"
)]

use std::collections::BTreeMap;
use std::path::Path;

use erp_fields::{Cell, ErrorKind, RecId};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Command, Context, Env, Orm, RawVals, Records, SUPERUSER_ID, Transaction};
use erp_sdk::expr::ExprValue;
use erp_testkit::{TemplateDb, TestDb};

#[path = "final_state_forms/inventory_publication.rs"]
mod inventory_publication;
#[path = "final_state_forms/order_units.rs"]
mod order_units;
#[path = "final_state_forms/product_eligibility.rs"]
mod product_eligibility;
#[path = "final_state_forms/purchase_account_budget.rs"]
mod purchase_account_budget;
#[path = "final_state_forms/purchase_budget_billing.rs"]
mod purchase_budget_billing;
#[path = "final_state_forms/purchase_budget_control.rs"]
mod purchase_budget_control;
#[path = "final_state_forms/purchase_receipt.rs"]
mod purchase_receipt;
#[path = "final_state_forms/purchase_receipt_reduction.rs"]
mod purchase_receipt_reduction;
#[path = "final_state_forms/purchase_request.rs"]
mod purchase_request;

async fn create(tx: &mut Transaction, env: &Env, model: &str, fields: RawVals) -> Records {
    env.records(model)
        .unwrap()
        .create(tx, vec![fields])
        .await
        .unwrap_or_else(|error| panic!("creating {model}: {error}"))
}

fn system_for_pool(pool: erp_testkit::deadpool_postgres::Pool) -> ModuleSystem {
    let mut index = AddonIndex::new(true);
    index.add_dev_path(
        std::env::var_os("ERP_TEST_ADDONS_ROOT")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons"))
            .canonicalize()
            .unwrap(),
    );
    let identities = index
        .discover_entries()
        .unwrap()
        .into_iter()
        .map(|(name, entry)| {
            let snapshot = erp_modules::artifact_identity::ArtifactSnapshot::capture(
                name.as_str(),
                Path::new(entry.source_location()),
            )
            .unwrap();
            (name, snapshot.digest().to_owned())
        })
        .collect();
    ModuleSystem::builder(pool, index)
        .native_artifact_identities(identities)
        .view_types(erp_addon_web::view_type_contributions())
        .view_types(erp_addon_web_gantt::view_type_contributions())
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .code([
            &erp_addon_base::ADDON,
            &erp_addon_barcodes::ADDON,
            &erp_addon_barcodes_gs1_nomenclature::ADDON,
            &erp_addon_uom::ADDON,
            &erp_addon_mail::ADDON,
            &erp_addon_product::ADDON,
            &erp_addon_product_mail::ADDON,
            &erp_addon_web::ADDON,
            &erp_addon_analytic::ADDON,
            &erp_addon_account::ADDON,
            &erp_addon_account_mail::ADDON,
            &erp_addon_reporting::ADDON,
            &erp_addon_stock::ADDON,
            &erp_addon_stock_account::ADDON,
            &erp_addon_valuation::ADDON,
            &erp_addon_stock_mail::ADDON,
            &erp_addon_sales_team::ADDON,
            &erp_addon_sale::ADDON,
            &erp_addon_sale_stock::ADDON,
            &erp_addon_purchase::ADDON,
            &erp_addon_web_gantt::ADDON,
            &erp_addon_hr::ADDON,
            &erp_addon_purchase_hr::ADDON,
            &erp_addon_purchase_mail::ADDON,
            &erp_addon_purchase_stock::ADDON,
        ])
        .require_sql_objects([
            &erp_addon_account::reconcile::history_guard::MANIFEST,
            &erp_addon_stock::schema_guards::MANIFEST,
            &erp_addon_stock_account::history_guards::MANIFEST,
            &erp_addon_valuation::MANIFEST,
        ])
        .require_sql_uninstall_guards([
            &erp_addon_account::reconcile::history_guard::UNINSTALL,
            &erp_addon_valuation::lifecycle::MANIFEST,
        ])
        .build()
        .unwrap()
}

/// Run `body` on a thread with a large stack: a full install chain exceeds the default one.
fn run(body: impl std::future::Future<Output = ()> + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(16 * 1024 * 1024)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(body);
        })
        .unwrap()
        .join()
        .unwrap();
}

/// A cached database with sales, purchase and inventory installed, with their bridges; the ORM
/// with the compiled policy, and an administrator of the four apps who reads the forms (the
/// compiled forms resolve their groups for a user, never for the system principal).
async fn installed() -> (TestDb, Orm, erp_sdk::UserId) {
    installed_with(
        "erp-suite-sale:final-state:v2",
        &["sale_stock", "purchase_stock"],
    )
    .await
}

async fn installed_with(
    key: &'static str,
    addons: &'static [&'static str],
) -> (TestDb, Orm, erp_sdk::UserId) {
    let db = TemplateDb::clone_or_init(key, move |pool| async move {
        let system = system_for_pool(pool);
        let initialized = Box::pin(system.initialize(InitOptions::new()))
            .await
            .map_err(|e| e.to_string())?;
        if !initialized.post_commit.is_clean() {
            return Err(format!("initialize: {:?}", initialized.post_commit));
        }
        let modules: Vec<_> = addons
            .iter()
            .map(|&name| ModuleName::new(name).unwrap())
            .collect();
        let installed =
            Box::pin(system.button_immediate_install(&system.system_env(Context::new()), &modules))
                .await
                .map_err(|e| e.to_string())?;
        if !installed.post_commit.is_clean() {
            return Err(format!("install: {:?}", installed.post_commit));
        }
        Ok::<(), String>(())
    })
    .await
    .unwrap();
    let loaded = Box::pin(system_for_pool(db.pool().clone()).load())
        .await
        .unwrap();
    let mut setup = erp_testkit::begin_audited_fixture(&loaded.orm, SUPERUSER_ID)
        .await
        .unwrap();
    let id = |row: &erp_testkit::tokio_postgres::Row| RecId::from_real(row.get(0)).unwrap();
    let groups: Vec<RecId> = setup
        .query(
            "SELECT res_id::int8 FROM ir_model_data WHERE model = 'res.groups' AND (module, name) IN \
             (('base', 'group_user'), ('base', 'group_system'), ('account', 'group_account_manager'), \
              ('stock', 'group_stock_manager'), ('sales_team', 'group_sale_manager'), \
              ('purchase', 'group_purchase_manager'))",
            &[],
        )
        .await
        .unwrap()
        .iter()
        .map(id)
        .collect();
    assert_eq!(groups.len(), 6, "the app manager groups");
    let company = id(&setup
        .query(
            "SELECT res_id::int8 FROM ir_model_data WHERE module = 'base' AND name = 'main_company'",
            &[],
        )
        .await
        .unwrap()[0]);
    let reader = setup
        .env()
        .records("res.users")
        .unwrap()
        .create(
            &mut setup,
            vec![
                RawVals::new()
                    .set_cell("name", Cell::Str("Final-state reader".into()))
                    .set_cell("login", Cell::Str("final-state-reader".into()))
                    .set_cell("company_id", Cell::Id(company.as_real().unwrap().get()))
                    .set_commands("company_ids", [Command::set([company])])
                    .set_commands("group_ids", [Command::set(groups)]),
            ],
        )
        .await
        .unwrap()
        .ids()[0];
    setup.commit().await.unwrap();
    drop(setup);
    let orm = policy_orm(&db, &loaded.orm).await;
    (db, orm, erp_sdk::UserId::new(reader).unwrap())
}

/// The installed ORM with the database's compiled access policy, as a served node builds it: the
/// compiled forms resolve the groups their nodes name.
async fn policy_orm(db: &TestDb, installed: &Orm) -> Orm {
    let registry = std::sync::Arc::clone(installed.registry());
    let policy_pool = erp_orm::pool::create_pool(db.config(), 1).unwrap();
    let source = erp_security::source::PolicySource::build(registry.clone(), policy_pool)
        .await
        .unwrap();
    let baseline = erp_orm::Signal::read(&db.client().await.unwrap())
        .await
        .unwrap();
    let signal = erp_orm::Signal::new(baseline).with_refresh(source.clone());
    Orm::builder(registry.clone(), db.pool().clone())
        .generation_attachment(erp_orm::GenerationAttachment::new(
            registry.clone(),
            installed
                .env(SUPERUSER_ID, Context::new())
                .generation_attachment::<erp_views::PublishedViewTypes>()
                .unwrap(),
        ))
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .resolver(erp_security::resolver::Resolver::for_registry(&registry).unwrap())
        .policy(std::sync::Arc::new(source) as std::sync::Arc<dyn erp_orm::PolicyProvider>)
        .signal(signal)
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .unlink_hook(erp_data::model_data::UNLINK_HOOK)
        .build()
        .unwrap()
}

/// What the server accepts on a record in a final state: only the listed fields, or every field
/// but the listed ones.
#[derive(Clone, Copy)]
enum Rule {
    Allow(&'static [&'static str]),
    Deny(&'static [&'static str]),
}

impl Rule {
    fn accepts(self, field: &str) -> bool {
        match self {
            Self::Allow(fields) => fields.contains(&field),
            Self::Deny(fields) => !fields.contains(&field),
        }
    }
}

/// One guarded form: its model, the form (`None` for the model's default one), the field that
/// holds the status, the other names its modifiers read, and per final state what the server
/// accepts.
struct Guarded {
    model: &'static str,
    view: Option<&'static str>,
    status: &'static str,
    names: Vec<(&'static str, ExprValue)>,
    states: Vec<(&'static str, Rule)>,
}

/// Fields of a payment that the server refuses once it is no longer a draft.
fn payment_fixed() -> &'static [&'static str] {
    static FIXED: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
    FIXED.get_or_init(|| {
        let mut fixed = erp_addon_account::payment::ENTRY_FIELDS.to_vec();
        fixed.extend(erp_addon_account::payment::SERVICE_OWNED);
        fixed
    })
}

/// Fields of a payment refused once the bank carried it out, or once cancelled or rejected (batch
/// membership frozen too).
fn payment_final_fixed() -> &'static [&'static str] {
    static FIXED: std::sync::OnceLock<Vec<&'static str>> = std::sync::OnceLock::new();
    FIXED.get_or_init(|| {
        let mut fixed = payment_fixed().to_vec();
        fixed.push("batch_payment_id");
        fixed
    })
}

fn payment_form(matched: bool, reconciled: &'static [&'static str]) -> Guarded {
    Guarded {
        model: "account.payment",
        view: None,
        status: "state",
        names: vec![
            ("move_id", ExprValue::Bool(false)),
            ("original_payment_evidence", ExprValue::Bool(false)),
            ("is_matched", ExprValue::Bool(matched)),
            ("payment_type", ExprValue::str("outbound")),
        ],
        states: vec![
            ("paid", Rule::Deny(payment_fixed())),
            ("reconciled", Rule::Deny(reconciled)),
            ("canceled", Rule::Deny(payment_final_fixed())),
            ("rejected", Rule::Deny(payment_final_fixed())),
        ],
    }
}

fn guarded() -> Vec<Guarded> {
    let no = || ExprValue::Bool(false);
    let picking_names = vec![
        ("picking_warning_text", no()),
        ("sale_order_id", no()),
        ("purchase_order_id", no()),
        ("direct_delivery_id", no()),
        ("direct_receipt_id", no()),
    ];
    let entry = Rule::Allow(&erp_addon_account::moves::POSTED_MOVE_WRITABLE);
    let item = Rule::Allow(&erp_addon_account::moves::POSTED_LINE_WRITABLE);
    let invoice_names = |kind: &str| {
        vec![
            ("move_type", ExprValue::str(kind)),
            ("name", no()),
            ("payment_state", ExprValue::str("not_paid")),
            ("sale_order_count", ExprValue::Int(0)),
            ("purchase_order_count", ExprValue::Int(0)),
            ("own_tax_rate", ExprValue::Bool(true)),
            ("tax_rate_note", no()),
        ]
    };
    let mut forms = vec![
        Guarded {
            model: "stock.picking",
            view: None,
            status: "state",
            names: picking_names,
            states: vec![
                ("done", Rule::Allow(&erp_addon_stock::DONE_PICKING_WRITABLE)),
                (
                    "cancel",
                    Rule::Allow(&erp_addon_stock::CANCELLED_PICKING_WRITABLE),
                ),
            ],
        },
        Guarded {
            model: "stock.move",
            view: None,
            status: "state",
            names: vec![],
            states: vec![
                ("done", Rule::Allow(&erp_addon_stock::DONE_MOVE_WRITABLE)),
                ("cancel", Rule::Allow(&erp_addon_stock::DONE_MOVE_WRITABLE)),
            ],
        },
        Guarded {
            model: "stock.picking.batch",
            view: None,
            status: "state",
            names: vec![("batch_id", no()), ("mode", ExprValue::str("existing"))],
            states: vec![
                (
                    "done",
                    Rule::Allow(&erp_addon_stock::batch::FINAL_BATCH_WRITABLE),
                ),
                (
                    "cancel",
                    Rule::Allow(&erp_addon_stock::batch::FINAL_BATCH_WRITABLE),
                ),
            ],
        },
        Guarded {
            model: "account.move",
            view: None,
            status: "state",
            names: invoice_names("entry"),
            states: vec![("posted", entry), ("cancel", entry)],
        },
        Guarded {
            model: "account.move.line",
            view: None,
            status: "parent_state",
            // A journal item with taxes makes the tax editor visible.
            names: vec![("tax_ids", ExprValue::list(vec![ExprValue::Int(1)]))],
            states: vec![("posted", item), ("cancel", item)],
        },
        // A payment that settled its invoices can still join a batch until the bank carried it out.
        payment_form(false, payment_fixed()),
        payment_form(true, payment_final_fixed()),
    ];
    // Ordinary invoice lines and vendor bill lines with recorded native dimensions use
    // different editors. Both must keep their allocation read-only after posting.
    for eligible in [false, true] {
        forms.push(Guarded {
            model: "account.move.line",
            view: Some("view_invoice_line_form"),
            status: "parent_state",
            names: vec![
                ("purchase_source_line_id", no()),
                ("bill_dimension_eligible", ExprValue::Bool(eligible)),
                ("bill_dimension_clear_only", no()),
                // A sales invoice with delivered lots exposes the draft lot controls.
                (
                    "delivery_lot_details",
                    if eligible {
                        no()
                    } else {
                        ExprValue::str("LOT-01")
                    },
                ),
                ("delivery_lot_choice", no()),
            ],
            states: vec![("posted", item), ("cancel", item)],
        });
    }
    // A cancelled order refuses every write until it is set back to draft.
    let links = || {
        vec![
            ("locked", no()),
            ("direct_delivery_id", no()),
            ("direct_receipt_id", no()),
            ("sale_order_id", no()),
            ("purchase_order_id", no()),
            ("purchase_warning_text", no()),
            ("delivery_missing", no()),
            ("receipt_missing", no()),
        ]
    };
    for model in ["sale.order", "purchase.order"] {
        forms.push(Guarded {
            model,
            view: None,
            status: "state",
            names: links(),
            states: vec![("cancel", Rule::Allow(&[]))],
        });
    }
    for kind in ["out_invoice", "in_invoice"] {
        forms.push(Guarded {
            model: "account.move",
            view: Some("view_invoice_form"),
            status: "state",
            names: invoice_names(kind),
            states: vec![("posted", entry), ("cancel", entry)],
        });
    }
    forms
}

/// The form's read-only map of `guard.model` with its status field set to `state`.
async fn form_readonly(
    tx: &mut erp_orm::Transaction,
    guard: &Guarded,
    state: &str,
) -> BTreeMap<String, bool> {
    let view = match guard.view {
        None => None,
        Some(name) => {
            let rows = tx
                .query(
                    "SELECT res_id::int8 FROM ir_model_data \
                     WHERE module = 'account' AND name = $1 AND model = 'ir.ui.view'",
                    &[&name],
                )
                .await
                .unwrap();
            assert_eq!(rows.len(), 1, "the view account.{name}");
            Some(rows[0].get::<_, i64>(0))
        }
    };
    let mut names = guard.names.clone();
    names.push((guard.status, ExprValue::str(state)));
    let env = tx.env();
    erp_addon_web::metadata_test_support::test_form_readonly(&env, tx, guard.model, view, &names)
        .await
        .unwrap()
}

/// Every field of each guarded form that is editable in draft is, in each final state, read-only
/// exactly when the server refuses it.
#[test]
fn final_state_forms_show_read_only_exactly_what_the_server_refuses() {
    run(async {
        let (db, orm, reader) = installed().await;
        let mut tx = orm.begin(reader).await.unwrap();
        let mut disagreements = Vec::new();
        for guard in guarded() {
            // A field read-only already in draft is never edited on the form, so the final-state
            // allow-list says nothing about it.
            let draft = form_readonly(&mut tx, &guard, "draft").await;
            assert!(
                draft.values().any(|readonly| !readonly),
                "{} has no field editable in draft",
                guard.model
            );
            for (state, rule) in &guard.states {
                let form = form_readonly(&mut tx, &guard, state).await;
                for (field, readonly) in &form {
                    if draft.get(field) == Some(&true) {
                        continue;
                    }
                    let allowed = rule.accepts(field);
                    if allowed == *readonly {
                        disagreements.push(format!(
                            "{} {} {state}: {field} is {} on the form but {} by the server",
                            guard.model,
                            guard.view.unwrap_or("default form"),
                            if *readonly { "read-only" } else { "editable" },
                            if allowed { "accepted" } else { "refused" },
                        ));
                    }
                }
            }
        }
        let mut payment = guarded()
            .into_iter()
            .find(|g| g.model == "account.payment")
            .unwrap();
        assert_eq!(
            form_readonly(&mut tx, &payment, "paid").await.get("memo"),
            Some(&false)
        );
        payment.names = vec![
            ("move_id", ExprValue::Bool(true)),
            (
                "original_payment_evidence",
                ExprValue::str("original receipt"),
            ),
            ("payment_type", ExprValue::str("outbound")),
        ];
        assert_eq!(
            form_readonly(&mut tx, &payment, "paid").await.get("memo"),
            Some(&true)
        );
        // The server half for the orders, whose allow-list is empty: a cancelled order refuses a
        // write of each field its draft form lets the reader edit.
        let partner = tx
            .env()
            .records("res.partner")
            .unwrap()
            .create(
                &mut tx,
                vec![RawVals::new().set_cell("name", Cell::Str("Final-state partner".into()))],
            )
            .await
            .unwrap()
            .ids()[0];
        for (model, cancel) in [
            ("sale.order", "action_cancel"),
            ("purchase.order", "button_cancel"),
        ] {
            let order = tx
                .env()
                .records(model)
                .unwrap()
                .create(
                    &mut tx,
                    vec![RawVals::new().set_cell("partner_id", Cell::Id(partner))],
                )
                .await
                .unwrap();
            order.call::<(), ()>(&mut tx, cancel, ()).await.unwrap();
            let guard = guarded()
                .into_iter()
                .find(|guard| guard.model == model && guard.view.is_none())
                .unwrap();
            for (field, readonly) in form_readonly(&mut tx, &guard, "draft").await {
                if readonly {
                    continue;
                }
                // the value it already has: the refusal is for the write, not for the value
                let vals = match order.cell(&mut tx, &field).await.unwrap() {
                    Cell::Ids(_) => RawVals::new().set_commands(field.clone(), Vec::new()),
                    value => RawVals::new().set_cell(field.clone(), value),
                };
                let target = order.clone();
                let written = tx
                    .savepoint(async move |tx| {
                        target.write(tx, vals).await?;
                        tx.flush().await
                    })
                    .await;
                // a business rule refuses the write (the cancelled order, or a field's own rule such
                // as the warehouse's); acceptance or any other error kind disagrees
                match written {
                    Err(refused)
                        if matches!(refused.kind(), ErrorKind::Validation | ErrorKind::UserError) => {}
                    other => disagreements.push(format!(
                        "{model} cancel: {field} is read-only on the form but the server answered {other:?}"
                    )),
                }
            }
        }
        assert!(disagreements.is_empty(), "{disagreements:#?}");
        tx.rollback().await.unwrap();
        db.cleanup().await.unwrap();
    });
}

#[test]
fn bank_reconciliation_offers_payments_and_batches_of_the_transaction_journal_and_direction() {
    use erp_fields::{Value, ValueMap};
    use erp_sdk::expr::{EvalContext, eval_ast, wire::ValidatedAst};

    run(async {
        let (_db, orm, reader) = installed().await;
        let mut tx = orm.begin(reader).await.unwrap();
        let id: i64 = tx.query(
            "SELECT res_id FROM ir_model_data WHERE module='account' AND name='view_bank_statement_line_reconcile_form' AND model='ir.ui.view'",
            &[],
        ).await.unwrap()[0].get(0);
        let model = "account.bank.statement.line";
        let form = vec![Value::list([Value::Int(id), Value::str("form")])];
        let Value::Json(payload) = tx
            .env()
            .records(model)
            .unwrap()
            .call(&mut tx, "get_views", (form, 1_u64, None::<ValueMap>))
            .await
            .unwrap()
        else {
            panic!("Expected a compiled bank form");
        };
        let journal = ExprValue::Int(91);
        let domain_of = |field: &str, amount: i64| {
            let node = payload["views"][0]["nodes"]
                .as_array()
                .unwrap()
                .iter()
                .find(|node| node["field"]["model"] == model && node["field"]["name"] == field)
                .unwrap_or_else(|| panic!("A bank transaction must offer {field}"));
            let bytes = serde_json::to_vec(&node["options"]["domain"]).unwrap();
            let context = EvalContext::standard()
                .with_var("journal_id", journal.clone())
                .with_var("amount", ExprValue::Int(amount));
            eval_ast(ValidatedAst::from_json(&bytes).unwrap().as_expr(), &context).unwrap()
        };
        let term = |field: &str, operator: &str, value: ExprValue| {
            ExprValue::tuple(vec![field.into(), operator.into(), value])
        };
        for (amount, direction) in [(250, "inbound"), (-250, "outbound")] {
            assert_eq!(
                domain_of("matched_batch_id", amount),
                ExprValue::list(vec![
                    term("state", "=", "sent".into()),
                    term("batch_type", "=", direction.into()),
                    term("journal_id", "=", journal.clone()),
                ])
            );
            assert_eq!(
                domain_of("matched_payment_id", amount),
                ExprValue::list(vec![
                    term(
                        "state",
                        "in",
                        ExprValue::list(vec!["paid".into(), "reconciled".into()])
                    ),
                    term("is_matched", "=", ExprValue::Bool(false)),
                    term("batch_payment_id", "=", ExprValue::Bool(false)),
                    term("payment_type", "=", direction.into()),
                    term("journal_id", "=", journal.clone()),
                    term("amount", "=", ExprValue::Int(250)),
                ])
            );
        }
    });
}

#[test]
fn new_invoices_and_bills_have_no_stock_evidence() {
    use erp_sdk::{Value, ValueMap, web::Spec};

    run(async {
        let (_db, orm, reader) = installed_with(
            "erp-suite-sale:valuation-forms:v1",
            &["sale_stock", "purchase_stock", "valuation"],
        )
        .await;
        let mut tx = orm.begin(reader).await.unwrap();
        let counts = [
            "stock_distribution_count",
            "inventory_matching_count",
            "stock_allowance_count",
        ];
        for kind in ["out_invoice", "in_invoice"] {
            let moves = tx
                .env()
                .with_context([("default_move_type", Value::str(kind))])
                .records("account.move")
                .unwrap();
            let spec = counts
                .into_iter()
                .fold(Spec::new().field("invoice_date_due"), Spec::field);
            let result = moves
                .onchange(&mut tx, ValueMap::new(), Vec::new(), spec)
                .await
                .unwrap();
            let json = erp_fields::convert::value_to_json(&result).unwrap();
            for field in counts {
                assert_eq!(json["value"][field], 0, "{kind}: {field}");
            }
        }
    });
}

#[test]
fn order_advance_cancellation_choices_survive_form_compilation() {
    use erp_sdk::Value;
    use erp_sdk::expr::{EvalContext, eval_ast, wire::ValidatedAst};

    run(async {
        let (_db, orm, reader) = installed().await;
        let mut tx = orm.begin(reader).await.unwrap();
        for (model, method, confirmed) in [
            ("purchase.order", "button_cancel", "purchase"),
            ("sale.order", "action_cancel", "sale"),
        ] {
            let form = erp_addon_web::metadata_test_support::test_get_views(
                &tx.env(),
                &mut tx,
                model,
                vec![Value::list([Value::False, Value::str("form")])],
                32 * 1024 * 1024,
            )
            .await
            .unwrap_or_else(|error| panic!("{model}: {error}"));
            let nodes = serde_json::to_value(&form.views[0].nodes).unwrap();
            let nodes = nodes.as_array().unwrap();
            let ast = |node| ValidatedAst::from_json(&serde_json::to_vec(node).unwrap()).unwrap();
            let page = nodes
                .iter()
                .find(|n| n["kind"] == "page" && n["name"] == "advances")
                .unwrap_or_else(|| panic!("{model}: missing advances page"));
            let hidden = ast(&page["invisible"]);
            for state in ["draft", "sent", confirmed, "cancel"] {
                let ctx = EvalContext::standard().with_var("state", ExprValue::str(state));
                assert_eq!(
                    eval_ast(hidden.as_expr(), &ctx).unwrap().is_truthy(),
                    matches!(state, "draft" | "sent"),
                    "{model}: advances page in {state}"
                );
            }
            for (label, disposition) in [
                ("Cancel and refund", "refund"),
                ("Cancel and keep advance", "keep"),
            ] {
                let button = nodes
                    .iter()
                    .find(|n| n["name"] == method && n["label"] == label)
                    .unwrap_or_else(|| panic!("{model}: missing {label}"));
                assert!(button["confirm"].is_string());
                let context = ast(&button["details"]["context"]);
                assert_eq!(
                    eval_ast(context.as_expr(), &EvalContext::standard()).unwrap(),
                    ExprValue::dict_str([("advance_disposition", ExprValue::str(disposition))])
                );
                let hidden = ast(&button["modifiers"]["invisible"]);
                for (state, locked, blocked, amount, expected) in [
                    (confirmed, false, false, 100, false),
                    (confirmed, false, false, 0, true),
                    (confirmed, true, false, 100, true),
                    (confirmed, false, true, 100, true),
                    ("draft", false, false, 100, true),
                    ("cancel", false, false, 100, true),
                ] {
                    let ctx = EvalContext::standard()
                        .with_var("state", ExprValue::str(state))
                        .with_var("locked", ExprValue::Bool(locked))
                        .with_var("cancel_blocked", ExprValue::Bool(blocked))
                        .with_var("advance_invoiced", ExprValue::Int(amount));
                    assert_eq!(
                        eval_ast(hidden.as_expr(), &ctx).unwrap().is_truthy(),
                        expected,
                        "{model}: {label} in {state}"
                    );
                }
            }
        }
    });
}

#[test]
fn picking_details_precede_demand_and_only_open_transfers_allow_done_quantities() {
    use erp_sdk::Value;
    use erp_sdk::expr::{EvalContext, eval_ast, wire::ValidatedAst};

    run(async {
        let (_db, orm, reader) = installed().await;
        let mut tx = orm.begin(reader).await.unwrap();
        let view = erp_addon_web::metadata_test_support::test_get_views(
            &tx.env(),
            &mut tx,
            "stock.picking",
            vec![Value::list([Value::False, Value::str("form")])],
            32 * 1024 * 1024,
        )
        .await
        .unwrap();
        let payload = serde_json::to_value(view).unwrap();
        let nodes = payload["views"][0]["nodes"].as_array().unwrap();
        let details = nodes
            .iter()
            .position(|n| n["field"]["name"] == "move_line_ids")
            .unwrap();
        assert!(details < nodes.iter().position(|n| n["kind"] == "notebook").unwrap());
        let ast = ValidatedAst::from_json(
            &serde_json::to_vec(&nodes[details]["modifiers"]["invisible"]).unwrap(),
        )
        .unwrap();
        let picking = guarded()
            .into_iter()
            .find(|g| g.model == "stock.picking")
            .unwrap();
        for state in [
            "draft",
            "confirmed",
            "waiting",
            "assigned",
            "done",
            "cancel",
        ] {
            let ctx = EvalContext::standard().with_var("state", ExprValue::str(state));
            assert_eq!(
                eval_ast(ast.as_expr(), &ctx).unwrap().is_truthy(),
                state == "draft"
            );
            let form = form_readonly(&mut tx, &picking, state).await;
            assert_eq!(
                form["move_line_ids"],
                matches!(state, "draft" | "done" | "cancel")
            );
            assert_eq!(form["move_ids"], state != "draft");
        }
    });
}

#[test]
fn detailed_operation_pickers_follow_the_transfer_product_and_source() {
    use erp_sdk::Value;
    use erp_sdk::expr::{EvalContext, eval_ast, parse, wire::ValidatedAst};

    let evaluate = |node: &serde_json::Value, context: &EvalContext| {
        let ast = ValidatedAst::from_json(&serde_json::to_vec(node).unwrap()).unwrap();
        eval_ast(ast.as_expr(), context).unwrap()
    };
    run(async move {
        let (_db, orm, reader) = installed().await;
        let mut settings = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        erp_addon_base::ir_config_setting::toggle_group(
            &settings.env(),
            &mut settings,
            "stock.group_stock_production_lot",
            true,
        )
        .await
        .unwrap();
        settings.commit().await.unwrap();
        drop(settings);
        let mut tx = orm.begin(reader).await.unwrap();
        let picking = erp_addon_web::metadata_test_support::test_get_views(
            &tx.env(),
            &mut tx,
            "stock.picking",
            vec![Value::list([Value::False, Value::str("form")])],
            32 * 1024 * 1024,
        )
        .await
        .unwrap();
        let picking = serde_json::to_value(picking).unwrap();
        let details = picking["views"][0]["nodes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|n| n["field"]["name"] == "move_line_ids")
            .unwrap();
        let header = EvalContext::standard()
            .with_var("id", ExprValue::Int(42))
            .with_var("location_id", ExprValue::Int(1))
            .with_var("location_dest_id", ExprValue::Int(2))
            .with_var("company_id", ExprValue::Int(3));
        let line = EvalContext::standard()
            .with_var("context", evaluate(&details["options"]["context"], &header))
            .with_var("product_id", ExprValue::Int(7))
            .with_var("location_id", ExprValue::Int(4));
        let views = erp_addon_web::metadata_test_support::test_get_views(
            &tx.env(),
            &mut tx,
            "stock.move.line",
            ["list", "form"]
                .map(|kind| Value::list([Value::False, Value::str(kind)]))
                .to_vec(),
            32 * 1024 * 1024,
        )
        .await
        .unwrap();
        let views = serde_json::to_value(views).unwrap();
        let views = views["views"].as_array().unwrap();
        assert_eq!(views.len(), 2);
        for view in views {
            let nodes = view["nodes"].as_array().unwrap();
            let picker = |name: &str| nodes.iter().find(|n| n["field"]["name"] == name).unwrap();
            let operation = picker("move_id");
            assert!(!evaluate(&operation["modifiers"]["required"], &line).is_truthy());
            let expected = |source| eval_ast(&parse(source).unwrap(), &line).unwrap();
            assert_eq!(
                evaluate(&operation["options"]["domain"], &line),
                expected(
                    "[('picking_id', '=', 42), ('product_id', '=', 7), ('state', 'not in', ['done', 'cancel']), ('is_scrap', '=', False)]"
                )
            );
            let lot = picker("lot_id");
            assert_eq!(
                evaluate(&lot["options"]["domain"], &line),
                expected("[('product_id', '=', 7)]")
            );
            assert_eq!(
                evaluate(&lot["options"]["context"], &line),
                expected("{'lot_source_id': 4}")
            );
        }
    });
}

#[test]
fn purchase_request_and_tax_mapping_editors_use_native_line_views() {
    use erp_sdk::Value;
    run(async {
        let (_db, orm, reader) = installed().await;
        let mut tx = orm.begin(reader).await.unwrap();
        for (model, kinds) in [
            ("purchase.request", &["list", "form"][..]),
            ("purchase.request.line", &["list", "form"]),
            ("purchase.request.rfq", &["form"]),
            ("purchase.request.rfq.line", &["list", "form"]),
            ("account.fiscal.position", &["form"]),
            ("account.fiscal.position.tax", &["list", "form"]),
        ] {
            let views = kinds
                .iter()
                .map(|kind| Value::list([Value::False, Value::str(*kind)]))
                .collect();
            let metadata = erp_addon_web::metadata_test_support::test_get_views(
                &tx.env(),
                &mut tx,
                model,
                views,
                32 * 1024 * 1024,
            )
            .await
            .unwrap_or_else(|error| panic!("{model}: {error}"));
            let payload = serde_json::to_value(metadata).unwrap();
            assert_eq!(
                payload["views"].as_array().unwrap().len(),
                kinds.len(),
                "{model}"
            );
        }
    });
}
