// SPDX-License-Identifier: MIT OR Apache-2.0
//! The menu of the reporter's screen, for employees of a company with a team that accepts them.
use super::invalid_row;
use erp_sdk::prelude::*;
use erp_sdk::settings::Feature;
use std::collections::BTreeSet;

// The screen itself stays open: links to tickets keep working after the last such team closes.
erp_sdk::feature_gates!(&[(
    Feature::CompanyField("helpdesk_employee_tickets"),
    &["helpdesk.menu_my_tickets"],
)]);

erp_sdk::model_ref!(Company = "res.company");
#[extend(Company, addon = "helpdesk")]
struct EmployeeTickets {
    #[field(
        boolean,
        compute = "_compute_helpdesk_employee_tickets",
        string = "Employees may submit tickets"
    )]
    helpdesk_employee_tickets: bool,
}
#[methods(Company, addon = "helpdesk")]
impl EmployeeTickets {
    #[compute(depends = [])]
    async fn _compute_helpdesk_employee_tickets(
        this: &RecordSet<Company>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Company>,
    ) -> Result<()> {
        let ids = this.as_records().ids();
        let open = tx
            .query(
                "SELECT DISTINCT company_id::bigint FROM helpdesk_team
                 WHERE company_id=ANY($1::bigint[]) AND active AND employee_enabled",
                &[&ids],
            )
            .await?
            .iter()
            .map(|row| row.try_get(0).map_err(|_| invalid_row()))
            .collect::<Result<BTreeSet<i64>>>()?;
        for (i, id) in ids.iter().enumerate() {
            out.set(
                i,
                EmployeeTickets::HELPDESK_EMPLOYEE_TICKETS,
                open.contains(id),
            )?;
        }
        Ok(())
    }
}
