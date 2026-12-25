// SPDX-License-Identifier: MIT OR Apache-2.0
//! The dialog that turns a payment request into the draft document of one payment, and the document
//! of a claim that fell due without a payment.

use super::*;

/// `account.payment.request.prepare`: the payment that will take or give the money.
#[model(
    name = "account.payment.request.prepare",
    description = "Prepare Advance Payment",
    kind = "transient",
    transient_max_age_seconds = 3600,
    company_access = direct(field = "company_id", branch = "exact", empty = "deny")
)]
pub struct PrepareAdvancePayment {
    /// The request.
    #[field(
        many2one,
        comodel = "account.payment.request",
        required = true,
        ondelete = "cascade",
        string = "Payment Request"
    )]
    pub request_id: Option<RecId>,
    /// Its company.
    #[field(
        many2one,
        comodel = "res.company",
        related = "request_id.company_id",
        store = true,
        string = "Company"
    )]
    pub company_id: Option<RecId>,
    /// Its currency.
    #[field(
        many2one,
        comodel = "res.currency",
        related = "request_id.currency_id",
        store = true,
        string = "Currency"
    )]
    pub currency_id: Option<RecId>,
    /// Who pays or is paid: the booked money can be on any contact of it.
    #[field(
        many2one,
        comodel = "res.partner",
        related = "request_id.partner_id.commercial_partner_id",
        string = "Partner"
    )]
    pub commercial_partner_id: Option<RecId>,
    /// The day the money moves. It gives the exchange rate and the month of the taxes.
    #[field(date, required = true, string = "Payment Day")]
    pub payment_date: Option<Date>,
    /// The amount to pay, at most what is left on the request. Each payment has a document of its own.
    #[field(
        monetary,
        currency_field = "currency_id",
        compute = "_compute_amount",
        store = true,
        readonly = false,
        string = "Amount"
    )]
    pub amount: Decimal,
    /// Money that is booked already. It gives the payment day, and no new payment is made.
    #[field(
        many2one,
        comodel = "account.move.line",
        ondelete = "cascade",
        string = "Booked Money",
        help = "An open payment or bank transaction of the partner on the receivable or payable account. Leave empty to book the payment now."
    )]
    pub item_id: Option<RecId>,
    /// Whether the money comes in or goes out.
    #[field(
        selection,
        selection = [("inbound", "Receive"), ("outbound", "Send")],
        compute = "_compute_direction",
        store = true,
        string = "Direction"
    )]
    pub payment_type: Option<Arc<str>>,
    /// The bank or cash journal of the payment.
    #[field(
        many2one,
        comodel = "account.journal",
        compute = "_compute_journal",
        store = true,
        readonly = false,
        ondelete = "cascade",
        string = "Journal"
    )]
    pub journal_id: Option<RecId>,
    /// How it is paid.
    #[field(
        many2one,
        comodel = "account.payment.method.line",
        compute = "_compute_method_line",
        store = true,
        readonly = false,
        ondelete = "cascade",
        string = "Payment Method"
    )]
    pub payment_method_line_id: Option<RecId>,
}

#[methods(PrepareAdvancePayment, addon = "account")]
impl PrepareAdvancePayment {
    /// All that is left, or as much of it as the booked money pays. An amount the row already holds
    /// is kept.
    #[compute(depends = ["request_id", "item_id"])]
    async fn _compute_amount(
        this: &RecordSet<PrepareAdvancePayment>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PrepareAdvancePayment>,
    ) -> Result<()> {
        let requests = this.mapped(tx, PrepareAdvancePayment::REQUEST_ID).await?;
        let items = this.mapped(tx, PrepareAdvancePayment::ITEM_ID).await?;
        let held = this.mapped(tx, PrepareAdvancePayment::AMOUNT).await?;
        for (index, (request, item)) in requests.into_iter().zip(items).enumerate() {
            let mut amount = held[index];
            if amount.is_zero()
                && let Some(request) = request
            {
                let request = this
                    .env()
                    .records("account.payment.request")?
                    .browse([request.get()])?;
                if let Cell::Decimal(left) = request.cell(tx, "amount_left").await? {
                    amount = left;
                }
                if let Some(item) = item {
                    amount = amount.min(source::read(tx, &request, item.get()).await?.open);
                }
            }
            out.set(index, PrepareAdvancePayment::AMOUNT, amount)?;
        }
        Ok(())
    }

    #[compute(depends = ["request_id"])]
    async fn _compute_direction(
        this: &RecordSet<PrepareAdvancePayment>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PrepareAdvancePayment>,
    ) -> Result<()> {
        for (index, wizard) in this.iter().enumerate() {
            let customer = wizard
                .as_records()
                .related(tx, "request_id")
                .await?
                .cells(tx, "customer")
                .await?;
            let inbound = customer.first() == Some(&Cell::Bool(true));
            out.set(
                index,
                PrepareAdvancePayment::PAYMENT_TYPE,
                Some(Arc::from(if inbound { "inbound" } else { "outbound" })),
            )?;
        }
        Ok(())
    }

