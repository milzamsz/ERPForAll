// SPDX-License-Identifier: MIT OR Apache-2.0
//! The HR actions and RPCs on an installed `hr`: the org and department charts with their row
//! limit and depth parameters, the end-of-collaboration wizard and its reversal, badge codes, the
//! manager recursion check, the contract history company, the grouped count fields, the officer-only
//! fields and the default time zone.
#![allow(clippy::unwrap_used, clippy::panic, reason = "tests")]

use std::{path::Path, sync::Arc};

use erp_fields::{Cell, Date, ErrorKind, RecId, Value};
use erp_modules::{AddonIndex, InitOptions, ModuleName, ModuleSystem};
use erp_orm::{Command, Context, Orm, RawVals, Records, SUPERUSER_ID, Transaction};
use erp_security::{resolver::Resolver, source::PolicySource};
use erp_testkit::{TemplateDb, TestDb};

const STACK_SIZE: usize = 16 * 1024 * 1024;

fn system_for_pool(pool: erp_testkit::deadpool_postgres::Pool) -> ModuleSystem {
    let mut index = AddonIndex::new(true);
    let addons = std::env::var_os("ERP_TEST_ADDONS_ROOT")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("../../addons"))
        .canonicalize()
        .unwrap();
    let linked = [
        &erp_addon_base::ADDON,
        &erp_addon_web::ADDON,
        &erp_addon_web_gantt::ADDON,
        &erp_addon_mail::ADDON,
        &erp_addon_uom::ADDON,
        &erp_addon_hr::ADDON,
        &erp_addon_approvals::ADDON,
        &erp_addon_hr_leave::ADDON,
        &erp_addon_utm::ADDON,
        &erp_addon_hr_recruitment::ADDON,
    ];
    for addon in linked {
        index.add_dev_path(addons.join(addon.name));
    }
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
        .code(linked)
        .build()
        .unwrap()
}

/// A clone of the installed `hr` template and an Orm that enforces access rows and memberships.
async fn cloned_installed() -> (TestDb, Orm) {
    installed("erp-suite-hr:hr:v8", "hr").await
}

async fn installed(key: &str, target: &'static str) -> (TestDb, Orm) {
    let db = TemplateDb::clone_or_init(key, move |pool| async move {
        let system = system_for_pool(pool);
        let init = Box::pin(system.initialize(InitOptions::new().with_skip_auto_install(true)))
            .await
            .map_err(|e| e.to_string())?;
        let env = init.orm.env(SUPERUSER_ID, Context::new());
        let outcome =
            Box::pin(system.button_immediate_install(&env, &[ModuleName::new(target).unwrap()]))
                .await
                .map_err(|e| e.to_string())?;
        if !outcome.post_commit.is_clean() {
            return Err(format!("post_commit not clean: {:?}", outcome.post_commit));
        }
        Ok::<(), String>(())
    })
    .await
    .unwrap();
    let orm = policy_orm(&db).await;
    (db, orm)
}

async fn policy_orm(db: &TestDb) -> Orm {
    let system = system_for_pool(db.pool().clone());
    let loaded = Box::pin(system.load()).await.unwrap();
    let registry = Arc::clone(loaded.orm.registry());
    let source = PolicySource::build(Arc::clone(&registry), db.pool().clone())
        .await
        .unwrap();
    Orm::builder(Arc::clone(&registry), db.pool().clone())
        .generation_attachment(erp_orm::GenerationAttachment::new(
            Arc::clone(&registry),
            loaded
                .orm
                .env(SUPERUSER_ID, Context::new())
                .generation_attachment::<erp_views::PublishedViewTypes>()
                .unwrap(),
        ))
        .require_core_tables(erp_security::auth::core_tables())
        .require_core_tables(erp_addon_base::partner_hierarchy::core_tables())
        .resolver(Resolver::for_registry(&registry).unwrap())
        .policy(Arc::new(source) as Arc<dyn erp_orm::PolicyProvider>)
        .impls(erp_modules::base_models::IMPLS.iter().copied())
        .constraints(erp_modules::base_models::CONSTRAINTS.iter().copied())
        .build()
        .unwrap()
}

async fn xid(db: &TestDb, module: &str, name: &str) -> i64 {
    db.client()
        .await
        .unwrap()
        .query_one(
            "SELECT res_id::int8 FROM ir_model_data WHERE module = $1 AND name = $2",
            &[&module, &name],
        )
        .await
        .unwrap()
        .get(0)
}

