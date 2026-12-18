// SPDX-License-Identifier: MIT OR Apache-2.0
//! Optional inbox adapters for actions whose reviewer and transition are fixed by
//! the business module. Private dispatch keeps those modules independently installable.
use crate::{
    documents::{self, Stage},
    request_views::{Request, RequestWindow},
};
use erp_addon_base::ir_config_setting::{IrConfigSetting, company_field_default};
use erp_sdk::{
    Operation,
    prelude::*,
    settings::{ScopeKind, SettingDecl},
};

struct Adapter {
    model: &'static str,
    key: &'static str,
    label: &'static str,
    stage: &'static str,
    action: &'static str,
}

impl Adapter {
    fn setting(&self) -> Result<SettingDecl> {
        SettingDecl::boolean(self.key, self.label, ScopeKind::Company, false)?
            .app("base")?
            .block("Send new submissions to My approvals")?
            .help(&format!("New submissions in this company go to the {}. Existing reviews keep their original path.", self.stage.to_lowercase()))?
            .access(&["base.group_system"], &["base.group_system"])
    }
}

const ADAPTERS: &[Adapter] = &[
    Adapter {
        model: "hr.payslip.run",
        key: "approvals.payroll",
        label: "Computed payroll batches",
        stage: "Payroll manager",
        action: "action_approve",
    },
    Adapter {
        model: "hr.timesheet.week",
        key: "approvals.timesheets",
        label: "Weekly timesheets",
        stage: "Timesheet reviewer",
        action: "decide",
    },
    Adapter {
        model: "account.dividend",
        key: "approvals.dividends",
        label: "Dividend resolutions",
        stage: "Accounting manager",
        action: "action_approve",
    },
    Adapter {
        model: "stock.cost.adjustment",
        key: "approvals.cost_adjustments",
        label: "Inventory cost adjustments",
        stage: "Accounting manager",
        action: "action_approve",
    },
    Adapter {
        model: "stock.posting.transition",
        key: "approvals.cost_transitions",
        label: "Inventory cost method changes",
        stage: "Accounting manager",
        action: "action_approve",
    },
    Adapter {
        model: "pos.order",
        key: "approvals.late_receipts",
        label: "Late point-of-sale receipts",
        stage: "Retail manager",
        action: "accept_late_v1",
    },
    Adapter {
        model: "mrp.supply.proposal",
        key: "approvals.supply_proposals",
        label: "Supply proposals",
        stage: "Manufacturing approval",
        action: "action_approve",
    },
];

fn settings() -> Result<Vec<SettingDecl>> {
    ADAPTERS.iter().map(Adapter::setting).collect()
}
erp_sdk::setting_declarations!(settings);

#[extend(IrConfigSetting, addon = "approvals")]
struct ReviewSettings {}

#[methods(IrConfigSetting, addon = "approvals")]
impl ReviewSettings {
    // Reject conflicting or unavailable actions before committing a Settings change.
    // Disabling affects new submissions only. Pending receipts still use their route.
    #[method(override)]
    async fn _apply_value_changes(
        this: &RecordSet<IrConfigSetting>,
        tx: &mut Transaction,
        company: Option<i64>,
        changes: erp_sdk::ValueMap,
        sup: Super,
    ) -> Result<()> {
        if let Some(company) = company {
            for adapter in ADAPTERS {
                if !matches!(changes.get(adapter.key), Some(Value::Bool(true))) {
                    continue;
                }
                if this.env().registry().model(adapter.model).is_none() {
                    return Err(Error::validation(format!(
                        "Install the business app for {} before enabling its reviews.",
                        adapter.label
                    )));
                }
                ensure_no_overlap(tx, adapter.model, company).await?;
            }
        }
        sup.call(tx, this.as_records(), (company, changes)).await
    }
}

fn adapter(model: &str) -> Result<&'static Adapter> {
    ADAPTERS
        .iter()
        .find(|a| a.model == model)
        .ok_or_else(|| Error::validation("This business action has no shared inbox adapter."))
}

/// Protected operations for a source that implements its own document callback.
/// Register one entry per model in the addon that owns the integration.
pub struct DocumentActions {
    pub model: &'static str,
    /// An empty key means the review is mandatory whenever the addon is installed.
    pub setting: &'static str,
    pub methods: &'static [&'static str],
}

