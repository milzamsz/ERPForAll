// SPDX-License-Identifier: MIT OR Apache-2.0
//! Optional independent approval of payments to employees, separate from approval of the claim.
//! A signature and settlement commit together. Pending receipts remain binding after deactivation.
use crate::{
    Settlement, accounting,
    workflow::{finance, get_state, locked, update},
};
use erp_addon_approvals::{
    documents::{self, Stage},
    native,
};
use erp_addon_base::ir_config_setting::{IrConfigSetting, company_field_default};
use erp_sdk::{
    prelude::*,
    settings::{ScopeKind, SettingDecl},
};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry};

const KEY: &str = "hr_expense.reimbursement_review";
const MODEL: &str = "hr.expense.settlement";
const MANAGER: &str = "account.group_account_manager";

fn setting() -> Result<SettingDecl> {
    SettingDecl::boolean(KEY, "Review employee reimbursements", ScopeKind::Company, false)?
        .app("hr_expense")?
        .block("Payments")?
        .help("Send new employee reimbursements to an independent Accounting Manager before posting and reconciliation. Cash returns keep their normal process.")?
        .access(&[MANAGER, "base.group_system"], &["base.group_system"])
}

fn settings() -> Result<Vec<SettingDecl>> {
    Ok(vec![setting()?])
}
erp_sdk::setting_declarations!(settings);

#[extend(IrConfigSetting, addon = "hr_expense")]
struct PaymentSettings {}

#[methods(IrConfigSetting, addon = "hr_expense")]
impl PaymentSettings {
    #[method(override)]
    async fn _apply_value_changes(
        this: &RecordSet<IrConfigSetting>,
        tx: &mut Transaction,
        company: Option<i64>,
        changes: erp_sdk::ValueMap,
        sup: Super,
    ) -> Result<()> {
        if let Some(id) = company
            && matches!(changes.get(KEY), Some(Value::Bool(true)))
        {
            native::ensure_no_overlap(tx, MODEL, id).await?;
        }
        sup.call(tx, this.as_records(), (company, changes)).await
    }
}

pub(super) async fn enabled(tx: &mut Transaction, payment: &Records) -> Result<bool> {
    let company = payment.related(tx, "company_id").await?.int()?;
    Ok(company_field_default(payment.env(), tx, company, &setting()?).await? == Value::Bool(true))
}

fn db(error: impl std::fmt::Display) -> Error {
    Error::db(format!("Reimbursement review: {error}"))
}

pub(super) async fn submit(
    tx: &mut Transaction,
    payment: &Records,
    claim: &Records,
    payee: i64,
    amount: Decimal,
) -> Result<Value> {
    let company = payment.related(tx, "company_id").await?.int()?;
    native::ensure_no_overlap(tx, MODEL, company).await?;
    // Use the posted payee, never a user supplied by the cashier. The shared service
    // excludes both this beneficiary and the submitting accountant from the stage.
    let rows = tx
        .query(
            "SELECT u.id, c.name FROM hr_expense x
         JOIN hr_employee e ON e.id=x.employee_id AND e.company_id=x.company_id
         JOIN res_users u ON u.id=e.user_id AND u.partner_id=$3
         JOIN res_currency c ON c.id=x.company_currency_id
         WHERE x.id=$1 AND x.company_id=$2",
            &[&claim.int()?, &company, &payee],
        )
        .await?;
    let row = rows.first().ok_or_else(|| {
        Error::user(
            "The employee no longer matches the posted payee. Check the expense before submitting.",
        )
    })?;
    let owner: i64 = row.try_get(0).map_err(db)?;
    let currency: &str = row.try_get(1).map_err(db)?;
    let title = format!(
        "Employee reimbursement #{} · {amount} {currency}",
        payment.int()?
    );
    update(
        tx,
        payment,
        RawVals::new().set_cell("state", Cell::Str("submitted".into())),
    )
    .await?;
    let request = documents::submit(
        tx,
        payment,
        company,
        owner,
        &title,
        &[Stage::group("Accounting Manager", MANAGER)],
    )
    .await?;
    native::ensure_reviewer(tx, request, "Accounting Manager").await?;
    documents::open(tx, payment).await
}

