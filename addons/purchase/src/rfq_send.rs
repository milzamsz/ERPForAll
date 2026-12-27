// SPDX-License-Identifier: MIT OR Apache-2.0
//! Send RFQ by Email (`purchase.rfq.send`), Receipt Reminders, and Alternative RFQs + Line
//! Comparison (`purchase.alternative.wizard`).

use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{Operation, Records, ValueMap};

use crate::line::PurchaseOrderLine;
use crate::order::{PurchaseOrder, strip_default_context};

const NO_MAIL: &str = "Vendors are emailed through the Mail application, which is not installed. Ask an administrator to install it.";

fn db(err: impl std::fmt::Display) -> Error {
    Error::db(format!("Purchase RFQ action query failed: {err}"))
}

/// Pure exact-decimal helper picking the lowest-subtotal alternative quote line ID.
pub fn select_best_quote_line(candidates: &[(i64, Decimal)]) -> Option<i64> {
    candidates
        .iter()
        .min_by(|a, b| a.1.cmp(&b.1).then_with(|| a.0.cmp(&b.0)))
        .map(|(id, _)| *id)
}

/// `purchase.rfq.send`: transient email composer for sending RFQs and Purchase Orders to vendors.
#[model(
    name = "purchase.rfq.send",
    description = "Send RFQ by Email",
    kind = "transient",
    transient_max_age_seconds = 3600,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct PurchaseRfqSend {
    /// RFQ / PO being emailed.
    #[field(
        many2one,
        comodel = "purchase.order",
        required = true,
        ondelete = "cascade",
        string = "Purchase Order"
    )]
    pub order_id: Option<RecId>,
    /// Company from the order.
    #[field(
        many2one,
        comodel = "res.company",
        related = "order_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Vendor recipient.
    #[field(many2one, comodel = "res.partner", string = "Vendor")]
    pub partner_id: Option<RecId>,
    /// Vendor email address.
    #[field(char, string = "Email To")]
    pub email_to: Option<Arc<str>>,
    /// Email subject.
    #[field(char, required = true, string = "Subject")]
    pub subject: Option<Arc<str>>,
    /// Email message body.
    #[field(text, string = "Message")]
    pub body: Option<Arc<str>>,
}

#[methods(PurchaseRfqSend, addon = "purchase")]
impl PurchaseRfqSend {
    #[method(override)]
    async fn default_get(
        this: &RecordSet<PurchaseRfqSend>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut values: ValueMap = sup.call(tx, this.as_records(), (names.clone(),)).await?;
        let oid = match this.env().context().get("default_order_id") {
            Some(Value::Int(id)) => Some(id),
            _ => None,
        };
        if let Some(order_id) = oid {
            let order = this.env().records("purchase.order")?.browse([order_id])?;
            order.check_access(tx, Operation::Read).await?;
            let oname = match order.cell(tx, "name").await? {
                Cell::Str(s) => s.to_string(),
                Cell::Null => format!("PO-{order_id}"),
                other => {
                    return Err(Error::programming(format!(
                        "purchase.order.name returned {other:?}"
                    )));
                }
            };
            let partner_id = match order.cell(tx, "partner_id").await? {
                Cell::Id(pid) => Some(pid),
                Cell::Null => None,
                other => {
                    return Err(Error::programming(format!(
                        "purchase.order.partner_id returned {other:?}"
                    )));
                }
            };
            if names.iter().any(|n| n == "partner_id")
                && !values.contains_key("partner_id")
                && let Some(pid) = partner_id
            {
                values.insert("partner_id".into(), Value::Int(pid));
            }
            if names.iter().any(|n| n == "email_to")
                && !values.contains_key("email_to")
                && let Some(pid) = partner_id
            {
                match this
                    .env()
                    .records("res.partner")?
                    .browse([pid])?
                    .cell(tx, "email")
                    .await?
                {
                    Cell::Str(email) => {
                        values.insert("email_to".into(), Value::Str(email));
                    }
                    Cell::Null => {}
                    other => {
                        return Err(Error::programming(format!(
                            "res.partner.email returned {other:?}"
                        )));
                    }
                }
            }
            let (document, request) =
                if order.cell(tx, "state").await? == Cell::Str("purchase".into()) {
                    ("Purchase Order", "confirm the order and its delivery date")
                } else {
                    (
                        "Request for Quotation",
                        "reply with your best pricing and delivery schedule",
                    )
                };
            // our own estimate stays out of the text: the vendor is asked for a price
            for (field, text) in [
                ("subject", format!("{document} {oname}")),
                (
                    "body",
                    format!(
                        "Hello,\n\nPlease find attached our {document} {oname}. Kindly {request}.\n\nBest regards,"
                    ),
                ),
            ] {
                if names.iter().any(|n| n == field) {
                    values
                        .entry(field.to_owned())
                        .or_insert(Value::Str(text.into()));
                }
            }
        }
        Ok(values)
    }