    /// The company's first bank journal, else its first cash journal, as for every payment.
    #[compute(depends = ["company_id"])]
    async fn _compute_journal(
        this: &RecordSet<PrepareAdvancePayment>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PrepareAdvancePayment>,
    ) -> Result<()> {
        let companies = this.mapped(tx, PrepareAdvancePayment::COMPANY_ID).await?;
        let held = this.mapped(tx, PrepareAdvancePayment::JOURNAL_ID).await?;
        for (index, company) in companies.into_iter().enumerate() {
            let found = match (held[index], company) {
                (Some(journal), _) => Some(journal),
                (None, Some(company)) => {
                    crate::payment::first_journal(tx, this.env(), company.get()).await?
                }
                (None, None) => None,
            };
            out.set(index, PrepareAdvancePayment::JOURNAL_ID, found)?;
        }
        Ok(())
    }

    #[compute(depends = ["journal_id", "payment_type"])]
    async fn _compute_method_line(
        this: &RecordSet<PrepareAdvancePayment>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PrepareAdvancePayment>,
    ) -> Result<()> {
        let journals = this.mapped(tx, PrepareAdvancePayment::JOURNAL_ID).await?;
        let kinds = this.mapped(tx, PrepareAdvancePayment::PAYMENT_TYPE).await?;
        let held = this
            .mapped(tx, PrepareAdvancePayment::PAYMENT_METHOD_LINE_ID)
            .await?;
        for (index, (journal, kind)) in journals.into_iter().zip(kinds).enumerate() {
            let found = match journal {
                Some(journal) => {
                    crate::payment::method_line(
                        tx,
                        this.env(),
                        journal.get(),
                        kind.as_deref().unwrap_or("inbound"),
                        held[index],
                    )
                    .await?
                }
                None => None,
            };
            out.set(index, PrepareAdvancePayment::PAYMENT_METHOD_LINE_ID, found)?;
        }
        Ok(())
    }

    /// Makes the draft invoice or bill of this payment and opens it. Confirming the draft books
    /// both.
    ///
    /// # Errors
    ///
    /// `UserError` when nothing is left to pay, or when the claim fell due before the payment.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_prepare(
        this: &RecordSet<PrepareAdvancePayment>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let wizard = this.ensure_one()?;
        wizard
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        tx.flush().await?;
        wizard.as_records().lock_for_update(tx, true).await?;
        if wizard.as_records().exists(tx).await?.is_empty() {
            return Err(Error::user("This dialog has already been used."));
        }
        let request = wizard.as_records().related(tx, "request_id").await?;
        let amount = wizard.get(tx, PrepareAdvancePayment::AMOUNT).await?;
        let item = wizard.get(tx, PrepareAdvancePayment::ITEM_ID).await?;
        let (date, payment) = if let Some(item) = item {
            let source = source::read(tx, &request, item.get()).await?;
            if amount > source.open {
                return Err(Error::user(format!(
                    "Only {} of the booked money is still open.",
                    source.open.normalize()
                )));
            }
            let vals = RawVals::new().set_cell("request_item_id", Cell::Id(item.get()));
            (source.date, vals)
        } else {
            let date = wizard
                .get(tx, PrepareAdvancePayment::PAYMENT_DATE)
                .await?
                .ok_or_else(|| Error::user("Enter the day of the payment."))?;
            let journal = wizard
                .get(tx, PrepareAdvancePayment::JOURNAL_ID)
                .await?
                .ok_or_else(|| Error::user("Choose the bank or cash journal of the payment."))?;
            let method = wizard
                .get(tx, PrepareAdvancePayment::PAYMENT_METHOD_LINE_ID)
                .await?
                .ok_or_else(|| Error::user("Choose the payment method."))?;
            let vals = RawVals::new()
                .set_cell("request_journal_id", Cell::Id(journal.get()))
                .set_cell("request_method_line_id", Cell::Id(method.get()));
            (date, vals)
        };
        let id = tx
            .savepoint(async |tx| {
                lock(tx, &request).await?;
                check_claim(tx, &request, date).await?;
                left(tx, &request).await?;
                wizard.as_records().unlink(tx).await?;
                let document: i64 = request.call(tx, "_make_document", (date, amount)).await?;
                let draft = request.env().records("account.move")?.browse([document])?;
                let vals = payment
                    .set_cell("payment_request_id", Cell::Id(request.int()?))
                    .set_cell("request_payment_date", Cell::Date(date));
                stamp(tx, &draft, vals).await?;
                // the day that decides about the taxes; a vendor may name another one
                draft
                    .write(tx, RawVals::new().set_cell("tax_date", Cell::Date(date)))
                    .await?;
                refresh(tx, &[request.int()?]).await?;
                Ok(document)
            })
            .await?;
        Ok(open_document(id))
    }
}