/// Store a system parameter before the transactions that read it begin.
async fn set_parameter(orm: &Orm, key: &str, value: i64) {
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    tx.execute(
        "WITH updated AS (UPDATE ir_config_parameter SET value = $2 WHERE key = $1 RETURNING 1) \
         INSERT INTO ir_config_parameter (key, value) SELECT $1, $2 \
         WHERE NOT EXISTS (SELECT 1 FROM updated)",
        &[&key, &format!("{value}")],
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
}

fn records(tx: &Transaction, model: &str, id: i64) -> Records {
    tx.env().records(model).unwrap().browse([id]).unwrap()
}

async fn create(tx: &mut Transaction, model: &str, vals: RawVals) -> i64 {
    let created = tx
        .env()
        .records(model)
        .unwrap()
        .create(tx, vec![vals])
        .await
        .unwrap();
    created.ids()[0]
}

async fn cell(tx: &mut Transaction, model: &str, id: i64, field: &str) -> Cell {
    records(tx, model, id).cell(tx, field).await.unwrap()
}

async fn call(
    tx: &mut Transaction,
    model: &str,
    id: i64,
    method: &'static str,
) -> erp_fields::Result<Value> {
    let rec = records(tx, model, id);
    tx.savepoint(async move |tx| rec.call::<(), Value>(tx, method, ()).await)
        .await
}

fn named(name: &str) -> RawVals {
    RawVals::new().set_cell("name", Cell::Str(name.into()))
}

fn employee(name: &str, company: i64, manager: Option<i64>) -> RawVals {
    let vals = named(name).set_cell("company_id", Cell::Id(company));
    match manager {
        Some(id) => vals.set_cell("parent_id", Cell::Id(id)),
        None => vals,
    }
}

fn key<'a>(value: &'a Value, name: &str) -> &'a Value {
    match value {
        Value::Map(map) => map.get(name).unwrap(),
        other => panic!("not a map: {other:?}"),
    }
}

fn list(value: &Value) -> &[Value] {
    match value {
        Value::List(items) => items,
        other => panic!("not a list: {other:?}"),
    }
}

fn int(value: &Value) -> i64 {
    match value {
        Value::Int(n) => *n,
        other => panic!("not an integer: {other:?}"),
    }
}

fn count(cell: Cell) -> i64 {
    match cell {
        Cell::Int(n) => i64::from(n),
        other => panic!("not a count: {other:?}"),
    }
}

fn date(year: i32, month: u32, day: u32) -> Date {
    Date::from_ymd(year, month, day).unwrap()
}

fn run<F: Future<Output = ()> + 'static>(test: impl FnOnce() -> F + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(STACK_SIZE)
        .spawn(move || {
            tokio::runtime::Builder::new_multi_thread()
                .worker_threads(2)
                .enable_all()
                .build()
                .unwrap()
                .block_on(test());
        })
        .unwrap()
        .join()
        .unwrap();
}

/// `get_org_chart` lists the manager chain and at most `hr.max_org_chart_rows` direct reports,
/// and reports how many there are and whether the list was cut.
#[test]
fn org_chart_reports_its_total_and_truncation() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let company = xid(&db, "base", "main_company").await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let boss = create(&mut tx, "hr.employee", employee("Boss", company, None)).await;
        let lead = create(
            &mut tx,
            "hr.employee",
            employee("Lead", company, Some(boss)),
        )
        .await;
        let mut reports = Vec::new();
        for name in ["Report A", "Report B", "Report C"] {
            reports.push(create(&mut tx, "hr.employee", employee(name, company, Some(lead))).await);
        }
        tx.commit().await.unwrap();
        let reports_len = i64::try_from(reports.len()).unwrap();

        set_parameter(&orm, erp_addon_hr::ORG_CHART_ROWS_KEY, 2).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let chart = call(&mut tx, "hr.employee", lead, "get_org_chart")
            .await
            .unwrap();
        let managers = list(key(&chart, "managers"));
        assert_eq!(managers.len(), 1);
        assert_eq!(int(key(&managers[0], "id")), boss);
        assert_eq!(list(key(&chart, "subordinates")).len(), 2);
        assert_eq!(int(key(&chart, "subordinates_total")), reports_len);
        assert_eq!(key(&chart, "subordinates_truncated"), &Value::Bool(true));
        let direct = count(cell(&mut tx, "hr.employee", lead, "subordinate_count").await);
        assert_eq!(direct, reports_len);
        assert_eq!(int(key(key(&chart, "self"), "direct_sub_count")), direct);
        tx.rollback().await.unwrap();

        set_parameter(&orm, erp_addon_hr::ORG_CHART_ROWS_KEY, 100).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let chart = call(&mut tx, "hr.employee", lead, "get_org_chart")
            .await
            .unwrap();
        let mut listed: Vec<i64> = list(key(&chart, "subordinates"))
            .iter()
            .map(|node| int(key(node, "id")))
            .collect();
        listed.sort_unstable();
        assert_eq!(listed, reports);
        assert_eq!(key(&chart, "subordinates_truncated"), &Value::Bool(false));
        tx.rollback().await.unwrap();
    });
}

