// SPDX-License-Identifier: MIT OR Apache-2.0
//! `hr.departure.wizard`: transient wizard to register an employee's end of collaboration.

use crate::version::{close_contracts, reopen_contracts};
use erp_sdk::prelude::*;
use erp_sdk::{Env, FieldOp, Operation, ValueMap};

/// `hr.departure.wizard`: modal dialog for registering an employee's departure.
#[model(
    name = "hr.departure.wizard",
    kind = "transient",
    description = "End of Collaboration Wizard",
    company_access = parent(edge = "employee_id"),
    transient_max_age_seconds = 7_200,
    transient_max_count = 500
)]
pub struct HrDepartureWizard {
    /// Employee leaving the organization.
    #[field(
        many2one,
        comodel = "hr.employee",
        required = true,
        readonly = true,
        string = "Employee"
    )]
    pub employee_id: Option<RecId>,
    /// Reason for departure.
    #[field(
        many2one,
        comodel = "hr.departure.reason",
        required = true,
        string = "Departure Reason"
    )]
    pub departure_reason_id: Option<RecId>,
    /// Effective last day of collaboration.
    #[field(date, required = true, string = "Departure Date")]
    pub departure_date: Option<Date>,
    /// Detailed notes on the departure.
    #[field(text, string = "Departure Description")]
    pub departure_description: Option<Arc<str>>,
    /// End the employee's contracts on the departure date and cancel the ones that start later.
    #[field(boolean, default = true, string = "Set Contract End Date")]
    pub update_contract_end: bool,
    /// Archive the employee profile immediately.
    #[field(boolean, default = true, string = "Archive Employee")]
    pub archive_employee: bool,
    /// What can be done with the employee's linked user; empty without an active one. Elevated
    /// because an officer cannot read users; [`linked_user`] asks for the caller's own rights.
    #[field(
        selection,
        selection = [
            ("archive", "The linked user can be archived."),
            ("shared", "This user also has an active employee record in another company."),
            ("keep", "The linked user stays active; ask an administrator to archive it."),
        ],
        compute = "_compute_linked_user",
        compute_sudo = true,
        string = "Linked User"
    )]
    pub linked_user: Option<Arc<str>>,
    /// Archive the linked user as well; on when the person who opens the wizard may do so and the
    /// user is not an active employee of another company.
    #[field(
        boolean,
        compute = "_compute_archive_user",
        store = true,
        readonly = false,
        string = "Archive linked user"
    )]
    pub archive_user: bool,
}

/// The state of [`HrDepartureWizard::linked_user`] for one employee. `env` is elevated: it reads
/// only whether the user and its employees in other companies are active.
async fn linked_user(
    tx: &mut Transaction,
    env: &Env,
    employee: RecId,
) -> Result<Option<&'static str>> {
    let caller = env.sudo(false);
    let own = caller.records("hr.employee")?.browse([employee.get()])?;
    let Cell::Id(uid) = own.cell(tx, "user_id").await? else {
        return Ok(None);
    };
    let active = env.records("res.users")?.browse([uid])?;
    if active.cell(tx, "active").await? != Cell::Bool(true) {
        return Ok(None);
    }
    let user = caller.records("res.users")?.browse([uid])?;
    if uid == caller.uid()
        || !user.has_access(tx, Operation::Write).await?
        || !tx
            .has_field_access(&caller, "res.users", "active", FieldOp::Write)
            .await?
    {
        return Ok(Some("keep"));
    }
    let others = env
        .records("hr.employee")?
        .search(
            tx,
            &Domain::and([
                Domain::condition("user_id", Operator::Eq, uid)?,
                Domain::condition("id", Operator::Ne, employee.get())?,
                Domain::condition("active", Operator::Eq, true)?,
            ]),
        )
        .await?;
    Ok(Some(if others.is_empty() {
        "archive"
    } else {
        "shared"
    }))
}

