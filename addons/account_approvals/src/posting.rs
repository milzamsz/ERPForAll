// SPDX-License-Identifier: MIT OR Apache-2.0
use crate::db;
use erp_addon_account::moves::AccountMove;
use erp_addon_approvals::{
    documents,
    routing::{self, Outcome, Review},
};
use erp_addon_base::money::convert;
use erp_sdk::{Operation, ValueMap, prelude::*, serde_json::json};

#[extend(AccountMove, addon = "account_approvals", inherit = [erp_addon_approvals::documents::DocumentMixin])]
struct PostingReview {
    #[field(
        boolean,
        compute = "_posting_review",
        compute_sudo = false,
        readonly = true,
        copy = false,
        string = "Posting review"
    )]
    posting_review_visible: bool,
    #[field(
        boolean,
        compute = "_posting_review",
        compute_sudo = false,
        readonly = true,
        copy = false,
        string = "Can withdraw posting review"
    )]
    posting_review_withdrawable: bool,
}

#[methods(AccountMove, addon = "account_approvals")]
impl PostingReview {
    #[method]
    async fn _verify_declined_document(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        id: i64,
    ) -> Result<()> {
        let source = this.as_records();
        let company = source.related(tx, "company_id").await?.int()?;
        let Cell::Date(date) = source.cell(tx, "date").await? else {
            return Err(Error::validation("A draft accounting date is required."));
        };
        review(tx, source, company, date, Some(id)).await?;
        Ok(())
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("company_id") || vals.contains("move_type") {
            require_closed(tx, this.as_records(), Operation::Write).await?;
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(this: &RecordSet<AccountMove>, tx: &mut Transaction, sup: Super) -> Result<()> {
        require_closed(tx, this.as_records(), Operation::Unlink).await?;
        sup.call(tx, this.as_records(), ()).await
    }

    #[method]
    async fn _check_cancel_review(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<()> {
        require_closed(tx, this.as_records(), Operation::Write).await
    }

    /// Dates are resolved by the posting service after invoice sync and accounting lock checks.
    #[method]
    async fn _review_posting(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        posting_dates: ValueMap,
    ) -> Result<bool> {
        let records = this.as_records();
        let mut enabled = std::collections::BTreeMap::new();
        for (id, company) in records
            .ids()
            .into_iter()
            .zip(records.cells(tx, "company_id").await?)
        {
            let Cell::Id(company) = company else {
                return Err(Error::validation("Posting approval requires a company."));
            };
            let active = match enabled.entry(company) {
                std::collections::btree_map::Entry::Occupied(slot) => *slot.get(),
                std::collections::btree_map::Entry::Vacant(slot) => {
                    *slot.insert(routing::enabled(tx, records, "action_post", company).await?)
                }
            };
            if !active {
                continue;
            }
            let Some(Value::Date(date)) = posting_dates.get(&id.to_string()) else {
                return Err(Error::invariant(
                    "Missing final accounting date for review.",
                ));
            };
            if !review(tx, &records.browse([id])?, company, *date, None).await? {
                return Ok(false);
            }
        }
        Ok(true)
    }

    #[compute(depends = ["state"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _posting_review(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountMove>,
    ) -> Result<()> {
        let visible = documents::visible_sources(tx, &this.as_records().origin()).await?;
        let mut owned = std::collections::BTreeSet::<i64>::new();
        if !visible.is_empty() {
            let ids: Vec<_> = visible.iter().copied().collect();
            for row in tx.query(
                "SELECT document_id FROM ir_approval_request WHERE target_model='account.move'
                   AND document_id=ANY($1::bigint[]) AND requester_id=$2 AND state IN ('pending','approved')",
                &[&ids, &this.env().uid()],
            ).await? {
                owned.insert(row.try_get(0).map_err(db)?);
            }
        }
        for (index, id) in this.as_records().rec_ids().iter().enumerate() {
            out.set(
                index,
                Self::POSTING_REVIEW_VISIBLE,
                visible.contains(&id.get()),
            )?;
            out.set(
                index,
                Self::POSTING_REVIEW_WITHDRAWABLE,
                owned.contains(&id.get()),
            )?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect = read)]
    async fn action_posting_review(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        documents::open(tx, this.as_records()).await
    }

    #[method]
    #[rpc(effect = write)]
    async fn action_withdraw_posting_review(
        this: &RecordSet<AccountMove>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let source = this.as_records();
        source.check_access(tx, Operation::Write).await?;
        routing::withdraw(tx, source).await
    }

    /// Workflow decisions never run accounting as the reviewer.
    #[method]
    async fn _approval_apply(
        _this: &RecordSet<AccountMove>,
        _tx: &mut Transaction,
        _stage: i64,
        _approved: bool,
        _reason: String,
    ) -> Result<()> {
        Err(Error::validation(
            "Use Confirm on the reviewed draft to post it.",
        ))
    }
}

fn currency_id(id: i64) -> Result<RecId> {
    RecId::from_real(id).ok_or_else(|| Error::invariant("Invalid accounting approval reference."))
}

/// Hash both the source lines and their calculated journal items. Tax relations are separate
/// rows, so include them even if switching tax codes leaves the totals unchanged.
async fn review(
    tx: &mut Transaction,
    source: &Records,
    company: i64,
    date: Date,
    denial: Option<i64>,
) -> Result<bool> {
    let id = source.int()?;
    source.check_access(tx, Operation::Read).await?;
    let rows = tx
        .query(include_str!("posting.sql"), &[&id, &company])
        .await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::user("Review requires an accessible draft journal entry."))?;
    let kind: &str = row.try_get(0).map_err(db)?;
    let currency: i64 = row.try_get(1).map_err(db)?;
    let home: i64 = row.try_get(2).map_err(db)?;
    let amount: Decimal = row.try_get(3).map_err(db)?;
    let partner: Option<i64> = row.try_get(4).map_err(db)?;
    let journal: i64 = row.try_get(5).map_err(db)?;
    let code: &str = row.try_get(6).map_err(db)?;
    let digest: &str = row.try_get(7).map_err(db)?;
    let home_amount = if currency == home {
        amount
    } else {
        convert(
            source.env(),
            tx,
            amount,
            currency_id(currency)?,
            currency_id(home)?,
            currency_id(company)?,
            date,
        )
        .await?
    };
    let facts = json!({
        "move_type":kind,
        "amount_total":amount.to_string(),
        "company_amount":home_amount.to_string(),
        "partner_id":partner,
        "journal_id":journal,
        "currency_id":currency,
        "company_currency_id":home,
    });
    let fingerprint = format!("{digest}/{date}/{home}/{home_amount}");
    let title = format!(
        "{} #{id} · {amount} {code}",
        match kind {
            "out_refund" => "Customer Credit Note",
            "in_refund" => "Vendor Credit Note",
            "out_invoice" => "Customer Invoice",
            "in_invoice" => "Vendor Bill",
            "out_receipt" => "Sales Receipt",
            "in_receipt" => "Purchase Receipt",
            _ => "Journal Entry",
        }
    );
    let review = Review {
        method: "action_post",
        company,
        title: &title,
        facts: &facts,
        fingerprint: &fingerprint,
    };
    if let Some(id) = denial {
        routing::verify_denial(tx, source, review, id).await?;
        return Ok(false);
    }
    let outcome = routing::check(tx, source, review).await?;
    Ok(!matches!(outcome, Outcome::Pending))
}

async fn require_closed(
    tx: &mut Transaction,
    records: &Records,
    operation: Operation,
) -> Result<()> {
    if records.is_empty() {
        return Ok(());
    }
    records.check_access(tx, operation).await?;
    records.lock_for_update(tx, true).await?;
    if !tx.query(
        "SELECT 1 FROM ir_approval_request WHERE target_model='account.move' AND document_id=ANY($1)
         AND state IN ('pending','approved') LIMIT 1", &[&records.ids()],
    ).await?.is_empty() {
        return Err(Error::validation("Withdraw the posting review before changing company or document type, cancelling or deleting the draft."));
    }
    Ok(())
}