async fn submitted_by_me(tx: &mut Transaction, records: &Records) -> Result<BTreeSet<i64>> {
    if records.is_empty() {
        return Ok(BTreeSet::new());
    }
    tx.query(
        "SELECT document_id FROM ir_approval_request WHERE target_model=$1
         AND document_id=ANY($2::bigint[]) AND state='pending' AND document_submitter_id=$3",
        &[&MODEL, &records.ids(), &records.env().uid()],
    )
    .await?
    .iter()
    .map(|r| r.try_get(0).map_err(db))
    .collect()
}

async fn reset(tx: &mut Transaction, payment: &Records) -> Result<()> {
    update(
        tx,
        payment,
        RawVals::new().set_cell("state", Cell::Str("draft".into())),
    )
    .await
}

#[methods(Settlement, addon = "hr_expense")]
impl Settlement {
    #[method]
    #[rpc(effect=write)]
    async fn action_approve(this: &RecordSet<Self>, tx: &mut Transaction) -> Result<()> {
        let payment = this.as_records();
        locked(tx, payment).await?;
        finance(tx, payment.env()).await?;
        documents::decide(tx, payment, true, "").await
    }

    #[method]
    async fn _approval_apply(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        stage: i64,
        approve: bool,
        _reason: String,
    ) -> Result<()> {
        let payment = this.as_records();
        locked(tx, payment).await?;
        finance(tx, payment.env()).await?;
        if stage != 1
            || get_state(tx, payment).await?.as_ref() != "submitted"
            || payment.cell(tx, "expense_id").await? == Cell::Null
        {
            return Err(Error::conflict(
                "This reimbursement is no longer awaiting review.",
            ));
        }
        if this.env().su() || !tx.has_group(this.env(), MANAGER).await? {
            return Err(Error::access(
                "An independent Accounting Manager must decide this payment.",
            ));
        }
        if approve {
            accounting::settle(tx, payment, true).await?;
            Ok(())
        } else {
            reset(tx, payment).await
        }
    }

    #[method]
    #[rpc(effect=write)]
    async fn action_withdraw(this: &RecordSet<Self>, tx: &mut Transaction) -> Result<()> {
        let payment = this.as_records();
        tx.savepoint(async |tx| {
            locked(tx, payment).await?;
            finance(tx, payment.env()).await?;
            if get_state(tx, payment).await?.as_ref() != "submitted"
                || !submitted_by_me(tx, payment)
                    .await?
                    .contains(&payment.int()?)
            {
                return Err(Error::access(
                    "Only the submitting accountant can withdraw a pending reimbursement.",
                ));
            }
            documents::cancel(tx, payment, "Reimbursement withdrawn").await?;
            reset(tx, payment).await
        })
        .await
    }

    #[method]
    #[rpc(effect=read)]
    async fn action_approval_history(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
    ) -> Result<Value> {
        documents::open(tx, this.as_records()).await
    }

    #[compute(depends=["state","company_id"],depends_context=["uid","allowed_company_ids"])]
    async fn _review_controls(
        this: &RecordSet<Self>,
        tx: &mut Transaction,
        out: &mut Assign<'_, Settlement>,
    ) -> Result<()> {
        let payments = this.as_records().origin();
        let visible = documents::visible_sources(tx, &payments).await?;
        let (reviewers, submitted) = if visible.is_empty() {
            (BTreeSet::new(), BTreeSet::new())
        } else {
            (
                documents::reviewable_sources(tx, &payments).await?,
                submitted_by_me(tx, &payments).await?,
            )
        };
        let mut companies = BTreeMap::new();
        for (i, (id, company)) in this
            .as_records()
            .rec_ids()
            .iter()
            .zip(this.mapped(tx, Settlement::COMPANY_ID).await?)
            .enumerate()
        {
            let enabled = if let Some(company) = company {
                match companies.entry(company.get()) {
                    Entry::Occupied(value) => *value.get(),
                    Entry::Vacant(slot) => *slot.insert(
                        company_field_default(this.env(), tx, company.get(), &setting()?).await?
                            == Value::Bool(true),
                    ),
                }
            } else {
                false
            };
            out.set(i, Settlement::REVIEW_ENABLED, enabled)?;
            out.set(i, Settlement::APPROVAL_VISIBLE, visible.contains(&id.get()))?;
            out.set(i, Settlement::MAY_REVIEW, reviewers.contains(&id.get()))?;
            out.set(i, Settlement::MAY_WITHDRAW, submitted.contains(&id.get()))?;
        }
        Ok(())
    }
}
