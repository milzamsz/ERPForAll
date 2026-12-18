// SPDX-License-Identifier: MIT OR Apache-2.0
//! Employee expenses, advances, cost analysis and reimbursement.
use erp_addon_approvals::native::DocumentActions;

erp_sdk::addon!(
    name = "hr_expense",
    depends = [
        "approvals",
        "base",
        "web",
        "hr",
        "mail",
        "account",
        "project",
        "reporting"
    ]
);

mod accounting;
mod analysis;
mod approvals;
mod history;
mod models;
mod move_guard;
mod reimbursements;
mod workflow;
pub use models::{Advance, Category, Expense, Settlement, Split};
erp_sdk::model_ref!(pub MailThread = "mail.thread");

#[erp_sdk::__private::linkme::distributed_slice(erp_sdk::views::FIELD_WIDGETS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static RECEIPT: erp_sdk::views::WidgetDecl =
    erp_sdk::views::WidgetDecl::new("hr_expense.receipt", &["binary"]);

#[erp_sdk::__private::linkme::distributed_slice(erp_addon_approvals::native::DOCUMENT_ACTIONS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static EXPENSE_ACTIONS: DocumentActions = DocumentActions {
    model: "hr.expense",
    setting: "",
    methods: &["action_submit", "action_approve"],
};

#[erp_sdk::__private::linkme::distributed_slice(erp_addon_approvals::native::DOCUMENT_ACTIONS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static REIMBURSEMENT_ACTIONS: DocumentActions = DocumentActions {
    model: "hr.expense.settlement",
    setting: "hr_expense.reimbursement_review",
    methods: &["action_post", "action_approve"],
};