    /// Emails the document to the vendor and marks a draft RFQ as Sent, both or neither.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_send_rfq(
        this: &RecordSet<PurchaseRfqSend>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wizard = this.ensure_one()?;
        wizard
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let order_id = wizard
            .get(tx, PurchaseRfqSend::ORDER_ID)
            .await?
            .ok_or_else(|| Error::validation("Choose a purchase order to send."))?
            .get();
        let email_to = wizard
            .get(tx, PurchaseRfqSend::EMAIL_TO)
            .await?
            .unwrap_or_default();
        if email_to.trim().is_empty() {
            return Err(Error::user("Enter a recipient email before sending."));
        }
        let subject = wizard
            .get(tx, PurchaseRfqSend::SUBJECT)
            .await?
            .unwrap_or_default();
        if subject.trim().is_empty() {
            return Err(Error::user("Enter a subject before sending."));
        }
        let body = wizard
            .get(tx, PurchaseRfqSend::BODY)
            .await?
            .unwrap_or_default();

        let env = strip_default_context(wizard.env());
        let order = env.records("purchase.order")?.browse([order_id])?;
        order.check_access(tx, Operation::Write).await?;

        tx.savepoint(async |tx| {
            tx.flush().await?;
            order.lock_for_update(tx, true).await?;
            let state = order.cell(tx, "state").await?;
            if state == Cell::Str("cancel".into()) {
                return Err(Error::user(
                    "Cancelled RFQs cannot be sent. Set the RFQ back to draft first.",
                ));
            }
            if state == Cell::Str("draft".into()) {
                let _: () = order.call(tx, "_mark_rfqs_as_sent", ()).await?;
            }
            let _: () = order
                .call(
                    tx,
                    "_on_rfq_emailed",
                    (
                        wizard.as_records().clone(),
                        email_to.trim().to_owned(),
                        subject.trim().to_owned(),
                        body.to_string(),
                    ),
                )
                .await?;
            wizard.as_records().unlink(tx).await
        })
        .await?;

        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.client",
            "tag": "display_notification",
            "params": {
                "message": format!("Email queued for {}.", email_to.trim()),
                "type": "success",
                "next": {"type": "ir.actions.act_window_close"},
            },
        }))))
    }
}

/// `purchase.alternative.wizard`: creates a linked alternative RFQ for another vendor to compare
/// pricing and lead times side by side.
#[model(
    name = "purchase.alternative.wizard",
    description = "Create Alternative RFQ",
    kind = "transient",
    transient_max_age_seconds = 3600,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct PurchaseAlternativeWizard {
    /// Original RFQ being compared.
    #[field(
        many2one,
        comodel = "purchase.order",
        required = true,
        ondelete = "cascade",
        string = "Original RFQ"
    )]
    pub origin_po_id: Option<RecId>,
    /// Company from the original RFQ.
    #[field(
        many2one,
        comodel = "res.company",
        related = "origin_po_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Alternative vendor to request a quote from.
    #[field(
        many2one,
        comodel = "res.partner",
        required = true,
        check_company = true,
        string = "Alternative Vendor"
    )]
    pub partner_id: Option<RecId>,
    /// Copy product lines (re-priced using the alternative vendor's pricelist).
    #[field(boolean, default = true, string = "Copy Products")]
    pub copy_products: bool,
}

