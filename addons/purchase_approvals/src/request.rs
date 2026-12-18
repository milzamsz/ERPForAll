// SPDX-License-Identifier: MIT OR Apache-2.0
//! A purchase request reserves a budget only once, inside the manager's decision.
//! Existing native submissions stay native; switching off affects future submissions.

use erp_addon_approvals::documents::{self, Stage};
use erp_addon_approvals::native;
use erp_addon_base::ir_config_setting::{IrConfigSetting, company_field_default};
use erp_addon_purchase::{
    MANAGER_GROUP, USER_GROUP,
    request::{PurchaseRequest, apply_review, approval_notice},
};
use erp_sdk::{
    Operation,
    prelude::*,
    settings::{PanelItemDecl, PanelItemValue, ScopeKind, SettingDecl},
};

use crate::db;

const REQUEST_REVIEWS: &str = "purchase_approvals.review_requests";

fn request_setting() -> Result<SettingDecl> {
    SettingDecl::boolean(
        REQUEST_REVIEWS, "Review purchase requests in My approvals", ScopeKind::Company, false,
    )?.app("purchase")?.block("Orders")?.sequence(220)
      .help("A different Purchase Manager must approve each new request. Existing submissions finish through their current route.")?
      .access(&[USER_GROUP], &["base.group_system"])
}
fn settings() -> Result<Vec<SettingDecl>> {
    Ok(vec![request_setting()?])
}
erp_sdk::setting_declarations!(settings);

fn links() -> Result<Vec<PanelItemDecl>> {
    Ok(vec![
        PanelItemDecl::menu_link(
            "purchase_approvals.workflows",
            "Purchase order confirmation workflows",
            "purchase_approvals.order_workflows",
        )?
        .app("purchase")?
        .block("Orders")?
        .sequence(210)
        .scope(ScopeKind::Company)
        .access(&["base.group_system"])?,
    ])
}

fn resolve<'a>(
    _: &'a Env,
    _: &'a mut Transaction,
    _: &'a erp_sdk::settings::SettingsScope,
    key: &'a str,
) -> erp_sdk::BoxFuture<'a, Result<PanelItemValue>> {
    Box::pin(async move {
        Err(Error::programming(format!(
            "No dynamic Purchase approval setting for {key}."
        )))
    })
}
erp_sdk::settings_panel_items!(links, resolve);

/// The company opt-in controls new submissions only.
///
/// # Errors
///
/// Invalid company, missing settings or unreadable review controls.
pub async fn review_requests(tx: &mut Transaction, company: i64) -> Result<bool> {
    let env = tx.env().clone();
    Ok(company_field_default(&env, tx, company, &request_setting()?).await? == Value::Bool(true))
}

#[extend(IrConfigSetting, addon = "purchase_approvals")]
struct RequestSettings {}

#[methods(IrConfigSetting, addon = "purchase_approvals")]
impl RequestSettings {
    #[method(override)]
    async fn _apply_value_changes(
        this: &RecordSet<IrConfigSetting>,
        tx: &mut Transaction,
        company: Option<i64>,
        changes: erp_sdk::ValueMap,
        sup: Super,
    ) -> Result<()> {
        if let Some(id) = company
            && matches!(changes.get(REQUEST_REVIEWS), Some(Value::Bool(true)))
        {
            native::ensure_no_overlap(tx, "purchase.request", id).await?;
        }
        sup.call(tx, this.as_records(), (company, changes)).await
    }
}

#[extend(PurchaseRequest, addon = "purchase_approvals", inherit = [erp_addon_approvals::documents::DocumentMixin])]
struct RequestReview {
    #[field(
        boolean,
        compute = "_compute_review",
        compute_sudo = false,
        readonly = true,
        copy = false
    )]
    has_review: bool,
}

