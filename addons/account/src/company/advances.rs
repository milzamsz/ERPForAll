// SPDX-License-Identifier: MIT OR Apache-2.0
//! When the order advances of a company take effect.

use erp_sdk::prelude::*;

#[extend(ResCompany, addon = "account")]
struct AdvanceCompany {
    /// Each advance keeps the way it was made, so a change holds for new ones only.
    #[field(
        selection,
        selection = [("document", "On the document"), ("payment", "On payment")],
        default = "document",
        string = "Advances Take Effect",
        help = "On payment: an advance starts as a payment request that books nothing. Its payment makes the invoice or bill, at the exchange rate and in the tax month of that day."
    )]
    pub advance_recognition: Option<Arc<str>>,
    /// Shown while the setting is changed: a VAT with a statutory rate must not be among them.
    #[field(
        char,
        compute = "_compute_advance_document_taxes",
        readonly = true,
        string = "Taxes at the Rate of the Document"
    )]
    pub advance_document_taxes: Option<Arc<str>>,
}

#[methods(ResCompany, addon = "account")]
impl AdvanceCompany {
    #[compute(depends = ["advance_recognition"])]
    async fn _compute_advance_document_taxes(
        this: &RecordSet<ResCompany>,
        tx: &mut Transaction,
        out: &mut Assign<'_, ResCompany>,
    ) -> Result<()> {
        let taxes = this.env().records("account.tax")?;
        for (index, id) in this.as_records().rec_ids().iter().enumerate() {
            let mut names = Vec::new();
            if let Some(company) = id.as_real().or(id.origin()) {
                let found = taxes
                    .search(
                        tx,
                        &Domain::and([
                            Domain::condition("company_id", Operator::Eq, company.get())?,
                            Domain::condition("exchange_rate", Operator::Eq, "document")?,
                        ]),
                    )
                    .await?;
                for name in found.cells(tx, "display_name").await? {
                    if let Cell::Str(name) = name {
                        names.push(name.to_string());
                    }
                }
            }
            let names = (!names.is_empty()).then(|| Arc::from(names.join(", ")));
            out.set(index, Self::ADVANCE_DOCUMENT_TAXES, names)?;
        }
        Ok(())
    }
}

/// Refuses *On payment* while an approval rule covers the entries of payments: the payment of an
/// advance is booked in one step with its document, and such an entry waits for a reviewer.
pub(super) async fn check(tx: &mut Transaction, companies: &Records, vals: &RawVals) -> Result<()> {
    if !matches!(vals.get("advance_recognition"), Some(Cell::Str(way)) if way.as_ref() == "payment")
    {
        return Ok(());
    }
    let moves = companies.env().records("account.move")?;
    for company in companies.ids() {
        if moves
            .call::<_, bool>(tx, "_payment_entries_reviewed", (company,))
            .await?
        {
            return Err(Error::user(
                "The approval rules of this company also cover the entries of payments, and an advance on payment books its payment at once. Limit those rules to invoices and bills first.",
            ));
        }
    }
    Ok(())
}
