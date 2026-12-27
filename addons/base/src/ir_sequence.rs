//! `ir.sequence`: sequential document numbering (BASE §4.1 to §4.6).

use erp_sdk::prelude::*;
use erp_sdk::serde_json::json;
use erp_sdk::{Operation, ValueMap, sequence};

/// `ir.sequence`.
#[model(
    name = "ir.sequence",
    description = "Sequence",
    company_access = direct(field = "company_id", branch = "exact", empty = "allow"),
    unique_indexes = [(
        "_active_code",
        "(code, COALESCE(company_id, 0)) WHERE active AND code IS NOT NULL",
        "This company already has an active sequence for this code."
    )]
)]
pub struct IrSequence {
    /// Sequence name.
    #[field(char, required = true)]
    pub name: Option<Arc<str>>,
    /// Sequence code for lookup.
    #[field(char)]
    pub code: Option<Arc<str>>,
    /// Implementation: standard (PostgreSQL sequence) or no_gap (row lock).
    #[field(
        selection,
        selection = [("standard", "Standard"), ("no_gap", "No gap")],
        default = "standard",
        required = true,
        help = "Choose No gap to edit the counter, increment or date ranges. This keeps the current counter. You cannot switch back to Standard."
    )]
    pub implementation: Option<Arc<str>>,
    /// Set atomically by the first gapless draw. Pre-upgrade records have no
    /// issuance proof, so only a freshly provisioned System row may start unlocked.
    #[field(boolean, default = true, readonly = true, copy = false, groups = ".")]
    pub gapless_locked: bool,
    /// Wait mode for gapless (no_gap) row locking: 'nowait' (default) or 'lock_timeout'.
    #[field(
        selection,
        selection = [("nowait", "No Wait"), ("lock_timeout", "Lock Timeout")],
        default = "nowait"
    )]
    pub wait_mode: Option<Arc<str>>,
    /// Prefix template.
    #[field(
        char,
        help = "Example: PO/%(year)s/%(month)s/. Use %(y)s for a two-digit year, %(day)s for the day and %% for a percent sign."
    )]
    pub prefix: Option<Arc<str>>,
    /// Suffix template.
    #[field(
        char,
        help = "Use the same placeholders as the prefix. For a custom period use %(range_year)s or %(range_month)s for its start date."
    )]
    pub suffix: Option<Arc<str>>,
    /// Next number counter.
    #[field(integer, default = 1, required = true)]
    pub number_next: i32,
    /// Step increment.
    #[field(integer, default = 1, required = true)]
    pub number_increment: i32,
    /// Number of digits after left-padding with '0'.
    #[field(integer, default = 0, required = true)]
    pub padding: i32,
    /// Company scope.
    #[field(many2one, comodel = "res.company", ondelete = "cascade")]
    pub company_id: Option<RecId>,
    /// Whether to partition numbering by date ranges.
    #[field(boolean, default = false)]
    pub use_date_range: bool,
    /// Automatic partition when the document date falls outside the configured ranges.
    #[field(selection, selection = [("year", "Yearly"), ("month", "Monthly")], default = "year", string = "Reset")]
    pub range_period: Option<Arc<str>>,
    /// The next reference for today. Reading it does not reserve a number.
    #[field(char, compute = "_compute_preview", string = "Next reference")]
    pub preview: Option<Arc<str>>,
    /// Active flag.
    #[field(boolean, default = true)]
    pub active: bool,
    /// Subsequence date ranges.
    #[field(
        one2many,
        comodel = "ir.sequence.date_range",
        inverse_name = "sequence_id"
    )]
    pub date_range_ids: Vec<RecId>,
}

#[model(
    name = "ir.sequence.date_range",
    description = "Sequence Date Range",
    company_access = parent(edge = "sequence_id"),
    exclusions = [exclude(
        name = "_no_overlap",
        equal = ["sequence_id"],
        period = ("date_from", "date_to"),
        bounds = "[]",
        message = "Two date ranges of the same sequence cannot overlap."
    )],
    constraints = [(
        "_unique_range_per_sequence",
        "UNIQUE(sequence_id, date_from, date_to)",
        "You cannot create two date ranges for the same sequence with the same date range."
    )]
)]
pub struct IrSequenceDateRange {
    /// Date from.
    #[field(date, required = true)]
    pub date_from: Option<Date>,
    /// Date to.
    #[field(date, required = true)]
    pub date_to: Option<Date>,
    /// Main sequence.
    #[field(
        many2one,
        comodel = "ir.sequence",
        required = true,
        ondelete = "cascade"
    )]
    pub sequence_id: Option<RecId>,
    /// Next number counter for this date range.
    #[field(integer, default = 1, required = true)]
    pub number_next: i32,
}

