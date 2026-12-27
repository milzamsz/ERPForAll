// SPDX-License-Identifier: MIT OR Apache-2.0
//! Review the locked RFQ. Only the original buyer can resume its normal confirmation.
//! The manager's signature applies to this submission, never to subsequent line edits.

use erp_addon_approvals::{
    documents,
    routing::{self, Outcome, Review},
};
use erp_addon_purchase::{
    MANAGER_GROUP, line::in_company_currency, order::PurchaseOrder, settings::OrderPolicy,
};
use erp_sdk::{
    Operation, UserId,
    prelude::*,
    serde_json::{Value as Json, json},
};

use crate::db;

const CONFIRM: &str = "button_confirm";

#[extend(PurchaseOrder, addon = "purchase_approvals", inherit = [erp_addon_approvals::documents::DocumentMixin])]
struct OrderReview {
    #[field(
        char,
        compute = "_compute_review",
        compute_sudo = false,
        readonly = true,
        copy = false,
        string = "Order approval"
    )]
    review_status: Option<Arc<str>>,
    #[field(
        boolean,
        compute = "_compute_review",
        compute_sudo = false,
        readonly = true,
        copy = false
    )]
    can_review_order: bool,
    #[field(
        boolean,
        compute = "_compute_review",
        compute_sudo = false,
        readonly = true,
        copy = false
    )]
    can_withdraw_order: bool,
    #[field(
        char,
        compute = "_compute_review",
        compute_sudo = false,
        readonly = true,
        copy = false
    )]
    review_token: Option<Arc<str>>,
}

#[methods(PurchaseOrder, addon = "purchase_approvals")]
impl OrderReview {
    #[method(override)]
    async fn _route_confirmation(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        approve: Vec<i64>,
        wait: Vec<i64>,
        sup: Super,
    ) -> Result<()> {
        let orders = this.as_records();
        // Native batch confirmation stays available without opening a partial review.
        for company in orders.related(tx, "company_id").await?.ids() {
            if routing::enabled(tx, orders, CONFIRM, company).await? {
                if orders.ids().len() != 1 {
                    return Err(Error::validation(
                        "Confirm orders with a review workflow individually.",
                    ));
                }
                return tx
                    .savepoint(async move |tx| {
                        match route(tx, this, !wait.is_empty(), None).await? {
                            Outcome::Native => sup.call(tx, orders, (approve, wait)).await,
                            Outcome::Pending => Ok(()),
                            Outcome::Workflow(request) | Outcome::Additional(request) => {
                                if !wait.is_empty() {
                                    require_signature(tx, orders, request).await?;
                                }
                                orders.call(tx, "_approve", ()).await
                            }
                        }
                    })
                    .await;
            }
        }
        sup.call(tx, orders, (approve, wait)).await
    }

    /// A signed amount is not a licence for a higher one: when the workflow would review the
    /// order as it is now, the change is refused and the order stays as it was approved.
    #[method(override)]
    async fn _check_raise(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        sup.call(tx, this.as_records(), ()).await?;
        for order in this.iter() {
            let (company, _, facts) = order_facts(tx, &order).await?;
            if !routing::reviews(tx, order.as_records(), CONFIRM, company, &facts).await? {
                continue;
            }
            let number = order
                .get(tx, PurchaseOrder::NAME)
                .await?
                .unwrap_or_default();
            return Err(Error::user(
                if order.get(tx, PurchaseOrder::STATE).await?.as_deref() == Some("purchase") {
                    format!(
                        "Purchase order {number} is confirmed, and its higher total needs another review. Order the extra amount on a new request for quotation."
                    )
                } else {
                    format!(
                        "Purchase order {number} waits for its approval, and this change needs the review workflow. Cancel the order, set it to draft, change it and confirm it again."
                    )
                },
            ));
        }
        Ok(())
    }