#[methods(PurchaseAlternativeWizard, addon = "purchase")]
impl PurchaseAlternativeWizard {
    #[method]
    #[rpc(effect = write)]
    pub async fn action_create_alternative(
        this: &RecordSet<PurchaseAlternativeWizard>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wizard = this.ensure_one()?;
        wizard
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        let origin_id = wizard
            .get(tx, PurchaseAlternativeWizard::ORIGIN_PO_ID)
            .await?
            .ok_or_else(|| Error::validation("Missing original RFQ."))?
            .get();
        let vendor_id = wizard
            .get(tx, PurchaseAlternativeWizard::PARTNER_ID)
            .await?
            .ok_or_else(|| Error::user("Select an alternative vendor."))?
            .get();
        let copy_products = wizard
            .get(tx, PurchaseAlternativeWizard::COPY_PRODUCTS)
            .await?;

        let clean_env = strip_default_context(wizard.env());
        let origin = clean_env.records("purchase.order")?.browse([origin_id])?;
        origin.check_access(tx, Operation::Write).await?;

        let alt_id = tx
            .savepoint(async |tx| {
                tx.flush().await?;
                origin.lock_for_update(tx, true).await?;
                if origin.cell(tx, "state").await? == Cell::Str("cancel".into()) {
                    return Err(Error::user(
                        "Cannot create an alternative from a cancelled RFQ.",
                    ));
                }
                let Cell::Id(company_id) = origin.cell(tx, "company_id").await? else {
                    return Err(Error::invariant("Original RFQ has no company."));
                };
                let env = clean_env.with_company(company_id)?;

                let group_key = match origin.cell(tx, "rfq_group_key").await? {
                    Cell::Str(s) if !s.trim().is_empty() => s.to_string(),
                    _ => {
                        let key = format!("ALT-{origin_id}");
                        origin
                            .write_base(
                                tx,
                                RawVals::new()
                                    .set_cell("rfq_group_key", Cell::Str(key.clone().into())),
                            )
                            .await?;
                        key
                    }
                };

                let mut po_vals = RawVals::new();
                po_vals.insert("partner_id".into(), Cell::Id(vendor_id));
                po_vals.insert("company_id".into(), Cell::Id(company_id));
                po_vals.insert("currency_id".into(), origin.cell(tx, "currency_id").await?);
                let agreement = origin.related(tx, "requisition_id").await?;
                if !agreement.is_empty()
                    && (matches!(agreement.cell(tx, "requisition_type").await?, Cell::Str(kind) if kind.as_ref() == "purchase_template")
                        || agreement.cell(tx, "vendor_id").await? == Cell::Id(vendor_id))
                {
                    po_vals.insert("requisition_id".into(), Cell::Id(agreement.int()?));
                }
                if let Cell::Str(orig_name) = origin.cell(tx, "name").await? {
                    po_vals.insert(
                        "origin".into(),
                        Cell::Str(Arc::from(format!("Alternative to {orig_name}"))),
                    );
                }
                let alt = env
                    .records("purchase.order")?
                    .create(tx, vec![po_vals])
                    .await?;
                let alt_id = alt.ensure_one()?.int()?;
                alt.write_base(tx, RawVals::new().set_cell("rfq_group_key", Cell::Str(group_key.into()))).await?;
                tx.invalidate_records(&origin, Some(&["alternative_count", "has_open_alternatives"])).await?;

                if copy_products {
                    copy_items(tx, &origin, &alt).await?;
                }
                wizard.as_records().unlink(tx).await?;
                Ok(alt_id)
            })
            .await?;
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Alternative RFQ",
            "res_model": "purchase.order",
            "res_id": alt_id,
            "views": [[false, "form"]],
            "target": "current",
        }))))
    }
}

/// Keep the requested product and its cost allocation, while the new supplier proposes prices.
async fn copy_items(tx: &mut Transaction, origin: &Records, alternative: &Records) -> Result<()> {
    let items = origin
        .related(tx, "order_line")
        .await?
        .filtered_domain(tx, &Domain::field("product_id")?.ne(false))
        .await?;
    if items.is_empty() {
        return Ok(());
    }
    let mut vals =
        vec![RawVals::new().set_cell("order_id", Cell::Id(alternative.int()?)); items.len()];
    for field in [
        "product_id",
        "product_qty",
        "uom_id",
        "name",
        "analytic_account_id",
        "analytic_distribution",
        "asset_id",
    ] {
        for (line, value) in vals.iter_mut().zip(items.cells(tx, field).await?) {
            if !value.is_null() {
                line.insert(field.into(), value);
            }
        }
    }
    let sources = items.cells(tx, "request_line_id").await?;
    let copies = alternative
        .env()
        .records("purchase.order.line")?
        .create(tx, vals)
        .await?;
    for (line, source) in copies.iter().zip(sources) {
        if let Cell::Id(id) = source {
            crate::request_rfq::link_source(tx, &line, id).await?;
        }
    }
    Ok(())
}

#[methods(PurchaseOrder, addon = "purchase")]
impl PurchaseOrder {
    /// Sends the document of one order to its vendor; `wizard` is the approved draft. The
    /// `purchase_mail` bridge does it. Without it nothing can be sent, so the step is refused.
    #[method]
    async fn _on_rfq_emailed(
        _this: &RecordSet<PurchaseOrder>,
        _tx: &mut Transaction,
        _wizard: Records,
        _email_to: String,
        _subject: String,
        _body: String,
    ) -> Result<()> {
        Err(Error::user(NO_MAIL))
    }