/// A stat button's related list opens in the page: the web client takes a domain only from a result with
/// `target = "current"` and the views list then form, and refuses any other shape before it opens anything.
#[test]
fn stat_button_lists_open_in_the_page_with_list_and_form() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let company = xid(&db, "base", "main_company").await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let department = create(&mut tx, "hr.department", named("Operations")).await;
        let job = create(&mut tx, "hr.job", named("Planner")).await;
        let kind = create(&mut tx, "hr.employee.type", named("Seasonal")).await;
        let lead = create(&mut tx, "hr.employee", employee("Lead", company, None)).await;
        let cases: [(&str, i64, &'static str, &str, &str); 6] = [
            (
                "hr.employee",
                lead,
                "action_open_versions",
                "hr.employee.version",
                "employee_id",
            ),
            (
                "hr.employee",
                lead,
                "action_open_subordinates",
                "hr.employee",
                "parent_id",
            ),
            (
                "hr.department",
                department,
                "action_open_employees",
                "hr.employee",
                "department_id",
            ),
            (
                "hr.department",
                department,
                "action_open_child_departments",
                "hr.department",
                "parent_id",
            ),
            (
                "hr.job",
                job,
                "action_open_employees",
                "hr.employee",
                "job_id",
            ),
            (
                "hr.employee.type",
                kind,
                "action_open_employees",
                "hr.employee",
                "employee_type_id",
            ),
        ];
        for (model, id, method, opens, field) in cases {
            let action = call(&mut tx, model, id, method).await.unwrap();
            let what = format!("{model}.{method}");
            assert_eq!(
                key(&action, "type"),
                &Value::str("ir.actions.act_window"),
                "{what}"
            );
            assert_eq!(key(&action, "target"), &Value::str("current"), "{what}");
            assert_eq!(key(&action, "res_model"), &Value::str(opens), "{what}");
            let views: Vec<&Value> = list(key(&action, "views"))
                .iter()
                .map(|view| &list(view)[1])
                .collect();
            assert_eq!(views, [&Value::str("list"), &Value::str("form")], "{what}");
            // One condition on the related field of the record whose button was pressed.
            let [condition] = list(key(&action, "domain")) else {
                panic!("{what}: not one condition")
            };
            assert_eq!(list(condition)[0], Value::str(field), "{what}");
            assert_eq!(int(&list(condition)[2]), id, "{what}");
        }
    })
}

/// `get_department_chart` cuts the sub-departments the same way; the employee count of a
/// department covers its whole subtree and the child count its direct sub-departments.
#[test]
fn department_chart_and_counts_cover_the_subtree() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let company = xid(&db, "base", "main_company").await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let top = create(&mut tx, "hr.department", named("Top")).await;
        let dept = |name: &str, parent: i64| named(name).set_cell("parent_id", Cell::Id(parent));
        let middle = create(&mut tx, "hr.department", dept("Middle", top)).await;
        let left = create(&mut tx, "hr.department", dept("Left", middle)).await;
        let right = create(&mut tx, "hr.department", dept("Right", middle)).await;
        let mut people = Vec::new();
        for (name, department) in [
            ("In Middle", middle),
            ("In Left", left),
            ("In Right", right),
        ] {
            let vals =
                employee(name, company, None).set_cell("department_id", Cell::Id(department));
            people.push(create(&mut tx, "hr.employee", vals).await);
        }
        records(&tx, "hr.department", middle)
            .write(
                &mut tx,
                RawVals::new().set_cell("manager_id", Cell::Id(people[0])),
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();
        let people_len = i64::try_from(people.len()).unwrap();

        set_parameter(&orm, erp_addon_hr::ORG_CHART_ROWS_KEY, 1).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        assert_eq!(
            count(cell(&mut tx, "hr.department", middle, "total_employee").await),
            people_len
        );
        assert_eq!(
            count(cell(&mut tx, "hr.department", top, "total_employee").await),
            people_len
        );
        assert_eq!(
            count(cell(&mut tx, "hr.department", left, "total_employee").await),
            1
        );
        assert_eq!(
            count(cell(&mut tx, "hr.department", middle, "child_count").await),
            2
        );
        let chart = call(&mut tx, "hr.department", middle, "get_department_chart")
            .await
            .unwrap();
        let ancestors = list(key(&chart, "ancestors"));
        assert_eq!(ancestors.len(), 1);
        assert_eq!(int(key(&ancestors[0], "id")), top);
        assert_eq!(list(key(&chart, "children")).len(), 1);
        assert_eq!(int(key(&chart, "children_total")), 2);
        assert_eq!(key(&chart, "children_truncated"), &Value::Bool(true));
        let own = key(&chart, "self");
        assert_eq!(int(key(own, "total_employee")), people_len);
        let manager_name = cell(&mut tx, "hr.employee", people[0], "name").await;
        assert_eq!(
            key(own, "manager_name"),
            &Value::from_cell(&manager_name),
            "the manager's name"
        );
        tx.rollback().await.unwrap();
    });
}

/// The end date and the status of a contract.
async fn terms(tx: &mut Transaction, contract: i64) -> (Cell, Cell) {
    (
        cell(tx, "hr.employee.version", contract, "date_end").await,
        cell(tx, "hr.employee.version", contract, "state").await,
    )
}

