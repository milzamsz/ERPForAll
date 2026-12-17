// SPDX-License-Identifier: MIT OR Apache-2.0
//! Issue the damaged-delivery example's credit note through Accounting.
use super::Ticket;
use erp_sdk::prelude::*;

#[methods(Ticket, addon = "helpdesk_account")]
impl Ticket {
    #[method]
    #[data_callable(model)]
    async fn _demo_damaged_delivery_credit(
        this: &RecordSet<Ticket>,
        tx: &mut Transaction,
        ticket_id: i64,
        journal_id: i64,
    ) -> Result<()> {
        if !this.env().su() {
            return Err(Error::access("Demo data is loaded by the installer only."));
        }
        let ticket = this.as_records().browse([ticket_id])?;
        if !ticket.related(tx, "followup_invoice_id").await?.is_empty() {
            return Ok(());
        }
        let Cell::Id(company) = ticket.cell(tx, "company_id").await? else {
            return Err(Error::invariant("The demo ticket needs a company."));
        };
        let env = this
            .env()
            .with_company(company)?
            .without_default_overrides();
        let ticket = ticket.with_env(env.clone());
        let date = env.context_today()?;
        let customer = ticket.cell(tx, "partner_id").await?;
        let invoice = env
            .records("account.move")?
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("company_id", Cell::Id(company))
                        .set_cell("move_type", Cell::Str("out_invoice".into()))
                        .set_cell("journal_id", Cell::Id(journal_id))
                        .set_cell("invoice_date", Cell::Date(date))
                        .set_cell("partner_id", customer)
                        .set_commands(
                            "invoice_line_ids",
                            [Command::create(
                                RawVals::new()
                                    .set_cell("name", Cell::Str("Demo replacement part".into()))
                                    .set_cell("quantity", Cell::Decimal(Decimal::ONE))
                                    .set_cell("price_unit", Cell::Decimal(Decimal::from(15))),
                            )],
                        ),
                ],
            )
            .await?;
        invoice.call::<(), ()>(tx, "_post_required", ()).await?;
        ticket
            .write(
                tx,
                RawVals::new().set_cell("followup_invoice_id", Cell::Id(invoice.ids()[0])),
            )
            .await?;
        let wizard = env
            .records("account.move.reversal")?
            .create(
                tx,
                vec![
                    RawVals::new()
                        .set_cell("move_id", Cell::Id(invoice.ids()[0]))
                        .set_cell("helpdesk_ticket_id", Cell::Id(ticket_id))
                        .set_cell("refund_method", Cell::Str("refund".into()))
                        .set_cell("date", Cell::Date(date))
                        .set_cell("reason", Cell::Str("Returned demo delivery".into())),
                ],
            )
            .await?;
        let action: Value = wizard.call(tx, "reverse_moves", ()).await?;
        let Value::Json(action) = action else {
            return Err(Error::invariant("Accounting returned no credit note."));
        };
        let credit = action
            .get("res_id")
            .and_then(|v| v.as_i64())
            .ok_or_else(|| Error::invariant("Missing demo credit note."))?;
        invoice
            .browse([credit])?
            .call(tx, "_post_required", ())
            .await
    }
}