    /// Sends the receipt reminder of one confirmed order to its vendor, as [`Self::_on_rfq_emailed`].
    #[method]
    async fn _on_receipt_reminder(
        _this: &RecordSet<PurchaseOrder>,
        _tx: &mut Transaction,
    ) -> Result<()> {
        Err(Error::user(NO_MAIL))
    }

    /// Counts sibling alternative RFQs sharing `rfq_group_key` that are visible to the caller.
    #[compute(depends = ["rfq_group_key", "company_id", "state"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _compute_alternative_count(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PurchaseOrder>,
    ) -> Result<()> {
        tx.flush().await?;
        let keys = this.mapped(tx, PurchaseOrder::RFQ_GROUP_KEY).await?;
        let non_empty: Vec<String> = keys
            .iter()
            .flatten()
            .filter(|k| !k.trim().is_empty())
            .map(|k| k.to_string())
            .collect();
        let companies = this.mapped(tx, PurchaseOrder::COMPANY_ID).await?;
        let states = this.mapped(tx, PurchaseOrder::STATE).await?;
        let mut counts = std::collections::BTreeMap::<(String, i64), (i32, bool)>::new();
        if !non_empty.is_empty() {
            let visible = this
                .env()
                .records("purchase.order")?
                .search(
                    tx,
                    &Domain::condition("rfq_group_key", Operator::In, non_empty)?,
                )
                .await?;
            let visible_ids = visible.ids();
            if !visible_ids.is_empty() {
                let rows = tx
                    .query(
                        "SELECT rfq_group_key::text, company_id::int8, COUNT(*)::int4,
                                bool_or(state IN ('draft','sent'))
                         FROM purchase_order WHERE id = ANY($1) AND state <> 'cancel'
                         GROUP BY rfq_group_key, company_id",
                        &[&visible_ids],
                    )
                    .await?;
                for row in rows {
                    counts.insert(
                        (row.try_get(0).map_err(db)?, row.try_get(1).map_err(db)?),
                        (row.try_get(2).map_err(db)?, row.try_get(3).map_err(db)?),
                    );
                }
            }
        }
        for (i, key) in keys.iter().enumerate() {
            let (total, open) = key
                .as_deref()
                .zip(companies[i])
                .and_then(|(k, c)| counts.get(&(k.to_owned(), c.get())).copied())
                .unwrap_or_default();
            let siblings = (total - i32::from(states[i].as_deref() != Some("cancel"))).max(0);
            out.set(i, PurchaseOrder::ALTERNATIVE_COUNT, siblings)?;
            out.set(
                i,
                PurchaseOrder::HAS_OPEN_ALTERNATIVES,
                open && states[i].as_deref() == Some("purchase"),
            )?;
        }
        Ok(())
    }

    /// Opens the Send by Email dialog of a request for quotation or a purchase order.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_open_rfq_send(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let rec = this.ensure_one()?;
        rec.as_records().check_access(tx, Operation::Write).await?;
        let oid = rec.as_records().ids()[0];
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Send by Email",
            "res_model": "purchase.rfq.send",
            "target": "new",
            "views": [[false, "form"]],
            "context": {"default_order_id": oid},
        }))))
    }

    /// Reminds the vendor of a confirmed purchase order once, and says so on the order only when
    /// the reminder was queued.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_send_receipt_reminder(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let rec = this.ensure_one()?;
        rec.as_records().check_access(tx, Operation::Write).await?;
        tx.savepoint(async |tx| {
            tx.flush().await?;
            rec.as_records().lock_for_update(tx, true).await?;
            let state = rec.get(tx, PurchaseOrder::STATE).await?;
            if state.as_deref() != Some("purchase") {
                return Err(Error::user(
                    "Receipt reminders can only be sent for confirmed purchase orders.",
                ));
            }
            if rec.get(tx, PurchaseOrder::MAIL_REMINDER_CONFIRMED).await? {
                return Err(Error::user(
                    "The vendor was already reminded about this purchase order.",
                ));
            }
            rec.as_records()
                .write_base(
                    tx,
                    RawVals::new()
                        .set_cell("receipt_reminder_email", Cell::Bool(true))
                        .set_cell("mail_reminder_confirmed", Cell::Bool(true)),
                )
                .await?;
            rec.as_records()
                .call::<_, ()>(tx, "_on_receipt_reminder", ())
                .await
        })
        .await?;
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.client",
            "tag": "display_notification",
            "params": {
                "message": "Receipt reminder queued for the vendor.",
                "type": "success",
            },
        }))))
    }

    /// Opens the Create Alternative RFQ wizard.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_open_alternative_wizard(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let rec = this.ensure_one()?;
        rec.as_records().check_access(tx, Operation::Write).await?;
        let oid = rec.as_records().ids()[0];
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Create Alternative RFQ",
            "res_model": "purchase.alternative.wizard",
            "target": "new",
            "views": [[false, "form"]],
            "context": {"default_origin_po_id": oid},
        }))))
    }

    /// The buyer selects the winning order after its approval. Reuse ordinary cancellation
    /// so every sibling remains subject to its own access rules and workflow.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_cancel_alternatives(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let rec = this.ensure_one()?;
        let winner = rec.as_records();
        winner.check_access(tx, Operation::Write).await?;
        winner.lock_for_update(tx, true).await?;
        if rec.get(tx, PurchaseOrder::STATE).await?.as_deref() != Some("purchase") {
            return Err(Error::validation(
                "Confirm the selected order before cancelling its alternatives.",
            ));
        }
        let siblings = alternatives(tx, winner, true).await?;
        if !siblings.is_empty() {
            siblings.call::<_, ()>(tx, "button_cancel", ()).await?;
            tx.invalidate_records(
                winner,
                Some(&["alternative_count", "has_open_alternatives"]),
            )
            .await?;
        }
        Ok(())
    }

    /// Opens a side-by-side comparison of order lines across all visible alternative RFQs in this group.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_compare_alternatives(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let rec = this.ensure_one()?;
        rec.as_records().check_access(tx, Operation::Read).await?;
        let visible = alternatives(tx, rec.as_records(), false).await?;
        let po_ids = visible.ids();
        let views = tx
            .query(
                "SELECT res_id::int8 FROM ir_model_data \
                 WHERE module = 'purchase' AND name = 'view_purchase_order_line_compare' AND model = 'ir.ui.view'",
                &[],
            )
            .await?;
        let [view_row] = views.as_slice() else {
            return Err(Error::invariant(
                "The purchase alternative comparison view (purchase.view_purchase_order_line_compare) is missing.",
            ));
        };
        let vid: i64 = view_row.try_get(0).map_err(db)?;
        let view_spec = json!([[vid, "list"], [false, "form"]]);
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Compare Alternative Order Lines",
            "res_model": "purchase.order.line",
            "views": view_spec,
            "domain": [["order_id", "in", po_ids]],
            "target": "current",
        }))))
    }
}