#[methods(HrDepartureWizard, addon = "hr")]
impl HrDepartureWizard {
    #[compute(
        depends = ["employee_id.user_id.active"],
        depends_context = ["uid", "allowed_company_ids"]
    )]
    async fn _compute_linked_user(
        this: &RecordSet<HrDepartureWizard>,
        tx: &mut Transaction,
        out: &mut Assign<'_, HrDepartureWizard>,
    ) -> Result<()> {
        let employees = this.mapped(tx, HrDepartureWizard::EMPLOYEE_ID).await?;
        for (index, employee) in employees.into_iter().enumerate() {
            let state = match employee {
                Some(id) => linked_user(tx, this.env(), id).await?,
                None => None,
            };
            out.set(
                index,
                HrDepartureWizard::LINKED_USER,
                state.map(Arc::<str>::from),
            )?;
        }
        Ok(())
    }

    #[compute(depends = ["employee_id"])]
    async fn _compute_archive_user(
        this: &RecordSet<HrDepartureWizard>,
        tx: &mut Transaction,
        out: &mut Assign<'_, HrDepartureWizard>,
    ) -> Result<()> {
        let states = this.mapped(tx, HrDepartureWizard::LINKED_USER).await?;
        for (index, state) in states.into_iter().enumerate() {
            let on = state.as_deref() == Some("archive");
            out.set(index, HrDepartureWizard::ARCHIVE_USER, on)?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect = write)]
    async fn action_register_departure(
        this: &RecordSet<HrDepartureWizard>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wiz = this.as_records();
        wiz.ensure_one()?;

        let Cell::Id(employee_id) = wiz.cell(tx, "employee_id").await? else {
            return Err(Error::validation("An employee is required."));
        };
        let reason_cell = wiz.cell(tx, "departure_reason_id").await?;
        let Cell::Date(last_day) = wiz.cell(tx, "departure_date").await? else {
            return Err(Error::validation(
                "Set the departure date before registering the departure.",
            ));
        };
        let desc_cell = wiz.cell(tx, "departure_description").await?;
        let update_end = matches!(wiz.cell(tx, "update_contract_end").await?, Cell::Bool(true));
        let archive = matches!(wiz.cell(tx, "archive_employee").await?, Cell::Bool(true));

        let archive_user = matches!(wiz.cell(tx, "archive_user").await?, Cell::Bool(true));
        let linked = wiz.cell(tx, "linked_user").await?;
        let user_active = linked != Cell::Null;

        let employee = this.env().records("hr.employee")?.browse([employee_id])?;
        employee.check_access(tx, Operation::Write).await?;

        // The user first, with the caller's own rights: a refusal leaves the employee untouched.
        let user = employee.cell(tx, "user_id").await?;
        if let Cell::Id(uid) = user
            && archive_user
            && user_active
        {
            // the own account gets the text of the rule on users
            if linked == Cell::Str("keep".into()) && uid != this.env().uid() {
                return Err(Error::access(
                    "You are not allowed to archive the linked user. Ask an administrator to archive it.",
                ));
            }
            this.env()
                .records("res.users")?
                .browse([uid])?
                .write(tx, RawVals::new().set_cell("active", Cell::Bool(false)))
                .await?;
        }

        let mut vals = RawVals::new()
            .set_cell("departure_reason_id", reason_cell)
            .set_cell("departure_date", Cell::Date(last_day))
            .set_cell("departure_description", desc_cell);
        let mut contracts = Vec::new();
        if update_end {
            // A departure registered again, with another date, replaces what the first one closed.
            reopen_contracts(tx, &employee).await?;
            contracts = close_contracts(tx, &employee, last_day).await?;
            if employee.cell(tx, "current_version_id").await? == Cell::Null {
                vals = vals.set_cell("contract_date_end", Cell::Date(last_day));
            }
        }
        if archive {
            vals = vals.set_cell("active", Cell::Bool(false));
        }
        employee.write(tx, vals).await?;

        let team = this
            .env()
            .records("hr.employee")?
            .search_count(
                tx,
                &(Domain::condition("parent_id", Operator::Eq, employee_id)?
                    & Domain::condition("active", Operator::Eq, true)?),
                None,
            )
            .await?;

        let mut message = if archive {
            "The employee is archived.".to_owned()
        } else {
            "The departure is saved.".to_owned()
        };
        if !contracts.is_empty() {
            message.push_str(&format!(" Contract History: {}.", contracts.join(", ")));
        }
        if matches!(user, Cell::Id(_)) {
            message.push_str(if user_active && !archive_user {
                " The linked user is still active."
            } else {
                " The linked user is archived."
            });
        }
        if team > 0 {
            message.push_str(&match team {
                1 => " One employee still has this person as the manager. Choose a new manager."
                    .to_owned(),
                n => format!(
                    " {n} employees still have this person as their manager. Choose a new manager for them."
                ),
            });
        }

        Ok(Value::Map(Arc::new(ValueMap::from([
            ("type".into(), Value::str("ir.actions.client")),
            ("tag".into(), Value::str("display_notification")),
            (
                "params".into(),
                Value::Map(Arc::new(ValueMap::from([
                    ("title".into(), Value::str("Departure Registered")),
                    ("message".into(), Value::str(message)),
                    ("type".into(), Value::str("success")),
                    (
                        "next".into(),
                        Value::Map(Arc::new(ValueMap::from([(
                            "type".into(),
                            Value::str("ir.actions.act_window_close"),
                        )]))),
                    ),
                ]))),
            ),
        ]))))
    }
}
