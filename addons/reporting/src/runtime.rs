// SPDX-License-Identifier: MIT OR Apache-2.0
//! The calls behind the RPC methods of `reporting.report` (design §9), each in the caller's read
//! transaction: resolve the options, ask the provider for lines, unfold what the options ask for
//! (including their saved pages), add the totals below unfolded lines, and bound the answer.
use erp_sdk::prelude::*;
use erp_sdk::serde_json::{Value as Json, json};

use crate::definition::{self, ReportDef};
use crate::line::{DrillTarget, ExpandPage, Line, LineId, LineKind, Segment};
use crate::options::{self, Options};
use crate::provider::{self, ReportCx, ReportProvider};
use crate::settings::{self, Bounds};

/// Addons can specialize a report's resolved periods and source scope before provider
/// validation. Only the options call supplies the filter bar. Reads, drills and exports
/// always resolve the same options again as the caller.
pub type ReportOptionsHook = for<'a> fn(
    &'a mut ReportCx<'_>,
    &'a mut ReportDef,
    &'a mut Options,
    Option<&'a mut Json>,
) -> erp_sdk::BoxFuture<'a, Result<()>>;

pub(crate) struct Prepared {
    filters: Option<Json>,
    pub(crate) def: ReportDef,
    pub(crate) options: Options,
    pub(crate) bounds: Bounds,
    provider: &'static dyn ReportProvider,
    /// Follow every page below an unfolded line (an export of all rows).
    all_rows: bool,
}

impl Prepared {
    pub(crate) fn searches_on_server(&self) -> bool {
        self.provider.spec().searches_on_server()
    }
}

/// Viewing or exporting a report requires ordinary access, its activation switch and
/// any additional audience restrictions from the addon which supplies the report.
pub(crate) async fn require_viewer(env: &Env, tx: &mut Transaction, id: i64) -> Result<()> {
    let report = env.records("reporting.report")?.browse([id])?;
    report.check_access(tx, erp_sdk::Operation::Read).await?;
    erp_addon_base::feature_gate::require_record(env, tx, "reporting.report", id).await?;
    report.call(tx, "_check_report_viewer", ()).await
}

// The storage addon declares (qualified external id, provider) pairs. Resolve the
// identity in this database after viewer admission; neither a client key nor a
// translated title may select the analytical schema. Keep unmeasured shapes local.
async fn projected(env: &Env, tx: &mut Transaction, p: &Prepared) -> Result<bool> {
    if p.options.companies.len() != 1
        || p.options.column_groups.len() != 1
        || !p.options.provider.is_empty()
        || !p.options.extensions.is_empty()
    {
        return Ok(false);
    }
    let mut ids = Vec::new();
    for (owner, reports) in
        erp_sdk::extensions::items::<&[(&str, &str)]>("reporting.projected_reports")?
    {
        if env.registry().addons().iter().any(|a| a.name == owner) {
            for &(id, provider) in *reports {
                if provider == p.def.provider {
                    ids.push(id);
                }
            }
        }
    }
    if ids.is_empty() {
        return Ok(false);
    }
    let matches = tx
        .query(
            "SELECT 1 FROM ir_model_data WHERE model='reporting.report' AND res_id=$1
         AND module || '.' || name = ANY($2::text[]) LIMIT 1",
            &[&p.def.id, &ids],
        )
        .await?;
    Ok(!matches.is_empty())
}

async fn read<T>(
    env: &Env,
    tx: &mut Transaction,
    report: i64,
    input: &Json,
    strict: bool,
    operation: impl AsyncFnOnce(&mut Transaction, Prepared) -> Result<T>,
) -> Result<T> {
    require_viewer(env, tx, report).await?;
    let bounds = settings::read(env, tx).await?;
    let mut def = definition::load(env, tx, report, true, &bounds).await?;
    let provider = provider::find(env, &def.provider)?;
    let mut options = options::resolve(env, tx, &def, input, strict, &bounds).await?;
    let mut cx = ReportCx::new(env.clone(), tx, bounds);
    let mut filters = (!strict).then(|| def.filters());
    for (owner, hook) in
        erp_sdk::extensions::items::<ReportOptionsHook>("reporting.report_options")?
    {
        if env.registry().addons().iter().any(|a| a.name == owner) {
            hook(&mut cx, &mut def, &mut options, filters.as_mut()).await?;
        }
    }
    provider
        .init_options(&mut cx, &def, &mut options, strict)
        .await?;
    let p = Prepared {
        filters,
        def,
        options,
        bounds,
        provider,
        all_rows: false,
    };
    if projected(env, tx, &p).await? {
        crate::storage::read(env, tx, async move |tx| operation(tx, p).await).await
    } else {
        operation(tx, p).await
    }
}

