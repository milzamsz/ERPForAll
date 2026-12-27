// SPDX-License-Identifier: MIT OR Apache-2.0
//! Weekly project time, approvals and labour costs.
erp_sdk::addon!(
    name = "hr_timesheet",
    depends = ["base", "web", "hr", "project", "analytic"]
);
mod actions;
mod authority;
mod departure;
mod entry;
mod history;
mod models;
mod valuation;
mod week;

mod review_settings {
    use erp_sdk::prelude::*;
    use erp_sdk::settings::{PanelItemDecl, PanelItemValue, SettingsScope};

    fn items() -> Result<Vec<PanelItemDecl>> {
        Ok(vec![
            PanelItemDecl::module_toggle(
                "hr_timesheet.module_approvals",
                "Install My approvals",
                "approvals",
            )?
            .block("Weekly reviews")?
            .access(&["base.group_system"])?,
        ])
    }

    // The settings service resolves module installation state and dependencies.
    fn resolve<'a>(
        _: &'a Env,
        _: &'a mut Transaction,
        _: &'a SettingsScope,
        key: &'a str,
    ) -> erp_sdk::BoxFuture<'a, Result<PanelItemValue>> {
        Box::pin(async move {
            Err(Error::programming(format!(
                "Unexpected dynamic setting: {key}."
            )))
        })
    }
    erp_sdk::settings_panel_items!(items, resolve);
}

#[cfg(test)]
mod tests {
    use super::week::{day, monday};
    #[test]
    fn week_uses_employee_civil_dates_across_month_and_year_boundaries() {
        assert_eq!(monday(day("2027-01-03").unwrap()).to_string(), "2026-12-28");
        assert_eq!(monday(day("2027-01-04").unwrap()).to_string(), "2027-01-04");
        assert!(day("2026-11-30x").is_err());
        assert!(day("2026-02-30").is_err());
    }
}