/// Configuration only. For a standard sequence, the stored counter is the seed,
/// while the next number to be issued lives in the backing PostgreSQL sequence.
struct Config {
    name: Option<Arc<str>>,
    code: Option<Arc<str>>,
    company: Option<i64>,
    prefix: Option<Arc<str>>,
    suffix: Option<Arc<str>>,
    padding: i32,
    increment: i32,
    next: i32,
    standard: bool,
    ranges: bool,
    period: Option<Arc<str>>,
}

impl Config {
    async fn read(tx: &mut Transaction, seq: &RecordSet<IrSequence>) -> Result<Self> {
        let standard =
            seq.get(tx, IrSequence::IMPLEMENTATION).await?.as_deref() == Some("standard");
        let origin = seq.as_records().origin();
        let next = if standard && !origin.is_empty() {
            sequence::standard_next(tx, &origin).await?
        } else {
            seq.get(tx, IrSequence::NUMBER_NEXT).await?
        };
        Ok(Self {
            name: seq.get(tx, IrSequence::NAME).await?,
            code: seq.get(tx, IrSequence::CODE).await?,
            company: seq.get(tx, IrSequence::COMPANY_ID).await?.map(RecId::get),
            prefix: seq.get(tx, IrSequence::PREFIX).await?,
            suffix: seq.get(tx, IrSequence::SUFFIX).await?,
            padding: seq.get(tx, IrSequence::PADDING).await?,
            increment: seq.get(tx, IrSequence::NUMBER_INCREMENT).await?,
            next,
            standard,
            ranges: seq.get(tx, IrSequence::USE_DATE_RANGE).await?,
            period: seq.get(tx, IrSequence::RANGE_PERIOD).await?,
        })
    }

    /// Whether a number says which period it belongs to.
    fn dated(&self) -> bool {
        [&self.prefix, &self.suffix]
            .into_iter()
            .flatten()
            .any(|text| text.contains("%("))
    }

    fn render(&self, number: i32, date: Date, start: Date, today: Date) -> Result<String> {
        sequence::format_number(
            self.name.as_deref().unwrap_or("New"),
            self.prefix.as_deref(),
            self.suffix.as_deref(),
            self.padding,
            number,
            [date, start, today],
        )
    }

    async fn audit_text(
        &self,
        tx: &mut Transaction,
        seq: &RecordSet<IrSequence>,
    ) -> Result<String> {
        Ok(json!({
            "name": self.name.as_deref(),
            "code": self.code.as_deref(),
            "company_id": self.company,
            "implementation": if self.standard { "standard" } else { "no_gap" },
            "wait_mode": seq.get(tx, IrSequence::WAIT_MODE).await?.as_deref(),
            "prefix": self.prefix.as_deref(),
            "suffix": self.suffix.as_deref(),
            "padding": self.padding,
            "number_increment": self.increment,
            "number_next": self.next,
            "use_date_range": self.ranges,
            "range_period": self.period.as_deref(),
            "active": seq.get(tx, IrSequence::ACTIVE).await?,
        })
        .to_string())
    }