/// The wizard archives the employee and ends the contracts on the departure date; restoring
/// reactivates the employee, clears the departure and opens the contracts again. A wizard without
/// a date is refused.
#[test]
fn departure_registers_and_cancels() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let company = xid(&db, "base", "main_company").await;
        let reason = xid(&db, "hr", "hr_departure_reason_resigned").await;
        let start = date(2025, 1, 1);
        let leaving = date(2026, 6, 30);
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let person = create(
            &mut tx,
            "hr.employee",
            employee("Leaving", company, None).set_cell("contract_date_start", Cell::Date(start)),
        )
        .await;

        let mut contracts = Vec::new();
        for (name, from, to) in [
            ("Past", start, Some(date(2025, 12, 31))),
            ("Current", date(2026, 1, 1), None),
            ("Renewal", date(2026, 8, 1), Some(date(2027, 7, 31))),
        ] {
            let mut vals = named(name)
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("date_start", Cell::Date(from));
            if let Some(day) = to {
                vals = vals.set_cell("date_end", Cell::Date(day));
            }
            contracts.push(create(&mut tx, "hr.employee.version", vals).await);
        }
        let [past, current, renewal] = contracts[..] else {
            panic!("three contracts");
        };
        let ended_before = terms(&mut tx, past).await;

        let wizard = |date: Option<Date>| {
            let vals = RawVals::new()
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("departure_reason_id", Cell::Id(reason));
            match date {
                Some(day) => vals.set_cell("departure_date", Cell::Date(day)),
                None => vals,
            }
        };
        let refused = tx
            .savepoint(async |tx| {
                tx.env()
                    .records("hr.departure.wizard")?
                    .create(tx, vec![wizard(None)])
                    .await?;
                tx.flush().await
            })
            .await
            .unwrap_err();
        assert_eq!(refused.kind(), ErrorKind::Validation, "{refused}");
        assert_eq!(
            cell(&mut tx, "hr.employee", person, "contract_date_end").await,
            Cell::Null
        );

        let wiz = create(&mut tx, "hr.departure.wizard", wizard(Some(leaving))).await;
        call(
            &mut tx,
            "hr.departure.wizard",
            wiz,
            "action_register_departure",
        )
        .await
        .unwrap();
        assert_eq!(
            cell(&mut tx, "hr.employee", person, "active").await,
            Cell::Bool(false)
        );
        for (field, value) in [
            ("departure_date", Cell::Date(leaving)),
            // Contract History holds the end date
            ("contract_date_end", Cell::Null),
        ] {
            assert_eq!(
                cell(&mut tx, "hr.employee", person, field).await,
                value,
                "{field}"
            );
        }
        assert_eq!(
            cell(&mut tx, "hr.employee", person, "departure_reason_id").await,
            Cell::Id(reason)
        );
        assert_eq!(terms(&mut tx, past).await, ended_before);
        assert_eq!(
            terms(&mut tx, current).await,
            (Cell::Date(leaving), Cell::Str("running".into()))
        );
        assert_eq!(
            terms(&mut tx, renewal).await,
            (Cell::Date(date(2027, 7, 31)), Cell::Str("cancelled".into()))
        );

        // the same dialog again changes nothing; one with another date replaces the first
        for (day, dialog) in [
            (leaving, wiz),
            (
                date(2026, 7, 15),
                create(
                    &mut tx,
                    "hr.departure.wizard",
                    wizard(Some(date(2026, 7, 15))),
                )
                .await,
            ),
        ] {
            let answer = call(
                &mut tx,
                "hr.departure.wizard",
                dialog,
                "action_register_departure",
            )
            .await
            .unwrap();
            let Value::Str(message) = key(key(&answer, "params"), "message") else {
                panic!("not a message");
            };
            for text in [
                format!("Current ends on {day}"),
                "Renewal is cancelled".into(),
            ] {
                assert!(message.contains(&text), "{message}");
            }
            assert_eq!(
                terms(&mut tx, current).await,
                (Cell::Date(day), Cell::Str("running".into()))
            );
        }

        call(&mut tx, "hr.employee", person, "action_cancel_departure")
            .await
            .unwrap();
        assert_eq!(
            cell(&mut tx, "hr.employee", person, "active").await,
            Cell::Bool(true)
        );
        assert_eq!(terms(&mut tx, past).await, ended_before);
        assert_eq!(
            terms(&mut tx, current).await,
            (Cell::Null, Cell::Str("running".into()))
        );
        assert_eq!(
            terms(&mut tx, renewal).await,
            (Cell::Date(date(2027, 7, 31)), Cell::Str("running".into()))
        );
        for field in ["departure_date", "departure_reason_id", "contract_date_end"] {
            assert_eq!(
                cell(&mut tx, "hr.employee", person, field).await,
                Cell::Null,
                "{field}"
            );
        }

        // without the option the contracts stay as they are
        let dialog = create(
            &mut tx,
            "hr.departure.wizard",
            wizard(Some(leaving)).set_cell("update_contract_end", Cell::Bool(false)),
        )
        .await;
        call(
            &mut tx,
            "hr.departure.wizard",
            dialog,
            "action_register_departure",
        )
        .await
        .unwrap();
        for (contract, end) in [
            (current, Cell::Null),
            (renewal, Cell::Date(date(2027, 7, 31))),
        ] {
            assert_eq!(
                terms(&mut tx, contract).await,
                (end, Cell::Str("running".into()))
            );
        }

        // Somebody who works until the last day is archived later with the option off: the
        // contracts stay closed. A withdrawn resignation opens them again, with the button or by
        // clearing the date.
        call(&mut tx, "hr.employee", person, "action_cancel_departure")
            .await
            .unwrap();
        for by_button in [true, false] {
            for options in [
                [("update_contract_end", true), ("archive_employee", false)],
                [("update_contract_end", false), ("archive_employee", false)],
            ] {
                let dialog = create(
                    &mut tx,
                    "hr.departure.wizard",
                    options
                        .into_iter()
                        .fold(wizard(Some(leaving)), |vals, (field, on)| {
                            vals.set_cell(field, Cell::Bool(on))
                        }),
                )
                .await;
                call(
                    &mut tx,
                    "hr.departure.wizard",
                    dialog,
                    "action_register_departure",
                )
                .await
                .unwrap();
                assert_eq!(
                    terms(&mut tx, current).await,
                    (Cell::Date(leaving), Cell::Str("running".into()))
                );
                assert_eq!(
                    terms(&mut tx, renewal).await,
                    (Cell::Date(date(2027, 7, 31)), Cell::Str("cancelled".into()))
                );
            }
            if by_button {
                call(&mut tx, "hr.employee", person, "action_cancel_departure")
                    .await
                    .unwrap();
            } else {
                records(&tx, "hr.employee", person)
                    .write(
                        &mut tx,
                        RawVals::new().set_cell("departure_date", Cell::Null),
                    )
                    .await
                    .unwrap();
            }
            assert_eq!(
                terms(&mut tx, current).await,
                (Cell::Null, Cell::Str("running".into()))
            );
            assert_eq!(
                terms(&mut tx, renewal).await,
                (Cell::Date(date(2027, 7, 31)), Cell::Str("running".into()))
            );
        }
        tx.rollback().await.unwrap();
    });
}

