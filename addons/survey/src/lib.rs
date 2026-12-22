// SPDX-License-Identifier: MIT OR Apache-2.0
//! Token-scoped questionnaires with transactional response completion.
erp_sdk::addon!(
    name = "survey",
    exact_only = true,
    depends = ["base", "web", "mail"]
);

mod invite;
mod model;
pub mod public;

pub use model::{Input, InputLine, Invite, OptionChoice, Question, Survey};