    /// Today's preview and, when validating a change, the next reference of each
    /// configured period. A gap between manual ranges starts after its predecessor.
    async fn references(
        &self,
        tx: &mut Transaction,
        seq: &RecordSet<IrSequence>,
        validate: bool,
    ) -> Result<Vec<String>> {
        let today = seq.env().context_today()?;
        if !self.ranges {
            return Ok(vec![self.render(self.next, today, today, today)?]);
        }
        let period = self.period.as_deref().unwrap_or("year");
        let (mut start, _) = sequence::period_bounds(today, period)?;
        let mut next = self.next;
        let mut names = Vec::new();
        let ids = seq.get(tx, IrSequence::DATE_RANGE_IDS).await?;
        let ranges = seq.env().records("ir.sequence.date_range")?.browse_ids(ids);
        for row in RecordSet::<IrSequenceDateRange>::try_from(ranges)?.iter() {
            let (Some(from), Some(to)) = (
                row.get(tx, IrSequenceDateRange::DATE_FROM).await?,
                row.get(tx, IrSequenceDateRange::DATE_TO).await?,
            ) else {
                if validate {
                    return Err(Error::validation(
                        "Enter both dates of the sequence period.",
                    ));
                }
                continue;
            };
            if to < today && to >= start {
                start = Date::from_days(to.days() + 1);
            }
            if validate || (from <= today && today <= to) {
                let value = range_next(tx, &row, self.standard).await?;
                if from <= today && today <= to {
                    next = value;
                    start = from;
                } else {
                    names.push(self.render(value, from, from, today)?);
                }
            }
        }
        names.push(self.render(next, today, start, today)?);
        Ok(names)
    }
}

async fn range_next(
    tx: &mut Transaction,
    range: &RecordSet<IrSequenceDateRange>,
    standard: bool,
) -> Result<i32> {
    let origin = range.as_records().origin();
    if standard && !origin.is_empty() {
        sequence::standard_next(tx, &origin).await
    } else {
        range.get(tx, IrSequenceDateRange::NUMBER_NEXT).await
    }
}

// Only a compiled, installed addon can nominate the document and field. A sequence
// code supplied via RPC never selects an arbitrary model under elevated access.
async fn check_names(
    tx: &mut Transaction,
    env: &Env,
    config: &Config,
    names: Vec<String>,
) -> Result<()> {
    type Targets = &'static [(&'static str, &'static str, &'static str)];
    for (addon, targets) in erp_sdk::extensions::items::<Targets>("base.sequence_documents")? {
        if !env.registry().addons().iter().any(|a| a.name == addon) {
            continue;
        }
        for &(code, model, field) in *targets {
            if code != config.code.as_deref().unwrap_or_default() {
                continue;
            }
            let documents = env
                .sudo(true)
                .with_context([("active_test", Value::Bool(false))])
                .records(model)?;
            let mut domain = Domain::condition(field, Operator::In, names.clone())?;
            if let Some(company) = config.company
                && documents.spec().field("company_id").is_some()
            {
                domain = domain
                    & (Domain::condition("company_id", Operator::Eq, company)?
                        | Domain::condition("company_id", Operator::Eq, false)?);
            }
            if documents.search_count(tx, &domain, Some(1)).await? > 0 {
                return Err(Error::validation(
                    "The next reference already exists on a document. Change its format or next number.",
                ));
            }
        }
    }
    Ok(())
}

async fn check_and_audit(
    tx: &mut Transaction,
    seq: &RecordSet<IrSequence>,
    old: String,
) -> Result<()> {
    let config = Config::read(tx, seq).await?;
    if config.next <= 0 || config.increment <= 0 {
        return Err(Error::validation(
            "The next number and increment must be positive.",
        ));
    }
    let names = config.references(tx, seq, true).await?;
    if config.ranges && !seq.env().su() {
        // An escaped percent is literal text. Current-clock directives cannot
        // distinguish two backdated draws made on the same day.
        let includes = |directives: &[&str]| {
            [config.prefix.as_deref(), config.suffix.as_deref()]
                .into_iter()
                .flatten()
                .flat_map(|text| text.split("%%"))
                .any(|part| directives.iter().any(|token| part.contains(token)))
        };
        if !includes(&["%(year)s", "%(y)s", "%(range_year)s", "%(range_y)s"])
            || (config.period.as_deref() == Some("month")
                && !includes(&["%(month)s", "%(range_month)s"]))
        {
            return Err(Error::validation(
                "Include the year in the prefix or suffix and, for monthly numbering, the month.",
            ));
        }
    }
    check_names(tx, seq.env(), &config, names).await?;
    let new = config.audit_text(tx, seq).await?;
    let key = format!("base.sequence.{}", seq.as_records().int()?);
    crate::ir_config_setting::record_numbering_change(tx, seq.env(), config.company, key, old, new)
        .await
}

fn given_next(vals: &RawVals) -> Option<i32> {
    match vals.get("number_next") {
        Some(Cell::Int(n)) => Some(*n),
        _ => None,
    }
}

