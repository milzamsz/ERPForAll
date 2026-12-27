// SPDX-License-Identifier: MIT OR Apache-2.0
erp_sdk::addon!(
    name = "l10n_id_hr_payroll_bank",
    depends = ["base", "hr_payroll_account"]
);
mod beneficiary;
mod file;
mod prepared;
mod wizard;

#[erp_sdk::__private::linkme::distributed_slice(erp_sdk::access::GOVERNANCE)]
#[linkme(crate = erp_sdk::__private::linkme)]
static ACCESS_PROTECTION: erp_sdk::access::GovernanceDecl = erp_sdk::access::GovernanceDecl {
    addon: "l10n_id_hr_payroll_bank",
    groups: &[],
    models: true,
};