#[methods(PurchaseRequest, addon = "purchase_approvals")]
impl RequestReview {
    #[compute(depends = ["state"], depends_context = ["uid","allowed_company_ids"])]
    async fn _compute_review(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
        out: &mut Assign<'_, PurchaseRequest>,
    ) -> Result<()> {
        let visible = documents::visible_sources(tx, &this.as_records().origin()).await?;
        for (i, record) in this.as_records().rec_ids().iter().enumerate() {
            out.set(
                i,
                Self::HAS_REVIEW,
                record
                    .as_real()
                    .is_some_and(|id| visible.contains(&id.get())),
            )?;
        }
        Ok(())
    }

    #[method(override)]
    async fn action_submit(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let requests = this.as_records();
        tx.savepoint(async move |tx| {
            let () = sup.call(tx, requests, ()).await?;
            for company in requests.related(tx, "company_id").await?.ids() {
                if !review_requests(tx, company).await? {
                    continue;
                }
                native::ensure_no_overlap(tx, "purchase.request", company).await?;
                let rows = tx
                    .query(
                        "SELECT id, name FROM purchase_request
                         WHERE id=ANY($1) AND company_id=$2 ORDER BY id",
                        &[&requests.ids(), &company],
                    )
                    .await?;
                for row in rows {
                    let id: i64 = row.try_get(0).map_err(db)?;
                    let name: &str = row.try_get(1).map_err(db)?;
                    let receipt = documents::submit(
                        tx,
                        &requests.browse([id])?,
                        company,
                        requests.env().uid(),
                        &format!("Purchase request {name}"),
                        &[Stage::group("Purchase Manager", MANAGER_GROUP)],
                    )
                    .await?;
                    native::ensure_reviewer(tx, receipt, "Purchase Manager").await?;
                }
            }
            Ok(())
        })
        .await
    }

    #[method(override)]
    async fn action_approve(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<Value> {
        let requests = this.as_records();
        requests.check_access(tx, Operation::Write).await?;
        requests.lock_for_update(tx, true).await?;
        let pending = tx
            .query(
                "SELECT document_id FROM ir_approval_request WHERE target_model='purchase.request'
            AND document_id=ANY($1) AND state='pending' ORDER BY document_id",
                &[&requests.ids()],
            )
            .await?;
        if pending.is_empty() {
            return sup.call(tx, requests, ()).await;
        }
        if pending.len() != requests.ids().len() {
            return Err(Error::validation(
                "Approve native and inbox submissions separately.",
            ));
        }
        let start = tx.notices().len();
        tx.savepoint(async |tx| {
            for row in pending {
                let id: i64 = row.try_get(0).map_err(db)?;
                documents::decide(tx, &requests.browse([id])?, true, "").await?;
            }
            Ok(approval_notice(tx, start))
        })
        .await
    }

    #[method]
    async fn _approval_apply(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
        stage: i64,
        approved: bool,
        reason: String,
    ) -> Result<()> {
        if stage != 1 || (!approved && reason.trim().is_empty()) {
            return Err(Error::validation(
                "Review the manager stage and explain any return to draft.",
            ));
        }
        let source = this.as_records();
        let company = source.related(tx, "company_id").await?.int()?;
        native::ensure_no_overlap(tx, "purchase.request", company).await?;
        apply_review(tx, source, approved).await
    }

    #[method(override)]
    async fn action_return_to_draft(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        withdraw(
            tx,
            this.as_records(),
            sup,
            "Purchase request returned to draft",
        )
        .await
    }

    #[method(override)]
    async fn action_cancel(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        withdraw(tx, this.as_records(), sup, "Purchase request cancelled").await
    }

    #[method]
    #[rpc(effect = read)]
    async fn action_approval_history(
        this: &RecordSet<PurchaseRequest>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        documents::open(tx, this.as_records()).await
    }
}

async fn withdraw(
    tx: &mut Transaction,
    requests: &Records,
    sup: Super<(), ()>,
    reason: &str,
) -> Result<()> {
    tx.savepoint(async move |tx| {
        let () = sup.call(tx, requests, ()).await?;
        for id in requests.ids() {
            documents::cancel(tx, &requests.browse([id])?, reason).await?;
        }
        Ok(())
    })
    .await
}