fn forward(next: i32, given: Option<i32>) -> Result<()> {
    if given.is_some_and(|n| n < next) {
        return Err(Error::validation("The next number cannot move backwards."));
    }
    Ok(())
}

/// Give every day of `seq` from `first` to `last` that has no date range one that goes on from
/// `next`, period by period, as a draw on that day would have done.
async fn fill_periods(
    tx: &mut Transaction,
    seq: &RecordSet<IrSequence>,
    first: Date,
    last: Date,
    period: &str,
    next: i32,
) -> Result<()> {
    let id = seq.as_records().int()?;
    let decode = |error| Error::db(format!("dates of a sequence range: {error}"));
    let mut taken: Vec<(Date, Date)> = Vec::new();
    for row in tx
        .query(
            "SELECT date_from, date_to FROM ir_sequence_date_range WHERE sequence_id = $1",
            &[&id],
        )
        .await?
    {
        taken.push((
            row.try_get(0).map_err(decode)?,
            row.try_get(1).map_err(decode)?,
        ));
    }
    let mut missing = Vec::new();
    let mut day = first;
    while day <= last {
        let end = if let Some((_, to)) = taken.iter().find(|(from, to)| *from <= day && day <= *to)
        {
            *to
        } else {
            let (_, end) = sequence::period_bounds(day, period)?;
            let later = taken
                .iter()
                .map(|(from, _)| *from)
                .filter(|from| *from > day);
            let end = later
                .map(|from| Date::from_days(from.days() - 1))
                .fold(end, Date::min);
            missing.push(
                RawVals::new()
                    .set_cell("sequence_id", Cell::Id(id))
                    .set_cell("date_from", Cell::Date(day))
                    .set_cell("date_to", Cell::Date(end))
                    .set_cell("number_next", Cell::Int(next)),
            );
            end
        };
        day = Date::from_days(end.days() + 1);
    }
    if !missing.is_empty() {
        let ranges = seq.env().records("ir.sequence.date_range")?;
        ranges.create(tx, missing).await?;
    }
    Ok(())
}

/// The next number of a series with date ranges is the first number of a new period; without them
/// it is the counter itself. Keep every number unique when a save turns ranges on or off or lowers
/// that first number: `old` is the series before the save, `given` the number it brought.
async fn carry_counter(
    tx: &mut Transaction,
    seq: &RecordSet<IrSequence>,
    old: &Config,
    given: Option<i32>,
) -> Result<()> {
    let id = seq.as_records().int()?;
    let ranges = seq.get(tx, IrSequence::USE_DATE_RANGE).await?;
    let next = if old.ranges && !ranges {
        let rows = tx
            .query(
                "SELECT max(number_next) FROM ir_sequence_date_range WHERE sequence_id = $1",
                &[&id],
            )
            .await?;
        let highest: Option<i32> = match rows.first() {
            Some(row) => row.try_get(0).map_err(|e| Error::db(e.to_string()))?,
            None => None,
        };
        let next = highest.map_or(old.next, |highest| highest.max(old.next));
        forward(next, given)?;
        given.unwrap_or(next)
    } else if ranges && (!old.ranges || given.is_some_and(|given| given < old.next)) {
        let period = seq.get(tx, IrSequence::RANGE_PERIOD).await?;
        let period = period.as_deref().unwrap_or("year");
        let today = seq.env().context_today()?;
        let (start, end) = sequence::period_bounds(today, period)?;
        let yesterday = Date::from_days(start.days() - 1);
        // the running period goes on; a lower number is the first of the later periods
        let (running, first) = match given {
            Some(given) if given < old.next => (old.next, given),
            _ => (given.unwrap_or(old.next), 1),
        };
        if old.ranges || old.dated() {
            // A document of an earlier month or year can still come in. Its numbers may be in use,
            // also from before the series was made here.
            let rows = tx
                .query(
                    "SELECT (LEAST(create_date, now() AT TIME ZONE 'UTC') - interval '1 year')::date \
                     FROM ir_sequence WHERE id = $1",
                    &[&id],
                )
                .await?;
            let row = rows
                .first()
                .ok_or_else(|| Error::programming("the sequence of a change is gone"))?;
            let since: Date = row.try_get(0).map_err(|e| Error::db(e.to_string()))?;
            let (since, _) = sequence::period_bounds(since, period)?;
            fill_periods(tx, seq, since, yesterday, period, running).await?;
        }
        if !old.ranges {
            fill_periods(tx, seq, today, end, period, running).await?;
        }
        first
    } else {
        return Ok(());
    };
    seq.as_records()
        .write_base(tx, RawVals::new().set_cell("number_next", Cell::Int(next)))
        .await?;
    tx.flush_model(seq.as_records().model_id()).await
}