fn report_of(input: &Json) -> Result<i64> {
    input
        .get("report")
        .and_then(Json::as_i64)
        .ok_or_else(|| Error::validation("options.report is required."))
}

/// `erp_report_options`: the options for `report`, carrying `previous` over, and the filter bar.
///
/// # Errors
/// As [`options::resolve`] (not strict) and [`definition::load`].
pub async fn report_options(
    env: &Env,
    tx: &mut Transaction,
    report: i64,
    previous: &Json,
) -> Result<Json> {
    read(env, tx, report, previous, false, async |_, p| {
        let server_search = p.searches_on_server();
        let mut filters = p
            .filters
            .ok_or_else(|| Error::invariant("Missing report filter bar."))?;
        filters["indexed_cells"] = Json::Bool(true);
        if server_search {
            filters["server_search"] = Json::Bool(true);
        }
        Ok(json!({"name": p.def.name, "options": p.options.to_json(&p.def), "filters": filters}))
    })
    .await
}

/// Share the screen among the parents of this level. Leave room for opening
/// balances, continuation markers, subtotals and another page on demand.
/// Exports replay the same pages as the screen, even with a larger export limit,
/// unless they ask for all rows.
fn initial_page_size(configured: u64, available: usize, parents: usize, totals: bool) -> u64 {
    let reserve = (configured as usize).min(available / 4);
    let share = (available - reserve) / parents;
    configured.min(share.saturating_sub(2 + usize::from(totals)).max(1) as u64)
}

/// Expand one level at a time, preserving the original display order and the
/// provider's paging markers. A provider can read sibling details in one batch.
async fn unfold(
    cx: &mut ReportCx<'_>,
    p: &Prepared,
    mut lines: Vec<Line>,
    (limit, setting): (usize, &str),
) -> Result<Vec<Line>> {
    let too_many = || {
        Error::validation(format!(
            "The report has more than {limit} lines; fold lines or narrow the options (setting {setting})."
        ))
    };
    let totals = p.def.totals_below();
    let requested = |line: &Line| {
        line.unfoldable
            && !line.unfolded
            && (p.options.unfold_all || p.options.unfolded.contains(&line.id))
    };
    loop {
        let existing_totals = if totals {
            lines.iter().filter(|l| l.unfolded).count()
        } else {
            0
        };
        let occupied = lines.len() + existing_totals;
        if occupied > limit {
            return Err(too_many());
        }
        let parents: Vec<_> = lines
            .iter()
            .filter(|l| requested(l))
            .map(|l| l.id.clone())
            .collect();
        if parents.is_empty() {
            break;
        }
        let mut page = ExpandPage {
            offset: 0,
            limit: p.def.load_more_limit,
        };
        if parents.len() > 1 {
            page.limit = initial_page_size(
                page.limit,
                p.bounds.max_screen_lines.saturating_sub(occupied),
                parents.len(),
                totals,
            );
        }
        let mut batch = None;
        if parents.len() > 1
            && let Some(pages) = p
                .provider
                .expand_many(cx, &p.def, &p.options, &parents, page)
                .await?
        {
            if pages.len() != parents.len() {
                return Err(Error::internal(
                    "reporting: missing or extra expansion pages",
                ));
            }
            batch = Some(pages.into_iter());
        }
        let mut room = limit - occupied;
        let mut next = Vec::with_capacity(lines.len());
        for mut line in lines {
            if !requested(&line) {
                next.push(line);
                continue;
            }
            let expansion = match batch.as_mut().and_then(Iterator::next) {
                Some(page) => page,
                None => {
                    p.provider
                        .expand(cx, &p.def, &p.options, &line.id, page)
                        .await?
                }
            };
            let mut children = expansion.lines;
            let extra = if p.all_rows {
                u64::MAX
            } else {
                p.options
                    .loaded_pages
                    .get(&line.id.to_string())
                    .copied()
                    .unwrap_or(0)
            };
            let mut offset = 0;
            for _ in 0..extra {
                if children.len() > room {
                    return Err(too_many());
                }
                let Some(marker) = children.last().filter(|l| l.kind == LineKind::More) else {
                    break;
                };
                offset = marker
                    .next_offset
                    .filter(|next| *next > offset && marker.id == line.id.child(Segment::more()))
                    .ok_or_else(|| {
                        Error::internal("reporting: invalid provider page continuation")
                    })?;
                children.pop();
                let more = p
                    .provider
                    .expand(
                        cx,
                        &p.def,
                        &p.options,
                        &line.id,
                        ExpandPage {
                            offset,
                            limit: p.def.load_more_limit,
                        },
                    )
                    .await?;
                children.extend(more.lines);
            }
            room = room
                .checked_sub(children.len() + usize::from(totals))
                .ok_or_else(too_many)?;
            line.unfolded = true;
            next.push(line);
            next.extend(children);
        }
        lines = next;
    }
    if totals {
        lines = with_subtotals(lines);
    }
    Ok(lines)
}