/// Contributions from linked business addons, including out-of-tree extensions.
#[erp_sdk::__private::linkme::distributed_slice]
#[linkme(crate = erp_sdk::__private::linkme)]
pub static DOCUMENT_ACTIONS: [DocumentActions];

fn protected_actions() -> impl Iterator<Item = (&'static str, &'static str, &'static [&'static str])>
{
    DOCUMENT_ACTIONS
        .iter()
        .map(|a| (a.model, a.setting, a.methods))
        .chain(
            ADAPTERS
                .iter()
                .map(|a| (a.model, a.key, std::slice::from_ref(&a.action))),
        )
}

// Check both activation orders. Installing an addon alone never rewrites a previous policy.
pub(crate) async fn check_operation_policy(tx: &mut Transaction, env: &Env, id: i64) -> Result<()> {
    let rows = tx
        .query(
            "SELECT model,method,company_id FROM ir_approval_policy
        WHERE id=$1 AND active AND effect='write' AND principal_kind='user' AND outcome<>'allow'",
            &[&id],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(());
    };

    let model: Option<&str> = row.try_get(0).map_err(|e| Error::db(e.to_string()))?;
    let method: Option<&str> = row.try_get(1).map_err(|e| Error::db(e.to_string()))?;
    let company: Option<i64> = row.try_get(2).map_err(|e| Error::db(e.to_string()))?;
    for (target, key, actions) in protected_actions() {
        if env.registry().model(target).is_none()
            || model.is_some_and(|m| m != target)
            || method.is_some_and(|m| !actions.contains(&m))
        {
            continue;
        }
        if key.is_empty() || !tx.query("SELECT FROM ir_config_setting_value v
              JOIN ir_config_setting_scope s ON s.id=v.scope_id
              WHERE v.setting_key=$1 AND v.value_text='true' AND ($2::bigint IS NULL OR s.company_id=$2) LIMIT 1",
              &[&key,&company]).await?.is_empty() {
            return Err(Error::validation(format!("A document review already protects {target}. Narrow this operation policy before publishing.")));
        }
    }
    Ok(())
}

/// Guard a native document decision against a second operation policy for the same action.
///
/// # Errors
/// Returns a validation error on an overlapping approval or denial, or propagates database errors.
pub async fn ensure_no_overlap(tx: &mut Transaction, model: &str, company: i64) -> Result<()> {
    let mut matches = protected_actions().filter(|(target, _, _)| *target == model);
    let (_, _, actions) = matches
        .next()
        .ok_or_else(|| Error::validation("Register the protected document actions first."))?;
    if actions.is_empty() || matches.next().is_some() {
        return Err(Error::validation(format!(
            "Register one nonempty set of protected actions for {model}."
        )));
    }
    let conflict = tx
        .query(
            "SELECT FROM ir_approval_policy WHERE active AND principal_kind='user'
        AND effect='write' AND outcome<>'allow' AND (company_id IS NULL OR company_id=$1)
        AND (model IS NULL OR model=$2) AND (method IS NULL OR method=ANY($3::text[])) LIMIT 1",
            &[&company, &model, &actions],
        )
        .await?;
    if !conflict.is_empty() {
        return Err(Error::validation(format!(
            "An operation policy also protects {model}. Resolve the overlap before using My approvals."
        )));
    }
    Ok(())
}

/// Confirm that the current stage of a newly submitted receipt can be reviewed.
/// Call inside the source submission savepoint so a missing reviewer rolls it back.
///
/// # Errors
/// Returns a validation error when no independent human is eligible, or a database error.
pub async fn ensure_reviewer(tx: &mut Transaction, request: i64, stage: &str) -> Result<()> {
    if tx.query(
        "SELECT FROM approval_request_scope WHERE request_id=$1 AND to_review AND viewer_id<>$2 LIMIT 1",
        &[&request,&erp_sdk::SUPERUSER_ID.get()],
    ).await?.is_empty() {
        return Err(Error::validation(format!(
            "Assign an eligible {stage} other than the submitter in this company."
        )));
    }
    Ok(())
}

async fn source(env: &Env, tx: &mut Transaction, model: &str, id: i64) -> Result<Records> {
    let record = env.records(adapter(model)?.model)?.browse([id])?;
    record.check_access(tx, Operation::Read).await?;
    record.lock_for_update(tx, true).await?;
    Ok(record)
}

