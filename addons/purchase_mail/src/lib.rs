// SPDX-License-Identifier: MIT OR Apache-2.0
//! Purchase mail bridge: gives `purchase.order` the message thread and activities, the chatter on
//! its form, and tracks the fields the reference tracks
//! (the fields declared with `tracking=True`),
//! as far as our model has them. It also sends what the buyer sends the vendor: the request or
//! order as a PDF, and the reminder of an expected receipt.
//!
//! A bridge rather than a `mail` dependency of `purchase`, the same choice as `product_mail`.
//! The fields are re-declared here with only
//! `tracking`; every other attribute stays the purchase addon's.

erp_sdk::addon!(
    name = "purchase_mail",
    depends = ["base", "purchase", "mail"]
);

mod reminder;
pub use reminder::job_kinds;

use erp_addon_mail::external_compose::{self, DocumentPdf, Draft};
use erp_addon_mail::{MailActivityMixin, MailThread};
use erp_addon_purchase::order::PurchaseOrder;
use erp_sdk::prelude::*;
use erp_sdk::{Operation, Records};

/// `purchase.order` with the thread and activity mixins and its tracked fields.
#[extend(PurchaseOrder, addon = "purchase_mail", inherit = [MailThread, MailActivityMixin])]
pub struct PurchaseOrderThread {
    /// Vendor.
    #[field(many2one, comodel = "res.partner", tracking = true)]
    pub partner_id: Option<RecId>,
    /// Status.
    #[field(selection, tracking = true)]
    pub state: Option<Arc<str>>,
    /// Locked.
    #[field(boolean, tracking = true)]
    pub locked: bool,
    /// Untaxed amount.
    #[field(monetary, tracking = true)]
    pub amount_untaxed: Decimal,
    /// Buyer.
    #[field(many2one, comodel = "res.users", tracking = true)]
    pub user_id: Option<RecId>,
}

#[methods(PurchaseOrder, addon = "purchase_mail")]
impl PurchaseOrderThread {
    /// Posting on an order needs read access, as in the reference.
    #[method(override, sealed)]
    async fn _mail_post_access(
        _this: &RecordSet<PurchaseOrder>,
        _tx: &mut Transaction,
        _sup: Super,
    ) -> Result<Operation> {
        Ok(Operation::Read)
    }

    /// A confirmed order that asks for it reminds its vendor before the goods are due.
    #[method(override)]
    async fn _approve(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        sup.call(tx, this.as_records(), ()).await?;
        reminder::watch(tx, this.as_records()).await
    }

    /// The same when the reminder is asked for on an order that is confirmed already.
    #[method(override)]
    async fn write(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let asked = vals.contains("receipt_reminder_email")
            || vals.contains("reminder_date_before_receipt");
        sup.call(tx, this.as_records(), (vals,)).await?;
        if asked && !this.as_records().is_empty() {
            reminder::watch(tx, this.as_records()).await?;
        }
        Ok(())
    }

    /// One daily look of the reminder job at its order.
    #[method]
    async fn _remind_when_due(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
    ) -> Result<bool> {
        reminder::remind_when_due(tx, this).await
    }

    /// Queues the approved text with the PDF of the request, or of the order once it is
    /// confirmed, in the contact's language.
    #[method(override)]
    async fn _on_rfq_emailed(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        wizard: Records,
        email_to: String,
        subject: String,
        body: String,
        _sup: Super,
    ) -> Result<()> {
        let order = this.ensure_one()?.as_records();
        let contact = match wizard.cell(tx, "partner_id").await? {
            Cell::Id(id) => Some(id),
            _ => None,
        };
        let language = external_compose::partner_language(tx, contact).await?;
        let report = if order.cell(tx, "state").await? == Cell::Str("purchase".into()) {
            "purchase.action_report_purchase_order"
        } else {
            "purchase.action_report_rfq"
        };
        external_compose::send(
            tx,
            order,
            Draft {
                email_to: &email_to,
                subject: &subject,
                body: &body,
                attachment_ids: Vec::new(),
                document: Some(DocumentPdf {
                    wizard: &wizard,
                    report,
                    language: language.as_deref(),
                }),
            },
        )
        .await
    }

    /// Queues the reminder text with the order number and the expected date.
    #[method(override)]
    async fn _on_receipt_reminder(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        _sup: Super,
    ) -> Result<()> {
        let order = this.ensure_one()?;
        let vendor = order
            .get(tx, PurchaseOrder::PARTNER_ID)
            .await?
            .ok_or_else(|| Error::invariant("The purchase order has no vendor."))?
            .get();
        let contact = order.env().records("res.partner")?.browse([vendor])?;
        let email_to = match contact.cell(tx, "email").await? {
            Cell::Str(address) if !address.trim().is_empty() => address,
            _ => {
                return Err(Error::user(
                    "Enter an email address on the vendor before sending a reminder.",
                ));
            }
        };
        let name = order
            .get(tx, PurchaseOrder::NAME)
            .await?
            .ok_or_else(|| Error::invariant("The purchase order has no number."))?;
        tx.flush().await?;
        let rows = tx
            .query(
                "SELECT (o.date_planned AT TIME ZONE 'UTC' AT TIME ZONE c.tz)::date::text
                 FROM purchase_order o JOIN res_company c ON c.id=o.company_id WHERE o.id=$1",
                &[&order.as_records().ids()[0]],
            )
            .await?;
        let date: Option<String> = rows
            .first()
            .map(|row| row.try_get(0))
            .transpose()
            .map_err(db)?
            .flatten();
        let Some(date) = date else {
            return Err(Error::user(
                "Enter the expected arrival on the order lines before sending a reminder.",
            ));
        };
        let language = external_compose::partner_language(tx, Some(vendor)).await?;
        let (subject, body) =
            external_compose::document_text(tx, "receipt_reminder", language.as_deref(), &name, "")
                .await?;
        external_compose::send(
            tx,
            order.as_records(),
            Draft {
                email_to: &email_to,
                subject: &subject.replace("{date}", &date),
                body: &body.replace("{date}", &date),
                attachment_ids: Vec::new(),
                document: None,
            },
        )
        .await
    }
}

fn db(error: impl std::error::Error + Send + Sync + 'static) -> Error {
    Error::db("Could not read the receipt reminder of a purchase order.").with_source(error)
}