fn with_subtotals(lines: Vec<Line>) -> Vec<Line> {
    let mut output = Vec::with_capacity(lines.len());
    let mut pending = Vec::<Line>::new();
    for line in lines {
        while let Some(total) = pending.pop_if(|total| total.id.level() > line.id.level()) {
            output.push(total);
        }
        if line.unfolded {
            let mut cells = line.cells.clone();
            for cell in &mut cells {
                cell.suppress_declared_drill();
            }
            let name = if line.name.starts_with("Total ") {
                line.name.clone()
            } else {
                format!("Total {}", line.name)
            };
            pending.push(Line::new(
                line.id.child(Segment::total()),
                name,
                LineKind::Total,
                cells,
            ));
        }
        output.push(line);
    }
    output.extend(pending.into_iter().rev());
    output
}

fn screen(p: &Prepared) -> (usize, &'static str) {
    (p.bounds.max_screen_lines, settings::MAX_SCREEN_LINES)
}

/// The lines of an export, bounded by the export's own row setting: those of [`report_lines`],
/// or with `all_rows` every row below an unfolded line.
pub(crate) async fn export_lines(
    env: &Env,
    tx: &mut Transaction,
    input: &Json,
    all_rows: bool,
) -> Result<(Prepared, Vec<Line>, Vec<String>)> {
    read(
        env,
        tx,
        report_of(input)?,
        input,
        true,
        async |tx, mut p| {
            p.all_rows = all_rows;
            if all_rows {
                // Providers refuse a page past the screen's bound; the export's row bound ends this file.
                let rows = p.bounds.export_max_rows + p.def.load_more_limit as usize;
                p.bounds.max_screen_lines = p.bounds.max_screen_lines.max(rows);
            }
            let mut cx = ReportCx::new(env.clone(), tx, p.bounds);
            let top = p.provider.lines(&mut cx, &p.def, &p.options).await?;
            let bound = (p.bounds.export_max_rows, settings::EXPORT_MAX_ROWS);
            let hidden = top.hidden;
            let lines = unfold(&mut cx, &p, top.lines, bound).await?;
            Ok((p, lines, hidden))
        },
    )
    .await
}

fn answer(input: &Json, lines: &[Line]) -> Json {
    let mut result = json!({"computed_at": DateTime::now().to_string()});
    crate::line::write_lines(
        &mut result,
        lines,
        input.get("indexed_cells") == Some(&Json::Bool(true)),
    );
    result
}

/// `erp_report_lines`: the lines for `input` (strict options).
///
/// # Errors
/// As [`options::resolve`] (strict); the provider's errors; `Validation` naming
/// `reporting.max_screen_lines` when the answer would hold more lines (never a cut tree).
pub async fn report_lines(env: &Env, tx: &mut Transaction, input: &Json) -> Result<Json> {
    read(env, tx, report_of(input)?, input, true, async |tx, p| {
        let mut cx = ReportCx::new(env.clone(), tx, p.bounds);
        let top = p.provider.lines(&mut cx, &p.def, &p.options).await?;
        let lines = unfold(&mut cx, &p, top.lines, screen(&p)).await?;
        let mut result = answer(input, &lines);
        result["options"] = p.options.to_json(&p.def);
        result["hidden_lines"] = json!(top.hidden);
        Ok(result)
    })
    .await
}

/// `erp_report_expand`: the children of `line` from `offset`, one page of the report's
/// `load_more_limit`, with the unfolded lines below them.
///
/// # Errors
/// `Validation` for a malformed or foreign line id or a negative offset; as [`report_lines`].
pub async fn report_expand(
    env: &Env,
    tx: &mut Transaction,
    input: &Json,
    line: &str,
    offset: i64,
) -> Result<Json> {
    let line = LineId::parse(line)?;
    let offset =
        u64::try_from(offset).map_err(|_| Error::validation("The page offset is negative."))?;
    read(env, tx, report_of(input)?, input, true, async |tx, p| {
        let mut cx = ReportCx::new(env.clone(), tx, p.bounds);
        let page = ExpandPage {
            offset,
            limit: p.def.load_more_limit,
        };
        let children = p
            .provider
            .expand(&mut cx, &p.def, &p.options, &line, page)
            .await?
            .lines;
        let lines = unfold(&mut cx, &p, children, screen(&p)).await?;
        Ok(answer(input, &lines))
    })
    .await
}