/// Without Contract History the departure ends the contract on the employee. Restoring or clearing
/// the date empties that end again; an end that the departure did not write stays.
#[test]
fn a_withdrawn_departure_empties_the_contract_end_it_wrote() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let company = xid(&db, "base", "main_company").await;
        let reason = xid(&db, "hr", "hr_departure_reason_resigned").await;
        let leaving = date(2026, 6, 30);
        let agreed = date(2026, 12, 31);
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        for (update, end) in [(true, None), (false, Some(agreed))] {
            for by_button in [true, false] {
                let mut vals = employee("Stays", company, None);
                if let Some(day) = end {
                    vals = vals.set_cell("contract_date_end", Cell::Date(day));
                }
                let person = create(&mut tx, "hr.employee", vals).await;
                let dialog = create(
                    &mut tx,
                    "hr.departure.wizard",
                    RawVals::new()
                        .set_cell("employee_id", Cell::Id(person))
                        .set_cell("departure_reason_id", Cell::Id(reason))
                        .set_cell("departure_date", Cell::Date(leaving))
                        .set_cell("update_contract_end", Cell::Bool(update)),
                )
                .await;
                call(
                    &mut tx,
                    "hr.departure.wizard",
                    dialog,
                    "action_register_departure",
                )
                .await
                .unwrap();
                assert_eq!(
                    cell(&mut tx, "hr.employee", person, "contract_date_end").await,
                    Cell::Date(end.unwrap_or(leaving))
                );
                if by_button {
                    call(&mut tx, "hr.employee", person, "action_cancel_departure")
                        .await
                        .unwrap();
                } else {
                    records(&tx, "hr.employee", person)
                        .write(
                            &mut tx,
                            RawVals::new().set_cell("departure_date", Cell::Null),
                        )
                        .await
                        .unwrap();
                }
                assert_eq!(
                    cell(&mut tx, "hr.employee", person, "contract_date_end").await,
                    end.map_or(Cell::Null, Cell::Date)
                );
            }
        }
        tx.rollback().await.unwrap();
    });
}

/// Generated badge codes are 12 digits, differ between employees and cannot repeat within one
/// company; another company may use the same code.
#[test]
fn badge_codes_are_random_and_unique_per_company() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let company = xid(&db, "base", "main_company").await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let currency = cell(&mut tx, "res.company", company, "currency_id").await;
        let other = create(
            &mut tx,
            "res.company",
            named("Badge Company").set_cell("currency_id", currency),
        )
        .await;
        let first = create(&mut tx, "hr.employee", employee("First", company, None)).await;
        let second = create(&mut tx, "hr.employee", employee("Second", company, None)).await;
        let abroad = create(&mut tx, "hr.employee", employee("Abroad", other, None)).await;
        let mut codes = Vec::new();
        for id in [first, second] {
            call(&mut tx, "hr.employee", id, "action_generate_barcode")
                .await
                .unwrap();
            let Cell::Str(code) = cell(&mut tx, "hr.employee", id, "barcode").await else {
                panic!("no badge code");
            };
            assert_eq!(code.len(), 12, "{code}");
            assert!(code.bytes().all(|b| b.is_ascii_digit()), "{code}");
            codes.push(code);
        }
        assert_ne!(codes[0], codes[1]);

        let taken = RawVals::new().set_cell("barcode", Cell::Str(codes[0].clone()));
        let rec = records(&tx, "hr.employee", second);
        let duplicate = {
            let taken = taken.clone();
            tx.savepoint(async move |tx| {
                rec.write(tx, taken).await?;
                tx.flush().await
            })
            .await
            .unwrap_err()
        };
        assert_eq!(duplicate.kind(), ErrorKind::Validation, "{duplicate}");
        assert!(
            duplicate
                .message()
                .contains("This Badge ID is already used by another employee of this company."),
            "{duplicate}"
        );
        records(&tx, "hr.employee", abroad)
            .write(&mut tx, taken)
            .await
            .unwrap();
        tx.rollback().await.unwrap();
    });
}

