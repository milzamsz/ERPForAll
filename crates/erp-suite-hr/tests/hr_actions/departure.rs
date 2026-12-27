// SPDX-License-Identifier: MIT OR Apache-2.0
//! The departure wizard and the employee's linked user, as real administrators and HR officers.
use super::*;

const WIZARD: &str = "hr.departure.wizard";

async fn login(db: &TestDb, login: &str) -> i64 {
    db.client()
        .await
        .unwrap()
        .query_one("SELECT id::int8 FROM res_users WHERE login = $1", &[&login])
        .await
        .unwrap()
        .get(0)
}

/// What the dialog of `person` shows `uid` when it opens: the linked user's state and the option.
async fn offered(orm: &Orm, uid: i64, person: i64) -> (Value, Value) {
    let context = Context::new().with("default_employee_id", Value::Int(person));
    orm.run(erp_sdk::UserId::new(uid).unwrap(), context, async |tx| {
        let spec = erp_orm::Spec::new()
            .field("employee_id")
            .field("linked_user")
            .field("archive_user");
        let opened = tx
            .env()
            .records(WIZARD)?
            .onchange(tx, erp_sdk::ValueMap::new(), Vec::new(), spec)
            .await?;
        let value = key(&opened, "value");
        Ok((
            key(value, "linked_user").clone(),
            key(value, "archive_user").clone(),
        ))
    })
    .await
    .unwrap()
}

/// Save the dialog as `uid`; `options` are the boxes the person changed.
pub(super) async fn wizard(
    db: &TestDb,
    orm: &Orm,
    uid: i64,
    person: i64,
    options: &[(&'static str, bool)],
) -> i64 {
    let reason = xid(db, "hr", "hr_departure_reason_resigned").await;
    let mut vals = RawVals::new()
        .set_cell("employee_id", Cell::Id(person))
        .set_cell("departure_reason_id", Cell::Id(reason))
        .set_cell("departure_date", Cell::Date(date(2026, 6, 30)));
    for (field, on) in options {
        vals = vals.set_cell(*field, Cell::Bool(*on));
    }
    let mut tx = orm.begin(erp_sdk::UserId::new(uid).unwrap()).await.unwrap();
    let id = create(&mut tx, WIZARD, vals).await;
    tx.commit().await.unwrap();
    id
}

/// Confirm a saved dialog as `uid` in its own transaction, like the web client: the message.
pub(super) async fn confirm(orm: &Orm, uid: i64, wizard: i64) -> erp_fields::Result<String> {
    orm.run(erp_sdk::UserId::new(uid)?, Context::new(), async |tx| {
        let action: Value = records(tx, WIZARD, wizard)
            .call(tx, "action_register_departure", ())
            .await?;
        match key(key(&action, "params"), "message") {
            Value::Str(text) => Ok(text.to_string()),
            other => panic!("not a message: {other:?}"),
        }
    })
    .await
}

/// Whether the employee and the user are active, and whether a departure is stored.
async fn state(orm: &Orm, person: i64, user: i64) -> (bool, bool, bool) {
    let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
    let employee = cell(&mut tx, "hr.employee", person, "active").await == Cell::Bool(true);
    let departed = cell(&mut tx, "hr.employee", person, "departure_date").await != Cell::Null;
    let user = cell(&mut tx, "res.users", user, "active").await == Cell::Bool(true);
    tx.rollback().await.unwrap();
    (employee, user, departed)
}

/// An administrator is offered the option, on; confirming archives both and ends the sessions. A
/// retry after a lost answer, with the same dialog or a new one, gives the same answer.
#[test]
fn an_administrator_archives_the_employee_with_the_linked_user_and_may_retry() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let (_, worker, _, _, person) = attendance::people(&db, &orm).await;
        let admin = login(&db, "att-admin").await;
        let client = db.client().await.unwrap();
        client
            .execute(
                "INSERT INTO erp_session (id, user_id, sid_digest, token, token_kid, state, expires_at) \
                 VALUES (gen_random_uuid(), $1, sha256('sid'), sha256('token'), 1, 'active', now() + interval '1 hour')",
                &[&worker],
            )
            .await
            .unwrap();
        assert_eq!(
            offered(&orm, admin, person).await,
            (Value::str("archive"), Value::Bool(true))
        );

        let saved = wizard(&db, &orm, admin, person, &[]).await;
        let done = "The employee is archived. The linked user is archived.";
        assert_eq!(confirm(&orm, admin, saved).await.unwrap(), done);
        assert_eq!(state(&orm, person, worker).await, (false, false, true));
        let sessions: i64 = client
            .query_one(
                "SELECT count(*) FROM erp_session WHERE user_id = $1 AND state = 'active'",
                &[&worker],
            )
            .await
            .unwrap()
            .get(0);
        assert_eq!(sessions, 0);

        assert_eq!(confirm(&orm, admin, saved).await.unwrap(), done);
        assert_eq!(
            offered(&orm, admin, person).await,
            (Value::False, Value::Bool(false))
        );
        let again = wizard(&db, &orm, admin, person, &[]).await;
        assert_eq!(confirm(&orm, admin, again).await.unwrap(), done);
        assert_eq!(state(&orm, person, worker).await, (false, false, true));
    });
}