/// `erp_report_drill`: the action behind a caret item (`{"item": "open"}`) or a cell
/// (`{"cell": <index in options.columns>}`) of `line`.
///
/// # Errors
/// As [`report_expand`]; the provider's refusal of the target.
pub async fn report_drill(
    env: &Env,
    tx: &mut Transaction,
    input: &Json,
    line: &str,
    target: &Json,
) -> Result<Json> {
    let line = LineId::parse(line)?;
    let target = DrillTarget::parse(target)?;
    read(env, tx, report_of(input)?, input, true, async |tx, p| {
        let guide = p.provider.spec().guide;
        if let Some(guide) = guide
            && !guide.readable(env, tx).await?
        {
            return Err(Error::access("The report sources are no longer readable."));
        }
        let mut cx = ReportCx::new(env.clone(), tx, p.bounds);
        let action = p
            .provider
            .drill(&mut cx, &p.def, &p.options, &line, &target)
            .await?;
        if guide.is_some()
            && let Some(model) = action["res_model"].as_str()
        {
            if env
                .principal()
                .scope()
                .is_some_and(|scope| !scope.models().allows(model))
            {
                return Err(Error::access(
                    "The drill-down target is outside this connection's scope.",
                ));
            }
            let target = env.records(model)?.browse(action["res_id"].as_i64())?;
            target.check_access(tx, erp_sdk::Operation::Read).await?;
        }
        Ok(action)
    })
    .await
}

struct PendingReport;

pub(crate) fn loading_module_data(env: &Env, tx: &Transaction) -> bool {
    if !tx.is_operation_managed()
        || !matches!(
            env.context().get(erp_sdk::load_state::DECLARING_MODULE),
            Some(Value::Str(_))
        )
    {
        return false;
    }
    // A host operation is actorless. An authorized Apps operation binds its human actor to the
    // System principal. A data file can also request a different user for an individual record.
    let operation = tx.env();
    let principal = env.principal();
    operation.principal().kind() == erp_sdk::PrincipalKind::System
        && operation.principal().elevation().is_full()
        && principal.kind() == erp_sdk::PrincipalKind::System
        && principal.elevation().is_full()
        && principal.actor() == operation.principal().actor()
}

/// During module data loading, other installed addons may own fields of this report that the
/// current registry does not have yet. Its final registry hook checks each affected report once.
pub(crate) async fn check_saved(env: &Env, tx: &mut Transaction, reports: &[i64]) -> Result<()> {
    if reports.is_empty() {
        return Ok(());
    }
    if loading_module_data(env, tx) {
        for &id in reports {
            tx.mark_scoped_id::<PendingReport>(id);
        }
        return Ok(());
    }
    let bounds = settings::read(env, tx).await?;
    for report in reports {
        definition::load(env, tx, *report, false, &bounds).await?;
    }
    Ok(())
}

pub(crate) async fn check_pending(env: &Env, tx: &mut Transaction) -> Result<()> {
    crate::discovery::validate(env)?;
    let pending = tx.scoped_ids::<PendingReport>();
    if pending.is_empty() {
        return Ok(());
    }
    let existing = env
        .records("reporting.report")?
        .browse(pending)?
        .exists(tx)
        .await?;
    let bounds = settings::read(env, tx).await?;
    for id in existing.ids() {
        definition::load_for(
            env,
            tx,
            id,
            definition::DefinitionUse::RegistryCheck,
            &bounds,
        )
        .await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_pages_leave_room_for_continuations_and_totals() {
        assert_eq!(initial_page_size(500, 9_990, 10, true), 500);
        for parents in [136, 429, 858] {
            let available = 10_000 - parents - 1;
            let size = initial_page_size(500, available, parents, true);
            assert!(size > 0);
            assert!((size as usize + 3) * parents + 500 <= available);
        }
    }

    #[test]
    fn subtotals_close_nested_groups_before_the_next_sibling() {
        let root = LineId::root(7);
        let a = root.child(Segment::line("A"));
        let b = a.child(Segment::line("B"));
        let mut parent = Line::new(a.clone(), "A", LineKind::Group, vec![]);
        let mut child = Line::new(b.clone(), "Total B", LineKind::Group, vec![]);
        parent.unfolded = true;
        child.unfolded = true;
        let detail = Line::new(b.child(Segment::line("C")), "C", LineKind::Detail, vec![]);
        let sibling = Line::new(
            root.child(Segment::line("D")),
            "D",
            LineKind::Section,
            vec![],
        );
        let rows = with_subtotals(vec![parent, child, detail, sibling]);
        assert_eq!(
            rows.iter()
                .map(|line| line.name.as_str())
                .collect::<Vec<_>>(),
            ["A", "Total B", "C", "Total B", "Total A", "D"]
        );
        assert_eq!(rows[3].id, b.child(Segment::total()));
        assert_eq!(rows[4].id, a.child(Segment::total()));
    }
}