/// A manager cycle is refused, and so is a chain deeper than `hr.max_hierarchy_depth`.
#[test]
fn manager_chain_refuses_cycles_and_excess_depth() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let company = xid(&db, "base", "main_company").await;
        set_parameter(&orm, erp_addon_hr::HIERARCHY_DEPTH_KEY, 2).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let first = create(&mut tx, "hr.employee", employee("Level 0", company, None)).await;
        let second = create(
            &mut tx,
            "hr.employee",
            employee("Level 1", company, Some(first)),
        )
        .await;
        let third = create(
            &mut tx,
            "hr.employee",
            employee("Level 2", company, Some(second)),
        )
        .await;

        let rec = records(&tx, "hr.employee", first);
        let cycle = tx
            .savepoint(async move |tx| {
                rec.write(tx, RawVals::new().set_cell("parent_id", Cell::Id(third)))
                    .await?;
                tx.flush().await
            })
            .await
            .unwrap_err();
        assert_eq!(cycle.kind(), ErrorKind::Validation, "{cycle}");
        assert!(
            cycle.message().contains("recursive manager hierarchy"),
            "{cycle}"
        );

        let too_deep = tx
            .savepoint(async |tx| {
                tx.env()
                    .records("hr.employee")?
                    .create(tx, vec![employee("Level 3", company, Some(third))])
                    .await?;
                tx.flush().await
            })
            .await
            .unwrap_err();
        assert_eq!(too_deep.kind(), ErrorKind::Validation, "{too_deep}");
        assert!(
            too_deep
                .message()
                .contains(erp_addon_hr::HIERARCHY_DEPTH_KEY),
            "{too_deep}"
        );

        let chart = call(&mut tx, "hr.employee", third, "get_org_chart")
            .await
            .unwrap();
        let managers: Vec<i64> = list(key(&chart, "managers"))
            .iter()
            .map(|node| int(key(node, "id")))
            .collect();
        assert_eq!(managers, [first, second]);
        tx.rollback().await.unwrap();
    });
}

/// A contract history row takes the company of its employee and follows it when it changes.
#[test]
fn contract_history_company_follows_the_employee() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let company = xid(&db, "base", "main_company").await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let currency = cell(&mut tx, "res.company", company, "currency_id").await;
        let other = create(
            &mut tx,
            "res.company",
            named("Wage Company").set_cell("currency_id", currency),
        )
        .await;
        let person = create(&mut tx, "hr.employee", employee("Contracted", other, None)).await;
        let version = create(
            &mut tx,
            "hr.employee.version",
            named("CTR-1")
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("date_start", Cell::Date(date(2025, 1, 1)))
                .set_cell("wage", Cell::Decimal(5000.into())),
        )
        .await;
        assert_eq!(
            cell(&mut tx, "hr.employee.version", version, "company_id").await,
            Cell::Id(other)
        );
        // A supplied company must never reassign a contract independently of its employee.
        let forgery = tx
            .savepoint(async |tx| {
                records(tx, "hr.employee.version", version)
                    .write(tx, RawVals::new().set_cell("company_id", Cell::Id(company)))
                    .await?;
                tx.flush().await
            })
            .await;
        if forgery.is_ok() {
            assert_eq!(
                cell(&mut tx, "hr.employee.version", version, "company_id").await,
                Cell::Id(other)
            );
        }
        records(&tx, "hr.employee", person)
            .write(
                &mut tx,
                RawVals::new().set_cell("company_id", Cell::Id(company)),
            )
            .await
            .unwrap();
        assert_eq!(
            cell(&mut tx, "hr.employee.version", version, "company_id").await,
            Cell::Id(company)
        );
        assert_eq!(
            count(cell(&mut tx, "hr.employee", person, "versions_count").await),
            1
        );
        tx.rollback().await.unwrap();
    });
}

