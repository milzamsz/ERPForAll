// SPDX-License-Identifier: MIT OR Apache-2.0
//! Customer-visible documents are stored separately from staff chatter and its attachments.

use erp_sdk::prelude::*;

#[model(name = "helpdesk.portal.grant", description = "Customer Ticket Supervisor", rec_name = "contact_id",
    company_access = direct(field = "company_id", branch = "exact", empty = "deny"),
    constraints = [("_unique_contact", "unique(company_id, organization_id, contact_id)", "This customer contact already has a mandate.")])]
pub struct PortalGrant {
    #[field(
        many2one,
        comodel = "res.company",
        required,
        ondelete = "cascade",
        string = "ERP Company"
    )]
    pub company_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        required,
        ondelete = "cascade",
        string = "Customer Organization"
    )]
    pub organization_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        required,
        ondelete = "cascade",
        string = "Supervising Contact"
    )]
    pub contact_id: Option<RecId>,
}

#[methods(PortalGrant, addon = "helpdesk")]
impl PortalGrant {
    #[constrains("company_id", "contact_id", "organization_id")]
    async fn _check_customer(this: &RecordSet<PortalGrant>, tx: &mut Transaction) -> Result<()> {
        for grant in this.as_records().iter() {
            let contact = grant.related(tx, "contact_id").await?;
            let organization = grant.related(tx, "organization_id").await?;
            let company = grant.cell(tx, "company_id").await?;
            for partner in [&contact, &organization] {
                partner.check_access(tx, erp_sdk::Operation::Read).await?;
                let owner = partner.cell(tx, "company_id").await?;
                if owner != Cell::Null && owner != company {
                    return Err(Error::validation(
                        "Choose contacts available to the mandate's ERP company.",
                    ));
                }
            }
            if organization.cell(tx, "parent_id").await? != Cell::Null
                || contact.cell(tx, "commercial_partner_id").await? != Cell::Id(organization.int()?)
            {
                return Err(Error::validation(
                    "Choose a supervising contact belonging to this customer organization.",
                ));
            }
        }
        Ok(())
    }
}

/// A row authorizes direct portal detail and its public files for one named contact.
#[model(name = "helpdesk.portal.ticket.grant", description = "Named Ticket Contact", rec_name = "contact_id",
    company_access = parent(edge = "ticket_id"),
    constraints = [("_one_contact", "unique(ticket_id, contact_id)", "This contact already has access to this ticket.")])]
pub struct TicketGrant {
    #[field(
        many2one,
        comodel = "helpdesk.ticket",
        required,
        index = true,
        ondelete = "cascade"
    )]
    pub ticket_id: Option<RecId>,
    #[field(
        many2one,
        comodel = "res.partner",
        required,
        index = true,
        ondelete = "cascade"
    )]
    pub contact_id: Option<RecId>,
    #[field(boolean, default = false, string = "Show in ticket directory")]
    pub listed: bool,
    #[field(boolean, default = false, string = "May reply")]
    pub can_reply: bool,
    #[field(boolean, default = false, string = "May reopen")]
    pub can_reopen: bool,
    #[field(boolean, default = false, string = "May rate")]
    pub can_rate: bool,
}

#[methods(TicketGrant, addon = "helpdesk")]
impl TicketGrant {
    #[constrains("ticket_id", "contact_id")]
    async fn _check_scope(this: &RecordSet<TicketGrant>, tx: &mut Transaction) -> Result<()> {
        for grant in this.as_records().iter() {
            let ticket = grant.related(tx, "ticket_id").await?;
            ticket.check_access(tx, erp_sdk::Operation::Write).await?;
            let contact = grant.related(tx, "contact_id").await?;
            contact.check_access(tx, erp_sdk::Operation::Read).await?;
            let company = contact.cell(tx, "company_id").await?;
            if company != Cell::Null && company != ticket.cell(tx, "company_id").await? {
                return Err(Error::validation(
                    "Choose a contact available to this ticket's company.",
                ));
            }
        }
        Ok(())
    }
}

#[model(name = "helpdesk.update", description = "Public Ticket Update", rec_name = "kind",
    company_access = parent(edge = "ticket_id"), order = "occurred_at desc,id desc",
    indexes=[("_timeline","(ticket_id,occurred_at DESC,id DESC)")],
    constraints=[("_origin","UNIQUE(ticket_id,source_key)","This public message was already restored.")])]
pub struct PublicUpdate {
    #[field(
        many2one,
        comodel = "helpdesk.ticket",
        required,
        ondelete = "cascade",
        index = true
    )]
    pub ticket_id: Option<RecId>,
    #[field(selection, required, selection = [
        ("customer", "Customer"), ("agent", "Support"), ("status", "Status"), ("correspondence","Original correspondence"),
        ("promise", "Update commitment"), ("milestone", "After-sales progress")])]
    pub kind: Option<Arc<str>>,
    #[field(text)]
    pub body: Option<Arc<str>>,
    /// Half-open UTF-16 ranges of visible HTTPS addresses linked by the original author.
    #[field(json, readonly, copy = false)]
    pub literal_links: Option<erp_sdk::serde_json::Value>,
    #[field(char)]
    pub reference: Option<Arc<str>>,
    #[field(datetime, required)]
    pub occurred_at: Option<DateTime>,
    #[field(
        char,
        readonly,
        copy = false,
        groups = "helpdesk.group_helpdesk_manager"
    )]
    pub source_key: Option<Arc<str>>,
    #[field(char, readonly, copy = false, string = "Public author")]
    pub public_author: Option<Arc<str>>,
    #[field(
        many2one,
        comodel = "res.partner",
        readonly,
        copy = false,
        ondelete = "restrict",
        groups = "helpdesk.group_helpdesk_manager"
    )]
    pub original_author_id: Option<RecId>,
}

#[model(name = "helpdesk.public.file", description = "Public Reply Attachment", rec_name = "filename",
    company_access = parent(edge = "update_id"),
    constraints=[("_original","UNIQUE(update_id,source_key)","This original file is already restored."),
                 ("_attachment","UNIQUE(attachment_id)","This original is already bound."),
                 ("_storage","CHECK ((content IS NOT NULL AND attachment_id IS NULL AND source_key IS NULL) OR (content IS NULL AND attachment_id IS NOT NULL AND source_key IS NOT NULL))","Choose an uploaded original or a reply attachment.")])]
pub struct PublicFile {
    #[field(many2one, comodel = "helpdesk.update", required, ondelete = "cascade")]
    pub update_id: Option<RecId>,
    #[field(char, required)]
    pub filename: Option<Arc<str>>,
    #[field(binary, groups = ".")]
    pub content: Option<Blob>,
    #[field(
        many2one,
        comodel = "ir.attachment",
        ondelete = "restrict",
        readonly,
        copy = false
    )]
    pub attachment_id: Option<RecId>,
    #[field(char, readonly, copy = false)]
    pub source_key: Option<Arc<str>>,
    #[field(char, readonly, copy = false)]
    pub original_mimetype: Option<Arc<str>>,
}