/// An officer sees that the user stays active and can still register the departure. The option set
/// anyway, by the officer or in a dialog an administrator saved, is refused and changes nothing. A
/// general write rule on users does not help: only administrators may write `active`.
#[test]
fn an_officer_cannot_archive_the_linked_user() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let (_, worker, officer, _, person) = attendance::people(&db, &orm).await;
        let admin = login(&db, "att-admin").await;
        let users_model = xid(&db, "base", "model_res_users").await;
        let officers = xid(&db, "hr", "group_hr_user").await;
        let kept = (Value::str("keep"), Value::Bool(false));
        assert_eq!(offered(&orm, officer, person).await, kept);

        let forced = wizard(&db, &orm, officer, person, &[("archive_user", true)]).await;
        let prepared = wizard(&db, &orm, admin, person, &[]).await;
        for dialog in [forced, prepared] {
            let error = confirm(&orm, officer, dialog).await.unwrap_err();
            assert_eq!(error.kind(), ErrorKind::Access, "{error}");
            assert!(error.to_string().contains("linked user"), "{error}");
            assert_eq!(state(&orm, person, worker).await, (true, true, false));
        }

        let mut tx = erp_testkit::begin_audited_fixture(&orm, SUPERUSER_ID)
            .await
            .unwrap();
        create(
            &mut tx,
            "ir.access",
            named("Officers write users")
                .set_cell("model_id", Cell::Id(users_model))
                .set_cell("group_id", Cell::Id(officers))
                .set_cell("operation", Cell::Str("ru".into())),
        )
        .await;
        tx.commit().await.unwrap();
        let widened = policy_orm(&db).await;
        assert_eq!(offered(&widened, officer, person).await, kept);
        let error = confirm(&widened, officer, forced).await.unwrap_err();
        assert_eq!(error.kind(), ErrorKind::Access, "{error}");
        assert_eq!(state(&orm, person, worker).await, (true, true, false));

        let saved = wizard(&db, &orm, officer, person, &[]).await;
        assert_eq!(
            confirm(&orm, officer, saved).await.unwrap(),
            "The employee is archived. The linked user is still active."
        );
        assert_eq!(state(&orm, person, worker).await, (false, true, true));
    });
}

/// Whether the employee form shows `uid` the Restore Collaboration button for `person`.
async fn restore_is_offered(orm: &Orm, uid: i64, person: i64) -> bool {
    use erp_sdk::expr::{EvalContext, eval_ast, wire::ValidatedAst};
    let mut tx = orm.begin(erp_sdk::UserId::new(uid).unwrap()).await.unwrap();
    let active = cell(&mut tx, "hr.employee", person, "active").await == Cell::Bool(true);
    let departure = match cell(&mut tx, "hr.employee", person, "departure_date").await {
        Cell::Date(day) => day.to_string().into(),
        _ => false.into(),
    };
    let views = erp_addon_web::metadata_test_support::test_get_views(
        &tx.env(),
        &mut tx,
        "hr.employee",
        vec![Value::list([Value::False, Value::str("form")])],
        32 * 1024 * 1024,
    )
    .await
    .unwrap();
    tx.rollback().await.unwrap();
    let form = serde_json::to_value(views).unwrap();
    let button = form["views"][0]["nodes"]
        .as_array()
        .unwrap()
        .iter()
        .find(|node| node["name"] == "action_cancel_departure")
        .unwrap();
    let hidden = serde_json::to_vec(&button["modifiers"]["invisible"]).unwrap();
    let hidden = ValidatedAst::from_json(&hidden).unwrap();
    let record = EvalContext::standard()
        .with_var("active", active.into())
        .with_var("departure_date", departure);
    !eval_ast(hidden.as_expr(), &record).unwrap().is_truthy()
}