const GAPLESS: &str =
    "Use No gap to configure counters and date ranges while the server is running.";

#[methods(IrSequence, addon = "base")]
impl IrSequence {
    #[compute(depends = ["name","prefix","suffix","padding","implementation","number_increment","number_next","use_date_range","range_period","date_range_ids.date_from","date_range_ids.date_to","date_range_ids.number_next"])]
    async fn _compute_preview(
        this: &RecordSet<IrSequence>,
        tx: &mut Transaction,
        out: &mut Assign<'_, IrSequence>,
    ) -> Result<()> {
        for (i, seq) in this.iter().enumerate() {
            let config = Config::read(tx, &seq).await?;
            let preview = config
                .references(tx, &seq, false)
                .await?
                .pop()
                .map(Arc::from);
            out.set(i, IrSequence::PREVIEW, preview)?;
        }
        Ok(())
    }

    #[onchange("implementation")]
    async fn _onchange_implementation(
        this: &RecordSet<IrSequence>,
        tx: &mut Transaction,
    ) -> Result<OnchangeResult> {
        let origin = this.origin();
        if !origin.as_records().is_empty()
            && this.get(tx, IrSequence::IMPLEMENTATION).await?.as_deref() == Some("no_gap")
            && origin.get(tx, IrSequence::IMPLEMENTATION).await?.as_deref() == Some("standard")
        {
            let next = sequence::standard_next(tx, origin.as_records()).await?;
            this.as_records()
                .write_base(
                    tx,
                    RawVals::new()
                        .set_cell("number_next", Cell::Int(next))
                        .set_cell("wait_mode", Cell::Str("lock_timeout".into())),
                )
                .await?;
        }
        Ok(OnchangeResult::none())
    }

    #[method(override)]
    async fn default_get(
        this: &RecordSet<IrSequence>,
        tx: &mut Transaction,
        names: Vec<String>,
        sup: Super,
    ) -> Result<ValueMap> {
        let mut values: ValueMap = sup.call(tx, this.as_records(), (names,)).await?;
        if !this.env().su() {
            for (field, value) in [("implementation", "no_gap"), ("wait_mode", "lock_timeout")] {
                if values.contains_key(field) {
                    values.insert(field.to_owned(), Value::str(value));
                }
            }
        }
        Ok(values)
    }

