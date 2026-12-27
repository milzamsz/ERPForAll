// SPDX-License-Identifier: MIT OR Apache-2.0
//! Review quotations before confirmation, including customer acceptance of a sent offer.
//! No portal user gets access to internal requests or reviewer identities.

mod automation;
mod changes;

use erp_addon_approvals::{
    documents,
    routing::{self, Outcome, Review},
};
use erp_addon_sale::SaleOrder;
use erp_sdk::{
    Operation, UserId,
    prelude::*,
    serde_json::json,
    settings::{PanelItemDecl, PanelItemValue, ScopeKind, SettingsScope},
};

erp_sdk::addon!(
    name = "sale_approvals",
    depends = ["base", "sale", "approvals"],
    exact_only = true
);

fn links() -> Result<Vec<PanelItemDecl>> {
    Ok(vec![
        PanelItemDecl::menu_link(
            "sale_approvals.workflows",
            "Quotation and discount workflows",
            "sale_approvals.order_workflows",
        )?
        .app("sale")?
        .block("Quotations & Orders")?
        .sequence(210)
        .scope(ScopeKind::Company)
        .access(&["base.group_system"])?,
    ])
}

fn resolve<'a>(
    _: &'a Env,
    _: &'a mut Transaction,
    _: &'a SettingsScope,
    key: &'a str,
) -> erp_sdk::BoxFuture<'a, Result<PanelItemValue>> {
    Box::pin(async move {
        Err(Error::programming(format!(
            "No dynamic Sales approval setting for {key}."
        )))
    })
}
erp_sdk::settings_panel_items!(links, resolve);

fn db(e: impl std::fmt::Display) -> Error {
    Error::db(format!("Quotation review: {e}"))
}

const CONFIRM: &str = "action_confirm";
const MANAGER_GROUP: &str = "sales_team.group_sale_manager";

#[extend(SaleOrder, addon = "sale_approvals", inherit = [erp_addon_approvals::documents::DocumentMixin])]
struct QuotationReview {
    #[field(
        boolean,
        compute = "_compute_quotation_review",
        compute_sudo = false,
        readonly,
        copy = false
    )]
    has_review: bool,
    #[field(
        boolean,
        compute = "_compute_quotation_review",
        compute_sudo = false,
        readonly,
        copy = false
    )]
    can_withdraw_review: bool,
}

#[methods(SaleOrder, addon = "sale_approvals")]
impl QuotationReview {
    #[method]
    async fn _verify_declined_document(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        id: i64,
    ) -> Result<()> {
        let company = this.as_records().related(tx, "company_id").await?.int()?;
        ready(tx, this, company, Some(id)).await?;
        Ok(())
    }