/// An officer withdraws the departure of somebody who still works, and restores an archived
/// employee, with the button on the form.
#[test]
fn restore_collaboration_is_offered_while_a_departure_is_stored() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let (_, worker, officer, _, person) = attendance::people(&db, &orm).await;
        for archive in [false, true] {
            assert!(!restore_is_offered(&orm, officer, person).await);
            let options = [("archive_employee", archive)];
            let saved = wizard(&db, &orm, officer, person, &options).await;
            confirm(&orm, officer, saved).await.unwrap();
            assert_eq!(state(&orm, person, worker).await, (!archive, true, true));
            assert!(restore_is_offered(&orm, officer, person).await);

            let mut tx = orm
                .begin(erp_sdk::UserId::new(officer).unwrap())
                .await
                .unwrap();
            call(&mut tx, "hr.employee", person, "action_cancel_departure")
                .await
                .unwrap();
            tx.commit().await.unwrap();
            assert_eq!(state(&orm, person, worker).await, (true, true, false));
        }
    });
}

/// Nobody archives their own account and the last administrator stays: the rules of users refuse
/// with their own text and the employee is not archived either.
#[test]
fn the_own_account_and_the_last_administrator_stay_active() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let (_, _, _, _, person) = attendance::people(&db, &orm).await;
        let admin = login(&db, "att-admin").await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        records(&tx, "hr.employee", person)
            .write(&mut tx, RawVals::new().set_cell("user_id", Cell::Id(admin)))
            .await
            .unwrap();
        tx.commit().await.unwrap();
        assert_eq!(
            offered(&orm, admin, person).await,
            (Value::str("keep"), Value::Bool(false))
        );
        for (uid, text) in [
            (
                admin,
                "You cannot deactivate the user you're currently logged in as.",
            ),
            (
                SUPERUSER_ID.get(),
                "You must have at least an administrator user.",
            ),
        ] {
            let forced = wizard(&db, &orm, uid, person, &[("archive_user", true)]).await;
            let error = confirm(&orm, uid, forced).await.unwrap_err();
            assert!(error.to_string().contains(text), "{error}");
            assert_eq!(state(&orm, person, admin).await, (true, true, false));
        }
    });
}

/// The two options do not depend on each other; without a linked user nothing is shown or said.
#[test]
fn the_user_option_is_independent_and_absent_without_a_user() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let (company, worker, _, _, person) = attendance::people(&db, &orm).await;
        let admin = login(&db, "att-admin").await;
        let saved = wizard(&db, &orm, admin, person, &[("archive_employee", false)]).await;
        assert_eq!(
            confirm(&orm, admin, saved).await.unwrap(),
            "The departure is saved. The linked user is archived."
        );
        assert_eq!(state(&orm, person, worker).await, (true, false, true));

        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let unlinked = create(&mut tx, "hr.employee", employee("No login", company, None)).await;
        tx.commit().await.unwrap();
        assert_eq!(
            offered(&orm, admin, unlinked).await,
            (Value::False, Value::Bool(false))
        );
        let saved = wizard(&db, &orm, admin, unlinked, &[]).await;
        assert_eq!(
            confirm(&orm, admin, saved).await.unwrap(),
            "The employee is archived."
        );
    });
}

/// A user may be the employee of several companies. The dialog says so, also to an administrator
/// who does not work in the other company, until that employee is archived. Until then the user
/// stays active unless the administrator turns the option on.
#[test]
fn a_user_with_an_active_employee_elsewhere_stays_active_by_default() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let (company, worker, _, _, person) = attendance::people(&db, &orm).await;
        let admin = login(&db, "att-admin").await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let currency = cell(&mut tx, "res.company", company, "currency_id").await;
        let second = create(
            &mut tx,
            "res.company",
            named("Second office").set_cell("currency_id", currency),
        )
        .await;
        records(&tx, "res.users", worker)
            .write(
                &mut tx,
                RawVals::new().set_commands(
                    "company_ids",
                    [Command::Link(RecId::from_real(second).unwrap())],
                ),
            )
            .await
            .unwrap();
        let elsewhere = create(
            &mut tx,
            "hr.employee",
            employee("Worker", second, None).set_cell("user_id", Cell::Id(worker)),
        )
        .await;
        tx.commit().await.unwrap();
        for (active, dialog) in [(true, "shared"), (false, "archive"), (true, "shared")] {
            let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
            records(&tx, "hr.employee", elsewhere)
                .write(
                    &mut tx,
                    RawVals::new().set_cell("active", Cell::Bool(active)),
                )
                .await
                .unwrap();
            tx.commit().await.unwrap();
            assert_eq!(
                offered(&orm, admin, person).await,
                (Value::str(dialog), Value::Bool(!active))
            );
        }
        let saved = wizard(&db, &orm, admin, person, &[]).await;
        assert_eq!(
            confirm(&orm, admin, saved).await.unwrap(),
            "The employee is archived. The linked user is still active."
        );
        assert_eq!(state(&orm, person, worker).await, (false, true, true));
        let asked = wizard(&db, &orm, admin, person, &[("archive_user", true)]).await;
        confirm(&orm, admin, asked).await.unwrap();
        assert_eq!(state(&orm, person, worker).await, (false, false, true));
    });
}