    #[method(override)]
    async fn create(
        this: &RecordSet<IrSequence>,
        tx: &mut Transaction,
        mut vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let records = this.as_records().clone();
        records.check_access(tx, Operation::Create).await?;
        for vals in &mut vals_list {
            if records.env().principal().kind() == erp_sdk::PrincipalKind::System
                && matches!(vals.get("implementation"), Some(Cell::Str(v)) if v.as_ref() == "no_gap")
            {
                vals.insert("gapless_locked".into(), Cell::Bool(false));
            }
            if !records.env().su() {
                if vals.contains("implementation")
                    && !matches!(vals.get("implementation"), Some(Cell::Str(v)) if v.as_ref() == "no_gap")
                {
                    return Err(Error::validation(GAPLESS));
                }
                vals.insert("implementation".into(), Cell::Str("no_gap".into()));
                if !vals.contains("wait_mode") {
                    vals.insert("wait_mode".into(), Cell::Str("lock_timeout".into()));
                }
            }
        }
        tx.savepoint(async move |tx| {
            let created: Records = sup.call(tx, &records, (vals_list,)).await?;
            if !tx.is_operation_managed() {
                for seq in RecordSet::<IrSequence>::try_from(created.clone())?.iter() {
                    check_and_audit(tx, &seq, "null".to_owned()).await?;
                }
            }
            Ok(created)
        })
        .await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<IrSequence>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.clone();
        records
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        if vals.contains("gapless_locked") {
            return Err(Error::validation(
                "The issuance status is maintained by the numbering service.",
            ));
        }
        tx.savepoint(async move |tx| {
            tx.flush_model(records.as_records().model_id()).await?;
            let locked = tx
                .query(
                    "SELECT implementation = 'no_gap' AND gapless_locked IS NOT FALSE
                     FROM ir_sequence WHERE id = ANY($1::int8[]) ORDER BY id FOR UPDATE",
                    &[&records.as_records().ids()],
                )
                .await?;
            if matches!(vals.get("implementation"), Some(Cell::Str(v)) if v.as_ref() == "standard") {
                for row in locked {
                    if row.try_get::<_, bool>(0).map_err(|e| Error::db(e.to_string()))? {
                        return Err(Error::validation(
                            "Issued gapless sequences cannot switch to Standard.",
                        ));
                    }
                }
            }
            let mut before = Vec::new();
            let given = given_next(&vals);
            let turns_on = matches!(vals.get("use_date_range"), Some(Cell::Bool(true)));
            let mut vals = vals;
            let mut ranges = Vec::new();
            let gapless =
                matches!(vals.get("implementation"), Some(Cell::Str(v)) if v.as_ref() == "no_gap");
            for seq in records.iter() {
                let config = Config::read(tx, &seq).await?;
                if seq.env().su() || !(config.ranges || turns_on) {
                    forward(config.next, given)?;
                }
                if !seq.env().su() {
                    if vals.contains("code") || vals.contains("company_id") {
                        return Err(Error::validation(
                            "Create another sequence for a different code or company.",
                        ));
                    }
                    let counter_change = [
                        "number_next",
                        "number_increment",
                        "use_date_range",
                        "range_period",
                    ]
                    .iter()
                    .any(|key| vals.contains(key));
                    if !gapless
                        && (vals.contains("implementation") || (config.standard && counter_change))
                    {
                        return Err(Error::validation(GAPLESS));
                    }
                }
                if config.ranges || vals.contains("implementation") {
                    // A draw in another period can run concurrently with this period,
                    // but editing the format must see every committed counter.
                    let rows = tx.query(
                        "SELECT id FROM ir_sequence_date_range WHERE sequence_id=$1 ORDER BY id FOR UPDATE",
                        &[&seq.as_records().int()?],
                    ).await?;
                    if !config.standard && !rows.is_empty() && vals.contains("implementation") && !gapless {
                        return Err(Error::validation("A gapless sequence with date ranges cannot switch to Standard."));
                    }
                }
                if config.standard && gapless {
                    records.as_records().ensure_one()?;
                    if !vals.contains("number_next") {
                        vals.insert("number_next".into(), Cell::Int(config.next));
                    }
                    if !vals.contains("wait_mode") {
                        vals.insert("wait_mode".into(), Cell::Str("lock_timeout".into()));
                    }
                    let ids = seq.get(tx, IrSequence::DATE_RANGE_IDS).await?;
                    for row in seq
                        .env()
                        .records("ir.sequence.date_range")?
                        .browse_ids(ids)
                        .iter()
                    {
                        let next = sequence::standard_next(tx, &row).await?;
                        ranges.push((row, next));
                    }
                }
                before.push((config.audit_text(tx, &seq).await?, config));
            }
            sup.call(tx, records.as_records(), (vals,)).await?;
            tx.flush_model(records.as_records().model_id()).await?;
            for (row, next) in ranges {
                row.write(tx, RawVals::new().set_cell("number_next", Cell::Int(next)))
                    .await?;
            }
            for (seq, (old, config)) in records.iter().zip(before) {
                if !seq.env().su() {
                    carry_counter(tx, &seq, &config, given).await?;
                }
                check_and_audit(tx, &seq, old).await?;
            }
            Ok(())
        })
        .await
    }

    #[method(override)]
    async fn upsert(
        _this: &RecordSet<IrSequence>,
        _tx: &mut Transaction,
        _call: erp_sdk::UpsertCall,
        _sup: Super,
    ) -> Result<erp_sdk::UpsertResult> {
        Err(Error::validation(
            "Use create or write to configure numbering.",
        ))
    }
}

async fn range_parent(
    tx: &mut Transaction,
    row: &RecordSet<IrSequenceDateRange>,
) -> Result<RecordSet<IrSequence>> {
    let id = row
        .get(tx, IrSequenceDateRange::SEQUENCE_ID)
        .await?
        .ok_or_else(|| Error::validation("Select a sequence."))?;
    row.env().model::<IrSequence>()?.browse([id.get()])
}

