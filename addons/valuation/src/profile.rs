// SPDX-License-Identifier: MIT OR Apache-2.0
//! Effective-dated posting configuration owned by Accounting.
mod entry_points;
mod history;
mod models;
mod on_hand;
mod preview;
mod resolve;
#[cfg(test)]
mod tests;
mod transition;
mod validation;

pub(crate) use resolve::policy_lock as lock_policy_epoch;
pub(crate) use resolve::{
    PostingProfile, is_enabled, lock_posting_policy, resolve, resolve_target, select_at,
    select_effective_profile, shadow_profiles, shadows_at,
};
pub(crate) use transition::supported_pair;
