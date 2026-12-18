// SPDX-License-Identifier: MIT OR Apache-2.0
//! Keep Accounting's mandatory manager check and budget application atomic with the signature.
//! Existing submissions without a receipt finish through their original approval action.
use erp_addon_account::budget::{
    AccountBudget, AccountBudgetLine, amendment::AccountBudgetAmendment,
};
use erp_addon_approvals::{
    documents::{self, Stage},
    native,
};
use erp_addon_base::ir_config_setting::{IrConfigSetting, company_field_default};
use erp_sdk::{
    Operation,
    prelude::*,
    settings::{ScopeKind, SettingDecl},
};

const SETTING: &str = "account_approvals.budget_review";
const MANAGER: &str = "account.group_account_manager";

fn budget_setting() -> Result<SettingDecl> {
    SettingDecl::boolean(SETTING, "Review budgets and amendments in My approvals", ScopeKind::Company, false)?
        .app("account")?
        .block("Budgeting")?
        .sequence(40)
        .help("New budgets and amendments require submission and an independent Accounting Manager. Existing reviews keep their original process.")?
        .access(&[MANAGER, "base.group_system"], &["base.group_system"])
}

fn settings() -> Result<Vec<SettingDecl>> {
    Ok(vec![budget_setting()?])
}
erp_sdk::setting_declarations!(settings);

async fn enabled(env: &Env, tx: &mut Transaction, company: i64) -> Result<bool> {
    Ok(company_field_default(env, tx, company, &budget_setting()?).await? == Value::Bool(true))
}

#[extend(IrConfigSetting, addon = "account_approvals")]
struct BudgetSettings {}

#[methods(IrConfigSetting, addon = "account_approvals")]
impl BudgetSettings {
    #[method(override)]
    async fn _apply_value_changes(
        this: &RecordSet<IrConfigSetting>,
        tx: &mut Transaction,
        company: Option<i64>,
        changes: erp_sdk::ValueMap,
        sup: Super,
    ) -> Result<()> {
        if let Some(id) = company
            && matches!(changes.get(SETTING), Some(Value::Bool(true)))
        {
            native::ensure_no_overlap(tx, "account.budget", id).await?;
            native::ensure_no_overlap(tx, "account.budget.amendment", id).await?;
        }
        sup.call(tx, this.as_records(), (company, changes)).await
    }
}

#[extend(AccountBudgetAmendment, addon = "account_approvals", inherit = [erp_addon_approvals::documents::DocumentMixin])]
struct BudgetReview {
    #[field(
        boolean,
        compute = "_budget_history",
        compute_sudo = false,
        readonly = true,
        copy = false
    )]
    budget_review_visible: bool,
}

#[methods(AccountBudgetAmendment, addon = "account_approvals")]
impl BudgetReview {
    #[method(override)]
    async fn action_submit(
        this: &RecordSet<AccountBudgetAmendment>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let source = this.as_records();
        tx.savepoint(async move |tx| {
            let (): () = sup.call(tx, source, ()).await?;
            submit(tx, source, "Budget Amendment").await?;
            Ok(())
        })
        .await
    }

    #[method(override)]
    async fn action_approve(
        this: &RecordSet<AccountBudgetAmendment>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let source = this.as_records();
        source.check_access(tx, Operation::Write).await?;
        source.lock_for_update(tx, true).await?;
        if has_request(tx, source).await? {
            return documents::decide(tx, source, true, "").await;
        }
        let company = source.related(tx, "company_id").await?.int()?;
        if matches!(source.cell(tx,"state").await?, Cell::Str(s) if s.as_ref()=="draft")
            && enabled(source.env(), tx, company).await?
        {
            return Err(Error::user(
                "Submit this amendment for independent review first.",
            ));
        }
        sup.call(tx, source, ()).await
    }

    #[method]
    async fn _approval_apply(
        this: &RecordSet<AccountBudgetAmendment>,
        tx: &mut Transaction,
        stage: i64,
        approved: bool,
        _reason: String,
    ) -> Result<()> {
        let source = this.as_records();
        if stage != 1
            || !matches!(source.cell(tx, "state").await?, Cell::Str(s) if s.as_ref()=="submitted")
        {
            return Err(Error::conflict(
                "The amendment is no longer waiting for review.",
            ));
        }
        if !this.env().su() && !tx.has_group(this.env(), MANAGER).await? {
            return Err(Error::access(
                "An Accounting Manager must decide this amendment.",
            ));
        }
        if approved {
            AccountBudgetAmendment::action_approve(this, tx).await
        } else {
            AccountBudgetAmendment::action_cancel(this, tx).await
        }
    }