async fn latest(tx: &mut Transaction, record: &Records) -> Result<Option<String>> {
    let rows = tx
        .query(
            "SELECT state, document_policy_id IS NOT NULL FROM ir_approval_request
        WHERE target_model=$1 AND document_id=$2 ORDER BY id DESC LIMIT 1 FOR UPDATE",
            &[&record.model_name(), &record.int()?],
        )
        .await?;
    let Some(row) = rows.first() else {
        return Ok(None);
    };
    if row
        .try_get::<_, bool>(1)
        .map_err(|e| Error::db(e.to_string()))?
    {
        return Err(Error::validation(
            "Complete this review through its document workflow.",
        ));
    }
    Ok(Some(row.try_get(0).map_err(|e| Error::db(e.to_string()))?))
}

#[methods(Request, addon = "approvals")]
impl RequestWindow {
    #[method]
    async fn _native_submit(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        model: String,
        id: i64,
        title: String,
        group: String,
        user: i64,
    ) -> Result<bool> {
        let adapter = adapter(&model)?;
        let record = source(this.env(), tx, &model, id).await?;
        let company = record.related(tx, "company_id").await?.int()?;
        if company_field_default(this.env(), tx, company, &adapter.setting()?).await?
            != Value::Bool(true)
        {
            return Ok(false);
        }
        ensure_no_overlap(tx, &model, company).await?;
        let stage = match (group.is_empty(), user) {
            (true, id) if id > 0 => Stage::user(adapter.stage, id),
            (false, 0) => Stage::group(adapter.stage, &group),
            _ => {
                return Err(Error::validation(
                    "Choose one reviewer or one reviewer group.",
                ));
            }
        };
        tx.savepoint(async |tx| {
            if latest(tx, &record).await?.as_deref() == Some("pending") {
                return Err(Error::validation(
                    "Finish or withdraw the pending review before submitting again.",
                ));
            }
            let request =
                documents::submit(tx, &record, company, this.env().uid(), &title, &[stage]).await?;
            ensure_reviewer(tx, request, adapter.stage).await?;
            Ok(true)
        })
        .await
    }

    #[method]
    async fn _native_decide(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        model: String,
        id: i64,
        approve: bool,
        reason: String,
    ) -> Result<bool> {
        let record = source(this.env(), tx, &model, id).await?;
        match latest(tx, &record).await?.as_deref() {
            Some("pending") => {
                documents::decide(tx, &record, approve, &reason).await?;
                Ok(true)
            }
            // These sources return to draft on rejection. Their native checks require
            // a fresh submission, which may occur after the inbox has been disabled.
            Some("denied")
                if matches!(
                    model.as_str(),
                    "account.dividend" | "hr.payslip.run" | "hr.timesheet.week"
                ) =>
            {
                Ok(false)
            }
            Some("denied") => Err(Error::validation(
                "This review was declined. Submit a new revision before approving.",
            )),
            _ => Ok(false), // Existing native documents finish under the original controls.
        }
    }

    #[method]
    async fn _native_cancel(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        model: String,
        id: i64,
        reason: String,
    ) -> Result<bool> {
        let record = source(this.env(), tx, &model, id).await?;
        if latest(tx, &record).await?.as_deref() != Some("pending") {
            return Ok(false);
        }
        documents::cancel(tx, &record, &reason).await?;
        Ok(true)
    }

    #[method]
    async fn _native_visible(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        model: String,
        ids: Vec<i64>,
    ) -> Result<Vec<i64>> {
        let records = this.env().records(adapter(&model)?.model)?.browse(ids)?;
        Ok(documents::visible_sources(tx, &records)
            .await?
            .into_iter()
            .collect())
    }
    #[method]
    async fn _native_refresh_manager(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        model: String,
        id: i64,
        owner: i64,
        manager: i64,
    ) -> Result<()> {
        if model != "hr.timesheet.week" {
            return Err(Error::validation(
                "Only weekly timesheet reviews use this reviewer refresh.",
            ));
        }
        let source = source(this.env(), tx, &model, id).await?;
        let stage = if manager > 0 {
            Stage::user(adapter(&model)?.stage, manager)
        } else {
            Stage::unassigned(adapter(&model)?.stage)
        };
        documents::refresh(tx, &source, (owner > 0).then_some(owner), &[stage]).await
    }

    #[method]
    async fn _native_open(
        this: &RecordSet<Request>,
        tx: &mut Transaction,
        model: String,
        id: i64,
    ) -> Result<Value> {
        let record = this.env().records(adapter(&model)?.model)?.browse([id])?;
        documents::open(tx, &record).await
    }
}