    #[method(override)]
    async fn _action_cancel(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        reject_open_review(tx, this.as_records()).await?;
        sup.call(tx, this.as_records(), ()).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("company_id") {
            let orders = this.as_records();
            orders.check_access(tx, Operation::Write).await?;
            orders.lock_for_update(tx, true).await?;
            reject_open_review(tx, orders).await?;
        }
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[compute(depends = ["state", "company_id"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _compute_review(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PurchaseOrder>,
    ) -> Result<()> {
        let orders = this.as_records().origin();
        let visible = documents::visible_sources(tx, &orders).await?;
        // A manager can withdraw a review without seeing its receipt or status.
        let open = routing::withdrawable(tx, &orders, MANAGER_GROUP).await?;
        let mut by_order = std::collections::BTreeMap::new();
        if !visible.is_empty() || !open.is_empty() {
            let ids = visible.union(&open).copied().collect::<Vec<_>>();
            let rows = tx.query(
                "SELECT DISTINCT ON (r.document_id) r.document_id, r.state,
                    r.document_stages->(r.current_step-1)->>'name', r.id::text || '/' || r.current_step::text,
                    coalesce(s.to_review,false)
                 FROM ir_approval_request r
                 LEFT JOIN approval_request_scope s ON s.request_id=r.id AND s.viewer_id=$2
                 WHERE r.target_model='purchase.order' AND r.document_id=ANY($1)
                 ORDER BY r.document_id, r.id DESC",
                &[&ids, &this.env().uid()],
            ).await?;
            for row in rows {
                let order: i64 = row.try_get(0).map_err(db)?;
                let state: &str = row.try_get(1).map_err(db)?;
                let stage: &str = row.try_get(2).map_err(db)?;
                let token: String = row.try_get(3).map_err(db)?;
                let reviewable: bool = row.try_get(4).map_err(db)?;
                let status = match state {
                    "pending" => format!("Awaiting {stage}"),
                    "approved" => "Approved · Ready to confirm".to_owned(),
                    "executed" => "Confirmed".to_owned(),
                    "cancelled" => "Withdrawn".to_owned(),
                    "denied" => "Declined".to_owned(),
                    _ => return Err(Error::invariant("Unknown purchase review status.")),
                };
                by_order.insert(
                    order,
                    (
                        visible.contains(&order).then_some(status),
                        token,
                        reviewable,
                        open.contains(&order),
                    ),
                );
            }
        }
        for (index, record) in this.as_records().rec_ids().iter().enumerate() {
            let review = record.as_real().and_then(|id| by_order.get(&id.get()));
            out.set(
                index,
                Self::REVIEW_STATUS,
                review.and_then(|r| r.0.as_deref()).map(Arc::from),
            )?;
            out.set(
                index,
                Self::REVIEW_TOKEN,
                review.map(|r| Arc::from(r.1.as_str())),
            )?;
            out.set(index, Self::CAN_REVIEW_ORDER, review.is_some_and(|r| r.2))?;
            out.set(index, Self::CAN_WITHDRAW_ORDER, review.is_some_and(|r| r.3))?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect = read)]
    async fn action_approval_history(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        documents::open(tx, this.as_records()).await
    }

    #[method]
    #[rpc(effect = write)]
    async fn action_approve_stage(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let order = this.as_records();
        require_current(tx, order).await?;
        documents::decide(tx, order, true, "").await
    }

    #[method]
    #[rpc(effect = write)]
    async fn action_withdraw_approval(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
    ) -> Result<()> {
        let order = this.as_records();
        order.check_access(tx, Operation::Write).await?;
        require_current(tx, order).await?;
        routing::withdraw(tx, order, MANAGER_GROUP).await
    }

    #[method]
    async fn _verify_declined_document(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        id: i64,
    ) -> Result<()> {
        let allowed: Vec<bool> = this.as_records().call(tx, "_approval_allowed", ()).await?;
        let [allowed] = allowed.as_slice() else {
            return Err(Error::invariant("Expected one purchase order."));
        };
        route(tx, this, !*allowed, Some(id)).await?;
        Ok(())
    }

    // Workflow decisions only sign the current stage. Confirmation always goes through
    // the protected buyer action, including stock and commitment hooks.
    #[method]
    async fn _approval_apply(
        this: &RecordSet<PurchaseOrder>,
        tx: &mut Transaction,
        stage: i64,
        approved: bool,
        reason: String,
    ) -> Result<()> {
        let _ = (this, tx, stage, approved, reason);
        Err(Error::validation(
            "Resume an approved RFQ with Confirm Order.",
        ))
    }
}

async fn require_current(tx: &mut Transaction, source: &Records) -> Result<()> {
    source
        .ensure_one()?
        .check_access(tx, Operation::Read)
        .await?;
    source.lock_for_update(tx, true).await?;
    let Some(Value::Str(token)) = source.env().context().get("purchase_review_token") else {
        return Err(Error::validation(
            "Reopen the RFQ to review its current stage.",
        ));
    };
    let current = tx
        .query(
            "SELECT id::text || '/' || current_step::text FROM ir_approval_request
         WHERE target_model='purchase.order' AND document_id=$1 ORDER BY id DESC LIMIT 1",
            &[&source.int()?],
        )
        .await?;
    if current
        .first()
        .map(|r| r.try_get::<_, &str>(0))
        .transpose()
        .map_err(db)?
        != Some(token.as_ref())
    {
        return Err(Error::conflict("The review changed. Reopen the RFQ."));
    }
    Ok(())
}

async fn reject_open_review(tx: &mut Transaction, orders: &Records) -> Result<()> {
    if !tx.query(
        "SELECT 1 FROM ir_approval_request WHERE target_model='purchase.order' AND document_id=ANY($1)
         AND state IN ('pending','approved') LIMIT 1", &[&orders.ids()],
    ).await?.is_empty() {
        return Err(Error::validation("Withdraw the order approval before cancelling or changing company."));
    }
    Ok(())
}

fn missing_basis() -> Error {
    Error::invariant("The purchase order is missing its company or currency.")
}

/// The company of an order, its total in the currency of that company, and what the conditions of
/// a workflow read of it.
async fn order_facts(
    tx: &mut Transaction,
    order: &RecordSet<PurchaseOrder>,
) -> Result<(i64, Decimal, Json)> {
    let company = order
        .get(tx, PurchaseOrder::COMPANY_ID)
        .await?
        .ok_or_else(missing_basis)?;
    let currency = order
        .get(tx, PurchaseOrder::CURRENCY_ID)
        .await?
        .ok_or_else(missing_basis)?;
    let total = order.get(tx, PurchaseOrder::AMOUNT_TOTAL).await?;
    let deadline = order.get(tx, PurchaseOrder::DATE_ORDER).await?;
    let converted = in_company_currency(
        tx,
        &order.env().with_company(company.get())?,
        total,
        currency,
        company,
        deadline,
    )
    .await?;
    let facts = json!({
        "amount_total": total.abs().to_string(),
        "company_amount": converted.abs().to_string(),
        "currency_id": currency.get(),
        "partner_id": order.as_records().related(tx, "partner_id").await?.int()?,
    });
    Ok((company.get(), converted, facts))
}

async fn route(
    tx: &mut Transaction,
    order: &RecordSet<PurchaseOrder>,
    needs_manager: bool,
    denial: Option<i64>,
) -> Result<Outcome> {
    let source = order.as_records();
    let (company, converted, mut facts) = order_facts(tx, order).await?;
    let total = order.get(tx, PurchaseOrder::AMOUNT_TOTAL).await?;
    if needs_manager {
        if OrderPolicy::read(tx, company)
            .await?
            .approves(converted, false)
        {
            return Err(Error::validation(
                "Another Purchase control prevents workflow confirmation.",
            ));
        }
        facts["native_reviewer_group"] = json!(MANAGER_GROUP);
    }
    // Purchase serializes all line mutations on the same header lock. Include addons'
    // stored line and header data (including receiving warehouse), tax links and FX basis.
    // Sending an unchanged RFQ to the vendor only moves its state and the audit stamps.
    let rows = tx.query(
        "SELECT o.name, c.name, encode(sha256(convert_to(jsonb_build_array(
            to_jsonb(o) - ARRAY['state','write_date','write_uid'], $2::jsonb,
            (SELECT jsonb_agg(jsonb_build_array(to_jsonb(l) - ARRAY['write_date','write_uid'],
                (SELECT jsonb_agg(to_jsonb(t) ORDER BY t.id)
                 FROM account_tax_purchase_order_line_rel a JOIN account_tax t ON t.id=a.account_tax_id
                 WHERE a.purchase_order_line_id=l.id)) ORDER BY l.id)
             FROM purchase_order_line l WHERE l.order_id=o.id))::text, 'UTF8')), 'hex')
         FROM purchase_order o JOIN res_currency c ON c.id=o.currency_id WHERE o.id=$1",
        &[&source.int()?, &facts],
    ).await?;
    let row = rows.first().ok_or_else(missing_basis)?;
    let number: &str = row.try_get(0).map_err(db)?;
    let code: &str = row.try_get(1).map_err(db)?;
    let fingerprint: &str = row.try_get(2).map_err(db)?;
    let title = format!("Purchase order {number} · {total} {code}");
    let review = Review {
        method: CONFIRM,
        company,
        title: &title,
        facts: &facts,
        fingerprint,
    };
    if let Some(id) = denial {
        routing::verify_denial(tx, source, review, id).await?;
        return Ok(Outcome::Pending);
    }
    routing::check(tx, source, review).await
}

async fn require_signature(tx: &mut Transaction, source: &Records, request: i64) -> Result<()> {
    let rows = tx.query(
        "SELECT reviewer_id FROM ir_approval_decision WHERE request_id=$1 AND approved ORDER BY position",
        &[&request],
    ).await?;
    for row in rows {
        let user = UserId::new(row.try_get(0).map_err(db)?)?;
        if tx.user_has_group(source.env(), user, MANAGER_GROUP).await? {
            return Ok(());
        }
    }
    Err(Error::access(
        "Confirmation requires a current Purchase Manager signature. Withdraw and resubmit the review.",
    ))
}