    #[method(override)]
    async fn action_cancel(
        this: &RecordSet<AccountBudgetAmendment>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let source = this.as_records();
        tx.savepoint(async move |tx| {
            let (): () = sup.call(tx, source, ()).await?;
            if has_request(tx, source).await? {
                documents::cancel(tx, source, "Budget amendment withdrawn").await?;
            }
            Ok(())
        })
        .await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountBudgetAmendment>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let source = this.as_records();
        source.check_access(tx, Operation::Unlink).await?;
        source.lock_for_update(tx, true).await?;
        if has_request(tx, source).await? {
            return Err(Error::user(
                "Keep this amendment for its review history. Cancel it instead.",
            ));
        }
        sup.call(tx, source, ()).await
    }

    #[compute(depends = ["state"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _budget_history(
        this: &RecordSet<AccountBudgetAmendment>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountBudgetAmendment>,
    ) -> Result<()> {
        let ids = documents::visible_sources(tx, &this.as_records().origin()).await?;
        for (index, id) in this.as_records().rec_ids().iter().enumerate() {
            out.set(index, Self::BUDGET_REVIEW_VISIBLE, ids.contains(&id.get()))?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect = read)]
    async fn action_budget_history(
        this: &RecordSet<AccountBudgetAmendment>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        documents::open(tx, this.as_records()).await
    }
}

async fn submit(tx: &mut Transaction, source: &Records, label: &str) -> Result<()> {
    let company = source.related(tx, "company_id").await?.int()?;
    if enabled(source.env(), tx, company).await? {
        native::ensure_no_overlap(tx, source.model_name(), company).await?;
        let Cell::Str(name) = source.cell(tx, "name").await? else {
            return Err(Error::validation(
                "Enter a reference before submitting the budget.",
            ));
        };
        let request = documents::submit(
            tx,
            source,
            company,
            source.env().uid(),
            &format!("{label} · {name}"),
            &[Stage::group("Accounting Manager", MANAGER)],
        )
        .await?;
        native::ensure_reviewer(tx, request, "Accounting Manager").await?;
    }
    Ok(())
}

async fn has_request(tx: &mut Transaction, source: &Records) -> Result<bool> {
    Ok(!tx
        .query(
            "SELECT 1 FROM ir_approval_request WHERE target_model=$2
         AND document_id=ANY($1::bigint[]) LIMIT 1",
            &[&source.ids(), &source.model_name()],
        )
        .await?
        .is_empty())
}

async fn pending(tx: &mut Transaction, budgets: &Records) -> Result<bool> {
    if budgets.is_empty() {
        return Ok(false);
    }
    budgets.check_access(tx, Operation::Write).await?;
    budgets.lock_for_update(tx, true).await?;
    Ok(!tx
        .query(
            "SELECT 1 FROM ir_approval_request WHERE target_model='account.budget'
          AND document_id=ANY($1::bigint[]) AND state='pending' LIMIT 1",
            &[&budgets.ids()],
        )
        .await?
        .is_empty())
}

async fn editable(tx: &mut Transaction, budgets: &Records) -> Result<()> {
    if pending(tx, budgets).await? {
        return Err(Error::user(
            "Withdraw the budget review before changing the submitted budget or its lines.",
        ));
    }
    Ok(())
}

#[extend(AccountBudget, addon = "account_approvals", inherit = [erp_addon_approvals::documents::DocumentMixin])]
struct Activation {
    #[field(
        boolean,
        compute = "_visible_review",
        compute_sudo = false,
        readonly = true,
        copy = false
    )]
    review_visible: bool,
}

#[methods(AccountBudget, addon = "account_approvals")]
impl Activation {
    #[method(override)]
    async fn create(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        for vals in &mut vals_list {
            if let Some(state) = vals.get("state")
                && !matches!(state, Cell::Str(value) if value.as_ref() == "draft")
            {
                return Err(Error::user("Create a draft budget before confirming it."));
            }
            vals.insert("state".into(), Cell::Str("draft".into()));
        }
        sup.call(tx, this.as_records(), (vals_list,)).await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        editable(tx, this.as_records()).await?;
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let source = this.as_records();
        source.check_access(tx, Operation::Unlink).await?;
        source.lock_for_update(tx, true).await?;
        if has_request(tx, source).await? {
            return Err(Error::user(
                "Keep this budget for its review history. Cancel it instead.",
            ));
        }
        sup.call(tx, source, ()).await
    }