async fn range_audit(
    tx: &mut Transaction,
    row: &RecordSet<IrSequenceDateRange>,
    old: Option<i32>,
) -> Result<()> {
    let seq = range_parent(tx, row).await?;
    let config = Config::read(tx, &seq).await?;
    let next = range_next(tx, row, config.standard).await?;
    if next <= 0 {
        return Err(Error::validation("The next number must be positive."));
    }
    let from = row
        .get(tx, IrSequenceDateRange::DATE_FROM)
        .await?
        .ok_or_else(|| Error::validation("Enter the first date."))?;
    let to = row
        .get(tx, IrSequenceDateRange::DATE_TO)
        .await?
        .ok_or_else(|| Error::validation("Enter the last date."))?;
    if to < from {
        return Err(Error::validation(
            "The last date cannot precede the first date.",
        ));
    }
    let today = row.env().context_today()?;
    let reference = config.render(next, today.clamp(from, to), from, today)?;
    check_names(tx, row.env(), &config, vec![reference]).await?;
    let key = format!(
        "base.sequence.{}.range.{}",
        seq.as_records().int()?,
        row.as_records().int()?
    );
    let text = |n| {
        json!({"date_from":from.to_string(),"date_to":to.to_string(),"number_next":n}).to_string()
    };
    crate::ir_config_setting::record_numbering_change(
        tx,
        row.env(),
        config.company,
        key,
        old.map_or_else(|| "null".to_owned(), text),
        text(next),
    )
    .await
}

#[methods(IrSequenceDateRange, addon = "base")]
impl IrSequenceDateRange {
    #[method(override)]
    async fn create(
        this: &RecordSet<IrSequenceDateRange>,
        tx: &mut Transaction,
        vals_list: Vec<RawVals>,
        sup: Super,
    ) -> Result<Records> {
        let records = this.as_records().clone();
        records.check_access(tx, Operation::Create).await?;
        tx.savepoint(async move |tx| {
            let created: Records = sup.call(tx, &records, (vals_list,)).await?;
            if !tx.is_operation_managed() {
                for row in RecordSet::<IrSequenceDateRange>::try_from(created.clone())?.iter() {
                    range_audit(tx, &row, None).await?;
                }
            }
            Ok(created)
        })
        .await
    }

    #[method(override)]
    async fn write(
        this: &RecordSet<IrSequenceDateRange>,
        tx: &mut Transaction,
        vals: RawVals,
        sup: Super,
    ) -> Result<()> {
        let records = this.clone();
        records
            .as_records()
            .check_access(tx, Operation::Write)
            .await?;
        if ["sequence_id", "date_from", "date_to"]
            .iter()
            .any(|key| vals.contains(key))
        {
            return Err(Error::validation(
                "A saved sequence range must keep its dates and sequence.",
            ));
        }
        tx.savepoint(async move |tx| {
            tx.flush_model(records.as_records().model_id()).await?;
            tx.query(
                "SELECT r.id FROM ir_sequence s JOIN ir_sequence_date_range r ON r.sequence_id=s.id
                 WHERE r.id = ANY($1::int8[]) ORDER BY s.id, r.id FOR SHARE OF s FOR UPDATE OF r",
                &[&records.as_records().ids()],
            )
            .await?;
            let mut before = Vec::new();
            for row in records.iter() {
                let parent = range_parent(tx, &row).await?;
                let standard = parent.get(tx, IrSequence::IMPLEMENTATION).await?.as_deref()
                    == Some("standard");
                if standard && !row.env().su() {
                    return Err(Error::validation(GAPLESS));
                }
                let next = range_next(tx, &row, standard).await?;
                forward(next, given_next(&vals))?;
                before.push(next);
            }
            sup.call(tx, records.as_records(), (vals,)).await?;
            for (row, old) in records.iter().zip(before) {
                range_audit(tx, &row, Some(old)).await?;
            }
            Ok(())
        })
        .await
    }

    #[method(override)]
    async fn upsert(
        _this: &RecordSet<IrSequenceDateRange>,
        _tx: &mut Transaction,
        _call: erp_sdk::UpsertCall,
        _sup: Super,
    ) -> Result<erp_sdk::UpsertResult> {
        Err(Error::validation(
            "Use create or write to configure sequence ranges.",
        ))
    }
}