/// A dialog saved before 1.10 never showed the option: the upgrade leaves it off there.
#[test]
fn an_upgrade_leaves_the_option_off_in_older_dialogs() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let (_, _, _, _, person) = attendance::people(&db, &orm).await;
        let admin = login(&db, "att-admin").await;
        let saved = wizard(&db, &orm, admin, person, &[]).await;
        drop(orm);
        let client = db.client().await.unwrap();
        client
            .execute(
                "UPDATE ir_module_module SET latest_version = '1.9.1' WHERE name = 'hr'",
                &[],
            )
            .await
            .unwrap();
        let system = system_for_pool(db.pool().clone());
        let module = [ModuleName::new("hr").unwrap()];
        let outcome =
            Box::pin(system.button_immediate_upgrade(&system.system_env(Context::new()), &module))
                .await
                .unwrap();
        assert!(outcome.post_commit.is_clean(), "{:?}", outcome.post_commit);
        let on: bool = client
            .query_one(
                "SELECT archive_user FROM hr_departure_wizard WHERE id = $1",
                &[&saved],
            )
            .await
            .unwrap()
            .get(0);
        assert!(!on);
    });
}

/// Before 1.11 the dialog left the contract as it was. The upgrade ends the contract of a person
/// who left that way, archived or not, so payroll stops; restoring the employee brings the old end
/// date back. The contract of an employee whose end date was kept on purpose stays as it is.
#[test]
fn an_upgrade_ends_the_contracts_of_people_who_left() {
    run(|| async {
        let (db, orm) = cloned_installed().await;
        let company = xid(&db, "base", "main_company").await;
        let left = date(2026, 6, 30);
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let mut contracts = Vec::new();
        let december = date(2026, 12, 31);
        for (name, active, end, contract_end) in [
            ("Left", false, Some(left), None),
            ("Kept", false, None, None),
            ("Working", true, Some(left), Some(december)),
        ] {
            let mut vals = employee(name, company, None)
                .set_cell("active", Cell::Bool(active))
                .set_cell("departure_date", Cell::Date(left));
            if let Some(day) = end {
                vals = vals.set_cell("contract_date_end", Cell::Date(day));
            }
            let person = create(&mut tx, "hr.employee", vals).await;
            let contract = create(
                &mut tx,
                "hr.employee.version",
                named(name)
                    .set_cell("employee_id", Cell::Id(person))
                    .set_cell("date_start", Cell::Date(date(2026, 1, 1)))
                    .set_cell("date_end", contract_end.map_or(Cell::Null, Cell::Date)),
            )
            .await;
            contracts.push((person, contract));
        }
        tx.commit().await.unwrap();
        drop(tx);
        drop(orm);
        db.client()
            .await
            .unwrap()
            .execute(
                "UPDATE ir_module_module SET latest_version = '1.10.0' WHERE name = 'hr'",
                &[],
            )
            .await
            .unwrap();
        let system = system_for_pool(db.pool().clone());
        let module = [ModuleName::new("hr").unwrap()];
        let outcome =
            Box::pin(system.button_immediate_upgrade(&system.system_env(Context::new()), &module))
                .await
                .unwrap();
        assert!(outcome.post_commit.is_clean(), "{:?}", outcome.post_commit);
        let orm = policy_orm(&db).await;
        let mut tx = orm.begin(SUPERUSER_ID).await.unwrap();
        let running = Cell::Str("running".into());
        for ((_, contract), end) in
            contracts
                .iter()
                .zip([Cell::Date(left), Cell::Null, Cell::Date(left)])
        {
            assert_eq!(terms(&mut tx, *contract).await, (end, running.clone()));
        }
        for (index, before) in [(0, Cell::Null), (2, Cell::Date(december))] {
            let (person, contract) = contracts[index];
            call(&mut tx, "hr.employee", person, "action_cancel_departure")
                .await
                .unwrap();
            assert_eq!(terms(&mut tx, contract).await, (before, running.clone()));
        }
        tx.rollback().await.unwrap();
    });
}
