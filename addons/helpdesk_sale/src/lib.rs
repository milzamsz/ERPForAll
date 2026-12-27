// SPDX-License-Identifier: MIT OR Apache-2.0
//! Quotations and sales orders for customer support tickets.
use erp_sdk::prelude::*;

erp_sdk::addon!(
    name = "helpdesk_sale",
    depends = ["base", "helpdesk", "sale"]
);
erp_sdk::model_ref!(Ticket = "helpdesk.ticket");

erp_sdk::model_ref!(Order = "sale.order");

#[extend(Ticket, addon = "helpdesk_sale")]
pub struct SaleFollowup {
    #[field(
        many2one,
        comodel = "sale.order",
        copy = false,
        ondelete = "set null",
        groups = "sales_team.group_sale_salesman",
        string = "Existing sales document"
    )]
    pub followup_order_id: Option<RecId>,
}

#[methods(Ticket, addon = "helpdesk_sale")]
impl SaleFollowup {
    #[method]
    #[rpc(effect = write)]
    async fn action_helpdesk_quotation(
        this: &RecordSet<Ticket>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        tx.savepoint(async |tx| create_or_link_order(tx, this.as_records()).await)
            .await
    }
}

async fn create_or_link_order(tx: &mut Transaction, ticket: &Records) -> Result<Value> {
    let ticket = ticket.ensure_one()?;
    ticket.check_access(tx, erp_sdk::Operation::Write).await?;
    let existing = ticket.related(tx, "followup_order_id").await?;
    let key = existing.ids().first().copied().unwrap_or(0);
    let kind = "sale_order".to_owned();
    if let Some(result) = ticket
        .call::<_, Option<Value>>(tx, "_helpdesk_begin_followup", (kind.clone(), key))
        .await?
    {
        return Ok(result);
    }
    let order = if existing.is_empty() {
        let Cell::Id(company) = ticket.cell(tx, "company_id").await? else {
            return Err(Error::user("Choose a ticket company first."));
        };
        let vals = RawVals::new()
            .set_cell("company_id", Cell::Id(company))
            .set_cell("partner_id", ticket.cell(tx, "partner_id").await?)
            .set_cell("origin", ticket.cell(tx, "reference").await?);
        ticket
            .env()
            .with_company(company)?
            .without_default_overrides()
            .records("sale.order")?
            .create(tx, vec![vals])
            .await?
    } else {
        existing
    };
    ticket
        .call(tx, "_helpdesk_finish_followup", (kind, key, order))
        .await
}

fn public_status(state: &str) -> Option<&'static str> {
    match state {
        "sent" => Some("Quotation sent"),
        "sale" => Some("Order confirmed"),
        "cancel" => Some("Order cancelled"),
        _ => None,
    }
}

#[extend(Order, addon = "helpdesk_sale")]
pub struct PublicProgress {}

#[methods(Order, addon = "helpdesk_sale")]
impl PublicProgress {
    #[method]
    async fn _helpdesk_progress_label(
        _this: &RecordSet<Order>,
        _tx: &mut Transaction,
        _kind: String,
        state: String,
    ) -> Result<Option<(String, bool)>> {
        Ok(public_status(&state).map(|label| (label.to_owned(), true)))
    }
}

/// Publish source state changes even when domain services complete them using SQL.
pub static SQL_MANIFEST: erp_sdk::sql_objects::SqlObjectManifest =
    erp_sdk::sql_objects::SqlObjectManifest::new("helpdesk_sale", &["followup_state"]);
#[erp_sdk::sql_objects::linkme::distributed_slice(erp_sdk::sql_objects::SQL_OBJECT_DECLS)]
#[linkme(crate = erp_sdk::sql_objects::linkme)]
static FOLLOWUP_STATE: erp_sdk::sql_objects::SqlObjectDecl = {
    use erp_sdk::sql_objects::{SqlEvent, SqlLevel, SqlObjectDecl, SqlTiming, SqlTriggerDecl};
    SqlObjectDecl::trigger(
        "helpdesk_sale",
        "followup_state",
        SqlTriggerDecl::new(
            "helpdesk_sale_followup_state",
            "sale.order",
            ("helpdesk", "record_followup"),
            SqlTiming::After,
            &[SqlEvent::Update],
            SqlLevel::Statement,
        )
        .old_table("old_rows")
        .new_table("new_rows"),
    )
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishes_only_customer_facing_progress() {
        assert_eq!(public_status("draft"), None);
        assert_eq!(public_status("sent"), Some("Quotation sent"));
        assert_eq!(public_status("sale"), Some("Order confirmed"));
        assert_eq!(public_status("cancel"), Some("Order cancelled"));
    }
}