/// The agreed terms are on the employee until there is a contract. After that the employee shows
/// the contract in force, and other dates or another wage, which payroll would not pay, are
/// refused.
#[test]
fn the_contract_in_force_holds_the_terms() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let company = xid(&db, "base", "main_company").await;
        let admin_group = xid(&db, "base", "group_system").await;
        let hr_group = xid(&db, "hr", "group_hr_user").await;
        let pay_group = xid(&db, "hr", "group_hr_compensation").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        let user = |login: &str, groups: &[i64]| {
            let groups = groups
                .iter()
                .map(|id| RecId::from_real(*id).unwrap())
                .collect();
            named(login)
                .set_cell("login", Cell::Str(login.into()))
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "company_ids",
                    [Command::Set(vec![RecId::from_real(company).unwrap()])],
                )
                .set_commands("group_ids", [Command::Set(groups)])
        };
        let users = tx
            .env()
            .records("res.users")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    user("terms-admin", &[admin_group]),
                    user("terms-officer", &[hr_group, pay_group]),
                ],
            )
            .await
            .unwrap();
        tx.commit().await.unwrap();

        let mut tx = orm
            .begin(erp_sdk::UserId::new(users.ids()[1]).unwrap())
            .await
            .unwrap();
        let today = tx.env().context_today().unwrap();
        let day = |offset: i32| Date::from_days(today.days() + offset);
        let million = |amount: i64| Cell::Decimal((amount * 1_000_000).into());
        let person = create(
            &mut tx,
            "hr.employee",
            employee("Raised", company, None)
                .set_cell("contract_date_start", Cell::Date(day(-400)))
                .set_cell("wage", million(7)),
        )
        .await;
        let shown = async |tx: &mut Transaction| {
            let contract = cell(tx, "hr.employee", person, "current_version_id").await;
            let wage = match contract {
                Cell::Id(id) => cell(tx, "hr.employee.version", id, "wage").await,
                _ => cell(tx, "hr.employee", person, "wage").await,
            };
            let Cell::Str(period) = cell(tx, "hr.employee", person, "contract_period_label").await
            else {
                panic!("no contract period");
            };
            (wage, period.to_string())
        };
        let agreed = format!("Since {}", day(-400));
        assert_eq!(shown(&mut tx).await, (million(7), agreed.clone()));

        let mut contracts = Vec::new();
        for (name, from, to, wage, now) in [
            ("First", -300, Some(-1), 8, 8),
            ("Raise", 0, None, 9, 9),
            ("Next year", 90, None, 10, 9),
        ] {
            let mut vals = named(name)
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("date_start", Cell::Date(day(from)))
                .set_cell("wage", million(wage));
            if let Some(to) = to {
                vals = vals.set_cell("date_end", Cell::Date(day(to)));
            }
            contracts.push(create(&mut tx, "hr.employee.version", vals).await);
            assert_eq!(shown(&mut tx).await.0, million(now), "{name}");
        }
        assert_eq!(shown(&mut tx).await.1, format!("Since {today}"));
        for (field, value) in [
            ("wage", million(12)),
            ("contract_date_start", Cell::Date(day(-10))),
            ("contract_date_end", Cell::Date(day(10))),
        ] {
            let error = records(&tx, "hr.employee", person)
                .write(&mut tx, RawVals::new().set_cell(field, value))
                .await
                .unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Validation, "{field}: {error}");
            assert!(error.to_string().contains("Contract History"), "{error}");
        }

        // without the contract in force the next one counts, then the last one, then the terms
        // on the employee again
        for (cancelled, expected) in [
            (contracts[1], (million(10), format!("Since {}", day(90)))),
            (
                contracts[2],
                (million(8), format!("{} – {}", day(-300), day(-1))),
            ),
            (contracts[0], (million(7), agreed)),
        ] {
            records(&tx, "hr.employee.version", cancelled)
                .write(
                    &mut tx,
                    RawVals::new().set_cell("state", Cell::Str("cancelled".into())),
                )
                .await
                .unwrap();
            assert_eq!(shown(&mut tx).await, expected);
        }
        records(&tx, "hr.employee", person)
            .write(&mut tx, RawVals::new().set_cell("wage", million(12)))
            .await
            .unwrap();
        tx.rollback().await.unwrap();
    });
}

/// An internal user without the officer group reads an employee's name but not the note, the
/// contract dates or a certificate; an officer's new employee takes the officer's time zone, and
/// without one the company's.
#[test]
fn officer_fields_and_default_time_zone() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let company = xid(&db, "base", "main_company").await;
        let user_group = xid(&db, "base", "group_user").await;
        let admin_group = xid(&db, "base", "group_system").await;
        let officer_group = xid(&db, "hr", "group_hr_user").await;
        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        records(&tx, "res.company", company)
            .write(
                &mut tx,
                RawVals::new().set_cell("tz", Cell::Str("Asia/Jayapura".into())),
            )
            .await
            .unwrap();
        let user = |login: &str, group: i64| {
            named(login)
                .set_cell("login", Cell::Str(login.into()))
                .set_cell("company_id", Cell::Id(company))
                .set_commands(
                    "company_ids",
                    [Command::Set(vec![RecId::from_real(company).unwrap()])],
                )
                .set_commands(
                    "group_ids",
                    [Command::Set(vec![RecId::from_real(group).unwrap()])],
                )
        };
        // The base addon refuses a user table without an administrator, so one comes first.
        let users = tx
            .env()
            .records("res.users")
            .unwrap()
            .create(
                &mut tx,
                vec![
                    user("hr-admin", admin_group),
                    user("hr-reader", user_group)
                        .set_cell("email", Cell::Str("reader@example.com".into())),
                    user("hr-officer", officer_group)
                        .set_cell("tz", Cell::Str("Asia/Makassar".into())),
                    user("hr-officer-no-tz", officer_group),
                ],
            )
            .await
            .unwrap();
        let [_, reader, officer, plain_officer] = users.ids()[..] else {
            panic!("four users");
        };
        let person = create(
            &mut tx,
            "hr.employee",
            employee("Private", company, None)
                .set_cell("additional_note", Cell::Str("internal".into())),
        )
        .await;
        create(
            &mut tx,
            "hr.resume.line",
            named("Course")
                .set_cell("employee_id", Cell::Id(person))
                .set_cell("date_start", Cell::Date(date(2024, 1, 1)))
                .set_cell("certificate_filename", Cell::Str("course.pdf".into())),
        )
        .await;
        let company_tz = cell(&mut tx, "res.company", company, "tz").await;
        // a new employee takes the creating user's zone when it has one, else the company's
        let mut expected = Vec::new();
        for uid in [officer, plain_officer] {
            let zone = match cell(&mut tx, "res.users", uid, "tz").await {
                Cell::Str(zone) if !zone.is_empty() => Cell::Str(zone),
                _ => company_tz.clone(),
            };
            expected.push((uid, zone));
        }
        assert_ne!(
            expected[0].1, company_tz,
            "the officer has a zone of its own"
        );
        tx.commit().await.unwrap();

        let mut tx = orm
            .begin(erp_sdk::UserId::new(reader).unwrap())
            .await
            .unwrap();
        let rec = records(&tx, "hr.employee", person);
        rec.read(&mut tx, &["name"]).await.unwrap();
        for field in [
            "work_contact_id",
            "additional_note",
            "contract_date_start",
            "contract_date_end",
            "contract_period_label",
            "current_version_id",
            "employee_type_id",
        ] {
            let error = rec.read(&mut tx, &[field]).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Access, "{field}: {error}");
        }
        let lines = tx
            .env()
            .records("hr.resume.line")
            .unwrap()
            .search(&mut tx, &erp_sdk::prelude::Domain::TRUE)
            .await
            .unwrap();
        assert_eq!(lines.ids().len(), 1);
        for field in ["certificate_file", "certificate_filename"] {
            let error = lines.read(&mut tx, &[field]).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Access, "{field}: {error}");
        }
        tx.rollback().await.unwrap();

        for (uid, zone) in expected {
            let mut tx = orm.begin(erp_sdk::UserId::new(uid).unwrap()).await.unwrap();
            let hired = create(&mut tx, "hr.employee", employee("Hired", company, None)).await;
            assert_eq!(
                cell(&mut tx, "hr.employee", hired, "tz").await,
                zone,
                "user {uid}"
            );
            // the officer links a colleague's account by name, in the form and on saving, without
            // reading the account: its email address is not copied to the employee
            let changed = tx
                .env()
                .records("hr.employee")
                .unwrap()
                .web_call(
                    &mut tx,
                    "onchange",
                    &erp_orm::ir_default::json_to_value(&serde_json::json!({
                        "values": {"name": "Hired", "company_id": company, "user_id": reader},
                        "field_names": ["user_id"],
                        "fields_spec": {"user_id": {}, "work_email": {}},
                    })),
                )
                .await
                .unwrap();
            let changed = erp_fields::convert::value_to_json(&changed).unwrap();
            assert_eq!(changed["value"].get("work_email"), None, "{changed}");
            records(&tx, "hr.employee", hired)
                .write(
                    &mut tx,
                    RawVals::new().set_cell("user_id", Cell::Id(reader)),
                )
                .await
                .unwrap();
            assert_eq!(
                cell(&mut tx, "hr.employee", hired, "user_id").await,
                Cell::Id(reader)
            );
            tx.rollback().await.unwrap();
        }
    });
}

