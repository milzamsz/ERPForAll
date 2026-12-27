// SPDX-License-Identifier: MIT OR Apache-2.0
//! Financial report presets follow the selected company's fiscal calendar.
use erp_addon_account::fiscal::{calendar::previous_day, settings::FiscalCalendar};
use erp_addon_reporting::{
    definition::ReportDef,
    options::{ComparisonMode, Options, Period, Preset},
    provider::ReportCx,
    runtime::ReportOptionsHook,
};
use erp_sdk::prelude::*;
use erp_sdk::{
    BoxFuture, FieldOp, Load, Operation, SearchOptions,
    serde_json::{Value as Json, json},
};

static INIT: ReportOptionsHook = init;

#[erp_sdk::__private::linkme::distributed_slice(erp_sdk::extensions::EXTENSIONS)]
#[linkme(crate = erp_sdk::__private::linkme)]
static FILTERS: erp_sdk::extensions::Extension =
    erp_sdk::extensions::Extension::new("reporting.report_options", "account_reporting", &INIT);

fn init<'a>(
    cx: &'a mut ReportCx<'_>,
    report: &'a mut ReportDef,
    options: &'a mut Options,
    filters: Option<&'a mut Json>,
) -> BoxFuture<'a, Result<()>> {
    Box::pin(async move {
        let [company] = options.companies.as_slice() else {
            return Ok(());
        };
        let company = *company;
        let annual = matches!(options.preset, Preset::ThisYear | Preset::LastYear);
        if filters.is_none() && !annual && !options.provider.contains_key("ledger_id") {
            return Ok(());
        }
        // Use the installed report identity, never its translated name or a client flag.
        let reports = cx.tx().query(
            "SELECT name FROM ir_model_data WHERE module='account_reporting'
             AND model='reporting.report' AND res_id=$1
             AND name IN ('report_general_ledger','report_ledger_trial_balance','report_balance_sheet',
             'report_profit_loss','report_executive_summary','report_cash_flow','report_aged_receivable',
             'report_aged_payable','report_partner_ledger','report_posted_journal_activity','report_account_movements')
             LIMIT 1",
            &[&report.id],
        ).await?;
        let Some(row) = reports.first() else {
            return Ok(());
        };
        let name = row
            .try_get::<_, &str>(0)
            .map_err(|e| Error::db(format!("Reading the report identity: {e}")))?;
        let ledger = matches!(
            (name, report.provider.as_str()),
            ("report_general_ledger", "account_reporting.general_ledger")
                | (
                    "report_ledger_trial_balance",
                    "account_reporting.trial_balance"
                )
                | ("report_balance_sheet", "account_reporting.balance_sheet")
                | ("report_profit_loss", "reporting.definition")
        );
        let mut filters = filters;
        if let Some(bar) = filters.as_deref_mut() {
            bar["fiscal_year"] = Json::Bool(true);
        }
        if ledger {
            init_ledger(cx, report, options, filters).await?;
        }
        if !annual {
            return Ok(());
        }
        let company = cx.env().records("res.company")?.browse([company])?;
        let Cell::Id(root) = company.cell(cx.tx(), "root_id").await? else {
            return Err(Error::validation(
                "The selected company has no fiscal calendar root.",
            ));
        };
        let calendar = FiscalCalendar::read(cx.tx(), root).await?.year_end();
        let mut year = calendar.fiscal_year_of(cx.env().context_today()?)?;
        let main = options.main_group();
        for offset in 0..options.column_groups.len() {
            if offset > 0 && options.comparison == ComparisonMode::Custom {
                break;
            }
            if offset > 0 || options.preset == Preset::LastYear {
                year = calendar.fiscal_year_of(previous_day(year.date_from()))?;
            }
            let index = main.abs_diff(offset);
            options.column_groups[index] = Period {
                from: options.period.from.map(|_| year.date_from()),
                to: year.date_to(),
            };
        }
        options.period = options.column_groups[main];
        Ok(())
    })
}

const JOURNAL_LEDGER: &str = "journal_id.journal_group_id";

pub(super) fn ledger_domain(options: &Options) -> Result<Domain> {
    let statutory = Domain::field(JOURNAL_LEDGER)?.eq(false);
    match options.extensions.get("ledger_id").and_then(Json::as_i64) {
        Some(id) => Ok(statutory | Domain::field(JOURNAL_LEDGER)?.eq(id)),
        None => Ok(statutory),
    }
}

async fn init_ledger(
    cx: &mut ReportCx<'_>,
    report: &mut ReportDef,
    options: &mut Options,
    filters: Option<&mut Json>,
) -> Result<()> {
    let requested = match options.provider.remove("ledger_id") {
        None | Some(Json::Null) => None,
        Some(value) => Some(value.as_i64().filter(|id| *id > 0).ok_or_else(|| {
            Error::validation("Select one parallel ledger or leave ledger_id empty.")
        })?),
    };
    if requested.is_none() && filters.is_none() {
        return Ok(());
    }
    let env = cx.env().clone();
    let groups = env.records("account.journal.group")?;
    let denied = || Error::access("The selected reporting ledger is unavailable.");
    if !groups.has_access(cx.tx(), Operation::Read).await?
        || !cx
            .tx()
            .has_field_access(&env, "account.journal.group", "name", FieldOp::Read)
            .await?
    {
        return if requested.is_some() {
            Err(denied())
        } else {
            Ok(())
        };
    }
    if let Some(bar) = filters {
        let limit = cx.bounds().max_screen_lines;
        let available = groups
            .search_with(
                cx.tx(),
                &Domain::TRUE,
                &SearchOptions::new()
                    .order("sequence, id")
                    .limit(limit as u64 + 1),
            )
            .await?;
        if available.len() > limit {
            return Err(Error::validation(
                "Too many ledgers for the report filter (reporting.max_screen_lines).",
            ));
        }
        if requested.is_some_and(|id| !available.ids().contains(&id)) {
            return Err(denied());
        }
        if !available.is_empty() {
            let rows = available
                .read_rows(cx.tx(), &["id", "name"], Load::Raw)
                .await?;
            let mut choices = Vec::with_capacity(rows.len());
            for row in rows.iter() {
                let (Value::Int(id), Value::Str(name)) = (row.get("id")?, row.get("name")?) else {
                    return Err(Error::invariant(
                        "A reporting ledger requires an id and a name.",
                    ));
                };
                choices.push(json!({"id": id, "name": name.as_ref()}));
            }
            bar["ledgers"] = Json::Array(choices);
        }
    } else if let Some(id) = requested
        && groups
            .search(cx.tx(), &Domain::field("id")?.eq(id))
            .await?
            .is_empty()
    {
        return Err(denied());
    }
    if let Some(id) = requested {
        options.extensions.insert("ledger_id".into(), json!(id));
        if matches!(
            report.provider.as_str(),
            "reporting.definition" | "account_reporting.balance_sheet"
        ) {
            report.replace_source_condition(
                "account.move.line",
                &json!([JOURNAL_LEDGER, "=", false]),
                &ledger_domain(options)?,
            )?;
        }
    }
    Ok(())
}
