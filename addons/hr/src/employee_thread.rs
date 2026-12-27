// SPDX-License-Identifier: MIT OR Apache-2.0
//! Every colleague reads the employee directory. The messages, activities and files on an
//! employee are personnel notes: HR reads them, and so does a person whom one of them names.
use crate::employee::HrEmployee;
use erp_sdk::access::{AccessCtx, AccessSuper, Operation, PrincipalParam, UserPath};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;

erp_sdk::model_ref!(Message = "mail.message");
#[extend(Message, addon = "hr")]
struct EmployeeMessages {}
#[methods(Message, addon = "hr")]
impl Message {
    #[access_domain]
    fn _access_domain(ctx: &AccessCtx, op: Operation, sup: AccessSuper) -> Result<Domain> {
        let base = sup.call(ctx, op)?;
        if op != Operation::Read || ctx.has_group("hr.group_hr_user")? {
            return Ok(base);
        }
        let mut visible = Domain::condition("model", Operator::Ne, "hr.employee")?;
        for named in ["author_id", "partner_ids", "notified_partner_ids"] {
            let me = ctx.param(PrincipalParam::UserPath(UserPath::parse("partner_id")?));
            visible = visible | Domain::condition(named, Operator::Eq, me)?;
        }
        Ok(base & visible)
    }
}

erp_sdk::model_ref!(Activity = "mail.activity");
#[extend(Activity, addon = "hr")]
struct EmployeeActivities {}
#[methods(Activity, addon = "hr")]
impl Activity {
    #[access_domain]
    fn _access_domain(ctx: &AccessCtx, op: Operation, sup: AccessSuper) -> Result<Domain> {
        let base = sup.call(ctx, op)?;
        if op != Operation::Read || ctx.has_group("hr.group_hr_user")? {
            return Ok(base);
        }
        let mut visible = Domain::condition("res_model", Operator::Ne, "hr.employee")?;
        for named in ["user_id", "create_uid"] {
            let me = ctx.param(PrincipalParam::Uid);
            visible = visible | Domain::condition(named, Operator::Eq, me)?;
        }
        Ok(base & visible)
    }
}

#[erp_sdk::__private::linkme::distributed_slice(erp_sdk::attachments::PRIVATE_FILES)]
#[linkme(crate = erp_sdk::__private::linkme)]
static EMPLOYEE_FILES: &str = "hr.employee";

#[methods(HrEmployee, addon = "hr")]
impl HrEmployee {
    /// A file on a message that the caller may read, for example one addressed to them.
    #[method]
    async fn _can_read_portal_attachment(
        this: &RecordSet<HrEmployee>,
        tx: &mut Transaction,
        attachment_id: i64,
    ) -> Result<bool> {
        let messages = this
            .env()
            .records("mail.message")?
            .search_count(
                tx,
                &Domain::from_json(&json!([
                    ["model", "=", "hr.employee"],
                    ["res_id", "=", this.as_records().ensure_one()?.int()?],
                    ["attachment_ids", "in", [attachment_id]]
                ]))?,
                Some(1),
            )
            .await?;
        Ok(messages > 0)
    }
}
