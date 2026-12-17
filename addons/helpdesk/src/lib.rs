// SPDX-License-Identifier: MIT OR Apache-2.0
//! Customer support tickets and their service commitments.
erp_sdk::addon!(name = "helpdesk", depends = ["base", "web", "mail"]);

erp_sdk::sequence_documents!(
    "helpdesk",
    ("helpdesk.ticket", "helpdesk.ticket", "reference"),
);

mod bridge;
pub use bridge::BRIDGE_SQL;
mod calendar;
mod history;
mod inbound;
mod models;
mod policy;
pub mod portal;
mod staffing;
mod workflow;

pub use models::Ticket;
erp_sdk::model_ref!(pub MailThread = "mail.thread");
erp_sdk::model_ref!(pub MailActivityMixin = "mail.activity.mixin");