/// Visible members of this company's comparison group, including the current order
/// for comparison, or just the quotations that the buyer can still decline.
async fn alternatives(tx: &mut Transaction, order: &Records, open_only: bool) -> Result<Records> {
    let Cell::Str(key) = order.cell(tx, "rfq_group_key").await? else {
        return Err(Error::user(
            "This RFQ has no alternatives yet. Click Create Alternative first.",
        ));
    };
    if key.trim().is_empty() {
        return Err(Error::user("This RFQ has no comparison group."));
    }
    let company = order.related(tx, "company_id").await?.int()?;
    let state = if open_only {
        Domain::condition("state", Operator::In, vec!["draft", "sent"])?
    } else {
        Domain::field("state")?.ne("cancel")
    };
    order
        .env()
        .records("purchase.order")?
        .search(
            tx,
            &Domain::and([
                Domain::field("rfq_group_key")?.eq(key.as_ref()),
                Domain::field("company_id")?.eq(company),
                state,
            ]),
        )
        .await
}

#[methods(PurchaseOrderLine, addon = "purchase")]
impl PurchaseOrderLine {
    /// Opens the parent Purchase Order from a comparison line.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_open_purchase_order(
        this: &RecordSet<PurchaseOrderLine>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let line = this.ensure_one()?;
        let oid = line
            .get(tx, PurchaseOrderLine::ORDER_ID)
            .await?
            .ok_or_else(|| Error::missing("Line has no purchase order."))?
            .get();
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Purchase Order",
            "res_model": "purchase.order",
            "res_id": oid,
            "views": [[false, "form"]],
            "target": "current",
        }))))
    }
}

#[cfg(test)]
mod tests {
    use super::select_best_quote_line;
    use erp_sdk::Decimal;
    use std::str::FromStr;

    #[test]
    fn best_quote_line_picks_lowest_exact_subtotal() {
        let quotes = vec![
            (10, Decimal::from_str("245.50").unwrap()),
            (11, Decimal::from_str("219.95").unwrap()),
            (12, Decimal::from_str("219.95").unwrap()),
        ];
        assert_eq!(select_best_quote_line(&quotes), Some(11));
        assert_eq!(select_best_quote_line(&[]), None);
    }
}