    #[method(override)]
    async fn _confirmation_review_ready(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<bool> {
        let orders = this.as_records();
        if !sup.call(tx, orders, ()).await? {
            return Ok(false);
        }
        orders.check_access(tx, Operation::Write).await?;
        for company in orders.related(tx, "company_id").await?.ids() {
            if routing::enabled(tx, orders, CONFIRM, company).await? {
                if orders.ids().len() != 1 {
                    return Err(Error::validation(
                        "Confirm quotations with a review workflow individually.",
                    ));
                }
                return ready(tx, this, company, None).await;
            }
        }
        Ok(true)
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let orders = this.as_records();
        if vals.contains("company_id") || vals.contains("user_id") {
            ensure_closed(tx, orders, Operation::Write).await?;
        }
        sup.call(tx, orders, (vals,)).await
    }

    #[method(override)]
    async fn unlink(this: &RecordSet<SaleOrder>, tx: &mut Transaction, sup: Super) -> Result<()> {
        ensure_closed(tx, this.as_records(), Operation::Unlink).await?;
        sup.call(tx, this.as_records(), ()).await
    }

    #[method(override)]
    async fn _action_cancel(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        ensure_closed(tx, this.as_records(), Operation::Write).await?;
        sup.call(tx, this.as_records(), ()).await
    }

    #[compute(depends=["state","company_id"],depends_context=["uid","allowed_company_ids"])]
    async fn _compute_quotation_review(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
        out: &mut Assign<'_, SaleOrder>,
    ) -> Result<()> {
        let orders = this.as_records().origin();
        let visible = documents::visible_sources(tx, &orders).await?;
        let open = routing::withdrawable(tx, &orders, MANAGER_GROUP).await?;
        for (i, record) in this.as_records().rec_ids().iter().enumerate() {
            let id = record.as_real().map(|id| id.get());
            out.set(
                i,
                Self::HAS_REVIEW,
                id.is_some_and(|id| visible.contains(&id)),
            )?;
            out.set(
                i,
                Self::CAN_WITHDRAW_REVIEW,
                id.is_some_and(|id| open.contains(&id)),
            )?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_approval_history(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        documents::open(tx, this.as_records()).await
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_withdraw_approval(
        this: &RecordSet<SaleOrder>,
        tx: &mut Transaction,
    ) -> Result<()> {
        routing::withdraw(tx, this.as_records(), MANAGER_GROUP).await
    }

    #[method]
    async fn _approval_apply(
        _this: &RecordSet<SaleOrder>,
        _tx: &mut Transaction,
        _stage: i64,
        _approved: bool,
        _reason: String,
    ) -> Result<()> {
        Err(Error::validation(
            "Use Confirm to resume an approved quotation.",
        ))
    }
}

async fn ensure_closed(tx: &mut Transaction, orders: &Records, op: Operation) -> Result<()> {
    orders.check_access(tx, op).await?;
    orders.lock_for_update(tx, true).await?;
    let pending = tx
        .query(
            "SELECT 1 FROM ir_approval_request WHERE target_model='sale.order'
             AND document_id=ANY($1) AND state IN ('pending','approved') LIMIT 1",
            &[&orders.ids()],
        )
        .await?;
    if !pending.is_empty() {
        return Err(Error::validation(
            "Withdraw the quotation approval before changing owner or company, cancelling or deleting.",
        ));
    }
    Ok(())
}

const DISCOUNT: &str = "greatest(0,max(l.discount),100 - sum(l.price_unit*l.product_uom_qty*(100-coalesce(l.discount,0)))
                    / nullif(sum(greatest(0,l.price_unit*l.product_uom_qty)),0))";

// Existing discount-only workflows retain their original fingerprint and avoid repricing.
async fn reduction(
    tx: &mut Transaction,
    source: &Records,
    company: i64,
) -> Result<Option<Decimal>> {
    if !routing::uses_fact(tx, source, CONFIRM, company, "price_reduction").await? {
        return Ok(None);
    }
    Ok(Some(
        erp_addon_sale::discount::price_reduction(tx, source).await?,
    ))
}

fn facts(
    total: Decimal,
    currency: i64,
    partner: i64,
    discount: &str,
    reduction: Option<Decimal>,
) -> erp_sdk::serde_json::Value {
    let mut values = json!({"amount_total":total.abs().to_string(),"currency_id":currency,
        "partner_id":partner,"discount":discount});
    if let Some(pct) = reduction {
        values["price_reduction"] = json!(pct.to_string());
    }
    values
}

async fn ready(
    tx: &mut Transaction,
    order: &RecordSet<SaleOrder>,
    company: i64,
    denial: Option<i64>,
) -> Result<bool> {
    let source = order.as_records();
    tx.flush().await?;
    let reduction = reduction(tx, source, company).await?;
    let basis = reduction.map_or_else(|| json!([]), |pct| json!([pct.to_string()]));
    // Exclude only the signature being taken, the sent/draft state and the audit stamps they
    // update: sending an approved offer unchanged keeps its approval, and the portal itself
    // requires a sent quotation. Every commercial field, line and linked tax belongs to the review.
    let rows = tx.query(
        &format!("SELECT o.name, c.name, c.id, o.partner_id,
              encode(sha256(convert_to((jsonb_build_array(
                to_jsonb(o) - ARRAY['signed_by','signed_on','state','write_date','write_uid'], lines.body
              ) || $3::jsonb)::text,'UTF8')),'hex'), lines.discount::text
         FROM sale_order o JOIN res_currency c ON c.id=o.currency_id
         CROSS JOIN LATERAL (
             SELECT jsonb_agg(jsonb_build_array(to_jsonb(l) - ARRAY['state','write_date','write_uid'],
                  (SELECT jsonb_agg(to_jsonb(t) ORDER BY t.id) FROM account_tax_sale_order_line_rel a
                   JOIN account_tax t ON t.id=a.account_tax_id WHERE a.sale_order_line_id=l.id))
                  ORDER BY l.id) AS body,
                  {DISCOUNT} AS discount
             FROM sale_order_line l WHERE l.order_id=o.id
         ) lines WHERE o.id=$1 AND o.company_id=$2"),
        &[&source.int()?, &company, &basis],
    ).await?;
    let row = rows
        .first()
        .ok_or_else(|| Error::missing("Quotation unavailable."))?;
    let name: &str = row.try_get(0).map_err(db)?;
    let code: &str = row.try_get(1).map_err(db)?;
    let currency: i64 = row.try_get(2).map_err(db)?;
    let partner: i64 = row.try_get(3).map_err(db)?;
    let fingerprint: &str = row.try_get(4).map_err(db)?;
    let discount: &str = row.try_get(5).map_err(db)?;
    let total = order.get(tx, SaleOrder::AMOUNT_TOTAL).await?;
    let title = format!("Quotation {name} · {total} {code}");
    let facts = facts(total, currency, partner, discount, reduction);
    let review = Review {
        method: CONFIRM,
        company,
        title: &title,
        facts: &facts,
        fingerprint,
    };
    if let Some(id) = denial {
        routing::verify_denial(tx, source, review, id).await?;
        return Ok(false);
    }
    let result = if source.env().su() && tx.has_group(source.env(), "base.group_portal").await? {
        let seller = current_seller(tx, source, company).await?;
        routing::finish_quotation_review(tx, source, review, seller).await?
    } else {
        routing::check(tx, source, review).await?
    };
    Ok(!matches!(result, Outcome::Pending))
}

/// Seller eligibility for a portal signature. No impersonation or reviewer privilege
/// is given to a customer. The surrounding portal route validates their exact offer.
async fn current_seller(
    tx: &mut Transaction,
    source: &Records,
    company: i64,
) -> Result<Option<i64>> {
    let rows = tx
        .query(
            "SELECT u.id, o.user_id IS NULL OR o.user_id=u.id
         FROM ir_approval_request r JOIN res_users u ON u.id=r.requester_id
         JOIN res_company_users_rel c ON c.user_id=u.id AND c.cid=r.document_company_id
         JOIN sale_order o ON o.id=r.document_id AND o.company_id=r.document_company_id
         WHERE r.target_model='sale.order' AND r.target_method='action_confirm'
           AND r.document_id=$1 AND r.document_company_id=$2 AND r.state='approved'
           AND r.document_policy_id IS NOT NULL AND u.active AND NOT u.share
           AND o.state='sent' AND o.require_signature AND o.signed_on IS NOT NULL",
            &[&source.int()?, &company],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    let user = UserId::new(row.try_get(0).map_err(db)?)?;
    let own: bool = row.try_get(1).map_err(db)?;
    let role = if own {
        "sales_team.group_sale_salesman"
    } else {
        "sales_team.group_sale_salesman_all_leads"
    };
    Ok(tx
        .user_has_group(source.env(), user, role)
        .await?
        .then_some(user.get()))
}
