// SPDX-License-Identifier: MIT OR Apache-2.0
//! Optional Purchase adapters. Neither installing this bridge nor enabling reviews in
//! one company changes another company's review requirements.

use erp_addon_approvals::native::DocumentActions;

erp_sdk::addon!(
    name = "purchase_approvals",
    depends = ["base", "purchase", "approvals"],
    exact_only = true
);

mod order;
mod request;

pub use request::review_requests;

fn db(e: impl std::fmt::Display) -> erp_sdk::Error {
    erp_sdk::Error::db(format!("Purchase review: {e}"))
}

#[erp_sdk::__private::linkme::distributed_slice(erp_addon_approvals::native::DOCUMENT_ACTIONS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static REQUEST_ACTIONS: DocumentActions = DocumentActions {
    model: "purchase.request",
    setting: "purchase_approvals.review_requests",
    methods: &["action_submit", "action_approve"],
};
