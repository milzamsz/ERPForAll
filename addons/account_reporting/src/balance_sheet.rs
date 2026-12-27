// SPDX-License-Identifier: MIT OR Apache-2.0
//! Definition amounts with caller-scoped historical source admission.
use erp_addon_reporting::{
    definition::{DefinitionProvider, ReportDef, check_page_parent},
    line::{CellKind, DrillTarget, ExpandPage, Expansion, LineId},
    options::Options,
    provider::{ProviderSpec, ReportCx, ReportProvider},
};
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};
use erp_sdk::{BoxFuture, ErrorKind};

pub(crate) struct BalanceSheet;
const SPEC: ProviderSpec = ProviderSpec::new("account_reporting.balance_sheet", 1);
async fn admit(cx: &mut ReportCx<'_>, options: &Options) -> Result<()> {
    let items = cx.env().records("account.move.line")?;
    for period in &options.column_groups {
        let (y, m, d) = period.to.ymd();
        let source = Domain::from_json(&json!([
            ["company_id", "in", options.companies],
            ["parent_state", "=", "posted"],
            ["date", "<=", format!("{y:04}-{m:02}-{d:02}")],
            ["account_id", "!=", false]
        ]))? & super::financial_options::ledger_domain(options)?;
        let off = source.clone() & Domain::field("account_id.account_type")?.eq("off_balance");
        if items.search_count(cx.tx(), &off, Some(1)).await? == 0 {
            continue;
        }
        let ordinary = source.clone()
            & Domain::from_json(&json!([["account_id.account_type", "!=", "off_balance"]]))?;
        // Start with the off-balance leg. Ordinary entries then need no counterpart lookup.
        // Both legs and their common move remain subject to the reader's record rules.
        let mixed = source
            & Domain::from_json(&json!([
                ["account_id.account_type", "=", "off_balance"],
                ["move_id", "any", [["line_ids", "any", ordinary.to_json()?]]]
            ]))?;
        if items.search_count(cx.tx(), &mixed, Some(1)).await? != 0 {
            return Err(Error::validation(
                "Balance Sheet cannot include a posted entry mixing ordinary and off-balance accounts. Correct the ledger classification before continuing.",
            ));
        }
    }
    Ok(())
}
impl ReportProvider for BalanceSheet {
    fn spec(&self) -> &ProviderSpec {
        &SPEC
    }
    fn init_options<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        options: &'a mut Options,
        strict: bool,
    ) -> BoxFuture<'a, Result<()>> {
        Box::pin(async move {
            DefinitionProvider
                .init_options(cx, report, options, strict)
                .await?;
            if report
                .columns
                .iter()
                .any(|c| matches!(c.kind, CellKind::Date | CellKind::Text))
            {
                return Err(Error::validation(
                    "Balance Sheet definition columns must be numeric.",
                ));
            }
            // Keep the displayed date a single cutoff. Only the earned amounts use the
            // fiscal start of each column. Assets, debt and capital remain cumulative.
            let [company] = options.companies.as_slice() else {
                return Err(Error::validation(
                    "Select one company for the Balance Sheet.",
                ));
            };
            let company = cx.env().records("res.company")?.browse([*company])?;
            let Cell::Id(root) = company.cell(cx.tx(), "root_id").await? else {
                return Err(Error::validation(
                    "The company has no fiscal calendar root.",
                ));
            };
            let calendar =
                erp_addon_account::fiscal::settings::FiscalCalendar::read(cx.tx(), root).await?;
            for column in &mut options.column_groups {
                column.from = Some(calendar.year_end().fiscal_year_of(column.to)?.date_from());
            }
            let mut stale = Vec::new();
            for key in options.loaded_pages.keys() {
                if let Err(error) =
                    check_page_parent(report, &LineId::parse(key)?, cx.bounds(), |parent| {
                        options.unfold_all || options.unfolded.contains(parent)
                    })
                {
                    // Match the definition provider: obsolete previous options are dropped;
                    // strict execution options and non-validation failures remain errors.
                    if strict || error.kind() != ErrorKind::Validation {
                        return Err(error);
                    }
                    stale.push(key.clone());
                }
            }
            options.loaded_pages.retain(|key, _| !stale.contains(key));
            Ok(())
        })
    }
    fn lines<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        options: &'a Options,
    ) -> BoxFuture<'a, Result<Expansion>> {
        Box::pin(async move {
            let _scan = cx.tx().historical_scan_slot().await?;
            admit(cx, options).await?;
            DefinitionProvider.lines(cx, report, options).await
        })
    }
    fn expand<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        options: &'a Options,
        line: &'a LineId,
        page: ExpandPage,
    ) -> BoxFuture<'a, Result<Expansion>> {
        Box::pin(async move {
            admit(cx, options).await?;
            DefinitionProvider
                .expand(cx, report, options, line, page)
                .await
        })
    }
    fn expand_many<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        options: &'a Options,
        lines: &'a [LineId],
        page: ExpandPage,
    ) -> BoxFuture<'a, Result<Option<Vec<Expansion>>>> {
        Box::pin(async move {
            // All siblings use the same source and periods in this read transaction.
            admit(cx, options).await?;
            DefinitionProvider
                .expand_many(cx, report, options, lines, page)
                .await
        })
    }
    fn drill<'a>(
        &'a self,
        cx: &'a mut ReportCx<'_>,
        report: &'a ReportDef,
        options: &'a Options,
        line: &'a LineId,
        target: &'a DrillTarget,
    ) -> BoxFuture<'a, Result<Json>> {
        Box::pin(async move {
            admit(cx, options).await?;
            DefinitionProvider
                .drill(cx, report, options, line, target)
                .await
        })
    }
}

erp_addon_reporting::provider_declarations!(BalanceSheet);