    #[method(override)]
    async fn action_budget_confirm(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let budgets = this.as_records();
        tx.savepoint(async move |tx| {
            let (): () = sup.call(tx, budgets, ()).await?;
            for id in budgets.ids() {
                submit(tx, &budgets.browse([id])?, "Budget").await?;
            }
            Ok(())
        })
        .await
    }

    #[method(override)]
    async fn action_budget_validate(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let budgets = this.as_records();
        if pending(tx, budgets).await? {
            if budgets.ids().len() != 1 {
                return Err(Error::validation(
                    "Approve each submitted budget separately.",
                ));
            }
            return documents::decide(tx, budgets, true, "").await;
        }
        for id in budgets.ids() {
            let budget = budgets.browse([id])?;
            if matches!(budget.cell(tx,"state").await?, Cell::Str(s) if s.as_ref()=="draft") {
                let company = budget.related(tx, "company_id").await?.int()?;
                if enabled(budget.env(), tx, company).await? {
                    return Err(Error::user(
                        "Confirm this budget for independent review first.",
                    ));
                }
            }
        }
        sup.call(tx, budgets, ()).await
    }

    #[method]
    async fn _approval_apply(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        stage: i64,
        approved: bool,
        _reason: String,
    ) -> Result<()> {
        if stage != 1
            || !matches!(this.as_records().cell(tx,"state").await?, Cell::Str(s) if s.as_ref()=="confirm")
        {
            return Err(Error::conflict(
                "The budget is no longer waiting for review.",
            ));
        }
        if !this.env().su() && !tx.has_group(this.env(), MANAGER).await? {
            return Err(Error::access(
                "An Accounting Manager must decide this budget.",
            ));
        }
        if approved {
            AccountBudget::action_budget_validate(this, tx).await
        } else {
            AccountBudget::action_budget_cancel(this, tx).await
        }
    }

    #[method(override)]
    async fn action_budget_cancel(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let budgets = this.as_records();
        tx.savepoint(async move |tx| {
            let (): () = sup.call(tx, budgets, ()).await?;
            cancel_pending(tx, budgets).await
        })
        .await
    }

    #[method(override)]
    async fn action_budget_draft(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let budgets = this.as_records();
        tx.savepoint(async move |tx| {
            let (): () = sup.call(tx, budgets, ()).await?;
            cancel_pending(tx, budgets).await
        })
        .await
    }

    #[compute(depends = ["state"], depends_context = ["uid", "allowed_company_ids"])]
    async fn _visible_review(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
        out: &mut Assign<'_, AccountBudget>,
    ) -> Result<()> {
        let ids = documents::visible_sources(tx, &this.as_records().origin()).await?;
        for (index, id) in this.as_records().rec_ids().iter().enumerate() {
            out.set(index, Self::REVIEW_VISIBLE, ids.contains(&id.get()))?;
        }
        Ok(())
    }

    #[method]
    #[rpc(effect = read)]
    async fn action_budget_history(
        this: &RecordSet<AccountBudget>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        documents::open(tx, this.as_records()).await
    }
}

async fn cancel_pending(tx: &mut Transaction, budgets: &Records) -> Result<()> {
    if pending(tx, budgets).await? {
        for id in budgets.ids() {
            documents::cancel(tx, &budgets.browse([id])?, "Budget withdrawn").await?;
        }
    }
    Ok(())
}

#[extend(AccountBudgetLine, addon = "account_approvals")]
struct SubmittedLines {}

#[methods(AccountBudgetLine, addon = "account_approvals")]
impl SubmittedLines {
    #[method(override)]
    async fn create(
        this: &RecordSet<AccountBudgetLine>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        // Validate the resolved owner, including context defaults, inside the insert savepoint.
        tx.savepoint(async move |tx| {
            let created: Records = sup.call(tx, this.as_records(), (vals_list,)).await?;
            let budgets = created.related(tx, "budget_id").await?;
            editable(tx, &budgets).await?;
            Ok(created)
        })
        .await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<AccountBudgetLine>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        if vals.contains("budget_id") {
            return Err(Error::user(
                "Budget lines cannot be transferred between budgets.",
            ));
        }
        let budgets = this.as_records().related(tx, "budget_id").await?;
        editable(tx, &budgets).await?;
        sup.call(tx, this.as_records(), (vals,)).await
    }

    #[method(override)]
    async fn unlink(
        this: &RecordSet<AccountBudgetLine>,
        tx: &mut Transaction,
        sup: Super,
    ) -> Result<()> {
        let budgets = this.as_records().related(tx, "budget_id").await?;
        editable(tx, &budgets).await?;
        sup.call(tx, this.as_records(), ()).await
    }
}