/// What is left on `request`, including taxes.
async fn left(tx: &mut Transaction, request: &Records) -> Result<Decimal> {
    let mut left = Decimal::ZERO;
    for share in shares(tx, &[request.int()?]).await?.into_values().flatten() {
        left = left.checked_add(share.left()?[0]).ok_or_else(range)?;
    }
    if left <= Decimal::ZERO {
        return Err(Error::user(
            "Nothing is left to pay on this payment request.",
        ));
    }
    Ok(left)
}

/// A claim that fell due without a condition was an advance on that day already, so a later payment
/// only settles it.
async fn check_claim(tx: &mut Transaction, request: &Records, paid: Date) -> Result<()> {
    if request.cell(tx, "customer").await? != Cell::Bool(true) {
        return Ok(());
    }
    let Cell::Date(due) = request.cell(tx, "due_date").await? else {
        return Ok(());
    };
    if paid <= due {
        return Ok(());
    }
    match request.cell(tx, "claim").await? {
        Cell::Str(claim) if claim.as_ref() == "conditional" => Ok(()),
        Cell::Str(_) => Err(Error::user(format!(
            "This claim fell due on {due} without a condition. Post the claim of that day first and \
             register the payment on it."
        ))),
        _ => Err(Error::user(format!(
            "The payment is later than the due date {due}. Choose on the payment request whether \
             the claim had no condition on that day."
        ))),
    }
}

#[methods(PaymentRequest, addon = "account")]
impl PaymentRequest {
    /// Opens the dialog for a payment.
    #[method]
    #[rpc(effect = read)]
    pub async fn action_open_prepare(
        this: &RecordSet<PaymentRequest>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let request = this.as_records().ensure_one()?;
        request.check_access(tx, Operation::Write).await?;
        let today = today(tx, &request).await?;
        Ok(Value::Json(Arc::new(json!({
            "type": "ir.actions.act_window",
            "name": "Prepare Payment",
            "res_model": "account.payment.request.prepare",
            "target": "new",
            "views": [[false, "form"]],
            "context": {
                "default_request_id": request.int()?,
                "default_payment_date": today.to_string(),
            },
        }))))
    }

    /// Posts what is left as an unpaid invoice on its due date: the claim has no condition, so the
    /// advance exists from that day, paid or not.
    ///
    /// # Errors
    ///
    /// `UserError` for a vendor, an advance with taxes, a day that has not come, a missing reason or
    /// a draft that waits.
    #[method]
    #[rpc(effect = write)]
    pub async fn action_post_claim(
        this: &RecordSet<PaymentRequest>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        let request = this.as_records().ensure_one()?;
        let id = tx
            .savepoint(async |tx| {
                let id = lock(tx, &request).await?;
                if request.cell(tx, "customer").await? != Cell::Bool(true) {
                    return Err(Error::user(
                        "Only a claim on a customer can be posted before its payment. Ask your accountant about a vendor.",
                    ));
                }
                let unconditional = matches!(
                    request.cell(tx, "claim").await?,
                    Cell::Str(claim) if claim.as_ref() == "unconditional"
                );
                let reason = matches!(
                    request.cell(tx, "claim_reason").await?,
                    Cell::Str(reason) if !reason.trim().is_empty()
                );
                if !unconditional || !reason {
                    return Err(Error::user(
                        "Mark the claim as due without condition and give the reason first.",
                    ));
                }
                let Cell::Date(due) = request.cell(tx, "due_date").await? else {
                    return Err(Error::user("Enter the due date of the claim."));
                };
                let today = today(tx, &request)
                .await?;
                if due > today {
                    return Err(Error::user(format!(
                        "The claim falls due on {due}. Before that day only a payment makes an advance."
                    )));
                }
                let shares: Vec<Share> =
                    shares(tx, &[id]).await?.into_values().flatten().collect();
                if shares.iter().any(|share| !share.taxes.is_empty()) {
                    return Err(Error::user(
                        "A claim with taxes cannot be posted before its payment: the day of its taxes is not settled. Ask your accountant and tax adviser.",
                    ));
                }
                if shares.iter().any(|share| !share.prepared[0].is_zero()) {
                    return Err(Error::user(
                        "Confirm or cancel the prepared payment of this request first.",
                    ));
                }
                let left = left(tx, &request).await?;
                let document: i64 = request.call(tx, "_make_document", (due, left)).await?;
                let draft = request.env().records("account.move")?.browse([document])?;
                stamp(
                    tx,
                    &draft,
                    RawVals::new().set_cell("payment_request_id", Cell::Id(id)),
                )
                .await?;
                draft.call::<_, ()>(tx, "action_post", ()).await?;
                refresh(tx, &[id]).await?;
                Ok(document)
            })
            .await?;
        Ok(open_document(id))
    }
}
