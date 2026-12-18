// SPDX-License-Identifier: MIT OR Apache-2.0
//! Accounting owns posting, currency conversion and reconciliation. Reviewers authorize a
//! snapshot of the draft, never the transient wizard or an arbitrary method invocation.
use erp_sdk::prelude::*;

use erp_addon_approvals::native::DocumentActions;

erp_sdk::addon!(
    name = "account_approvals",
    depends = ["base", "account", "approvals"],
    exact_only = true
);

mod budget;
mod posting;

fn db(error: impl std::fmt::Display) -> Error {
    Error::db(format!("Accounting approval: {error}"))
}

#[erp_sdk::__private::linkme::distributed_slice(erp_addon_approvals::native::DOCUMENT_ACTIONS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static BUDGET_ACTIONS: DocumentActions = DocumentActions {
    model: "account.budget",
    setting: "account_approvals.budget_review",
    methods: &["action_budget_confirm", "action_budget_validate"],
};

#[erp_sdk::__private::linkme::distributed_slice(erp_addon_approvals::native::DOCUMENT_ACTIONS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static AMENDMENT_ACTIONS: DocumentActions = DocumentActions {
    model: "account.budget.amendment",
    setting: "account_approvals.budget_review",
    methods: &["action_submit", "action_approve"],
};