#[path = "hr_actions/attendance.rs"]
mod attendance;
#[path = "hr_actions/departure.rs"]
mod departure;
#[path = "hr_actions/employee_reviewers.rs"]
mod employee_reviewers;
#[path = "hr_actions/employee_thread.rs"]
mod employee_thread;
#[path = "hr_actions/shift.rs"]
mod shift;

#[path = "hr_actions/leave.rs"]
mod leave;

#[path = "hr_actions/leave_entitlement.rs"]
mod leave_entitlement;

#[path = "hr_actions/leave_history.rs"]
mod leave_history;

#[test]
fn employee_work_contact_preserves_login_and_company_boundaries() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let primary = xid(&db, "base", "main_company").await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let currency = cell(&mut tx, "res.company", primary, "currency_id").await;
        let other = create(
            &mut tx,
            "res.company",
            named("Second office").set_cell("currency_id", currency),
        )
        .await;
        let shared = create(&mut tx, "res.partner", named("Employee contact")).await;
        let local = create(
            &mut tx,
            "res.partner",
            named("Local contact").set_cell("company_id", Cell::Id(primary)),
        )
        .await;
        let foreign = create(
            &mut tx,
            "res.partner",
            named("Other contact").set_cell("company_id", Cell::Id(other)),
        )
        .await;
        let delivery = create(
            &mut tx,
            "res.partner",
            named("Shipping office").set_cell("type", Cell::Str("delivery".into())),
        )
        .await;
        let id = create(
            &mut tx,
            "hr.employee",
            employee("Directory entry", primary, None)
                .set_cell("work_contact_id", Cell::Id(shared)),
        )
        .await;
        let person = records(&tx, "hr.employee", id);
        assert_eq!(
            person.cell(&mut tx, "work_contact_id").await.unwrap(),
            Cell::Id(shared)
        );
        for field in ["user_id", "address_id"] {
            assert_eq!(person.cell(&mut tx, field).await.unwrap(), Cell::Null);
        }
        person
            .write(
                &mut tx,
                RawVals::new().set_cell("work_contact_id", Cell::Id(local)),
            )
            .await
            .unwrap();
        for (invalid, kind) in [
            (foreign, ErrorKind::UserError),
            (delivery, ErrorKind::Validation),
        ] {
            let failure = tx
                .savepoint(async |tx| {
                    person
                        .write(
                            tx,
                            RawVals::new().set_cell("work_contact_id", Cell::Id(invalid)),
                        )
                        .await
                })
                .await
                .unwrap_err();
            assert_eq!(failure.kind(), kind);
            assert_eq!(
                person.cell(&mut tx, "work_contact_id").await.unwrap(),
                Cell::Id(local)
            );
        }
        person
            .write(
                &mut tx,
                RawVals::new().set_cell("work_contact_id", Cell::Null),
            )
            .await
            .unwrap();
        assert_eq!(
            person.cell(&mut tx, "work_contact_id").await.unwrap(),
            Cell::Null
        );
        tx.rollback().await.unwrap();
    });
}

#[path = "hr_actions/recruitment.rs"]
mod recruitment;
