//! Entry-point enumeration (design note §8.3; first version, owns the final
//! one): every public function of `erp-orm` that can read or write records is listed in
//! [`ENTRY_POINTS`], and every listed one that should pass through the access engine is shown to
//! do so for a user principal.
//!
//! How additions are caught: [`every_public_entry_point_has_a_row`] reads `erp-orm`'s source
//! (`scan`, with `syn`): records are only reachable through the transaction, so every function
//! that can touch one takes `&mut Transaction` (or is a `&mut self` method of `Transaction`). The
//! scan lists every such public function and inherent method of the crate's module tree (test
//! modules skipped); the test fails on a function without a row and on a row without a function.
//! A new public entry point therefore cannot land without someone deciding, in this table,
//! whether it is checked (and proving it) or why it is not. The scan also reads public trait
//! methods and any argument type that mentions `Transaction`; what it cannot see is listed in
//! `scan.rs` (macro-generated items, other crates).
//!
//! How "passes through the engine" is shown: [`checked_entry_points_go_through_the_engine`] runs a
//! probe of every `Checked` row twice, under a recording policy that hides one of two records
//! (`val > 0` on `test_access.some_obj`, every operation):
//! - as a user, the call must refuse the hidden record with the record-level access error, or
//!   leave it out of its answer, **and** the policy must have been asked about
//!   (`test_access.some_obj`, operation) during the call;
//! - as `System` (superuser mode, the engine allows without asking), the same call must succeed
//!   and see the hidden record, so the user's refusal comes from the policy and not from a broken
//!   probe. The exception is `CheckedRefusesSu` (the query AST, which never runs in superuser
//!   mode): there the `System` call must fail with the `Access` error naming.
//!
//! [`sudo_sites_are_listed`] does the same bookkeeping for the `sudo(true)` call sites of every
//! crate and addon (outside tests), and for the engine's own `engine_sudo()` calls in `erp-orm`
//! (superuser mode that keeps an elevation block's lifetime): each needs a row with its
//! reason. [`read_audit_sites_are_listed`] does it for the call sites of the read-audit owner
//! (`ReadAuditOwner::new`, `read_only_audited`, `take_audit_attempt`).
#![allow(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "tests"
)]

#[path = "entry_points/scan.rs"]
mod scan;

use std::collections::{BTreeMap, BTreeSet};
use std::num::NonZeroU64;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};

use erp_orm::{
    AccessDomain, AccessPolicy, BeginOptions, Capability, CompanyId, ExplainRequest, Explanation,
    FormattedReadGroup, FormattedReadGroupingSets, GroupId, GroupSet, InternedGroups, Load,
    NameSearch, Operation, PolicyGeneration, PrincipalBinding, PrincipalBuilder, ProgressBar,
    RawVals, ReadGroup, ReadGroupingSets, Records, Resolution, SearchOptions,
    SearchPanelSelectMultiRange, SearchPanelSelectRange, SnapshotRef, Spec, StreamOptions,
    Transaction, Upsert, UpsertCall, UserId, WebNameSearch, WebReadGroup, WebSave, WebSearchRead,
};
use erp_registry::ModelSpec;
use erp_sdk::{Cell, Command, Domain, Operator, Value, ValueMap};
use erp_test_models::test_access::{Keyed, SomeObj};
use erp_test_models::test_rel::CounterItem;
use erp_test_models::{base_users, test_access, test_rel};
use erp_testkit::{DomainPolicy, Harness, Otherwise};

const OBJ: &str = "test_access.some_obj";
const HIDDEN_DOCUMENT: &[u8] = b"hidden document";
/// The model of the typed-relation probe (`RecordSet::related` needs a `Many2one<C>` field).
const ITEM: &str = "test_rel.counter_item";
/// The model of the upsert probes (a business key on `name`).
const KEYED: &str = "test_access.keyed";
/// The declared message of its key.
const KEYED_MESSAGE: &str = "A keyed object of this name already exists.";
const DEMO: i64 = 2;
/// The refusal of a query AST run in superuser mode.
const NO_SUDO: &str = "A query AST is not run in superuser mode: audited elevated replay is not \
                       supported until a later release and a later release";

/// A stored `search_read` of the probe model (the query AST).
fn query_ast() -> erp_sdk::query::QueryAst {
    erp_sdk::query::QueryAst::parse(
        br#"{"version":1,"kind":"search_read","model":"test_access.some_obj","fields":["name"],"limit":10}"#,
        &erp_sdk::query::QueryLimits::default(),
    )
    .unwrap()
}

/// The model a probe acts on.
fn model_of(name: &str) -> &'static str {
    if name == "RecordSet::related" {
        ITEM
    } else if name.ends_with("::upsert")
        || name.ends_with("::upsert_values")
        || name == "Records::expect_versions"
    {
        KEYED
    } else {
        OBJ
    }
}

// ----- the table ---------------------------------------------------------------------------------

/// What a probe of a checked entry point must show for a user principal.
#[derive(Debug, Clone, Copy)]
enum Expect {
    /// The call refuses the hidden record with the record-level access error of `op`.
    Refused(Operation),
    /// The call answers without the hidden record (searches, groupings, filters).
    Hidden(Operation),
    Asked(Operation),
    /// The call refuses with the key's declared `Validation` message and no id: the record is
    /// denied for `op` and the caller may not read it either, so it is not even named (the upsert
    /// of a business key).
    Withheld(Operation),
}

/// The class of an entry point.
#[derive(Debug, Clone, Copy)]
enum Class {
    /// Reads or writes records: decided by the engine, proven by a probe.
    Checked(Expect),
    /// As `Checked` for a user, but superuser mode is refused (`Access`, the query AST): the
    /// `System` half of the proof must fail with that error instead of succeeding.
    CheckedRefusesSu(Expect),
    Unchecked(&'static str),
    Gap(&'static str),
}

use Class::{Checked, CheckedRefusesSu, Gap, Unchecked};
use Expect::{Asked, Hidden, Refused, Withheld};
use Operation::{Create, Read, Unlink, Write};

const DISPATCH: &str =
    "dispatch: runs a method chain; the methods' own record entry points are rows of this table";
const RAW_SQL: &str = "raw SQL on the transaction's connection (the reference ERP env.cr.execute): core, migrations and tests; no record rule applies by design";
const TX_CONTROL: &str = "transaction control (commit, rollback, savepoints, flush of writes already checked when they were made, cache invalidation): no record is read or written for the caller";
const NOTICE_CHANNEL: &str = "transaction notice channel (in-memory warnings and notices emitted during execution): no record is read or written";
const IMAGE_LIMITS: &str = "the image limits of the transaction: reads only the ir.config_parameter rows of the four declared, non-secret `base.image_*` keys as the ORM's own policy load (or takes them from a host or test), returns nothing to the caller and writes nothing";
const SIGNAL: &str = "SIGNAL generations and notifications: no record";
const ROLE_GRANT: &str = "role privileges on core tables: REVOKE/GRANT is DDL, not a record operation; refused by the function itself to every principal but System with full elevation (test: system_only_entry_points.rs, the_role_grants_refuse_a_user_transaction), and the grantee is checked (no PUBLIC, NONE or pg_* role, no superuser, no member of the table owner): no record of a model is read or written";
const SCHEMA: &str = "schema and reflection DDL of the install path (System); no record of a model is read for a caller";
const MODULE_OPERATION: &str = "module operation plumbing, called by the module system on its own System transaction and refused to every other principal by the function itself (tests: system_only_entry_points.rs, operation_control.rs): no record is read or written for a caller; the hooks it calls are methods whose own record entry points are rows of this table";
const ORMCACHE: &str =
    "process-wide ormcache of method results: the cached method checks access when it runs";
const NEW_RECORD: &str = "a new record in memory (the reference ERP new()): no row is read or written; the operation that saves it is checked";
const GROUP_CHECK: &str = "asks the policy about the groups or capabilities of the principal of the environment it is called on, which may be any `with_user(x)` environment (the engine resolves that user, as the reference ERP env.user.has_groups does for env.user); reads no record of any model and cannot elevate";
const PARITY_EXISTS: &str =
    "existence only, no rule (the reference ERP exists(), models.py _existing;)";
const PARITY_LOCK: &str = "row locks without a rule, as the reference ERP (models.py:5056-5112 lock_for_update/try_lock_for_update select ids FOR UPDATE with no access check); a user can lock rows it cannot read: flagged for a later release";
const SEQUENCE_DRAW: &str = "the model-level read check on ir.sequence through the engine before the draw (the reference ERP check_access('read') on an empty recordset, ir_sequence.py:291,301; the reference ERP has no record rule on ir.sequence); the lookup by code keeps the caller's validated current company or the shared scope, as the reference ERP's search (ir_sequence.py:302-303); the lookup by id refuses a record of a company outside the caller's selected companies, as the model's company access would on a read (test: a_sequence_of_another_company_is_not_drawn_by_id); the counter row and a new date range are then written with raw SQL under the framework's rights, as the reference ERP's _next and sudo() create (tests: base_sequences.rs, a_user_without_read_access_on_ir_sequence_cannot_draw and a_user_with_read_access_only_draws_for_each_company)";
const DEFAULTS: &str = "no record of the model is read: field defaults (ir.default through ir_default::get_model_defaults); default x2many commands check their comodel's model access (defaults.rs); field groups a later release";

/// Every public entry point of `erp-orm` that takes the transaction.
const ENTRY_POINTS: &[(&str, Class)] = &[
    (
        "field_check::base_check_write_fields",
        Unchecked(
            "reserved base field-mask preflight only: no model row is read or written and no access is granted; callers first run Records::check_access, normal writers repeat all checks. Field-mask/commit behavior is exercised by base_user_preferences and base_users_policy",
        ),
    ),
    // reads
    ("Records::cell", Checked(Refused(Read))),
    ("Records::cells", Checked(Refused(Read))),
    ("Records::value", Checked(Refused(Read))),
    ("Records::values", Checked(Refused(Read))),
    (
        "SqlUninstallGuard::evaluate",
        Unchecked(
            "requires a fully elevated System transaction and evaluates bounded counts on the guard's declared tables during addon removal",
        ),
    ),
    (
        "Transaction::report_helper_scope",
        Unchecked(
            "verifies a registered model and method and narrows permitted reads for its helper scope; reads no record when opening the scope",
        ),
    ),
    ("Records::read", Checked(Refused(Read))),
    ("Records::read_binary_bounded", Checked(Refused(Read))),
    ("Records::read_content_binary", Checked(Refused(Read))),
    ("Records::read_with", Checked(Refused(Read))),
    ("Records::read_rows", Checked(Refused(Read))),
    ("Records::fetch", Checked(Refused(Read))),
    ("Records::related", Checked(Refused(Read))),
    ("Records::reference", Checked(Refused(Read))),
    (
        "Records::read_x2many_capped",
        Unchecked(
            "superuser-mode only (data expressions, as the reference ERP's loader runs as the superuser): refuses any other environment with Access before reading (test: x2many_capped.rs, a_capped_read_refuses_a_non_superuser_environment_and_a_non_singleton); its values are those of read_with under sudo",
        ),
    ),
    ("Records::read_x2many_page", Checked(Hidden(Read))),
    ("Records::filtered_domain", Checked(Refused(Read))),
    ("Records::filtered_path", Checked(Refused(Read))),
    ("Records::filtered_values", Checked(Refused(Read))),
    ("Records::mapped_path", Checked(Refused(Read))),
    ("Records::grouped", Checked(Refused(Read))),
    ("Records::grouped_records", Checked(Refused(Read))),
    ("Records::sorted", Checked(Refused(Read))),
    ("Records::web_read", Checked(Refused(Read))),
    ("Records::get_field_translations", Checked(Refused(Read))),
    ("Records::x2many_commands", Checked(Hidden(Read))),
    ("Records::check_access", Checked(Refused(Read))),
    ("Records::has_access", Checked(Hidden(Read))),
    ("Records::filtered_access", Checked(Hidden(Read))),
    // searches and groupings
    ("Records::search", Checked(Hidden(Read))),
    ("Records::search_with", Checked(Hidden(Read))),
    ("Records::stream", Checked(Hidden(Read))),
    ("RowsStream::next", Checked(Refused(Read))),
    (
        "RowsStream::close",
        Unchecked(
            "ends a stream: marks its cursor for the CLOSE that rides the transaction's next statement; no record is read or written",
        ),
    ),
    ("Records::search_count", Checked(Hidden(Read))),
    ("Records::search_query", Checked(Hidden(Read))),
    ("SearchQuery::ids", Checked(Hidden(Read))),
    ("SearchQuery::records", Checked(Hidden(Read))),
    ("SearchQuery::count", Checked(Hidden(Read))),
    ("Records::name_search", Checked(Hidden(Read))),
    ("Records::name_search_with", Checked(Hidden(Read))),
    ("Records::search_read", Checked(Hidden(Read))),
    // the query AST: decided like `search_read` for a user, refused in superuser mode
    ("query::run", CheckedRefusesSu(Hidden(Read))),
    ("query::check", CheckedRefusesSu(Asked(Read))),
    (
        "query::__statement",
        Unchecked(
            "tests only (feature `test-support`, not enabled in this crate, so no probe here): plans like `run`, with the same access checks, refuses superuser mode, and returns the statement without running it",
        ),
    ),
    ("Records::search_after", Checked(Hidden(Read))),
    ("Records::web_search_read", Checked(Hidden(Read))),
    ("Records::web_name_search", Checked(Hidden(Read))),
    ("Records::_read_group", Checked(Hidden(Read))),
    ("Records::read_group", Checked(Hidden(Read))),
    ("Records::_read_grouping_sets", Checked(Hidden(Read))),
    ("Records::formatted_read_group", Checked(Hidden(Read))),
    (
        "Records::formatted_read_grouping_sets",
        Checked(Hidden(Read)),
    ),
    ("Records::web_read_group", Checked(Hidden(Read))),
    ("Records::read_progress_bar", Checked(Hidden(Read))),
    ("Records::search_panel_select_range", Checked(Hidden(Read))),
    (
        "Records::search_panel_select_multi_range",
        Checked(Hidden(Read)),
    ),
    // writes
    ("Records::write", Checked(Refused(Write))),
    ("Records::write_base", Checked(Refused(Write))),
    ("Records::write_values", Checked(Refused(Write))),
    ("Records::set_value", Checked(Refused(Write))),
    ("Records::assign", Checked(Refused(Write))),
    (
        "Records::update_field_translations",
        Checked(Refused(Write)),
    ),
    ("Records::web_save", Checked(Refused(Write))),
    ("Records::web_save_multi", Checked(Refused(Write))),
    ("Records::web_resequence", Checked(Refused(Write))),
    ("Records::onchange", Checked(Refused(Write))),
    ("Records::onchange_batch", Checked(Asked(Create))),
    // business keys: the write rule on the existing rows; a denied row the caller
    // cannot read is withheld
    ("Records::upsert", Checked(Withheld(Write))),
    ("Records::upsert_values", Checked(Withheld(Write))),
    ("RecordSet::upsert", Checked(Withheld(Write))),
    // expected versions name the records with their current versions in a later Conflict: the
    // caller must be able to read them (review SEC-S6)
    ("Records::expect_versions", Checked(Refused(Read))),
    // creates and deletes
    ("Records::create", Checked(Refused(Create))),
    ("Records::create_values", Checked(Refused(Create))),
    ("Records::unlink", Checked(Refused(Unlink))),
    ("Records::web_unlink", Checked(Refused(Unlink))),
    // the typed surface
    ("RecordSet::get", Checked(Refused(Read))),
    ("RecordSet::mapped", Checked(Refused(Read))),
    ("RecordSet::related", Checked(Refused(Read))),
    (
        "RecordSet::context_today",
        Unchecked(
            "reads no record: today's date in the zone of the recordset's environment; the transaction is taken only so the same call compiles in a WebAssembly component",
        ),
    ),
    ("RecordSet::filtered_domain", Checked(Refused(Read))),
    ("RecordSet::filtered", Checked(Refused(Read))),
    ("RecordSet::sorted", Checked(Refused(Read))),
    ("RecordSet::grouped", Checked(Refused(Read))),
    ("RecordSet::search", Checked(Hidden(Read))),
    ("RecordSet::search_with", Checked(Hidden(Read))),
    ("RecordSet::search_count", Checked(Hidden(Read))),
    ("RecordSet::name_search", Checked(Hidden(Read))),
    ("RecordSet::name_search_with", Checked(Hidden(Read))),
    ("RecordSet::search_read", Checked(Hidden(Read))),
    ("RecordSet::write", Checked(Refused(Write))),
    ("RecordSet::set", Checked(Refused(Write))),
    ("RecordSet::create", Checked(Refused(Create))),
    (
        "Transaction::validate_lang_code",
        Unchecked(
            "reads the active codes of res_lang to validate one language code; returns no record \
             data (a later release)",
        ),
    ),
    (
        "Transaction::has_field_access",
        Unchecked(
            "answers the reference ERP's has_field_access for the field mask of the environment it is called \
             on (the pinned policy's masks, `#[field_access]` overrides included); reads no \
             record, grants nothing and cannot elevate (a later release: the attachment access check \
             asks it for res_field)",
        ),
    ),
    ("Transaction::has_group", Unchecked(GROUP_CHECK)),
    ("Transaction::has_groups", Unchecked(GROUP_CHECK)),
    (
        "Transaction::user_has_group",
        Unchecked(
            "asks the policy whether another user is in a group, decided on that user's resolution in this transaction without handing back an environment of that user (no with_user switch A4); reads no record of any model and cannot elevate; the caller decides who may ask (res.users.has_group)",
        ),
    ),
    ("Transaction::has_any_group", Unchecked(GROUP_CHECK)),
    ("Transaction::group_membership", Unchecked(GROUP_CHECK)),
    ("Transaction::has_capability", Unchecked(GROUP_CHECK)),
    (
        "Transaction::take_tracked_changes",
        Unchecked(
            "reads no other record: it flushes and returns the raw old and new values the \
             transaction's own writes captured (a later release) for records the caller \
             already wrote; filtering the values by the reader's field access is the consumer's \
             job (the mail addon, a later release)",
        ),
    ),
    (
        "Transaction::track_external",
        Unchecked(
            "reads and writes nothing: adds old and new values the caller's own statement already \
             wrote to the transaction's tracking log, for records the caller holds; the mail \
             addon's consumer filters them by the reader's field access",
        ),
    ),
    (
        "Transaction::evaluate_guards",
        Unchecked(
            "decides a view bundle's guard plan for the environment's principal and returns only \
             booleans; it runs the engine's model read check on the root model and every model the \
             plan reads itself (tests in erp-security/tests/guard_eval.rs), reads no \
             record and cannot elevate",
        ),
    ),
    (
        "Transaction::companies",
        Unchecked(
            "reads no record: validates the environment's active companies against the subject's newest resolution",
        ),
    ),
    (
        "Transaction::store_snapshot",
        Unchecked(
            "reads no record: flushes the transaction's own writes and returns only the \
             PostgreSQL snapshot descriptor (xmin, xmax, in-progress xids) and the own xid; it \
             refuses a transaction that is not REPEATABLE READ",
        ),
    ),
    (
        "Transaction::enqueue",
        Unchecked(
            "writes one row of the core table erp_job, no record of a model: the boundary is the \
             enqueue API: the job stores the caller's own principal, run_as another \
             principal is refused unless the caller is the system (a later release elevation pending) and \
             a public or link principal is refused; the job's work is checked against that \
             principal when it runs (a later release)",
        ),
    ),
    (
        "Transaction::enqueue_many",
        Unchecked(
            "the batch form of Transaction::enqueue: the same principal capture and refusals, one \
             INSERT into the core table erp_job for all requests (a later release)",
        ),
    ),
    (
        "Transaction::grant_jobs_runtime_role",
        Unchecked(
            "changes privileges on the core job tables, reads and writes no record; only the \
             system principal with full elevation may call it, as the other core-table grants (a later release)",
        ),
    ),
    (
        "JobPrincipalResolver::admit",
        Unchecked(
            "decides which principal a stored job principal is now, reading only what the chunk's \
             own transaction already resolved for the stored subject (the ORM's principal \
             resolver); it reads no record of a model and returns the stored subject or a \
             refusal, never another principal",
        ),
    ),
    (
        "Transaction::job_queue_health",
        Unchecked(
            "counts entries in the core job queue for the selected company and job kind; requires System or jobs.admin before reading queue state (jobs_admin_ui.rs)",
        ),
    ),
    (
        "Transaction::job_hold",
        Unchecked(
            "parks one job of the core table erp_job, no record of a model; needs the job administration capability or the system principal",
        ),
    ),
    (
        "Transaction::job_resume",
        Unchecked(
            "returns one parked job of the core table erp_job to ready; same capability gate as job_hold (a later release)",
        ),
    ),
    (
        "Transaction::job_cancel",
        Unchecked(
            "cancels one job of the core table erp_job and writes its history row; same capability gate as job_hold (a later release)",
        ),
    ),
    (
        "Transaction::job_cancel_by_key",
        Unchecked(
            "cancels the live jobs of one kind and dedup key in the core table erp_job and writes their history rows, no record of a model; needs no capability because it touches only jobs whose stored principal is the caller's user (superuser mode, server code only, touches the key's jobs of any user), returns the count and never errors on a missing key",
        ),
    ),
    (
        "Transaction::job_cancel_by_keys",
        Unchecked(
            "the set-based form of job_cancel_by_key (same rules, at most 10 000 keys per call, a typed refusal beyond): cancels the live jobs of one kind and the given dedup keys in the core table erp_job, no record of a model reached only through the thread unlink cascade (`cancel_for_records`), with server-derived keys and a fixed kind",
        ),
    ),
    (
        "Transaction::job_requeue",
        Unchecked(
            "returns one dead letter of the core table erp_job to ready; same capability gate as job_hold (a later release)",
        ),
    ),
    (
        "Transaction::job_discard",
        Unchecked(
            "removes one dead letter of the core table erp_job into history; same capability gate as job_hold (a later release)",
        ),
    ),
    (
        "Transaction::job_upsert_recurring",
        Unchecked(
            "keeps the one recurring row of a schedule in the core table erp_job; only the system principal may call it, the schedule's owner has passed its own access check (a later release)",
        ),
    ),
    (
        "Transaction::job_upsert_recurring_own",
        Unchecked(
            "keeps the recurring row of a user's own schedule in the core table erp_job (ir.cron instead of a superuser switch.2 A4): only a User environment without a with_user switch, outside a block, for a kind that runs as its caller and a run_as equal to that user; never replaces another principal's row (Access); the schedule's owner has passed its own access check",
        ),
    ),
    (
        "Transaction::job_set_run_after",
        Unchecked(
            "moves the due time of a recurring row of the core table erp_job; only the system principal may call it (a later release)",
        ),
    ),
    (
        "Transaction::job_purge_history",
        Unchecked(
            "trims the history table erp_job_run; the queue's own upkeep, only the system principal may call it (a later release)",
        ),
    ),
    (
        "Transaction::job_expire_dead",
        Unchecked(
            "moves old dead letters of erp_job to history; the queue's own upkeep, only the system principal may call it (a later release)",
        ),
    ),
    (
        "Transaction::job_wake",
        Unchecked(
            "pokes the process's job runners after the commit and sends one payload-free NOTIFY; reads and writes no record (a later release)",
        ),
    ),
    (
        "Transaction::job_settings_changed",
        Unchecked(
            "the job_wake of a settings edit: called by the settings write (base ir_config_setting.rs) after a `base.jobs.*` value was stored under that write's own checks, it pokes the runners after the commit and sends one payload-free NOTIFY with the new policy's notify interval; reads and writes no record and grants nothing",
        ),
    ),
    (
        "jobs::schedule::sync_addon_schedules",
        Unchecked(
            "keeps the one erp_job row of each scheduled job kind of an installed, upgraded or uninstalled addon (core table erp_job, no record of a model) inside the module operation's transaction; refuses every principal but the system one, and only resolves the schedule's `run_as` user by external id (active internal `res.users`), never runs as the system",
        ),
    ),
    ("RecordSet::exists", Unchecked(PARITY_EXISTS)),
    ("RecordSet::try_lock_for_update", Unchecked(PARITY_LOCK)),
    ("RecordSet::new_record", Unchecked(NEW_RECORD)),
    ("RecordSet::new_with", Unchecked(NEW_RECORD)),
    ("RecordSet::default_get", Unchecked(DEFAULTS)),
    // records without a rule, on purpose
    ("Records::exists", Unchecked(PARITY_EXISTS)),
    ("Records::lock_for_update", Unchecked(PARITY_LOCK)),
    ("Records::try_lock_for_update", Unchecked(PARITY_LOCK)),
    ("Records::default_get", Unchecked(DEFAULTS)),
    ("Transaction::new_record", Unchecked(NEW_RECORD)),
    // dispatch
    ("Records::call", Unchecked(DISPATCH)),
    ("Records::web_call", Unchecked(DISPATCH)),
    ("Records::copy", Unchecked(DISPATCH)),
    ("Records::copy_data", Unchecked(DISPATCH)),
    ("Records::name_create", Unchecked(DISPATCH)),
    ("Records::action_archive", Unchecked(DISPATCH)),
    ("Records::action_unarchive", Unchecked(DISPATCH)),
    ("RecordSet::copy", Unchecked(DISPATCH)),
    ("RecordSet::copy_data", Unchecked(DISPATCH)),
    ("RecordSet::name_create", Unchecked(DISPATCH)),
    ("RecordSet::action_archive", Unchecked(DISPATCH)),
    ("RecordSet::action_unarchive", Unchecked(DISPATCH)),
    ("dispatch::call_method", Unchecked(DISPATCH)),
    ("dispatch::call_method_json", Unchecked(DISPATCH)),
    ("MethodInvoker::invoke", Unchecked(DISPATCH)),
    ("MethodCodec::call_native", Unchecked(DISPATCH)),
    ("DynSuper::call_json", Unchecked(DISPATCH)),
    (
        "Transaction::extension",
        Unchecked(
            "per-transaction state slot of a layer above the ORM (the WASM host's instance pool): no record is read or written",
        ),
    ),
    ("Transaction::poison", Unchecked(TX_CONTROL)),
    (
        "Transaction::require_transaction_retry",
        Unchecked(
            "transaction control for the caller's own transaction: keeps the first whole-transaction retry reason after an operation savepoint rolls back, so commit refuses with that reason; no record access or elevation",
        ),
    ),
    (
        "Transaction::bind_idempotency_key",
        Unchecked(
            "transaction state: stores the Idempotency-Key the RPC service already claimed for this call on the caller's own transaction, after checking its canonical UUID form and that none is bound; reads and writes no record and grants nothing",
        ),
    ),
    ("Super::call", Unchecked(DISPATCH)),
    (
        "AsyncComputeSuper::call",
        Unchecked(
            "compute chains run with compute_sudo semantics decided by the field (SPEC-COMP); their reads and writes go through the rows above",
        ),
    ),
    (
        "Exposed::call",
        Unchecked(
            "RPC exposure table: runs an exposed method through dispatch (scope allowlist at RPC dispatch, DN §5); the method's record entry points are rows here",
        ),
    ),
    (
        "DataCallable::call",
        Unchecked(
            "data-callable level of the exposure table: runs a method named by a <function> of a data file through its binder (the module operation's principal); the method's record entry points are rows here",
        ),
    ),
    // the transaction itself
    // public trait methods that take the transaction (the implementations are the public items of
    // `erp-security`; the traits' methods are the API a new implementor must satisfy)
    (
        "PolicyProvider::rebuild_private",
        Unchecked(
            "builds the policy snapshot from the policy tables in the transaction's own view \
             (SEC-018): the policy itself is read as System by design, no record is read for a caller",
        ),
    ),
    (
        "PrincipalResolver::re_resolve",
        Unchecked(
            "re-reads the subjects' groups and companies after a membership change (SEC-018): \
             principal resolution is System by design, the result is the caller's own resolution",
        ),
    ),
    // pure descriptions that take the transaction by shared reference
    (
        "Records::fields_get",
        Unchecked(
            "describes the registry's fields (the reference ERP fields_get): no record is read; field groups \
             arrive with a later release",
        ),
    ),
    (
        "Records::optimize_domain_in",
        Unchecked(
            "rewrites a domain against the registry and the transaction's settings: no record is \
             read",
        ),
    ),
    (
        "Transaction::with_monthly_point_plans",
        Unchecked(
            "checks registered table metadata in pg_class and temporarily changes the transaction's plan_cache_mode for point writes. It reads no business records and the callback retains the caller's access checks",
        ),
    ),
    (
        "Transaction::with_reporting_schema",
        Unchecked(
            "sets and restores a fixed transaction-local search path and JIT mode; the callback uses the transaction's ordinary access checks and SQL guards",
        ),
    ),
    ("Transaction::query", Unchecked(RAW_SQL)),
    ("Transaction::query_each", Unchecked(RAW_SQL)),
    ("Transaction::query_typed", Unchecked(RAW_SQL)),
    ("Transaction::execute", Unchecked(RAW_SQL)),
    ("Transaction::batch", Unchecked(RAW_SQL)),
    ("Transaction::open", Unchecked(TX_CONTROL)),
    (
        "Transaction::preflight_native_catalog_sources",
        Unchecked(
            "native lifecycle metadata inspection on the held idle connection; requires the fully elevated System principal before metadata SQL, reads PostgreSQL source identity only and no application record, refuses configured signals before automatic BEGIN reads (test: system_only_entry_points.rs, native_catalog_preflight_requires_system_and_idle_state)",
        ),
    ),
    (
        "wasm_abi1::wasm_abi1_check_fields",
        Unchecked(
            "admission pre-check of explicit field names before the WASM ABI1 host decodes values: reads and writes no record and returns only Ok or an error; when it must refuse (a native-typed field) it first runs the model/record/field access checks so a denied caller sees the access error, and otherwise it decides nothing, because the read, create or write that follows is checked by the engine (callers: compute.rs, erp-wasm-host adapter; test: wasm_native_compute_component.rs, native_fields_package_compute_refuses_native_metadata_after_acl)",
        ),
    ),
    (
        "wasm_abi1::wasm_abi1_check_call",
        Unchecked(
            "refusal-only guest CRUD JSON admission; performs no record mutation and grants no access; native diagnostics first run existing model/record/field checks; normal dispatch independently authorizes admitted calls (test: wasm_dispatch_component::guest_native_only_chains_refuse_native_values_before_mutation)",
        ),
    ),
    ("Transaction::commit", Unchecked(TX_CONTROL)),
    ("Transaction::commit_pipelined", Unchecked(TX_CONTROL)),
    ("Transaction::rollback", Unchecked(TX_CONTROL)),
    ("Transaction::savepoint", Unchecked(TX_CONTROL)),
    ("Transaction::savepoint_outcome", Unchecked(TX_CONTROL)),
    ("Transaction::after_commit", Unchecked(TX_CONTROL)),
    ("Transaction::capture_statements", Unchecked(TX_CONTROL)),
    ("Transaction::clear_notices", Unchecked(NOTICE_CHANNEL)),
    ("Transaction::ensure_image_policy", Unchecked(IMAGE_LIMITS)),
    ("Transaction::set_image_policy", Unchecked(IMAGE_LIMITS)),
    ("Transaction::post_notice", Unchecked(NOTICE_CHANNEL)),
    ("Transaction::take_notices", Unchecked(NOTICE_CHANNEL)),
    (
        "Transaction::take_html_reports",
        Unchecked(
            "transfers attempt-local sanitizer diagnostics containing only field identities and removal metadata, never stored record contents; no access grant or mutation",
        ),
    ),
    (
        "Transaction::require_strict_html",
        Unchecked(
            "only increases HTML rejection for this transaction attempt; cannot relax policy or authorize a write",
        ),
    ),
    (
        "Transaction::set_company_check_chunk_for_tests",
        Unchecked(TX_CONTROL),
    ),
    (
        "Transaction::reset_default_get_count",
        Unchecked(TX_CONTROL),
    ),
    (
        "Transaction::set_copy_limits_for_tests",
        Unchecked(TX_CONTROL),
    ),
    ("Transaction::set_precision", Unchecked(TX_CONTROL)),
    ("Transaction::set_cursor_limit", Unchecked(TX_CONTROL)),
    (
        "Transaction::begin_base_install",
        Unchecked(
            "install-state flag of the transaction object (no record read or written); turning it on needs the Orm's one-time grant and a transaction opened as System",
        ),
    ),
    (
        "Transaction::end_base_install",
        Unchecked("install-state flag of the transaction object (no record read or written)"),
    ),
    (
        "Transaction::base_install_scope",
        Unchecked(
            "scoped base-install RAII guard on the transaction object (no record read or written); requires Orm's one-time grant and a transaction opened as System",
        ),
    ),
    (
        "Transaction::taint_connection",
        Unchecked(
            "marks the transaction's connection to be closed instead of pooled (no record read or written)",
        ),
    ),
    (
        "Transaction::taint_cancelled_for_tests",
        Unchecked(TX_CONTROL),
    ),
    ("Transaction::poison_for_tests", Unchecked(TX_CONTROL)),
    (
        "Transaction::inject_commit_fault",
        Unchecked("test fault injection (feature test-faults)"),
    ),
    (
        "Transaction::flight_for_tests",
        Unchecked("test hook for the pipelined-flight error rules (feature test-faults)"),
    ),
    (
        "Transaction::query_each_for_tests",
        Unchecked("test hook for the streamed-statement error rules (feature test-faults)"),
    ),
    (
        "Transaction::refuse_next_row_for_tests",
        Unchecked("test hook making the next fetched row read as malformed (feature test-faults)"),
    ),
    (
        "Transaction::isolated_for_tests",
        Unchecked(
            "test hook running work in an isolated scope (feature test-faults); work's own calls are rows here",
        ),
    ),
    (
        "Transaction::raw_row_identity_for_tests",
        Unchecked(
            "test hook comparing raw-row and driver-row reads of one statement (feature test-faults)",
        ),
    ),
    ("Transaction::flush", Unchecked(TX_CONTROL)),
    (
        "Transaction::historical_scan_slot",
        Unchecked(
            "Waits for a process-local scan permit when writers contend on the primary. It reads no records and grants no access to them.",
        ),
    ),
    (
        "Transaction::raw_statements_only",
        Unchecked(
            "borrowing scope that only restricts record operations; no record data read or written",
        ),
    ),
    (
        "Transaction::hook_scope",
        Unchecked(
            "borrowing scope that refuses transaction-ending calls and transaction-control SQL inside a hook chain; reads and writes no record",
        ),
    ),
    (
        "Transaction::pure_methods",
        Unchecked(
            "borrowing scope that refuses SQL, record, control and environment effects except the named metadata method chains; reads and writes no record itself (login selection hooks)",
        ),
    ),
    ("Transaction::flush_fields", Unchecked(TX_CONTROL)),
    ("Transaction::flush_model", Unchecked(TX_CONTROL)),
    ("Transaction::invalidate_all", Unchecked(TX_CONTROL)),
    ("Transaction::invalidate_model", Unchecked(TX_CONTROL)),
    ("Transaction::invalidate_records", Unchecked(TX_CONTROL)),
    (
        "Records::modified_external",
        Unchecked(
            "trusted native notification after caller-owned SQL: no authorization by design, no source write or right granted; registry/provenance admission and unchanged-relation dependency traversal only",
        ),
    ),
    (
        "Transaction::protecting",
        Unchecked(
            "protects fields from recomputation while `work` runs; `work`'s own calls are rows here",
        ),
    ),
    (
        "Transaction::mark_policy_dirty",
        Unchecked(
            "marks the policy and memberships for rebuild and re-resolution after core SQL writes (DN §3.4): engine state, over-invalidation only",
        ),
    ),
    (
        "Transaction::mark_scoped_id",
        Unchecked(
            "savepoint-scoped id set keyed by a caller-private marker type (a later release): records an id in memory; no records read or written",
        ),
    ),
    ("Transaction::ormcache", Unchecked(ORMCACHE)),
    ("Transaction::ormcache_get", Unchecked(ORMCACHE)),
    ("Transaction::ormcache_add", Unchecked(ORMCACHE)),
    ("Transaction::ormcache_arc", Unchecked(ORMCACHE)),
    ("Transaction::invalidate_ormcache", Unchecked(ORMCACHE)),
    ("Transaction::install_signal", Unchecked(SIGNAL)),
    (
        "Transaction::open_installing_signal",
        Unchecked(MODULE_OPERATION),
    ),
    ("Transaction::switch_orm", Unchecked(MODULE_OPERATION)),
    ("Transaction::manage_operation", Unchecked(MODULE_OPERATION)),
    ("Transaction::operation_commit", Unchecked(MODULE_OPERATION)),
    (
        "Transaction::operation_commit_classified",
        Unchecked(MODULE_OPERATION),
    ),
    (
        "Transaction::operation_rollback",
        Unchecked(MODULE_OPERATION),
    ),
    (
        "Transaction::operation_switch_orm",
        Unchecked(MODULE_OPERATION),
    ),
    (
        "Transaction::operation_bind_actor",
        Unchecked(MODULE_OPERATION),
    ),
    ("model_hooks::call_init", Unchecked(MODULE_OPERATION)),
    (
        "model_hooks::call_register_hook",
        Unchecked(MODULE_OPERATION),
    ),
    (
        "Transaction::call_authenticated_hook",
        Unchecked(
            "System-only private dispatch, rebinding the hook and its res.users singleton to the resolved authenticated user; the hook's record operations run under that user's policy (system_only_entry_points.rs)",
        ),
    ),
    (
        "Transaction::call_selection_callback",
        Unchecked(MODULE_OPERATION),
    ),
    (
        "Transaction::call_selection_callback_in_company",
        Unchecked(MODULE_OPERATION),
    ),
    (
        "Transaction::grant_signal_request_role",
        Unchecked(ROLE_GRANT),
    ),
    ("Transaction::grant_node_role", Unchecked(ROLE_GRANT)),
    (
        "Orm::replay_outbox",
        Unchecked(
            "owner-side service opens its own fully elevated System transaction to read the private event outbox and advance a consumer cursor atomically with its callback (outbox_delivery.rs); it serves no requesting record principal",
        ),
    ),
    (
        "Transaction::install_event_schema",
        Unchecked(
            "operator-only event schema/catalog DDL, no business model record access; requires the fully elevated System principal before advisory lock or SQL (test: system_only_entry_points.rs, install_event_schema_refuses_a_user_before_sql); System installation shape/idempotence covered by event_schema.rs",
        ),
    ),
    (
        "Transaction::ensure_event_partitions",
        Unchecked(
            "operator-only event catalog admission and partition DDL, no business model record access; requires the fully elevated System principal before advisory lock or SQL (test: system_only_entry_points.rs, ensure_event_partitions_refuses_a_user_before_sql); System upkeep covered by event_schema.rs, upkeep_recreates_a_missing_partition",
        ),
    ),
    (
        "Transaction::install_audit_schema",
        Unchecked(
            "operator-only audit table DDL, no business model record access; requires the fully elevated System principal before advisory lock or SQL (test: system_only_entry_points.rs, install_audit_schema_refuses_a_user_before_sql); installation shape, window and forged-shape refusal covered by audit_store.rs",
        ),
    ),
    (
        "Transaction::install_audit_chain_schema",
        Unchecked(
            "owner-only closed chain DDL; System/full admission before SQL is covered by audit_chain_schema.rs, chain_installer_requires_system_before_sql",
        ),
    ),
    (
        "Transaction::initialize_audit_chain",
        Unchecked(
            "owner-only explicit epoch initialization; System/full admission before SQL is covered by audit_chain_epochs.rs, epoch_operations_require_system_before_sql",
        ),
    ),
    (
        "Transaction::seal_audit_batch",
        Unchecked(
            "owner-only safe-prefix sealing; System/full before SQL, real owner isolation and rollback are covered by audit_sealer.rs and audit_sealer_concurrency.rs",
        ),
    ),
    (
        "Transaction::verify_audit_chain",
        Unchecked(
            "operator-only read of the audit chain, its seals and anchors, no business model record access and nothing written; System/full admission before SQL is covered by audit_verify.rs, admission_and_isolation_are_explicit",
        ),
    ),
    (
        "Transaction::new_audit_chain_epoch",
        Unchecked(
            "owner-only linked epoch transition; System/full admission before SQL is covered by audit_chain_epochs.rs, epoch_operations_require_system_before_sql",
        ),
    ),
    (
        "Transaction::ensure_audit_partitions",
        Unchecked(
            "operator-only audit partition DDL, no business model record access; requires the fully elevated System principal before advisory lock or SQL (test: system_only_entry_points.rs, ensure_audit_partitions_refuses_a_user_before_sql); upkeep covered by audit_store.rs, install_makes_thirty_two_partitions_and_is_idempotent",
        ),
    ),
    (
        "Transaction::audit_attachment_claim",
        Unchecked(
            "doc-hidden owner-only claim audit: validates the phase, then before setting the CLI origin reads two booleans (whether the session role owns ir_blob_owner_claim, and whether the claim id exists) and refuses with Access or Programming, leaving the origin unchanged; reads no business model record and writes only the caller's own audit buffer (tests: base_attachment_recovery.rs, claim_audit_refuses_a_request_role and claim_audit_refuses_an_unknown_claim_without_relabelling)",
        ),
    ),
    ("Transaction::audit_auth", Unchecked(AUDIT_RECORD)),
    ("Transaction::audit_call", Unchecked(AUDIT_RECORD)),
    ("Transaction::audit_origin", Unchecked(AUDIT_RECORD)),
    (
        "Transaction::migrate_company_dependent",
        Unchecked(
            "native pre-migration helper: refuses every transaction that is not the superuser's (Access, before the first statement or lock) and then converts one declared company-dependent scalar column under table and schema locks; it reads and writes no record through the ORM (test: company_dependent_schema_migration.rs, limits_and_authority_refuse_without_changing_scalar_data)",
        ),
    ),
    ("Transaction::selection_labels", Unchecked(SELECTION_LABELS)),
    (
        "Transaction::selection_labels_for_lang",
        Unchecked(SELECTION_LABELS),
    ),
    (
        "Transaction::admit_html_translation",
        Unchecked(
            "runs the HTML sanitizer over one translation text for the translation importer (erp-data i18n save), which has already been authorized by its own caller; reads and writes no record, changes no cache and no storage, and returns the admitted text (tests: translation_save.rs,)",
        ),
    ),
    (
        "Transaction::grant_audit_reader_role",
        Unchecked(
            "operator-only privilege publication on the audit event objects, reads and writes no record of a model; refused to every principal but System with full elevation before any statement (test: system_only_entry_points.rs, grant_audit_reader_role_refuses_a_user_transaction); publication behaviour in audit_reader_roles.rs",
        ),
    ),
    (
        "AuditReaderConnection::access_changes",
        Unchecked(AUDIT_READER),
    ),
    (
        "audit::store::prepare_access_audit",
        Unchecked(
            "Checks the audit store before a governed write. Returns readiness only and never returns record data.",
        ),
    ),
    (
        "governed_account::lock_access_protection",
        Unchecked(
            "Serializes checks against the access protection switch before changing credentials or authority. No user records are returned.",
        ),
    ),
    (
        "governed_account::require_account_authority",
        Unchecked(
            "Checks the original actor's steward authority over the target. Returns a denial or unit, never account data.",
        ),
    ),
    ("AuditReader::search", Unchecked(AUDIT_READER)),
    ("AuditReader::export", Unchecked(AUDIT_READER)),
    ("AuditReader::read", Unchecked(AUDIT_READER)),
    ("Transaction::take_audit_attempt", Unchecked(AUDIT_RECORD)),
    (
        "Transaction::audited_superuser_env",
        Unchecked(AUDIT_ELEVATION),
    ),
    (
        "Transaction::audited_unscoped_sudo",
        Unchecked(AUDIT_ELEVATION),
    ),
    (
        "Transaction::elevated",
        Unchecked(
            "opens a scoped elevation block and records the elevation before the body; reads and writes no record itself: the body's record operations are rows of this table and pass the engine with the block's environment, which the compiled policy decides by the scope; refused before the body in a read-only transaction without a read-audit owner, for an invalid scope, a lifted rule the policy refuses or a caller outside its block (tests: principal_block.rs, principal_policy.rs)",
        ),
    ),
    (
        "Transaction::set_next_block_seq_for_tests",
        Unchecked("test hook setting the next elevation block number (feature test-faults)"),
    ),
    (
        "Transaction::exhaust_tx_serial_for_tests",
        Unchecked(
            "test hook making this transaction's next serial come from an exhausted counter (feature test-faults)",
        ),
    ),
    (
        "Transaction::grant_event_runtime_role",
        Unchecked(
            "operator-only event REVOKE/GRANT DDL, no business model record access; check_grantee first requires the fully elevated System principal before SQL (test: system_only_entry_points.rs, grant_event_runtime_role_refuses_a_user_before_sql), then validates the grantee (test: event_grants.rs, grant_refuses_the_owner_public_and_a_missing_table)",
        ),
    ),
    (
        "Transaction::grant_node_feature_roles",
        Unchecked(ROLE_GRANT),
    ),
    ("Transaction::grant_vacuum_role", Unchecked(ROLE_GRANT)),
    (
        "FeatureBinding::snapshot_in",
        Unchecked("bounded membership metadata through isolated helper; no business data"),
    ),
    (
        "FeatureBinding::protect_in",
        Unchecked("validated binding provenance plus serving check; caller owns transaction guard"),
    ),
    (
        "Transaction::revoke_vacuum_request_role",
        Unchecked(ROLE_GRANT),
    ),
    ("Transaction::notify_once", Unchecked(SIGNAL)),
    ("Transaction::signal_bump", Unchecked(SIGNAL)),
    ("Transaction::signal_compact", Unchecked(SIGNAL)),
    ("Transaction::signal_generations", Unchecked(SIGNAL)),
    (
        "Transaction::discard_vault_grant",
        Unchecked("removes existing authority after role revocation; cannot add authority"),
    ),
    (
        "Transaction::without_vault_keys",
        Unchecked(
            "suspends all native vault grants while invoking user-authored code and invalidates clear cached values",
        ),
    ),
    (
        "Transaction::bind_vault_key",
        Unchecked(
            "verified session or job key for the transaction's interactive subject and live epoch; native only",
        ),
    ),
    (
        "Transaction::bind_locked_vault",
        Unchecked("verified member, does not grant a key; native only"),
    ),
    (
        "Transaction::reseal_vault",
        Unchecked(
            "native owner operation under exclusive lifecycle fence, decrypts only registered vault columns and returns no business values",
        ),
    ),
    (
        "Transaction::vault_ticket",
        Unchecked(
            "wraps a live member grant for the durable scheduler, without returning clear key material",
        ),
    ),
    (
        "Transaction::bind_vault_ticket",
        Unchecked("unseals a verified job claim into its matching member and epoch only"),
    ),
    ("Transaction::init_models", Unchecked(SCHEMA)),
    ("Transaction::init_models_with", Unchecked(SCHEMA)),
    (
        "Transaction::check_keyed_columns",
        Unchecked(
            "compares the catalog type of the columns of `encrypted_if_keyed` fields with the node's field keys when the module system loads a database; reads pg_attribute only, no record of a model is read for a caller",
        ),
    ),
    ("Transaction::init_sql_objects", Unchecked(SCHEMA)),
    (
        "Transaction::init_sql_objects_subset",
        Unchecked(
            "the subset form of init_sql_objects for an addon schema step with no model table, called by the module executor (erp-modules system.rs) on its install transaction; DDL of declared SQL objects, no record of a model is read for a caller",
        ),
    ),
    (
        "Transaction::refuse_deferred_sql_objects",
        Unchecked(
            "end-of-lifecycle check of the module executor: reads the registry, the SQL-object provenance table and the PostgreSQL catalog and refuses absent or stale objects and unsafe grants; installs nothing and reads no record of a model",
        ),
    ),
    (
        "Transaction::verify_sql_object_publication",
        Unchecked(
            "read-only check of the installed SQL-object graph and its effective privileges against the registry, called at server start-up and node admission (erp-cli human.rs); takes the exclusive schema lock for its transaction (erp-orm schema_sqlobj.rs) and reads the provenance table and the PostgreSQL catalog, no record of a model",
        ),
    ),
    (
        "Transaction::reconcile_sql_object_grants",
        Unchecked(
            "brings the GRANT/REVOKE of declared SQL objects to their declaration when runtime grants are published (erp-cli human.rs grant_runtime_with_registry, reached from erp db init, erp db publish-grants, the browser module lifecycle and the CLI module operations in addon_life.rs); server start-up only verifies; DDL, not a record operation; never creates or replaces an object and refuses unsafe grants",
        ),
    ),
    (
        "Transaction::operation_reopen_locked",
        Unchecked(
            "lock-first reopening of the guarded uninstall's preparation, called only by the module executor's SQL uninstall guard (erp-modules system/sql_uninstall.rs) on its own operation transaction; refuses a foreign operation control, any principal but System with full elevation, a hook scope and a transaction that already wrote (test: sql_objects_uninstall.rs lock_first_opening_refuses_foreign_control_and_prior_mutations); takes advisory and table locks, reads and writes no record of a model",
        ),
    ),
    (
        "Transaction::plan_sql_object_removal",
        Unchecked(
            "plans the RESTRICT drops of the SQL objects an uninstall removes, called only by the module executor's uninstall (erp-modules system.rs) under its operation control; refuses a foreign control, an unmanaged transaction and any principal but System with full elevation; reads the registry, the SQL-object provenance table and the PostgreSQL catalog, runs no DDL and reads no record of a model",
        ),
    ),
    (
        "Transaction::apply_sql_object_removal",
        Unchecked(
            "runs a removal plan in the transaction that made it (refused in another one, test: sql_objects_uninstall.rs removal_plan_of_another_transaction_is_refused), called only by the module executor's uninstall (erp-modules system.rs) under its operation control, with the same control and principal refusals as the plan; DDL (DROP ... RESTRICT) and provenance rows, no record of a model",
        ),
    ),
    ("reflection::reflect_models", Unchecked(SCHEMA)),
    ("core_ddl::run", Unchecked(SCHEMA)),
    ("core_ddl::run_deferred", Unchecked(SCHEMA)),
    ("core_ddl::pending", Unchecked(SCHEMA)),
    (
        "defaults::add_missing_defaults_batch",
        Unchecked(
            "benchmark export (__bench) of the create path's defaults step; the create that runs it is checked",
        ),
    ),
    (
        "company_default_for::apply_declared_defaults",
        Unchecked(
            "writes the declared default of every res.company field declared company_default_for as ir.default(target, no user, company = given row, no condition) for the given companies that have no such row; superuser mode scoped to the declared targets and the given rows; called by base from res.company's init hook (install path, System) and after its create override, which checks create access first; returns nothing (test: company_default_for.rs, declared_defaults_are_idempotent_and_reach_archived_companies)",
        ),
    ),
    // ir.default and sequences
    (
        "ir_default::get_model_defaults",
        Unchecked(
            "raw SQL as the reference ERP's _get_model_defaults (ir_default.py:174-195, execute_query)",
        ),
    ),
    (
        "ir_default::discard_records",
        Unchecked(
            "called by unlink after the records' own check; the reference ERP runs it as superuser (models.py:3691 ir.default sudo(), :3788)",
        ),
    ),
    (
        "ir_default::get",
        Gap(
            "raw SQL; the reference ERP's _get searches ir.default with the caller's rules (ir_default.py:140-172); owner of ir.default (a later release / base)",
        ),
    ),
    (
        "ir_default::set",
        Gap(
            "raw SQL with hand-written ir.access.csv:34-36 checks (group_user own rows, group_system all, field write access; a later release); addon ir.access rows and record rules on ir.default are not seen; moves to the create/write path when ir.default becomes a model (a later release)",
        ),
    ),
    (
        "ir_default::discard_values",
        Gap(
            "raw SQL with hand-written checks (group_user may delete only own rows, else Access, as unlink does; a later release); addon ir.access rows and record rules are not seen; moves to search().unlink() when ir.default becomes a model (a later release)",
        ),
    ),
    (
        "sequence::standard_next",
        Unchecked(
            "read-only inspection of the counter of a sequence or date range after checking record read access, tested in base_sequences.rs",
        ),
    ),
    ("sequence::next_by_code", Unchecked(SEQUENCE_DRAW)),
    (
        "sequence::next_by_code_with_clock",
        Unchecked(SEQUENCE_DRAW),
    ),
    (
        "sequence::next_by_code_with_wait_mode",
        Unchecked(SEQUENCE_DRAW),
    ),
    (
        "Transaction::visible_under_company_restriction",
        Unchecked(
            "a probe for core services that decide for a human in a transaction running under another policy (the administrator password reset): returns which of the given ids the named principal sees under the model's generated company restriction; it only narrows, grants nothing and writes nothing, refuses an elevated or System principal and a company outside the principal's companies; not an addon API",
        ),
    ),
    (
        "delta::apply_synchronous",
        Unchecked(
            "writes one adapter-owned projection table (not a model: no ordinary model or RPC access, no record rule) from a netted batch the consumer built inside its own checked source write; returns only the applied measures to that consumer; the access proof of each consumer table is its adapter's reviewed design",
        ),
    ),
    ("sequence::draw_by_code", Unchecked(SEQUENCE_DRAW)),
    ("sequence::draw_by_id", Unchecked(SEQUENCE_DRAW)),
    ("sequence::next_by_id", Unchecked(SEQUENCE_DRAW)),
    (
        "sequence::next_by_id_with_wait_mode",
        Unchecked(SEQUENCE_DRAW),
    ),
];

/// The audit trail's recording entry points: they touch no model record and read none;
/// they only buffer ids, enums and counts in the caller's own transaction attempt, written with its
/// audit row at commit.
const AUDIT_READER: &str = "reads audit entries from the restricted audit store, authorized by its own checks and not by the probe model: the original authenticated caller's `audit.read` capability, read access to the entry model and its fields, then the caller's current access to every audited target row before the row is returned; a System transaction has no reader and is refused (tests: audit_reader_access.rs, audit_reader_projection_uses_real_current_access_for_every_surface and audit_reader_revocation_company_scope_and_unavailable_reader_fail_closed)";

const SELECTION_LABELS: &str = "returns the (value, label) pairs the registry declares for one static selection field, translated through ir.model.fields.selection with a raw statement, whoever asks: it is the `selection` list `fields_get` shows every user; no record of a business model is read (test: fields_scalar_selection_i18n.rs, spec_field_105_static_selection_labels_follow_context_language)";

const AUDIT_RECORD: &str = "records into the caller's own transaction buffer only (typed ids, enums and counts, no record data read or written); refuses before any statement when the audit store is not ready or the transaction cannot write (tests: audit_store.rs, a_store_that_is_not_ready_refuses_before_any_statement and a_read_only_transaction_refuses_lifecycle_events)";

/// The two audited elevation entry points: `Env::sudo(true)` is already public to core code, these
/// add the recording the audit trail needs before the elevated environment exists.
const AUDIT_ELEVATION: &str = "returns the given environment in superuser mode, as the public `Env::sudo(true)` does, after recording the elevation (reason, cause, original attribution) for the transaction's audit row; an environment of a scoped elevation block is refused before anything is recorded; the recording refuses first when the store is not ready or the transaction is read-only (tests: server_actions.rs flagged_action_runs_as_superuser_and_is_audited; audit_store.rs unscoped_sudo_is_audited_per_call)";

/// Every native opening of an encrypted field goes through the current request's
/// ring, apart from the explicitly authorized whole-vault re-seal.
#[test]
fn stored_value_open_sites_are_listed() {
    let found = workspace_sites(scan::sealed_value_sites);
    let expected = [
        ("erp-orm/field_encryption.rs::open_cell", 1),
        ("erp-orm/field_encryption.rs::open_stored_cell", 1),
        ("erp-orm/field_encryption/blind.rs::fill_blind_index", 1),
        ("erp-orm/field_encryption/sync.rs::reseal_vault_columns", 1),
        ("erp-orm/field_encryption/vault.rs::bind_vault_ticket", 1),
        ("erp-orm/search.rs::cache_row", 1),
        ("erp-orm/upsert.rs::decode_column", 1),
        ("erp-orm/write.rs::write_dirty_run", 2),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_owned(), v))
    .collect();
    assert_eq!(
        found, expected,
        "review the key authority of each stored-value open"
    );
}

/// Every `sudo(true)` call site outside tests (`<crate>/<file>::<function>`, how many): why it may
/// leave the engine. replaces them with scoped elevation blocks where it can.
const SUDO_SITES: &[(&str, usize, &str)] = &[
    (
        "ai_base/implementation.rs::assigned_owner",
        1,
        "Counts whether the colleague the caller assigned works in the project's company. Only a refusal leaves the check; the caller may not read other user accounts.",
    ),
    (
        "erx/work/inbox.rs::scan",
        1,
        "Maintain internal case history for company documents visible to the caller. Case actions recheck write access and lock the source document.",
    ),
    (
        "erx/lib.rs::append_receipt",
        1,
        "Append a server-derived receipt after checking the salesperson, quotation and internal activity under the caller's permissions.",
    ),
    (
        "survey/invite.rs::issue",
        1,
        "Only the survey manager can issue a link for a locked, validated questionnaire. The issuer and company come from the authenticated environment.",
    ),
    (
        "survey/invite.rs::action_revoke",
        1,
        "Only revokes the invitation after checking manager access to the owning survey and locking both records.",
    ),
    (
        "survey/public.rs::complete",
        1,
        "Saves validated answers for the locked survey, consumes only its verified invitation and drops elevation before invoking completion extensions.",
    ),
    (
        "calendar/conflicts.rs::conflict_choice",
        1,
        "After locking the attendee's calendar event by company and organizer, records only the chosen resolution of its conflict; no foreign event or attendee is writable.",
    ),
    (
        "calendar/conflicts.rs::sync_conflict",
        1,
        "Synchronizes conflict rows belonging to the organizer's locked event in the selected company; the server derives the conflict and issue targets.",
    ),
    (
        "calendar/meetings.rs::admin",
        1,
        "Binds writes to a selected company of the caller. Creation sets the session user as organizer; update and cancel lock the organizer's event and revision, and only a Settings administrator may cancel for an organizer who can no longer sign in to that company; RSVP locks the caller's own invitations on that event or on the later events of its series.",
    ),
    (
        "crm/history.rs::close",
        1,
        "Closes the open stage-history interval for the lead being transitioned by its authorized caller, using the lead ID and server timestamp.",
    ),
    (
        "crm/history.rs::open",
        1,
        "Adds a stage-history interval for the freshly created or transitioned lead. The source lead, stage and time come from that authorized operation.",
    ),
    (
        "crm/lifecycle.rs::create",
        1,
        "Reads the freshly created lead to capture its routing result; checks linked objects in the caller's environment before recording the initial stage.",
    ),
    (
        "crm/reporting.rs::track_changes",
        1,
        "Appends the fixed before/after reporting snapshot derived from an authorized lead mutation, without allowing a client to supply history rows.",
    ),
    (
        "crm/routing.rs::route_new",
        1,
        "Routes the new lead within its company using eligible active internal members of the selected team; its private lookup does not expose the directory.",
    ),
    (
        "crm/routing.rs::user_in_company",
        1,
        "Checks only whether a routing candidate belongs to the lead's company; returns a boolean to the rule evaluator.",
    ),
    (
        "crm/routing/membership.rs::apply_member",
        1,
        "Applies the internal team membership operation after validation of the team, active internal candidate and salesperson role; the caller does not acquire user administration access.",
    ),
    (
        "sign/workflow.rs::remove_document",
        1,
        "After write access to the draft request or the template is checked and its row is locked, deletes one PDF row that belongs to it, with its file. Nobody has a delete right on these rows.",
    ),
    (
        "documents_sign/lib.rs::link",
        1,
        "Inserts only the request/document/version link of a request that Sign made under the caller's rights. Both callers, a new request and its duplicate, first check that the caller may write the document.",
    ),
    (
        "helpdesk/bridge.rs::_helpdesk_finish_followup",
        1,
        "Checks ticket and linked-document write access and organization equality before serializing and saving the fixed follow-up association.",
    ),
    (
        "helpdesk/bridge.rs::_helpdesk_public_milestones",
        1,
        "Private callback used after portal ticket admission; rechecks ticket scope and reads only the supported linked documents' public milestones.",
    ),
    (
        "helpdesk/inbound.rs::notify_customer",
        1,
        "Resolves portal or employee membership for the contacts of this ticket, and whether its company has the employees' menu, to deliver its notification; no user directory is returned.",
    ),
    (
        "helpdesk/inbound/delivery.rs::receive",
        1,
        "The authenticated mailbox fixes the company. The delivery service deduplicates mail and validates sender and reply associations before storing a ticket update or quarantining the message.",
    ),
    (
        "helpdesk/policy.rs::assign",
        1,
        "Ranks only candidates already eligible for the target company and team; protected workload reads determine assignment on that ticket.",
    ),
    (
        "helpdesk/policy.rs::company_agents",
        1,
        "Finds active internal Helpdesk agents in the ticket's company for restricted routing and staffing operations.",
    ),
    (
        "helpdesk/policy.rs::eligible",
        1,
        "Checks that the candidate is active, internal and belongs to the authorized company/team before including them in an assignment.",
    ),
    (
        "helpdesk/portal.rs::public_env",
        1,
        "Builds a new company-scoped service context for the explicit portal projection; ticket access is established by reporter identity or an authorized customer grant, and staff-only fields are excluded.",
    ),
    (
        "helpdesk/staffing.rs::action_apply",
        1,
        "Rechecks actor and target write access and eligible teams before saving the specific staffing fields from the wizard.",
    ),
    (
        "helpdesk/staffing.rs::picker",
        2,
        "Checks target write access and the team fence; resolves user labels for eligible candidates without exposing unrestricted staff records.",
    ),
    (
        "helpdesk/workflow.rs::managed_write",
        1,
        "Writes only server-maintained fields after the ticket workflow's actor, record and transition checks.",
    ),
    (
        "helpdesk/workflow.rs::transition",
        1,
        "Creates the transition's service-level cycle from the locked and authorized ticket; direct cycle writes remain protected.",
    ),
    (
        "helpdesk/workflow.rs::write",
        1,
        "After the caller's checked write on this ticket, which may have moved it to a team whose tickets they do not read, assigns it within its team, removes followers who lost ticket access and records its public status.",
    ),
    (
        "hr_expense/accounting.rs::publish_actuals",
        1,
        "After Finance posts or reverses the locked claim, links only its own generated expense ledger items to that claim and department with defaults stripped.",
    ),
    (
        "hr_expense/workflow.rs::residual",
        1,
        "Reads the residual on the service-maintained payable or advance asset journal item of a readable claim or advance and returns only the outstanding amount.",
    ),
    (
        "hr_expense/workflow.rs::update",
        1,
        "Private mutation after the submitter, approver or Finance actor, company, state and locked source checks; each caller supplies only its transition's fixed managed fields.",
    ),
    (
        "hr_leave/request.rs::owned",
        1,
        "Applies checked workflow changes to one locked request in its employee's company; ownership, reviewer role, separation of approvers and request state restrict the operation, whose slots and fields are server computed.",
    ),
    (
        "hr_timesheet/actions.rs::_check_timesheet_analytics",
        1,
        "The project constraint reads its own protected distribution solely to validate its selected accounts for the project's company in the caller's environment.",
    ),
    (
        "hr_timesheet/entry.rs::log_work",
        1,
        "Reads the protected default distribution of the already admitted source project for the current employee's entry. The company, date and dimensions are checked before storing the snapshot.",
    ),
    (
        "hr_timesheet/week.rs::service",
        1,
        "Creates a fresh company-pinned context for protected time, week and cost mutations. Their callers resolve the employee from the session or check authority on the locked week; the workflow sets rates, approval and quantities.",
    ),
    (
        "membership/ledger.rs::elevated",
        1,
        "Private helper drops caller defaults for fixed ledger, reward, voucher and settlement operations. Their entry points check program and company participation, role or card admission before locks and service-owned writes; ledger rows are anchored to their sources. A return and the cancellation of a redemption check the role and the company's own earlier entry instead, because the card, program or participation may have ended since; a register reads only the clearing account of its own company.",
    ),
    (
        "membership/settlement.rs::post",
        1,
        "A settlement admitted and locked by the membership and accounting manager selects the participant/operator entities; the posting helper reads only the counterparty company's partner for its journal entry.",
    ),
    (
        "point_of_sale/checkout.rs::settle_late",
        3,
        "The manager action or inbox verifies the pending receipt, company and open shift of the original register. Reads only its stored payload and pricing, checks the new quote against the original lines and marks the receipt paid after settlement.",
    ),
    (
        "point_of_sale/checkout.rs::invoice_receipt",
        1,
        "The cashier of the receipt's open shift or a manager names a customer whom the caller may read. Reads the stored quote of the locked, paid receipt and writes only its customer and the invoice posted for it; the caller gets the number and ID of that invoice.",
    ),
    (
        "point_of_sale/checkout.rs::receipt_v1",
        1,
        "After cashier-role, readable receipt and company checks, renders the permitted reprint data from the stored quote; internal prices and ledger identifiers are filtered by public_quote.",
    ),
    (
        "point_of_sale/checkout.rs::record",
        1,
        "Creates the receipt for the authorized shift using its company, validated cart and server-calculated totals or original refund allocation; the caller cannot set arbitrary receipt fields.",
    ),
    (
        "point_of_sale/checkout.rs::refund",
        4,
        "Requires returns access to the original receipt and an authorized open shift in the same company. Locks original lines, limits returned quantities and uses their stored allocations for refund and settlement updates. Prior refund totals on the same receipt determine the remaining cash rounding.",
    ),
    (
        "point_of_sale/rounding.rs::rule",
        1,
        "Read the cash rounding policy selected on the authorized register. The company, currency grid and settlement accounts are checked before the rule enters the catalog.",
    ),
    (
        "point_of_sale/checkout.rs::replay",
        1,
        "Compares the payload of a receipt found by the authorized session and retry key; a mismatch is refused, and the reply contains only the normal receipt result.",
    ),
    (
        "point_of_sale/checkout.rs::save_lines",
        1,
        "Writes receipt lines only for a service-created receipt and its calculated price/tax rows or validated original refund slices, selecting the destination record and fields internally.",
    ),
    (
        "point_of_sale/checkout.rs::settle",
        3,
        "Completes the admitted receipt using the validated register tenders, posting and loyalty references derived from its sale/refund, then updates its state and its shift totals atomically.",
    ),
    (
        "point_of_sale/reviews.rs::mark",
        1,
        "Writes only late_review on the receipt submitted by the authorized session or resubmitted by its cashier or manager. A decision requires manager scope and a pending receipt. The workflow supplies the status.",
    ),
    (
        "point_of_sale/finance.rs::close",
        4,
        "Requires the cashier's assigned shift or a manager, locks the open shift and validates cash rounding and differences. Adds up the cash of all its receipts, reads its receipt clearing accounts and posts the shift's configured journal/reconciliation before marking it closed.",
    ),
    (
        "point_of_sale/finance.rs::invoice",
        1,
        "Posts an invoice or credit only for the accepted receipt under its register's company, journal and customer, and verifies lines, totals and tax accounts against the saved quote.",
    ),
    (
        "point_of_sale/inventory.rs::fulfil",
        1,
        "Clears defaults and generates the receipt's stock operation from validated item/UoM, register route and company; a return additionally checks the original completed transfer and locations.",
    ),
    (
        "point_of_sale/operations.rs::_check_assignment",
        1,
        "Checks only the assigned cashier's allowed companies during shift validation, together with the employee/cashier/company match; no restricted user fields are returned.",
    ),
    (
        "point_of_sale/operations.rs::open",
        1,
        "After checking the scheduled shift's cashier or manager, company, state, cash rounding and the reason for a difference, locks the register and writes the opening cash, its difference and reason, and the live-register and opening state.",
    ),
    (
        "point_of_sale/operations.rs::last_count",
        1,
        "Reads one amount, the cash counted when the register's previous shift closed, for a caller who can read that register or a shift on it. That shift may belong to another cashier; nothing else of it is returned.",
    ),
    (
        "point_of_sale/operations.rs::expected_cash_v1",
        1,
        "Requires a manager who can read the open shift in its company, then adds up its cash from all its receipts and movements. Only the sum is returned.",
    ),
    (
        "point_of_sale/wizards.rs::_expected",
        1,
        "Runs only for a manager who can read the shift in its company, then adds up its cash from all its receipts and movements for the closing dialog. Only the sum is returned.",
    ),
    (
        "point_of_sale/operations.rs::action_cancel",
        1,
        "Requires a manager who can read the shift in its company, locks it and writes only the cancelled state on a shift that was never opened.",
    ),
    (
        "point_of_sale/operations.rs::advance",
        1,
        "Locks the register, shift or receipt and increments only its server-owned revision to serialize admitted operations and configuration updates.",
    ),
    (
        "point_of_sale/operations.rs::cash_movement_v1",
        1,
        "An authorized cashier or manager on the open shift records its checked cash amount and reason; the shift and operator identity are set by the server.",
    ),
    (
        "point_of_sale/operations.rs::decimals",
        1,
        "Reads the number of digits of the named decimal precision, a system-wide setting that the cashier's price and quantity fields already use; nothing else is returned.",
    ),
    (
        "point_of_sale/operations.rs::inactive_register",
        1,
        "On a configuration write admitted on the register or its payment method, checks only whether this register has a live shift, regardless of the writer's visibility of individual shifts.",
    ),
    (
        "point_of_sale/operations.rs::write",
        1,
        "Checks write access first; on a register company change reads only whether that register has historical shifts, so its accounting history cannot be moved to another company.",
    ),
    (
        "point_of_sale/pricing.rs::catalog",
        1,
        "Stores a private catalog version for the authorized shift from its configured assortment, pricelist, tenders and promotion rules; the client receives the filtered item projection.",
    ),
    (
        "point_of_sale/pricing.rs::item",
        4,
        "Checks product read access, selects sale taxes for the register's company, snapshots its tax factors and reads the matching product/template supplier in that company or shared scope for private pricing attribution.",
    ),
    (
        "point_of_sale/pricing.rs::price",
        1,
        "Calls the internal unit-price calculation on the register's selected pricelist and admitted item, quantity and quote timestamp; returns the calculated unit price.",
    ),
    (
        "point_of_sale/pricing.rs::stored_catalog",
        1,
        "Checks read access to the selected catalog and exact session match before reading its private frozen document for pricing or public projection.",
    ),
    (
        "point_of_sale/pricing.rs::tiers",
        1,
        "Reads rules only from the chain of pricelists referenced by the register to collect quantity breakpoints for its catalog, with limits on list and tier counts.",
    ),
    (
        "pos_restaurant/service.rs::privileged",
        1,
        "Drops caller defaults for server-owned room, check and kitchen workflows. Private callers check the cashier's right to the register or check, the drawer's owner for payment and handover, state/revision and related table, station or product before fixed reads and writes.",
    ),
    (
        "promotion/service.rs::privileged",
        1,
        "Drops defaults for offer balances, redemption and reversal. The caller's offer creation or the company/role/currency checks, rule eligibility and locked receipt/retry key bound each operation.",
    ),
    (
        "purchase/migrations.rs::backfill_order_currency_rate",
        1,
        "Non-RPC module upgrade computes missing rates using persisted order company, currency and date, paged by order ID; updates only each selected order's rate.",
    ),
    (
        "sale_expense/lib.rs::action_release_to_sales",
        1,
        "After Accounting is admitted to the locked posted billable claim, reads only the customer of its project, which the accountant may not be able to open, and inserts the charge with the claim's identity and approved costs; caller defaults are stripped.",
    ),
    (
        "sale_expense/lib.rs::existing",
        1,
        "Looks for the single existing Sales charge for the exact expense already admitted and locked by the release workflow, to preserve idempotence.",
    ),
    (
        "sale_expense/lib.rs::sale_line",
        2,
        "Requires write access to the charge and its confirmed open order, same company/customer and a valid service; reads the linked posted claim's state/date and associates the line created under the caller's ordinary Sales rights.",
    ),
    (
        "sale_expense/lib.rs::withdraw",
        2,
        "After locking the admitted charge and order and checking that no invoice still bills the line, detaches only that source and removes its held charge. Sales quantity changes retain the caller's rights in the same savepoint.",
    ),
    (
        "sale_timesheet/release.rs::release",
        2,
        "Requires Sales access to the approved entry, a readable contract and a writable order; reads and locks the entry's project only to compare its customer and company with the order, creates the order line as the caller, then writes its immutable link to the locked time entry.",
    ),
    (
        "sale_timesheet/release.rs::withdraw",
        1,
        "Requires Sales access to the approved entry and a writable order whose line has no invoiced quantity and no released correction; removes only the release of that locked entry before its line quantity is cleared.",
    ),
    (
        "hr/attendance.rs::punch",
        1,
        "write the interval and immutable retry receipt for the current internal user's active employee in the validated company; no caller-supplied employee, times, or record IDs",
    ),
    (
        "hr/attendance_correction.rs::action_void",
        1,
        "mark the interval void, close it when it was open, and append its audit row after the caller's HR role, owned wizard, active company, employee, attendance access, and revision have been checked",
    ),
    (
        "hr/attendance_correction.rs::action_apply",
        1,
        "write the validated interval and append its before/after audit row after the caller's HR role, owned wizard, active company, employee, attendance access, and revision have been checked",
    ),
    (
        "point_of_sale/events.rs::append",
        1,
        "append the next register event inside an authorized shift/receipt mutation; register lock, scope and resource IDs come from the mutated records, and delivery reads use the caller ACL",
    ),
    (
        "point_of_sale/replay.rs::find",
        1,
        "look up the internal batch for an authorized shift by that shift ID and a validated batch key; the public methods project status or perform separately authorized recovery",
    ),
    (
        "point_of_sale/replay.rs::has_pending",
        1,
        "prevent closure of an authorized shift while a batch for that shift and its register is active; returns only whether such a batch exists",
    ),
    (
        "point_of_sale/replay.rs::enqueue_replay_v1",
        1,
        "schedule the internal batch just inserted for the authorized shift using its database-returned ID; the job captures the submitting cashier and the public response projects batch status",
    ),
    (
        "point_of_sale/replay.rs::_replay_cash_step",
        1,
        "lock the internal batch named by the queue and record one outcome; settlement uses the original cashier environment after checking the stored operator, any bound API key, shift access and approval policy",
    ),
    (
        "approvals/workflow.rs::steps",
        1,
        "compares the editor's visible steps with the complete saved plan of one authorized draft or revision; a difference returns a generic refusal, and only rows read with the editor's rights can be published or copied (approval_configuration.rs)",
    ),
    (
        "approvals/workflow/projection.rs::existing_references",
        1,
        "counts existing references among the stored recipient IDs of an authorized policy revision to distinguish deleted recipients from inaccessible ones; hidden references cause a generic refusal and only caller-visible IDs enter the projected steps (approval_configuration.rs)",
    ),
    (
        "mail/external_preview.rs::checked_preview",
        1,
        "stores a server-rendered PDF after checking write access to both the wizard and document and report access to the record; clears caller defaults and returns the preview in the caller's environment",
    ),
    (
        "mail/notification.rs::persist_requests",
        1,
        "creates only fan-out requests for actually posted messages that still exist after flushing, preserving the operation identity and clearing caller defaults",
    ),
    (
        "mail/thread_discuss.rs::conversation_create",
        1,
        "creates a private channel only for the authenticated internal caller and their active company, with a validated name and cleared defaults",
    ),
    (
        "mail/thread_discuss.rs::add_member",
        1,
        "creates only the new channel owner or a company-eligible user invited by the current owner, with cleared defaults",
    ),
    (
        "mail/thread_discuss/workspace.rs::conversation_start",
        2,
        "creates a private channel and its memberships for the internal caller and active internal peers in the current company after checking partner read access; clears caller defaults and requires current membership to reuse an existing direct channel",
    ),
    (
        "sale/downpayment.rs::action_create_invoices",
        1,
        "after checking billing rights on the selected order, records only zero-quantity down-payment lines and temporarily unlocks that order in the same savepoint, with defaults cleared. Invoice creation retains the caller's access",
    ),
    (
        "sale/invoice_lineage.rs::assign_sources",
        1,
        "stores only the private source link of an invoice item after checking the caller's write access on the old and new sale lines and read access to the order and matching fields; validates document compatibility within the same savepoint",
    ),
    (
        "sale/invoice_lineage.rs::remove_links",
        1,
        "deletes association records only for the authorized accounting items or headers being deleted; accounting enforces its draft and deletion policies in the same savepoint, rolling back the private deletion on refusal",
    ),
    (
        "sale/invoice_lineage.rs::_after_reverse_move",
        1,
        "propagates private `sale.invoice.item` lineage rows from a posted invoice's items to its newly reversed credit note's items inside the authorized reversal transaction, then validates document compatibility via `check_links` and invalidates affected sales line/order caches; no foreign record is returned",
    ),
    (
        "account/moves/post.rs::cancel_document_drafts",
        1,
        "cancels, through the ordinary cancel of draft entries (which refuses any entry no longer a draft), only the draft invoices or bills linked to a sales or purchase order whose cancel step already checked the caller's write right on that order, each as a whole document (also its items of another order or of no order, whose invoiced quantities recompute; an accountant can reset it to draft); elevated only for a caller without accounting rights, so a sales or purchase user can cancel an order whose invoices are drafts; returns nothing",
    ),
    (
        "base/report_settings.rs::barcode_grid",
        1,
        "reads the one declared global base.report_barcode_dpi setting for the renderer and returns the validated module grid",
    ),
    (
        "sale_crm/order.rs::write",
        1,
        "locks and versions the opportunity that an editable quotation is linked to before that link changes, after checking the caller's write right on the quotation; a new link is checked with the caller's own rights on the opportunity, and nothing is returned",
    ),
    (
        "sale_crm/order.rs::_action_confirm",
        1,
        "records the win on the opportunities linked to orders whose confirmation and write right were checked for the caller, also when a deal belongs to another salesperson by now; the order supplies only its number and salesperson, and nothing is returned",
    ),
    (
        "sale_crm/order.rs::_action_cancel",
        1,
        "locks the opportunities of the confirmed orders that the caller may write and cancels, and gives the salesperson of a deal without any booking left one review activity; its text, date and assignee come from the server, and nothing is returned",
    ),
    (
        "sale_stock/delivery.rs::delivery_env",
        1,
        "creates the outgoing transfer and exact moves of admitted demand of an order, changes the demand of only the open shipment linked to a writable sales line in the same company, product and unit, or writes the order's new address and promised date to its own open transfers after the write check on the order. The private company-scoped environment drops default overrides, retains the caller identity, and returns no Stock records or new access rights to the caller",
    ),
    (
        "account/fiscal/settings.rs::read",
        1,
        "reads the fiscal calendar settings (year end, horizon) of a root company for period creation; the framework reads its own configuration, and a user whose entry needs a period needs no settings group; the values are bounded and only named in refusals (a later release)",
    ),
    (
        "account/invoice/settings.rs::configured_code",
        1,
        "reads, on the invoice's own company, the account code chosen for receivable or payable accounts (one company-scope settings key) when several accounts of that type exist; the framework reads its own configuration, the caller needs no settings group, and only the code is returned to the invoice code",
    ),
    (
        "account/invoice/sync.rs::load_lines",
        1,
        "reads the tax ids of the items of the documents being rebuilt, because the tax read rule would leave a tax out of the list without a word; the caller's rights on the documents and their items were checked before, the tax loader refuses every tax the caller may not read, and only the ids are used",
    ),
    (
        "account/invoice/sync.rs::sync",
        2,
        "creates separate vendor tax items for opted-in inventory taxes with a system-owned reference to the product line that generated each one, and corrects a generated tax item of the draft document being rebuilt when that tax has, or just lost, an exchange rate of its own, because item writes refuse the protected source and rate fields from every other caller; each way into the sync checked the caller's write right on the document before (writing its header, adding or writing its items, posting, the two journal previews); amounts, rate, base, currency and partner are calculated by the server from the document and the stored rates, and nothing is returned",
    ),
    (
        "account/invoice/sync/tax_rate.rs::book",
        1,
        "creates the tax items at an exchange rate of their own and creates, corrects or deletes the one exchange item of the same draft documents that the sync is rebuilding, after the check of the caller's write right described at the sync; accounts, amounts and rates are calculated by the server from the document, its taxes and the company's exchange accounts, users cannot write this item themselves, and nothing is returned",
    ),
    (
        "account/journal/dashboard.rs::_compute_dashboard_card",
        1,
        "derives each journal's business date from the time zone of its company. Journal reads and the time-zone field check use the caller's rights; elevation covers only the calendar lookup for those companies so branch readers can see an ancestor journal's card. Move and line figures use the caller's rights",
    ),
    (
        "account/journal/dashboard.rs::journals",
        1,
        "reads only `currency_id` of the companies of the journals the caller's own search returned, to give each dashboard card the currency of its amounts; a user who may read a journal may see its company's currency, and no company row is returned",
    ),
    (
        "account/journal/dashboard.rs::read",
        1,
        "reads the two global dashboard settings (chart months, balance days) for the card payload; the framework reads its own configuration, and reading a card needs no settings group",
    ),
    (
        "account/journal/mod.rs::check_accounts_as_default",
        1,
        "the account side of the default-account type rule: finds the journals, of any company and archived ones included, that use the accounts being written as default account; a shared account is used by journals the writer's company rule hides, and the constraint must not depend on who triggers it; only the journal type and the account id are read (099)",
    ),
    (
        "account/journal/mod.rs::check_default_account_types",
        1,
        "reads only `account_type` of the default accounts of the journals or accounts being checked, so the type rule does not depend on which accounts the caller's company rule shows; the type is only named in refusals, and never for an account the caller may not read (099)",
    ),
    (
        "account/journal/mod.rs::next_code",
        1,
        "proposes a free journal code: reads the codes of the company's and its parent companies' journals, archived and rule-hidden ones included, because `UNIQUE (company_id, code)` counts the company's own and the reference skips the parents' codes too; only for a caller who passed the create check of the model and may create journals in that company; only the codes are read, and only the chosen free code reaches the caller",
    ),
    (
        "account/journal/settings.rs::read",
        1,
        "reads the global journal settings (code length, proposed prefixes, allowed account types) for the journal checks; the framework reads its own configuration, and creating a journal needs no settings group; the values are bounded and only named in refusals (098, 099)",
    ),
    (
        "account/ledger/account.rs::_compute_root_id",
        1,
        "the compute of an account's root node reads `account.root` by the names derived from the codes of the accounts being computed; root nodes are derived rows without a company, and the stored value must not depend on which reader triggered the compute (a later release)",
    ),
    (
        "account/ledger/account.rs::store_code",
        1,
        "the inverse of `code` and `create` store the code row of (account, root company) after the ORM checked the caller's create or write right on the account; the row belongs to the root company of the tree, which a branch user's company rule on `account.code.mapping` would hide",
    ),
    (
        "account/ledger/code.rs::codes_by_account",
        1,
        "reads the code rows of the given accounts in the root company for the computes of `code` and `root_id` and for the code checks; the callers pass accounts their environment already holds, and the rows belong to the root company of the tree, outside a branch user's company rule (029)",
    ),
    (
        "account/ledger/root.rs::ensure_roots",
        1,
        "creates the missing `account.root` nodes for the prefixes of a code that is being stored; called from the create and write of a code row after their own access checks; root nodes are derived rows nobody creates by hand",
    ),
    (
        "account/moves/post.rs::account_names",
        1,
        "reads only `name` of the archived or other-company accounts a posting refusal names, archived ones included; they are accounts the lines of the entries being posted already use, and write access to those entries was checked before",
    ),
    (
        "account/moves/post.rs::number",
        1,
        "reads the journals of the entries being numbered, archived ones included, for their numbering pattern (prefix, padding, reset); posting was authorized on the entries before, and a number must not depend on which journals the caller's rules show",
    ),
    (
        "account/payment/mod.rs::_compute_display_name",
        1,
        "reads the journal's name for a payment method line's display name \"<line> (<journal>)\"; the journal name is part of the line's name, which every internal user may read, so a user without journal access still sees it; only the name is read (C36-PAY-METHOD-LIST)",
    ),
    (
        "erp-orm/audit/persist.rs::audited_superuser_env",
        1,
        "the environment of a flagged server action's run, returned only after the elevation was recorded for the audit row; the caller's own right to run the action was checked first by base",
    ),
    (
        "erp-orm/audit/persist.rs::audited_unscoped_sudo",
        1,
        "the audited form of the unscoped escape hatch: records the elevation per call, then returns superuser mode",
    ),
    (
        "erp-security/auth/login.rs::check_credentials",
        1,
        "dispatches `res.users._check_credentials` as the user logging in, in superuser mode, before any session exists (the reference ERP `res_users.py:866-867`)",
    ),
    (
        "base/ir_cron/kind.rs::settle",
        1,
        "the settle chunk of a cron run reaches the admin-notification hook as the system so the warning does not depend on the cron user's rights; it passes only the fixed warning text and the action it is about, and Discuss then notifies the administrators as the system",
    ),
    (
        "base/ir_cron/mod.rs::method_direct_trigger",
        1,
        "after the caller's write access on the scheduled action is checked, the trigger rows and the job row are written as the system: the caller may press the button without access to ir.cron.trigger (a later release)",
    ),
    (
        "base/ir_sequence.rs::check_names",
        1,
        "after sequence configuration access and company checks, detect an already issued name on the registered document model, including archived or inaccessible documents. Only a boolean is used",
    ),
    (
        "base/ir_config_parameter.rs::init",
        1,
        "creates the missing default parameters, `database.secret` among them, when base is installed or updated (the reference ERP's `init` writes them as the superuser); `database.secret` is visible only with full elevation",
    ),
    (
        "base/ir_config_parameter.rs::create_default_rows",
        1,
        "writes the default row of each declared technical parameter that has none when the registry is published; keys only, never a caller value",
    ),
    (
        "base/ir_config_parameter.rs::erp_replace_secret",
        1,
        "after the caller's write and create access is checked and the key is a non-identity secret, the secret row is replaced as the system without reading its value back",
    ),
    (
        "base/decimal_precision.rs::precision_defined",
        1,
        "reads the digits of one named decimal precision, whoever asks: the table is administrator-only but a usage name and its digit count are what `fields_get` shows every user, and the reference ERP's `precision_get` reads it with a raw statement (`decimal_precision.py:24-28`); one bounded name in, one integer out",
    ),
    (
        "base/attachments/service.rs::insert",
        1,
        "creates the ir.attachment rows after the explicit parent check of the caller (`access::check`, write access to every parent record and field) and after linking the content to the caller's own bound uploads; the ORM create runs elevated only so the model's overrides accept the server-set columns, inside a private service scope no other crate can open",
    ),
    (
        "base/attachments/service.rs::write_content",
        1,
        "rewrites file_size, checksum and mimetype of attachments the caller was just shown writable by the explicit parent check, with the content linked from the caller's own upload; callers cannot write these columns themselves",
    ),
    (
        "base/attachments/service.rs::adopt",
        1,
        "moves the composer files of the caller (placeholder model, record id 0, created by the caller, not field-bound) onto the record a post is made on, in one set-based write, after the caller of the function checked the right to post on that record (the reference ERP does the same in sudo, `mail_thread.py:2468-2495`); every other id, a missing one included, refuses the whole call with one message before anything moves, and the write runs inside the private service scope",
    ),
    (
        "base/dated_parameter.rs::resolve_many",
        1,
        "reads the dated parameters of the caller's company, its ancestors and the shared scope after the caller's model-level read right and company check, so a record rule that filters rows cannot put a farther value in place of the nearer one (the order of `RateBook::load`); keys and companies are bounded and the answer is typed values only",
    ),
    (
        "base/report_job.rs::elevated",
        1,
        "the print job rows (`report.job`): users have read access to their own rows only and never write them; `erp_print` creates the row for the caller (`user_id` from `tx.env().uid()`, after the report runtime checked the caller may read every record) and the job's `run_chunk`, running as that user and refusing a row of another user, records progress, failures and the result; the records themselves are rendered with the caller's rights (a later release)",
    ),
    (
        "base/report_print.rs::page_of",
        1,
        "reads the six page-size and margin fields of the report's paper format (`report.paperformat`, configuration of the report, not data of the caller); the format id comes from the report or the caller's company, never from request input, and the records are rendered with the caller's rights",
    ),
    (
        "base/res_users_settings.rs::own_row",
        1,
        "finds the caller's own `res.users.settings` row by `tx.env().uid()`, never by an argument: the row is selected by that user id alone, so a portal user outside `base.group_user` (who has no `ir.access` row on the model; the public user, whom every anonymous visitor shares, is refused by the caller before this) still reads the settings that are theirs; generic `read`/`search` stay under the `ir.access` rows",
    ),
    (
        "base/res_users_settings.rs::_check_active_company_config",
        1,
        "a constraint, not a read for the caller: reads the written rows' `user_id` (writable and readable by `base.group_system` only) and stored active companies to check that every stored company is one of the owner's allowed companies; nothing read is returned, a failure is the validation error that refuses the write",
    ),
    (
        "base/res_users_settings.rs::set_res_users_settings",
        1,
        "after refusing the public user and unknown keys and taking the per-user advisory lock, creates the caller's own settings row with `user_id` set from `tx.env().uid()`: `user_id` is writable by `base.group_system` only, so that a user cannot hand a row to another user through generic `write`/`create`, and the method sets it as superuser for the caller alone",
    ),
    (
        "base/res_users_preferences.rs::action_get",
        1,
        "reads the one preferences window action `base.action_res_users_my` as superuser, as the reference ERP's `action_get` does (`res_users.py:829-830`): every internal user opens My Preferences, the action record carries no data of any user, and the client still loads the described form and the user's own record under the caller's rights",
    ),
    (
        "base/res_users_preferences.rs::check_codes",
        1,
        "asks whether a language code names an active `res.lang` row when a user's `lang` is written, whoever writes: the answer is yes or no for one code, and a user without read access on `res.lang` must still get the same refusal as one with it",
    ),
    (
        "base/res_users_preferences.rs::check_stored_preferences",
        1,
        "reads back only the `lang` and `tz` codes of the users this `create` just stored, after the ORM filled in the context defaults, so they are validated the same way whatever the creator may read; the values feed only the yes-or-no code check, whose refusal names only the caller's own submitted or default code",
    ),
    (
        "base/ir_ui_menu.rs::visibility_debug",
        1,
        "reads only the current subject's computed role to narrow technical-menu debug eligibility; the result grants no model, field, action or other subject access",
    ),
    (
        "base/ir_ui_menu.rs::visible_menu_ids",
        5,
        "reads candidate menu metadata and only group/target metadata of caller-readable window/server actions as superuser; visibility still uses caller group membership and model Read, never the filtered groups comodel",
    ),
    (
        "base/res_partner.rs::_compute_partner_share",
        1,
        "the stored compute of partner_share reads the partner's linked users (user_ids, their share and active flags, archived ones included) as superuser: the stored value must be the same whoever triggers the recompute, and a caller who may write a partner need not be able to read its users; the answer is one boolean per partner, no user data leaves the compute",
    ),
    (
        "base/res_partner.rs::parent_names",
        1,
        "reads only the name of the parent partner for the complete-name fallback (PARTNER section 4.3, as the reference ERP reads the parent name as the superuser); the answer is names only, and formatted display reads keep the ordinary compute environment",
    ),
    (
        "base/res_company.rs::contacts_to_rename",
        1,
        "after `write` checked the caller's right to change the companies, reads their names and gives back the contacts of those that get another name; `write` puts only that name on them, as the company's own address fields already write to the same contacts",
    ),
    (
        "base/res_company.rs::link_to_creators",
        1,
        "links only newly created company IDs to the environment user and reserved superuser after the caller's company Create check, inside the company lifecycle guard/fence; no caller-supplied user ID enters the elevated write",
    ),
    (
        "base/res_users.rs::names_of",
        1,
        "formats company-invariant refusals with the offending user's name and names from that user's allowed-company relation; the invalid chosen company is not named; callers are name_of and check_user_companies",
    ),
    (
        "base/res_users.rs::check_user_types",
        1,
        "reads the name of an offending user for the user-type constraint error (the reference ERP reads it as the superuser inside the constraint)",
    ),
    (
        "base/res_users.rs::web_name_search",
        1,
        "the user picker of an internal user, who may read no other user: finds the active internal users of the caller's active companies by name and returns only their id and name; a requested field or a condition that would tell more is refused before the elevation",
    ),
    (
        "base/res_users_partner.rs::follow",
        1,
        "hands a user's new name or email address on to the user's contact, after `write` checked the caller's right to change it: users may not write contacts; a contact with a value of its own is left alone, and the contact's own check of a protected account's address still judges the caller",
    ),
    (
        "base/res_users_partner.rs::give_contacts",
        1,
        "makes the contact of a user that was just created or reactivated, after that call's own access check, or in the upgrade: whoever may do that need not hold rights on contacts; the values are the user's stored name and email address, and only an empty partner_id is filled",
    ),
    (
        "base/res_users_partner.rs::identities",
        1,
        "reads the name, login and email address of the users being written, before and after the write, to tell which contacts still say the same; nothing is returned to the caller",
    ),
    (
        "base/res_users_auth.rs::renamed",
        1,
        "reads the logins a write renames, whatever the writer may read, so their sessions end with the rename (security review round 2 N3)",
    ),
    (
        "erp-cli/report_print.rs::merge",
        1,
        "deletes the part attachments of a print job after they were merged; the ids come from the job row's `parts` column, which only the job's own `run_chunk` writes (users never write `report.job` rows), so they are that job's own intermediate files (a later release)",
    ),
    (
        "erp-data/load/menu.rs::action_names",
        1,
        "a <menuitem> reads the name of its action as the superuser, like env.ref(..).sudo() \
         (install path)",
    ),
    (
        "erp-data/load/mod.rs::eval_user_group",
        1,
        "has_group() on another user in a data expression (install path, trusted content) checks \
         the user exists as the superuser, so a missing user is reported even to a principal that \
         cannot read res.users; the group check itself runs as that user",
    ),
    (
        "erp-data/model_data.rs::check_module_prefixes",
        1,
        "data loading (install path, System) reads ir.model.data",
    ),
    (
        "erp-data/load/batch.rs::existing_records",
        1,
        "data loading (install path, System) checks that the records named by external ids exist",
    ),
    (
        "erp-data/load/process_end.rs::delete_obsolete",
        1,
        "the end-of-run cleanup of an install or upgrade (System) deletes the records of obsolete \
         external ids",
    ),
    (
        "erp-data/model_data.rs::load_records_with",
        1,
        "data loading (install path, System) resolves external ids",
    ),
    (
        "erp-modules/system.rs::record_demo_failure",
        1,
        "the module system records a failed demo in ir.demo_failure (install path, System)",
    ),
    (
        "erp-orm/records.rs::engine_sudo",
        1,
        "the recordset form of `Env::engine_sudo`, crate-private: superuser mode for the engine's own steps listed in this table, keeping an elevation block's lifetime; public `sudo(true)` on a block's records refuses every use instead",
    ),
    (
        "erp-orm/related_company.rs::superuser_records",
        1,
        "a company-bound related read reads the company tree (parent paths), the sequence and names of companies, and the name of the suggested company as superuser, only to decide and word a refusal; the reader's own companies come from its validated environment",
    ),
    (
        "erp-orm/access/records.rs::evidence_display_names",
        1,
        "the access-error evidence lists the display names of the denied records as superuser, like the reference ERP's debug listing (records[:6].sudo().display_name); only on the error path",
    ),
    (
        "erp-orm/company_default_for.rs::store_company_defaults",
        1,
        "a res.company field declared company_default_for stores its written value as ir.default(declared target, no user, company = written row, no condition): reached only from base.write and create after the caller's model access, record rules and field groups on those company rows passed, and from apply_declared_defaults; never global, never per user, never another company",
    ),
    (
        "erp-orm/commands.rs::o2m_owners",
        1,
        "x2many commands: reads the current owners of one2many lines to apply the command; the command itself is checked on the comodel",
    ),
    (
        "erp-orm/commands.rs::patch_relation_caches",
        2,
        "cache bookkeeping after a relational write (no value returned to the caller)",
    ),
    (
        "erp-orm/commands.rs::write_m2m",
        1,
        "many2many relation rows after the record checks of the command",
    ),
    (
        "erp-orm/company/mod.rs::check_company",
        1,
        "_check_company reads company ids as superuser, as the reference ERP (models.py _check_company: sudo); \
         an integrity rule that returns nothing to the caller",
    ),
    (
        "erp-orm/engine.rs::apply_outputs",
        3,
        "old many2one inverse bookkeeping loads under sudo without returning those values; stored many2many output writes and monetary normalization use sudo only for declared compute_sudo groups, while explicit inputs retain caller authorization",
    ),
    (
        "erp-orm/engine.rs::compute_batch",
        1,
        "compute_sudo fields compute as superuser (the reference ERP compute_sudo)",
    ),
    (
        "erp-orm/engine.rs::run_constraints",
        1,
        "constraints run as superuser, as the reference ERP (_validate_fields under sudo)",
    ),
    (
        "erp-orm/engine.rs::settle_reaching",
        1,
        "recompute triggers find dependent records as superuser (the reference ERP modified() under sudo)",
    ),
    (
        "erp-orm/engine.rs::without_foreign_siblings",
        1,
        "a company-bound related field is read ahead as superuser for permissions, like its compute; the company bound of the reader still applies",
    ),
    (
        "erp-orm/hierarchy.rs::expand",
        1,
        "child_of/parent_of expansion as the reference ERP (_search under sudo for the hierarchy)",
    ),
    (
        "erp-orm/hierarchy.rs::resolve_condition",
        1,
        "child_of/parent_of resolution as the reference ERP",
    ),
    (
        "erp-orm/engine.rs::currency_bound_cells",
        3,
        "currency identity column access is privileged, while related aliases honor declared compute_sudo and native pending/nonstored computations retain their execution environment",
    ),
    (
        "erp-orm/engine.rs::related_from_mode",
        1,
        "currency-mode final company-target metadata reads are privileged; Bound retains the original subject and ordinary mode preserves its existing environment",
    ),
    (
        "erp-orm/engine.rs::related_walk",
        1,
        "currency-mode hop company metadata reads are privileged; Bound retains original companies and ordinary mode preserves its existing environment",
    ),
    (
        "erp-orm/monetary.rs::resolve",
        2,
        "monetary currency identity field/fallback/inherited/related reads are privileged; native compute retains declared compute_sudo and related hops retain the original reader's company bound",
    ),
    (
        "erp-orm/monetary.rs::normalize",
        1,
        "currency rounding provider reads are privileged only inside normalization; caller model/record/field write admission and amount publication remain unchanged",
    ),
    (
        "erp-orm/newrec.rs::changed_vals",
        1,
        "onchange: origin values of a new record compared as superuser",
    ),
    (
        "erp-orm/newrec.rs::ensure_new_x2many",
        1,
        "onchange: copies origin x2many lines into the new record",
    ),
    (
        "erp-orm/parent_store.rs::parent_store_move",
        1,
        "parent_path maintenance (the reference ERP _parent_store_update under sudo)",
    ),
    (
        "erp-orm/parent_store.rs::parent_store_moves",
        1,
        "parent_path maintenance",
    ),
    (
        "erp-orm/predicate.rs::access_in_memory",
        1,
        "in-memory access condition: reads targets as superuser, then filters them by the principal's access in SQL",
    ),
    (
        "erp-orm/predicate.rs::filter_records_inner",
        1,
        "filtered_domain reads bypass targets (any!) as superuser, as the reference ERP",
    ),
    (
        "erp-orm/predicate.rs::resolve_any",
        1,
        "filtered_domain: any! evaluates targets as superuser",
    ),
    (
        "erp-orm/read.rs::many2one_labels_inner",
        1,
        "display names of many2one values the caller may read (the reference ERP's read of display_name under sudo for _classic_read)",
    ),
    (
        "erp-orm/read_group/build.rs::many2many_join",
        1,
        "read_group many2many join (the reference ERP _read_group_groupby under sudo for the relation)",
    ),
    (
        "erp-orm/relational.rs::fetch_m2m",
        1,
        "relation rows of x2many reads, filtered by the comodel's access afterwards (SEC-014)",
    ),
    (
        "erp-orm/relational.rs::fetch_o2m",
        1,
        "one2many lines, filtered by the comodel's access afterwards (SEC-014)",
    ),
    (
        "erp-orm/relational.rs::filter_domain",
        1,
        "the field's own domain= on x2many values",
    ),
    (
        "erp-orm/relational.rs::names_env",
        1,
        "reads the names, and only the names, of the lines a `bypass_search_access` x2many field shows to a caller who read their record; without the keys of the client's context; any other value of a line keeps the caller's environment",
    ),
    (
        "erp-orm/relational.rs::x2many_visible",
        1,
        "x2many visibility filter (SEC-014)",
    ),
    (
        "erp-orm/relcrud.rs::create_values",
        1,
        "_inherits parents created for a child after the child's checks",
    ),
    (
        "erp-orm/relcrud.rs::write_values",
        2,
        "_inherits parents written for a child after the child's checks",
    ),
    (
        "erp-orm/rpc/core.rs::has_access",
        1,
        "RPC has_access answers for the caller (records checked as the caller)",
    ),
    (
        "erp-orm/search.rs::compile_predicate",
        1,
        "access predicates resolve their hierarchy start records as superuser (the reference ERP evaluates the predicate so, models.py:4907-4929)",
    ),
    (
        "erp-orm/search.rs::compile_predicate_at",
        1,
        "access predicates resolve their hierarchy start records as superuser (the reference ERP evaluates the predicate so, models.py:4907-4929)",
    ),
    (
        "erp-orm/search.rs::name_search_with",
        1,
        "display names of records the search already filtered for the caller",
    ),
    (
        "erp-orm/search.rs::prepare_sql_domain_resolved",
        1,
        "a comodel's read rule or an `access` condition's predicate inlined into the caller's domain resolves its hierarchy start records as superuser, as the search's own rule does (the reference ERP evaluates the predicate so, models.py:4907-4929); the resolved rule still filters the caller's rows",
    ),
    (
        "erp-orm/search.rs::read_restriction_at",
        1,
        "access predicates resolve their hierarchy start records as superuser (the reference ERP evaluates the predicate so, models.py:4907-4929)",
    ),
    (
        "erp-orm/search.rs::search_access",
        1,
        "access predicates resolve their hierarchy start records as superuser (the reference ERP evaluates the predicate so, models.py:4907-4929)",
    ),
    (
        "erp-orm/trigger.rs::traversal_env",
        1,
        "recompute triggers traverse as superuser (the reference ERP modified())",
    ),
    (
        "erp-orm/unlink.rs::deletion_dependents",
        1,
        "ondelete cascade/set null bookkeeping after the unlink check",
    ),
    (
        "erp-orm/web/groups.rs::display_names",
        1,
        "group labels of records the grouping already filtered for the caller",
    ),
    (
        "erp-orm/web/read.rs::expand_many2one",
        1,
        "web_read sub-records under the read check of their parent fields",
    ),
    (
        "erp-orm/write.rs::precompute_rows",
        1,
        "precomputed field groups honor declared compute_sudo, including their monetary output normalization; supplied monetary inputs keep caller authorization",
    ),
    (
        "erp-orm/access/records.rs::visible_under_company_restriction",
        1,
        "the company-restriction probe of runs in superuser mode so that the restriction's own relational traversals bypass the comodels' rules, as in every record check; company_ids binds to the companies the caller names, which must be the principal's; only the visible ids come back",
    ),
    (
        "web/pivot_export.rs::limits",
        1,
        "the five declared bounds of the pivot download (global settings the framework reads for itself); a refusal names the bound and its value (a number an internal user may read in Settings anyway), nothing else of the settings leaves; the read check on the document's model runs with the caller's rights",
    ),
    (
        "reporting/settings.rs::read",
        1,
        "the four declared bounds of dynamic reports (global settings the framework reads for itself, as the pivot download does); a refusal names the bound and its value, nothing else of the settings leaves; every report read (definition, lines, groups, display names) runs with the caller's rights",
    ),
    (
        "web/metadata.rs::load_action",
        3,
        "group, model and view-mode columns of the window action the caller opens; the caller's groups and read access on res_model are checked before any value leaves",
    ),
    (
        "web/metadata.rs::describe_action_views",
        1,
        "fixed search_view_id/limit presentation columns of the singleton action already admitted by load_action's record-read, action-group and target-model checks; the view descriptions keep the original caller environment and selected-view/field-group checks, while page limits remain validated",
    ),
    (
        "web/metadata.rs::resolve_record_action",
        1,
        "the res_model column of the window actions the caller's own menu walk (load_menus) already kept, to skip actions of other models; each remaining candidate then passes load_action under the caller, its domain is matched against the record with the caller's rights, and only a model comparison leaves this read",
    ),
    (
        "web/metadata.rs::dashboard_description",
        1,
        "the search_view_id and limit columns of the one window action the dashboard request names, read after load_action admitted it with the caller's record-read, action-group and target-model checks (the same columns load_action_views reads); the list and search descriptions are then built in the caller's environment, a search view the caller cannot read only hides the strip, and only the action's own search view id and its validated page limit leave, never a value of a business record",
    ),
    (
        "web/dashboard_settings.rs::read",
        1,
        "the three fixed dashboard settings web.dashboard_max_items, web.dashboard_max_period_days and web.dashboard_periods (global, nonsecret configuration the framework reads for itself, so a dashboard viewer needs no settings group); no business data is read in that environment; the item and day bounds are applied and named in refusals, and the configured period choices are returned to the caller as the strip's period list",
    ),
    (
        "web/metadata.rs::visible_client_actions",
        1,
        "the tag column of the client actions a menu names, read only for the rows the caller's own search returned after its read check on ir.actions.client; the tag is matched against the installed addons' declarations and only the action ids leave",
    ),
    (
        "web/metadata.rs::load_client_action",
        1,
        "name, tag, target, context and params of the one client action the caller opens, read after its own record read check; target, context and params are then refused or validated by the tag's declaration before anything leaves",
    ),
    (
        "web/metadata.rs::menu_modules",
        1,
        "oldest external-ID module and target ID for the already authorized/pruned menu forest only; set-based identity/size preflights precede bounded presentation reads; no external ID creation or authorization grant (/028)",
    ),
    (
        "web/metadata.rs::load_menus",
        4,
        "ir.ui.menu and ir.actions.act_window presentation rows, kept only when the caller is in the menu/action groups and may read the action's model; byte caps apply before rows are materialized",
    ),
    (
        "mail/mail_thread.rs::unlink",
        3,
        "after the thread records are deleted under the caller's own delete access, removes their `mail.message`, `mail.followers` and `mail.scheduled.message` rows (none has a foreign key to the thread, so nothing else cleans them); the ids searched are exactly the ones just deleted, and a refused delete leaves all three tables untouched",
    ),
    (
        "mail/mail_thread.rs::followers",
        1,
        "finds one keyset page of follower rows of a record the caller was already checked to read, then hands the rows back in the caller's own environment, so a superuser recordset never leaves the method",
    ),
    (
        "mass_mailing/campaign.rs::action_cancel",
        1,
        "cancels only the sending job of the locked campaign, after the caller's write access was checked; the job may belong to the colleague who queued it",
    ),
    (
        "mail/mail_thread.rs::unfollow",
        1,
        "deletes the follower rows `subscriptions` found for the requested partners, after the caller's write access (or, for only their own partner, read access) was checked; the follower rows are not readable by every caller who may stop following",
    ),
    (
        "mail/mail_thread.rs::set_subtypes",
        1,
        "rewrites the subtype links of the one follower row found for the partner, after the caller's access to the record was checked (read for their own partner, write otherwise) and `Missing` when the partner does not follow",
    ),
    (
        "mail/mail_thread.rs::follow",
        1,
        "keeps only the active partners among those the caller asked to follow (a user who may write the record cannot necessarily read every partner); runs after the write access (or, for only their own partner, read access and the public-user check) was checked, and only ids that pass are handed on",
    ),
    (
        "mail/mail_thread.rs::check_subtypes",
        1,
        "learns only whether each requested subtype id exists with no model or the record's model, so a wrong id is a validation error and not a foreign-key failure; a portal caller cannot read internal subtypes, and nothing but the ids refused is reported back; callers have checked access to the record first",
    ),
    (
        "mail/mail_thread.rs::_inverse_message_partner_ids",
        1,
        "reads the record's current follower rows to compute which partners to add and remove; the field is writable by internal users only (checked first) and the changes go through `follow` and `unfollow` with their own access checks",
    ),
    (
        "mail/followers.rs::insert_followers",
        2,
        "private helper behind `follow` and `_insert_followers`, after the callers' access checks: reads `partner_share` of the partners to choose their default subtypes (a user following a partner cannot necessarily read it), and finds, creates and updates the follower rows, which are not readable or writable by every user who may follow",
    ),
    (
        "mail/post.rs::create_message",
        1,
        "creates the one `mail.message` row of `message_post` after the caller's `_mail_post_access` check on the record; `mail.message` is writable by system users only until message access lands, and every value comes from the validated request, the context statement and the recipient statement (model, record id, author and subtype are never taken from the caller unchecked)",
    ),
    (
        "mail/post.rs::subscribe_author",
        1,
        "creates the author's follower row after a `message_post` comment, once the caller's post access was checked and the author was found to be the caller's own active internal user's partner that does not follow yet; follower rows are not writable by every user who may post",
    ),
    (
        "mail/scheduled.rs::schedule",
        1,
        "creates the one `mail.scheduled.message` row of a scheduled message after the caller's post access on the record (`_mail_post_access`, as `message_post`), the thread-model, date, partner and bound checks; the table has an access row for system users only, and every value comes from the validated request and the context statement (author and creator are the caller, never taken from the request)",
    ),
    (
        "mail/scheduled.rs::edit",
        1,
        "writes the creator's changes to one scheduled message after the post access on its record was checked and the caller was found to be its creator (`create_uid`); the target (`model`, `res_id`) is not in the patch type and the model's `write` refuses it, and the generation and state fields are set only here",
    ),
    (
        "mail/scheduled.rs::cancel",
        1,
        "passes a superuser-mode environment to `Transaction::job_cancel_by_key` so the delivery job of the row goes with it whoever enqueued it (the cancel is allowed to any internal user who may write the record, which was checked first); the key is the one of the row just locked and deleted, the kind is fixed, and the call is reached only from the `cancel` method after that check, with the key of the row just deleted and a fixed kind",
    ),
    (
        "mail/scheduled.rs::cancel_for_records",
        1,
        "passes a superuser-mode environment to `Transaction::job_cancel_by_keys` so the delivery jobs of the scheduled messages of records being deleted go with them, whoever enqueued them; the keys are those of the rows found by model and record ids just before the `mail.thread` unlink deletes them under the caller's own delete access, the kind is fixed, and the call is reached only through the thread unlink cascade, with server-derived keys and a fixed kind",
    ),
    (
        "mail/scheduled.rs::send_due",
        1,
        "marks the one scheduled message of the job's payload as failed with a bounded reason; runs as the creator's job principal (checked equal to `create_uid` first), after the post attempt raised an access, validation, user or missing error",
    ),
    (
        "mail/scheduled.rs::post_draft",
        1,
        "hands the one scheduled message row to `_message_created_hook` as a privileged recordset after `message_post` succeeded (a user has no table access); the row id is the one just locked and posted, and the post itself ran under the caller's own access",
    ),
    (
        "mail/scheduled.rs::delete_draft",
        1,
        "deletes one scheduled message after a send or a cancel; every caller has checked the post access on its record (cancel, send now) or is the creator's own delivery job, and the row id came from the locked row just read",
    ),
    (
        "mail/post.rs::log_messages",
        1,
        "creates the internal notes of `_message_log_batch`, a private method (not RPC, not data-callable) whose callers check access to the records first, as the reference ERP's sudo log; bodies are escaped text, the subtype is `mail.mt_note` and nobody is notified",
    ),
    (
        "mail/tracking.rs::log_history",
        2,
        "the precommit history hook: checks which thread records the transaction itself created still exist (ids only, nothing returned to a caller), and creates their creation lines and the history messages of the tracked changes the transaction's own writes made; `mail.message` is writable by system users only, and every value comes from the transaction's capture, the model's own `_creation_message`/`_track_body` methods and the context read; nobody is notified",
    ),
    (
        "mail/tracking.rs::value_max_chars",
        1,
        "reads the system parameter `mail.tracking_value_max_chars` (`get_int`, one non-secret integer the writer cannot read themselves) to bound the text the history stores; the value is validated and never returned",
    ),
    (
        "mail/tracking.rs::display_names",
        1,
        "reads only `display_name` (archived included) of the records the old and new values of tracked relational fields point at, to store them as the history's display text, as the reference stores display names at write time; the names reach readers through the thread only, and a change of a field restricted to groups is dropped for readers outside them",
    ),
    (
        "product/attribute.rs::attribute_usage",
        1,
        "finds the attribute lines of active templates that use one attribute, in every company (an attribute is global), so a product the caller cannot read still blocks the archive, delete or variant-mode change; it runs after the caller's write or unlink check on the attribute, and the lines feed only an emptiness test and `visible_product_names`, which searches the templates again with the caller's own access and names a hidden one only as \"restricted products\"",
    ),
    (
        "product/attribute.rs::value_usage",
        1,
        "the value form of `attribute_usage`: elevated only when `refuse_value_use` asks for the global view (the `is_used_on_products` compute passes the caller's environment), after the caller's write or unlink check on the value; the lines feed only an emptiness test and the caller-access name search as above",
    ),
    (
        "product/attribute.rs::unlink",
        2,
        "after the caller's unlink check and `refuse_value_use`, finds the template values of the deleted value and the variants (archived too) that carry them, reading only `active`, to decide whether the value is archived (only archived variants use it) or deleted; a variant the caller cannot read still counts, and no value of either model leaves the method",
    ),
    (
        "product/attribute.rs::_compute_default_extra_price_changed",
        1,
        "searches the template values of the original attribute value on templates of the caller's allowed companies and of their parent companies (a `parent_of` domain on the list from `tx.companies`, taken before the elevated search), and on shared templates, and compares their `price_extra` with the new default; only the boolean leaves the search",
    ),
    (
        "product/packaging_actions.rs::action",
        1,
        "resolves the external identity `product.product_uom_action_view_list` and reads `res_model`, `name`, `target` and `views` of that one window action, refusing one that does not target `product.uom` (the reference ERP `_for_xml_id` reads the action with privileges); the three RPC callers first check read access on their one record and its existence, the domain names the checked record (and, for a unit, the context's `product_ids` as a filter only), and the opened list applies the caller's own access",
    ),
    (
        "product/packaging_lifecycle.rs::before_template_unit_write",
        1,
        "after the caller's write check on the templates whose `uom_id` changes, searches their variants (archived too) and calls the `_update_uom` hook on them with privileges and `skip_uom_conversion`, as the reference ERP's template write does (`product_template.py:839`), so documents of dependent addons follow the unit change; base product's hook changes nothing and the target unit was validated and registered first",
    ),
    (
        "project/project.rs::write",
        2,
        "after the base write checked the caller's write right on the projects (record rules included), searches every task of those projects, archived ones and ones a record rule hides from the caller included, and writes only their `company_id` to the project's new company: a task of a project has its project's company (`_check_company_project`), so a task left behind would stay visible in the old company only and break that rule; the project rows are fenced first, reads no task field and returns nothing; a second elevated search does the same for every milestone and status update of those projects, writing only their `company_id` (test: access.rs, a_project_move_takes_the_tasks_its_manager_cannot_see)",
    ),
    (
        "project/settings.rs::read_setting",
        1,
        "reads declared global Project settings (`project.auto_copy_default_stages`, `project.default_deadline_days`) with framework rights during project creation and task default_get; both keys are declared readable by `base.group_user` and return only the single typed setting value",
    ),
    (
        "purchase_stock/buy_route.rs::provision",
        1,
        "the addon loader or an authorized warehouse creation provisions one generated Buy rule for each eligible warehouse using its own company, receiving operation and locations; a rule already serving the same company or shared destination prevents a duplicate",
    ),
    (
        "purchase_stock/received_quantity.rs::reschedule",
        1,
        "Moves the internal stage transfers behind the open receipts of purchase lines whose expected arrival the caller changed. The receipts are written first with the caller's rights; the stages are the open moves linked to them within the same warehouse operation. Only `scheduled_date` and `date` are written and nothing is returned.",
    ),
    (
        "purchase_stock/replenish.rs::_replenish_due",
        1,
        "The hourly run drafts quotations for rules with an automatic trigger. The base step first admits only the Inventory service account or the system; the rules are selected by saved policy, not named by the caller, and each is handled in its own company. The account has no purchasing rights, and only counts leave the step.",
    ),
    (
        "purchase_stock/replenish.rs::replenish",
        1,
        "Clear only the single-use manual quantity after the requester successfully creates the quotation under their own access. The buyer cannot edit the stock rule.",
    ),
    (
        "purchase_stock/replenish.rs::warehouse_buy_route",
        1,
        "compares a bounded count of active local and shared rules on this route and destination to the caller-visible count; denies incomplete visibility, then reads and validates the selected rule as the caller",
    ),
    (
        "purchase/line.rs::sync_lines",
        1,
        "after the base create or write of the caller's own lines (create and write access checked by then), reads those lines' product, quantity, unit, price, discount, taxes and currency, the definitions of the taxes linked to them (kept in the order's company by `check_company`; a tax is named only in a refusal of a tax kind the computation lacks), the currency rounding, the Product Unit precision and the product's unit, and writes only the computed amounts including the inventory tax and the product-unit quantities of those same lines before `sync_orders`; the amount fields are read-only to every caller, and nothing read leaves the function",
    ),
    (
        "purchase/line.rs::sync_orders",
        1,
        "for the orders of lines the caller just created, wrote or deleted, or of orders the caller just wrote, sums subtotal, tax and earliest date of all their lines, reads their company, currency and deadline, the company currency and its rates, and writes the five total fields of those orders; a line on the same order counts in its total whoever may read it, as a stored total must; the totals are read-only to every caller and nothing is returned",
    ),
    (
        "purchase/line.rs::resync_orders",
        1,
        "after the base write of orders the caller wrote (write access checked) with a changed currency, deadline or company, finds the ids of all lines of those orders and hands them to `sync_lines`; only ids leave the search and nothing is returned",
    ),
    (
        "purchase/line.rs::reprice_orders",
        1,
        "after the base write of orders the caller wrote (write access checked) with a new vendor, currency or deadline, finds the ids of all lines of those orders and, with the same elevated environment, reads their order; each line is priced again from what the caller may read and written with `write_base` on caller-environment records; only ids leave the search and nothing is returned",
    ),
    (
        "purchase/line.rs::orders_without_product",
        1,
        "for `button_confirm`, after the write check and the row locks on the caller's orders, finds the lines without a product of exactly those orders; only their order ids leave, to name in the refusal orders the caller already holds",
    ),
    (
        "purchase/direct_bill.rs::link_items",
        1,
        "creates only the private source links of the new vendor bill items created as the caller (create or write access on the bill and create access on its items checked, the order locked and its source fields authorized, new item positions above any existing ones), one per bill item, so the billed quantities of the purchase lines follow through the ORM; no bill, order or line is read or written elevated and nothing is returned",
    ),
    (
        "purchase/direct_bill_integrity.rs::_after_reverse_move",
        1,
        "propagates private `purchase.direct.bill.line` links from a posted vendor bill's items to its newly reversed vendor credit note inside the authorized reversal transaction and invalidates affected purchase order caches; no foreign record is returned",
    ),
    (
        "purchase/settings.rs::default_bill_control",
        1,
        "reads the one global purchase setting with the bill control of new products, for the stored policy of a product being computed; whoever creates a product needs no settings group; the value is one of two declared choices, lands on the product and is not returned as a setting",
    ),
    (
        "purchase/settings.rs::read",
        1,
        "reads the three purchase settings (approval levels, minimum amount, lock) of one company, the order's, for the approval question and the approval step; the framework reads its own configuration and a buyer needs no settings group; the values are bounded, decide only the operation and are not returned to the client",
    ),
    (
        "sale/numbering.rs::next_number",
        1,
        "counts the sequence records with the code `sale.order` of the order's company or of all companies, so an order without a sequence is refused by name before a number is drawn; only the count is used, the draw runs in the caller's environment and the company name of the refusal is read as the caller",
    ),
    (
        "sale/product.rs::company_policies",
        1,
        "reads only `sale_invoice_policy` of the companies of the order lines being computed, or of the current company for a new product, so the policy does not depend on the reader's company rule; one selection value per company, which lands on the caller's own line or product and is never returned as a company record",
    ),
    (
        "sale/order_ops.rs::action_confirm",
        1,
        "After the seller confirms a writable order, create only the automatic draft enabled by company settings. Check the selected company as the caller and discard context overrides. Manual invoicing still checks Accounting access.",
    ),
    (
        "sale/settings.rs::quotation_validity_days",
        1,
        "reads the company-scoped integer setting `sale.quotation_validity_days` to default quotation expiration dates; callers need no settings group and only the bounded integer leaves",
    ),
    (
        "sale/loyalty.rs::action_apply",
        1,
        "updates redeemed points/usage counters on a validated loyalty card inside a savepoint after checking caller write access on the sales order and read access on the loyalty program/card; ordinary sales users cannot write loyalty cards directly",
    ),
    (
        "sale/team_dashboard.rs::compute_dashboard_cards",
        1,
        "reads only `currency_id` of the companies of sales teams the caller can read, so each dashboard card formats amounts in the team company's currency without returning company records",
    ),
    (
        "purchase/request_rfq.rs::open",
        1,
        "Populate the buyer's RFQ wizard with fixed rows derived from readable remaining demand on a locked, approved request.",
    ),
    (
        "purchase/request.rs::create",
        1,
        "draws the purchase request number after caller create and company access checks; only the formatted number leaves the managed sequence",
    ),
    (
        "purchase/requisition.rs::create",
        1,
        "draws the next `purchase.requisition` sequence number after checking caller create access on `purchase.requisition`; sequences are administrator-managed configuration and only the formatted reference string leaves",
    ),
    (
        "purchase/settings.rs::days_to_purchase",
        1,
        "reads the company-scoped integer setting `purchase.days_to_purchase` for replenishment lead time; callers need no settings group and only the bounded integer leaves",
    ),
    (
        "purchase/settings.rs::default_receipt_reminder",
        1,
        "reads the company-scoped boolean setting `purchase.receipt_reminder` when creating orders/vendors; callers need no settings group and only the boolean leaves",
    ),
    (
        "account/asset/cip.rs::record_cip_lines_for_moves",
        1,
        "Records the CIP cost lines of entries being posted after checking the caller's write access to their CIP assets; every value comes from the posted journal items, with the default context stripped.",
    ),
    (
        "account/asset/mod.rs::action_compute_depreciation_board",
        1,
        "Creates the draft installments of the one asset whose write access was checked and whose row was locked; dates and amounts are calculated from its stored terms, with the default context stripped.",
    ),
    (
        "account/asset/settlement.rs::action_post_settlement",
        1,
        "Creates the receiver lines of the draft settlement whose write access was checked and whose row was locked, from its calculated shares, with the default context stripped.",
    ),
    (
        "account/budget/amendment.rs::action_approve",
        1,
        "invalidates/updates linked budget lines after checking caller write access and `account.group_account_manager` on the budget amendment inside a savepoint",
    ),
    (
        "account/budget/avc.rs::apply_move_avc",
        1,
        "Called from `post_moves` after the poster-group and write-access check on the entries and the lock of their headers; creates only `mail.message` notifications on those entries, with escaped, server-built budget warning text and the default context stripped.",
    ),
    (
        "account/budget/avc/procurement.rs::apply_exposure",
        1,
        "records computed request reservations and order commitments on the private ledgers after authorization of the procurement transition or of the budget refresh, matching its company; a transition also checks the net increase against each locked budget line",
    ),
    (
        "account/product_accounts.rs::expected_bill_accounts",
        1,
        "for a budget check of a purchase, reads the default expense account of the company and the default account of its first purchase journal, which a buyer may not read, after the caller's own read of the products in that company; only the account id is used, to match budget lines",
    ),
    (
        "purchase/budget.rs::_record_earlier_purchases",
        1,
        "called by the budget refresh after its write check on the budgets; reads the confirmed orders and approved requests of each budget's own company and period, which an accountant may not read, and writes only their computed amounts to the private budget ledgers; no purchase record is changed or returned",
    ),
    (
        "account/invoice/advance.rs::reserve",
        1,
        "Record only the internal authorization for a caller-created and validated order advance, deriving its company, currency and source from the locked order.",
    ),
    (
        "account/consolidation/engine.rs::action_execute_run",
        1,
        "reads subsidiary posted ledger lines across the consolidation group's member companies after explicitly checking `account.group_account_manager`, `account.group_group_consolidation`, and access to every member company of the group",
    ),
    (
        "account/revaluation/mod.rs::_compute_outdated",
        1,
        "compares the caller's readable revaluation run with the current open items and closing rates of its own company and returns only whether they still agree",
    ),
    (
        "account/revaluation/mod.rs::action_compute",
        1,
        "reads the open foreign items of the run's own company after the write check on the run; a caller who cannot read every one of those items is refused, so the generated balances show nothing hidden",
    ),
    (
        "account/revaluation/mod.rs::action_post",
        1,
        "reads the same open items again after the write check on the run and refuses the same callers, to compare them with the reviewed balances before posting under the caller's own rights",
    ),
    (
        "account/revaluation/mod.rs::clear",
        1,
        "deletes the generated balances of runs the caller holds with write access, in draft; users have no delete right on balances",
    ),
    (
        "account_dividend/resolution.rs::submit",
        1,
        "After checking write access and locking the draft resolution, creates only its calculated entitlement lines from the validated effective register, with caller defaults stripped.",
    ),
    (
        "account_dividend/resolution.rs::return_to_draft",
        1,
        "After rechecking write access on the locked unposted resolution, removes only its generated entitlement lines in the draft transition. Returning an approved resolution requires an accounting manager.",
    ),
    (
        "account_reporting/migrations.rs::check_definitions",
        1,
        "install/upgrade migration check reading shipped reporting definitions as system during module lifecycle; never reachable from RPC",
    ),
    (
        "stock/inventory_count.rs::company_annual_count_date",
        1,
        "reads the company-scoped annual inventory month/day settings scoped with `with_company(company_id)` when scheduling the next count date; callers need no settings group and only `(month, day)` leaves",
    ),
    (
        "stock/inventory_count.rs::ensure_inventory_location",
        1,
        "creates the virtual inventory-adjustment counterpart location on first adjustment if missing, after checking caller write access and `stock.group_stock_manager`; returns only the location id",
    ),
    (
        "stock/reservation_scheduler/worker.rs::sync",
        1,
        "After authorized changes of reservation policies or replenishment rules, synchronize only the service user's company memberships from the saved operation types and rules.",
    ),
    (
        "stock/orderpoint_ops.rs::company_horizon_days",
        1,
        "reads the company-scoped integer setting `stock.horizon_days` scoped with `with_company(company_id)` for orderpoint forecast bounds; callers need no settings group and only the bounded integer leaves",
    ),
    (
        "stock/orderpoint_ops.rs::next_orderpoint_name",
        1,
        "draws the next `stock.orderpoint` sequence number after checking caller create access on `stock.warehouse.orderpoint`; only the formatted reference leaves",
    ),
    (
        "stock/package.rs::next_package_name",
        1,
        "draws the next `stock.package` sequence number after checking caller create access on `stock.package`; only the formatted reference leaves",
    ),
    (
        "stock/procurement.rs::sync_warehouse_step_rules",
        1,
        "creates/toggles warehouse-owned multi-step route rules and intermediate locations after checking caller write access on `stock.warehouse`; returns nothing",
    ),
    (
        "stock/procurement.rs::toggle_mto_route",
        1,
        "activates/deactivates the company's MTO route toggle from the stock settings hook after settings write authorization; returns nothing",
    ),
    (
        "stock/scrap.rs::ensure_scrap_location",
        1,
        "creates the virtual scrap counterpart location on first scrap validation if missing, after checking caller write access on `stock.scrap`; returns only the location id",
    ),
    (
        "stock/scrap.rs::next_scrap_name",
        1,
        "draws the next `stock.scrap` sequence number after checking caller create access on `stock.scrap`; only the formatted reference leaves",
    ),
    (
        "stock_barcode/lib.rs::global_barcode_separator",
        1,
        "reads the global setting `stock.barcode_separator` to split combined barcode scans; callers need no settings group and only the bounded separator string leaves",
    ),
    (
        "stock_barcode/lib.rs::next_session_name",
        1,
        "draws the next `stock.barcode.session` sequence number after checking caller create access on `stock.barcode.session`; only the formatted reference leaves",
    ),
    (
        "stock_landed_costs/lib.rs::next_landed_cost_name",
        1,
        "draws the next `stock.landed.cost` sequence number after checking caller create access on `stock.landed.cost`; only the formatted reference leaves",
    ),
    (
        "quality_control/lib.rs::next_seq",
        1,
        "draws the next sequence number (`quality.point`, `quality.check`, `quality.alert`) after checking caller create access on the owning model; only the formatted reference leaves",
    ),
    (
        "quality_control/lib.rs::generate_quality_checks_for_pickings",
        1,
        "creates matching `quality.check` rows when an authorized transfer is confirmed or validated, even when the warehouse operator lacks direct `quality.point` write rights; scoped strictly to the transfer's company",
    ),
    (
        "stock_sms/lib.rs::confirmation_flags",
        1,
        "reads the company-scoped delivery email/SMS confirmation boolean settings scoped with `with_company(company_id)` on outgoing transfer validation; callers need no settings group and only `(email, sms)` booleans leave",
    ),
    (
        "stock_sms/lib.rs::button_validate",
        1,
        "logs `stock.delivery.notification` audit rows for outgoing transfers just validated by an authorized caller; scoped strictly to the validated transfer's company and partner",
    ),
    (
        "sales_team/res_users.rs::active_teams",
        1,
        "reads the active memberships of the users whose `crm_team_ids` and `sale_team_id` are computed, so the value does not depend on who reads the user first (`sale_team_id` is stored); only team ids leave, a team's name and fields still need the reader's own access to `crm.team`; ids of teams of another company can show in these two fields (security review cycle 27, NIT)",
    ),
    (
        "sales_team/team.rs::_inverse_is_favorite",
        1,
        "links or unlinks only the acting user in `favorite_user_ids` of the teams whose `is_favorite` the caller just wrote; the base write checked the caller's write access to those teams first, nothing else is read and nothing is returned (today only the Sales administrator passes that check, so the elevation adds nothing for a salesperson; security review cycle 27, NIT)",
    ),
    (
        "sales_team/team.rs::_sales_team_seed_default_team",
        1,
        "install-time data callable of the `noupdate` default team (not an RPC method): makes the oldest active internal administrator the leader and first member of `sales_team.team_sales_department`; writes that one team and creates that one membership, returns nothing",
    ),
    (
        "sales_team/team.rs::_get_default_team_id",
        1,
        "reads only `company_ids` of the salesperson the team is chosen for, to restrict the team searches, which run as the caller, to that user's companies; the companies are a filter and never returned, the result is a team id from the caller's own search (not an RPC method)",
    ),
    (
        "sales_team/team.rs::add_members_to_favorites",
        1,
        "after the base create of teams, or a base write of their `member_ids`, checked the caller's create or write right on those teams (Sales administrator), links the members of those teams, and on a create the acting user, into their `favorite_user_ids`; reads the members through the caller's own read, writes only that relation of those teams, returns nothing",
    ),
    (
        "stock/batch.rs::run_validate_step",
        1,
        "the job step that validates a batch's transfers creates the result rows of that batch and run (batch, transfer, company, run, outcome, message); users may read results but never write them, so no user can forge or remove an outcome; the transfers themselves are validated with the queuing user's own rights, the elevated environment is used for that one create and nothing is returned from it",
    ),
    (
        "stock/operation_type.rs::create_sequence",
        1,
        "creates the numbering sequence of the operation type being created, after the caller's create right on the type was checked; writes only that type's name, prefix, padding, company and implementation, and the new sequence id goes only to the type's own sequence_id, which is what later prefix edits may write",
    ),
    (
        "stock/operation_type.rs::set_prefix",
        1,
        "Writes only the name and prefix of the sequence linked to each operation type whose prefix is edited, after `write` checked the caller's write right on the type and this helper locked the type rows and took the link from the locked row. The sequence must have no lookup code and the type's company, so another application's numbering is never reached.",
    ),
    (
        "stock/res_company.rs::create",
        1,
        "after the base company create (the caller's own company rights), creates each new company's warehouse with its locations, operation types and their sequences, as the reference ERP's company create sets up its per-company stock records with privileges (`res_company.py:196-209`); it reads and writes only those new companies' rows, returns the created companies the caller already had, and runs only once Inventory's default data is loaded",
    ),
    (
        "uom/res_groups.rs::_is_uom_feature_enabled",
        1,
        "reads the `uom.group_uom` external identity, that group's implication closure and the superuser's group links to tell whether the global multi-unit feature is on (the reference ERP `_is_feature_enabled` reads the superuser's groups with privileges); a private method without `#[rpc]`, returning one boolean, that authorizes nothing for the caller",
    ),
    (
        "mail/thread_rpc.rs::read_followers",
        1,
        "reads the follower rows of the partners a `thread_follow` or `thread_set_subtypes` caller just named, for the answer's store payload: the caller's standing was checked (public refused, a portal caller limited to its own partner), the method it called checked access to the record, and the row ids come from the lookup of exactly those partners on that one record; a portal caller cannot read the follower table itself, so the rows of its own partner are read with privileges and nothing else is",
    ),
    (
        "mail/thread_load.rs::_to_store",
        1,
        "reads the columns of the messages a `thread` or `thread.messages` page lists, and the subtypes they name, for the store payload: the page's ids come from a search under the caller's own `mail.message` read rules and a thread the caller may read, those rules depend on the thread documents and cannot be remembered (a read as the caller would ask the database to decide the same rows again), and a message the caller sees never names a subtype the caller may not see; `_to_store` is a private method (not RPC, not data-callable) whose recordset is trusted by contract, and it stages no recipients; it also reads the files linked to those same messages (one statement over the page's message ids, the reference ERP reads a readable message's files with privileges, `mail_message.py:1201-1208`), bounded by the SQL to files whose parent is the message's own record and that are not field-bound, so a file of an internal note is staged only when the note itself is on the caller's page",
    ),
    (
        "mail/activity.rs::user_timezones",
        1,
        "reads the `tz` column of the given users in one statement (privileged, as its doc comment says); only the zone names are used, to date deadlines",
    ),
    (
        "mail/activity.rs::subscribe_assignees",
        2,
        "resolves the assignees' partners with a privileged read of `res.users`, then calls `follow` privileged for those partners on each activity's document the caller may post on; no other field is read and no other follower is added",
    ),
    (
        "mail/activity.rs::check_owner_records",
        1,
        "existence probe (`exists`) of the documents that activities name, no field is read; a missing document is refused",
    ),
    (
        "mail/activity.rs::_action_done",
        2,
        "the existence probe of the activities' documents, and the `message_post` on each document (subtype `mail.mt_activities`, the activity type of the activity) for the done message; the done path checks the caller's access to the activities first (a later release review r2: access before the done post)",
    ),
    (
        "mail/activity.rs::document_names",
        1,
        "reads `display_name` of the documents of activities, to name them in the done message and in errors; names only",
    ),
    (
        "mail/activity.rs::user_display_names",
        1,
        "reads the `name` column of the given users privileged (its doc comment), for the done message's assignee names; names only",
    ),
    (
        "mail/activity_mixin.rs::activities_panel",
        2,
        "privileged reads of the type name, category and icon of the activity types and of the partner and name of the users that the caller's own activity panel lists; nothing else is read",
    ),
    (
        "mail/activity_menu.rs::scan_limit",
        1,
        "reads the system parameter `mail.activity.systray.limit` (`get_int`, one non-secret integer the caller cannot read themselves) to bound the activity menu scan; the value is validated and never returned, and the scan itself runs as the caller",
    ),
    (
        "mail/activity_type.rs::unlink",
        1,
        "privileged search (inactive records included) and move of the activities of the types being deleted to the To-Do type, so a type is deletable whichever user's activity uses it; the deletion of the type itself runs as the caller",
    ),
    (
        "mail/activity_type.rs::load_types",
        1,
        "privileged read of the name, summary, delay, default user, default note and model of the types that activities name, so scheduling applies the type's defaults; refuses an id that does not exist",
    ),
    (
        "mail/activity_type.rs::default_type",
        1,
        "privileged search (limit 1) for the first active type of a model or of every model, by sequence (the reference ERP `_default_activity_type_for_model`); only the id leaves the search",
    ),
    (
        "erp-server/web/password_change.rs::execute",
        1,
        "opening the password reset wizard creates its lines in superuser mode, after the actor's manager authority and every target were checked: the line model refuses every other creation, and `create_uid` stays the actor",
    ),
    (
        "erp-test-models/test_rpc.rs::client_address",
        1,
        "test-model probe `test_rpc.effects.client_address`: derives a superuser environment only to show that `sudo()` keeps the request's client address; it reads nothing and writes nothing through it",
    ),
    (
        "account/bank/batch.rs::settle",
        1,
        "Private step of `action_reconcile_line`, after the reconciler-group check, write access and locks on the statement line, the sent batch and its payments or the single payment; inserts only the payment match rows of that line. The payment, clearing-item and bank-item ids come from the clearing query of those payments and the bank entry just posted, none from the client.",
    ),
    (
        "base/feature_gate.rs::disabled_features",
        2,
        "Reads only whether declared boolean global settings, and boolean `res.company` fields of the caller's current company, are on, for feature switches named by addon code or by a view's feature attributes; a non-boolean switch is refused and only the set of disabled features leaves the function.",
    ),
    (
        "helpdesk/history.rs::restore",
        1,
        "A Helpdesk manager with create access restores one ticket in one of their own companies. The team, stage, service-calendar team, reporter, organization and event authors are read-checked in the caller's environment and historical actors must belong to that company; then one `helpdesk.ticket` is created from the fixed set of parsed original fields, with the context replaced.",
    ),
    (
        "hr_expense/history/restore.rs::privileged",
        1,
        "Private to the expense-history module: returns a company-pinned superuser environment with the caller's context dropped and the restore marker set. Its four callers require the history importer group and use it only to create one validated original report with its items and receipts, to clear `claimant_user_id` on a report the caller can read, or to store hash-verified content or a bound upload on one locked receipt.",
    ),
    (
        "hr_leave/history/restore.rs::activate",
        1,
        "Reached only from `reconcile_original`, which requires an HR manager; after read access to the company, employee and leave type (same company, one of the caller's), creates the reconciliation receipt, its grant receipts and the daily debits of read-checked approved history requests of that employee, and links them to the receipt. The import is refused unless the resulting native balance equals the stated one.",
    ),
    (
        "hr_leave/history/restore.rs::request",
        1,
        "Reached only from `restore_original` and `restore_originals`, which require an HR manager; after read access to the company, employee and leave type (same company, one of the caller's), creates one historical request receipt and its decision rows from the parsed fixed fields. A linked decision maker must be readable by the caller.",
    ),
    (
        "hr/employee.rs::write",
        1,
        "After write access to the employee and before a wage or contract date is written on it, reads only whether that employee has a contract that counts, which decides the refusal; nothing about the contract is returned.",
    ),
    (
        "hr/employee/review.rs::write",
        1,
        "After the write on the users passed the caller's own rights, and only when it archives or restores them or changes their companies, routes the pending reviews of the teams they manage again; only the reviewer of a pending stage changes, and nothing about the employees is returned.",
    ),
    (
        "hr_payroll/workflow.rs::create",
        1,
        "After the caller has created the contract, copies only the salary structure of the same employee's latest contract in the same company to it when the caller gave none; the caller cannot see that field.",
    ),
    (
        "hr_payroll/workflow.rs::write",
        1,
        "After write access to the employee and before a user without a payroll or Compensation role links another user to it, compares the present link and looks whether the employee has a payslip; only refuses, returns nothing.",
    ),
    (
        "hr_payroll/approval.rs::advance",
        1,
        "Private helper that only upserts the per-company, per-employee, per-year payroll revision counter and adds one to it, with defaults stripped. `_approve_computed` reaches it for the employees of the locked batch after the payroll-manager check; the private `_advance_tax_basis_revision` reaches it for the history addon, which derives company, year and employees from locked historical payslips the reviewer can read, or from the finalized payslips that the caller has just imported with create access.",
    ),
    (
        "hr_payroll/approval.rs::revisions",
        1,
        "Reads only `employee_id` and `revision` of the service-owned revision counter for one company, year and employee set chosen by the server: the contracts of the batch being computed, the slips of the batch being approved, or the historical payslips under review. The counter is stamped on the generated slip or review, or compared at approval.",
    ),
    (
        "hr_payroll/workflow.rs::_approve_computed",
        1,
        "After the payroll-manager check, write access and a row lock on the batch, and only from the `computed` state, writes only `state = approved` on the batch's own slips, in one savepoint with the revision claim; the slips' write override is open only during this call.",
    ),
    (
        "hr_payroll/workflow.rs::reset_batch",
        1,
        "After the payroll-user check, write access and a row lock on the batch, and only while it is `computed`, deletes the batch's own generated slips so it can be recalculated; an approved batch is refused.",
    ),
    (
        "hr_payroll/workflow.rs::persist",
        1,
        "Private step of `action_compute`, after the payroll-user check, write access and a row lock on the draft batch; creates only the batch's payslips and their lines from server-calculated amounts, with contracts and employee names read under the caller's own access and defaults stripped.",
    ),
    (
        "hr_payroll_account/posting.rs::post",
        1,
        "After the Payroll Accountant check, read access and a row lock on the approved batch, the journal entry is created and posted under the caller's own rights; the elevation only inserts the `hr.payroll.posting` row that links that batch to that entry, a model the role can only read.",
    ),
    (
        "hr_payroll_account/posting.rs::reverse",
        1,
        "After the Payroll Accountant check, read access and a row lock on the batch, the reversal is created and posted under the caller's own rights; the elevation only writes `reversal_id` on that batch's posting row, with the entry accounting returned.",
    ),
    (
        "l10n_id_hr_payroll_bank/beneficiary.rs::confirm",
        1,
        "After the Payroll Accountant check on a locked approved batch, replaces the frozen row of one readable, payable employee, and only while that row has no bank channel, by the validated destination; the row keeps who did it and when.",
    ),
    (
        "l10n_id_hr_payroll_bank/beneficiary.rs::capture_at_approval",
        1,
        "Runs only inside the `_approve_computed` override, when the base approval (payroll manager, locked `computed` batch) has just succeeded; reads the name, company and bank destination fields of the employees paid by that batch's approved slips, checks the company, and passes them only to the frozen beneficiary rows. Nothing is returned to the approver.",
    ),
    (
        "l10n_id_hr_payroll_bank/beneficiary.rs::store",
        1,
        "Private insert of frozen beneficiary rows for one batch, the only way past the model's create refusal. Approval capture supplies rows read from the employees paid by the batch; Finance confirmation supplies one validated destination after the Payroll Accountant check on a locked approved batch, for a readable, payable employee of the same company that has no frozen row yet.",
    ),
    (
        "l10n_id_hr_payroll_bank/prepared.rs::keep",
        1,
        "Runs only in `action_generate`, after the Payroll Accountant check on a locked approved batch; inserts the record of the file just prepared, a model on which the role can only write the paid date, and reads the user, time and totals of an earlier file of the same batch for the refusal.",
    ),
    (
        "mrp_quality/lib.rs::_mrp_after_release",
        1,
        "Private release hook, reached only from `action_release` after the planner check, the read check and the row lock on a draft order. Reads the title, team, company, test type, norm, tolerances, note and unit of the active production quality points of the order's company that the server matched to the order's materials, and copies them into the inspections it generates. Nothing is returned.",
    ),
    (
        "mrp_quality/lib.rs::action_prepare_inspection",
        1,
        "After read and write access on the production event and read access on its order, with the order row locked, reads the specification fields of the lot inspection templates the server selected for that order and the event's material, and copies each into one inspection for the event's lot. Only a window action filtered on that order and material is returned.",
    ),
    (
        "mrp_quality/lib.rs::generate",
        1,
        "Private helper that creates one `quality.check` in the company named in its values, with the context replaced. Its three callers build the values from a released quality point, a lot template, or the failed check being retested (write access, inspector group and a row lock first); only the new id is returned.",
    ),
    (
        "mrp_subcontracting/lib.rs::_after_stock_completion",
        1,
        "Private stock completion hook. For the work orders the server finds through the vendor transfers whose moves own the lines stock just completed, validates the vendor setup and the confirmed service purchase line and refreshes that line's received quantity; the order state is read only to refuse a change on a closed order. Nothing is returned.",
    ),
    (
        "mrp_subcontracting/lib.rs::refresh",
        1,
        "Only tells the ORM (`modified_external`) that `qty_received` and `qty_received_method` of one purchase line were changed by SQL. The line is the work order's own confirmed service line and the quantity is summed by the server from done stock lines.",
    ),
    (
        "point_of_sale/pricing.rs::freeze_bundle",
        2,
        "For a shift the caller was admitted to, reads the id of the register's stock source location and the free loose quantity there, in the shift's company, of the bundle product and of each component of its server-side definition, after `item` checked the caller's read access on each product. Only those quantities are added to the bundle shown to the cashier.",
    ),
    (
        "product/bundle.rs::check_archive",
        1,
        "Counts, capped at one, the `product.combo.item` and `product.bundle.slot` rows that use the variants being archived, so a variant used in a combo or bundle the caller cannot read is still refused. Only whether a row exists is used and the fixed error names no combo. Both `write` overrides call it before the base write checks the caller's write right.",
    ),
    (
        "product/bundle.rs::complete_relation",
        1,
        "Reads only the identities behind one relation (`bundle_slot_ids`, `default_product_id`, `combo_id`, `combo_item_ids`, `product_id`) of a template, slot, combo or combo item the caller already reads, archived targets included, then rebinds them to the caller's environment and checks the caller's read access on all of them. No elevated record leaves the function.",
    ),
    (
        "product_expiry/lib.rs::_compute_print_expiry",
        1,
        "Reads one declared company setting (`product_expiry.display_expiration_on_delivery_slip`) for the company of each transfer being computed, so the slip prints the same for every user who may read the transfer. One boolean per company lands on the non-stored `print_expiry` field.",
    ),
    (
        "project/milestone.rs::project_company_cell",
        1,
        "Reads only `company_id` of the project named in the values of a milestone being created or written and puts it into the milestone's own `company_id`, replacing any client value. It is not returned, and the base create or write that follows applies the caller's access.",
    ),
    (
        "project/update.rs::project_company_cell",
        1,
        "The status update form of the milestone helper: reads only `company_id` of the project named in the values of an update being created or written and puts it into the update's own `company_id`, replacing any client value. The base create or write that follows applies the caller's access.",
    ),
    (
        "project/update.rs::sync_project_health",
        2,
        "After the base create, write or unlink of status updates succeeded for the caller, takes the latest update of each affected project, whoever may read it, and writes only `last_update_status` and `last_update_progress` of that project (`to_define` and 0 when none is left). The project ids come from the caller's own records and values; nothing is returned.",
    ),
    (
        "purchase/deposit.rs::save_links",
        1,
        "Link the validated deposit items to their source order after creating the bill as the caller. The elevated write is limited to the internal item links.",
    ),
    (
        "purchase/bill_origins.rs::adopt_locked",
        2,
        "After `adopt` required the Purchase Manager and Accounting Manager groups and write access on the one selected bill, with the bill, its items, the purchase lines and the orders locked and the caller's read and write access on the orders checked. Creates only the private `purchase.direct.bill.line` links and the one `purchase.bill.origin.receipt` of that bill, from the locked rows and the validated pairings. Nothing is returned.",
    ),
    (
        "purchase_stock/receipt.rs::_action_cancel",
        1,
        "After the write check on the orders being cancelled, cancels the open transfers found through their `purchase.stock.receipt.link` rows, in the link's company: the receipt and its backorders with the caller's rights, only the generated internal warehouse transfer stages elevated. Received goods, billed quantities or pending replacements prevent cancellation.",
    ),
    (
        "sale_timesheet/history_delivery.rs::adopt",
        2,
        "Reached only from `adopt_source_delivery`, which requires system administration, HR manager and Sales manager rights together. After the selected company, the caller's write access and locks on the closed order and its line, read access to the project and the complete readable time history and posted invoice items were matched to the evidence, the elevated search finds the delivery already recorded for that company, source system and original line (compared only, its id returned) and the elevated create writes one delivery row from those verified values, on a model no user may create.",
    ),
    (
        "sale_timesheet/history_delivery.rs::original_times",
        1,
        "Searches the ids of the imported time entries of one company, source system and original sales line only to compare them with the set the caller can read: any difference refuses the attribution. The entries returned and read afterwards are the caller's own search result.",
    ),
    (
        "stock/bundle.rs::compile_moves",
        1,
        "Reads only which lots are selected on the bundle order being posted, archived ones included, then rebinds that recordset to the caller's environment and checks the caller's read access before any lot field is read. `action_post` checked write access to the order and `post` locked its row first; nothing elevated is returned.",
    ),
    (
        "stock/trade_steps.rs::confirm",
        1,
        "Creates, chains and confirms the internal stage transfers behind the receipt or delivery a trade order or a replenishment rule just created. Operation types and locations come only from `resolve`, which takes them from the warehouse's own generated internal types of that company; company, partner, origin, products and quantities are those its callers admitted after the caller's write check: the order behind the delivery of `sale_stock` and the receipt of `purchase_stock`, at confirmation or for goods it still misses, and the rule of Order Once. Nothing is read back or returned.",
    ),
    (
        "stock/trade_steps.rs::increase_demand",
        1,
        "Raises the open moves behind an order line whose raise the sales or purchase bridge admitted. `carriers` first checks the caller's write right on the order moves and their transfers and locks the chain; the order moves are then written with the caller's rights, and only the internal stage moves linked to them within the same warehouse operation, and the reservations, elevated. Only `product_uom_qty` is written; only the unchanged move ids of the caller are returned.",
    ),
    (
        "stock/trade_steps.rs::reduce_demand",
        1,
        "Lowers the open moves behind an order line that asks for less. `carriers` first checks the caller's write right on the order moves and their transfers and locks the chain; the order moves are then written with the caller's rights, and only the internal stage moves linked to them within the same warehouse operation are written, released, cancelled when empty and reserved again elevated. Picked goods refuse the change; nothing is returned.",
    ),
    (
        "stock/trade_steps.rs::settle_short_supply",
        1,
        "After a transfer was validated, cancelled or deleted under the caller's own write or unlink check and row locks, lowers the demand of the waiting moves of the next generated warehouse stage to what the completed upstream moves supplied and cancels those left with nothing. The moves are found by SQL from the stage links of the moves just settled, so the caller supplies no id or value, and only `product_uom_qty` is written with privileges.",
    ),
    (
        "hr_recruitment/resume.rs::attach",
        1,
        "Attaches the resume to the applicant just created under job and company checks. The parent, field and filename come from the server.",
    ),
    (
        "sale/portal.rs::portal_accept_quotation",
        1,
        "Confirms only the signed quotation locked for the caller's partner and company after checking its revision, deadline and state. Replaces the caller context before changing the order.",
    ),
    (
        "trade_history_migration/customer_amendment.rs::restore",
        1,
        "The historical restore updates its receipt only after validating the amendment and writing the resolved order under the caller.",
    ),
    (
        "trade_history_migration/service_progress.rs::advance",
        1,
        "After the authorized line update, creates the service receipt change from the validated progress delta. No caller-supplied field map is forwarded.",
    ),
    (
        "trade_history_migration/acceptance.rs::restore",
        1,
        "Stamps only `acceptance_digest` on the one import receipt that `verified_sale::lock` matched to the sale: the caller passed the migration administrator gate, has write access to the locked order and read access to the locked receipt, and the receipt's company, model, order id, external id and source digest equal the evidence. The digest is a validated SHA-256 written once; a replay must match.",
    ),
    (
        "trade_history_migration/completed_receipt.rs::restore",
        2,
        "After the migration administrator gate and, as the caller, write access and a lock on the staged receipt resolved from its import identity in the selected company (header matched to the evidence) and write access to its moves and detail lines: the elevated recordset looks up and creates the import receipt of that transfer, and the elevated call runs stock's superuser-only `_complete_original_receipt` on that one transfer, which requires the supplied moves and details to be exactly the transfer's own. Only the receipt id is returned.",
    ),
    (
        "trade_history_migration/fulfilled_sale.rs::adopt",
        3,
        "After the migration administrator gate and the caller's write checks on the selected company's order, lines, transfer, moves, invoices and items, the internal environment verifies or creates the receipt and links the matched delivery and moves. The other two calls refresh delivered quantities on those lines and attach the verified sales sources to those invoice items. Replay checks the existing links and returns only the receipt id.",
    ),
    (
        "trade_history_migration/invoiced_sale.rs::adopt",
        1,
        "Looks up and creates the import receipt (company, external id, digest, order id, invoice id) of the sale that `restore` write-checked and locked for a migration administrator in the selected company, after the caller's write access and locks on the original invoice, its items and the order lines were taken and the invoice, quantities and prices matched to the order. An existing receipt is only compared with the evidence and its id returned.",
    ),
    (
        "trade_history_migration/multi_invoiced_sale.rs::adopt",
        2,
        "The migration administrator gate and caller's write checks and locks cover the order, lines, delivery, moves, invoices and invoice items. Elevation looks up and records the verified import receipt and creates the delivery and invoice associations for those matched records. Posted invoice data stays unchanged.",
    ),
    (
        "trade_history_migration/lib.rs::restore",
        2,
        "Looks up and creates the import receipt of a service order for a migration administrator: the company must be the selected one, the external id must resolve to the order, the caller needs write access to the locked order and its header must equal the evidence. The search is by that company, model and external id; a found receipt is only compared and its id returned, and the created row holds only those validated values.",
    ),
    (
        "trade_history_migration/open_delivery.rs::restore",
        2,
        "After `verified_sale::lock` (migration administrator, write access to the locked sale, its billed import receipt matched) and the caller's write access and locks on the original transfer, its moves and details and the order lines, creates the delivery link of that order and transfer and one move link per evidenced pair, which must cover exactly the order's lines and the transfer's moves in the same company. The second elevation stamps only `delivery_digest` on that receipt; only its id is returned.",
    ),
    (
        "trade_history_migration/received_purchase.rs::adopt",
        2,
        "After the migration administrator gate, the caller's write access and locks on the staged purchase order and its lines, and a replay of the completed stock receipt (same company, origin, vendor and warehouse receipt type as the order), creates the receipt link of that order and transfer and one move link per evidenced pair, which must cover exactly the order's lines and the transfer's moves on an unclaimed draft order. The second elevation creates the order's import receipt from the validated values; only its id is returned.",
    ),
    (
        "valuation/adjustment/landed.rs::prepare",
        1,
        "After write access on the locked draft landed cost and company, currency and receipt checks, submits only the generated adjustment for review. The stock manager remains the submitter and does not need direct ledger access.",
    ),
    (
        "valuation/adjustment/landed.rs::resubmit",
        1,
        "With write access on the landed cost, submits only that cost's own withdrawn adjustment rows for review again. The caller becomes their submitter and does not need direct ledger access.",
    ),
    (
        "valuation/adjustment/landed.rs::withdraw",
        1,
        "With write access on the landed cost, cancels reviews only for that cost's locked adjustment rows that the caller submitted. A request submitted by someone else refuses the whole withdrawal.",
    ),
    (
        "valuation/ledger.rs::post_dimensional_entry",
        1,
        "Private writer of the automatic inventory journal: creates and posts one `account.move` in the given company, journal and date with a server-built label and balanced legs, in a company-scoped environment with the caller's context dropped, then verifies it is posted there and returns only its id. Every caller is crate-private and derives journal and accounts on the server (the published posting profile, stored distributions, or legs frozen by the stock transaction); the one user-entered amount, an adjustment, needs write access, the Accounting Manager group and an approver other than the preparer.",
    ),
    (
        "valuation/ledger/movements.rs::item_cost",
        1,
        "Reads the unit cost (`_get_standard_price`) of one product in the company of a completed stock line, to value an inventory gain when the valuation pool holds no quantity. Company and product come from the done move lines given to the completion hook, which checks the caller's read access to those lines; the cost only enters the posted gain value and is not returned to the caller.",
    ),
];

// ----- discovery ---------------------------------------------------------------------------------

fn workspace() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(Path::parent)
        .unwrap()
        .to_owned()
}

/// Literal `#[path]` modules outside a crate remain part of both security inventories.
#[test]
fn scanner_path_attribute_reads_external_sources() {
    let temp = tempfile::tempdir().unwrap();
    let consumer = temp.path().join("consumer");
    let shared = temp.path().join("shared");
    std::fs::create_dir_all(consumer.join("src")).unwrap();
    std::fs::create_dir_all(shared.join("nested")).unwrap();
    std::fs::write(
        consumer.join("src/lib.rs"),
        "#[path = \"../../shared/source.rs\"] mod external;",
    )
    .unwrap();
    std::fs::write(
        consumer.join("build.rs"),
        "#[path = \"../shared/source.rs\"] mod external;",
    )
    .unwrap();
    std::fs::write(
        shared.join("source.rs"),
        "pub fn checked(tx: &mut Transaction) { tx.sudo(true); }\n#[path = \"nested/child.rs\"] mod child;",
    ).unwrap();
    std::fs::write(
        shared.join("nested/child.rs"),
        "pub fn nested(tx: &mut Transaction) { tx.sudo(true); }",
    )
    .unwrap();
    for (files, prefix) in [
        (
            scan::module_files(&consumer.join("src/lib.rs")),
            "../../shared",
        ),
        (scan::other_roots(&consumer), "../shared"),
    ] {
        assert_eq!(
            scan::transaction_entry_points(&files),
            BTreeMap::from([
                (
                    "external::checked".to_owned(),
                    format!("{prefix}/source.rs")
                ),
                (
                    "external::child::nested".to_owned(),
                    format!("{prefix}/nested/child.rs")
                ),
            ])
        );
        assert_eq!(
            scan::sudo_sites(&files, "fixture"),
            BTreeMap::from([
                (format!("fixture/{prefix}/source.rs::checked"), 1),
                (format!("fixture/{prefix}/nested/child.rs::nested"), 1),
            ])
        );
    }
}

/// A default child of a `#[path]` source is beside that source, regardless of its stem.
#[test]
fn scanner_path_attribute_default_child_uses_parent_directory() {
    assert_scanner_path_attribute_default_child(false);
}

/// Inline module components start at the explicit source's parent, without its stem.
#[test]
fn scanner_path_attribute_inline_default_child_uses_parent_directory() {
    assert_scanner_path_attribute_default_child(true);
}

fn assert_scanner_path_attribute_default_child(inline: bool) {
    let temp = tempfile::tempdir().unwrap();
    let consumer = temp.path().join("consumer");
    let shared = temp.path().join("shared");
    let child = if inline {
        "inline/child.rs"
    } else {
        "child.rs"
    };
    let module = if inline {
        "external::inline::child"
    } else {
        "external::child"
    };
    let actual = shared.join(child);
    // The old scanner incorrectly inserted `source/`. Give that location a valid but
    // different source so a scan that merely succeeds cannot mask the missed real code.
    let decoy = shared.join("source").join(child);
    std::fs::create_dir_all(consumer.join("src")).unwrap();
    std::fs::create_dir_all(actual.parent().unwrap()).unwrap();
    std::fs::create_dir_all(decoy.parent().unwrap()).unwrap();
    std::fs::write(
        consumer.join("src/lib.rs"),
        "#[path = \"../../shared/source.rs\"] mod external;",
    )
    .unwrap();
    std::fs::write(
        consumer.join("build.rs"),
        "#[path = \"../shared/source.rs\"] mod external;",
    )
    .unwrap();
    std::fs::write(
        shared.join("source.rs"),
        if inline {
            "mod inline { mod child; }"
        } else {
            "mod child;"
        },
    )
    .unwrap();
    std::fs::write(
        actual,
        "pub fn actual(tx: &mut Transaction) { tx.sudo(true); }",
    )
    .unwrap();
    std::fs::write(
        decoy,
        "pub fn decoy(tx: &mut Transaction) { tx.sudo(true); tx.sudo(true); }",
    )
    .unwrap();
    for (files, prefix) in [
        (
            scan::module_files(&consumer.join("src/lib.rs")),
            "../../shared",
        ),
        (scan::other_roots(&consumer), "../shared"),
    ] {
        assert_eq!(
            scan::transaction_entry_points(&files),
            BTreeMap::from([(format!("{module}::actual"), format!("{prefix}/{child}"))]),
        );
        assert_eq!(
            scan::sudo_sites(&files, "fixture"),
            BTreeMap::from([(format!("fixture/{prefix}/{child}::actual"), 1)]),
        );
    }
}

fn scanner_panic_message(panic: Box<dyn std::any::Any + Send>) -> String {
    if let Some(message) = panic.downcast_ref::<String>() {
        message.clone()
    } else if let Some(message) = panic.downcast_ref::<&str>() {
        (*message).to_owned()
    } else {
        panic!("scanner panic did not contain a diagnostic")
    }
}

/// A missing explicit source must fail; a default module file cannot hide the missing path.
#[test]
fn scanner_path_attribute_missing_source_fails_loudly() {
    let temp = tempfile::tempdir().unwrap();
    let lib = temp.path().join("lib.rs");
    std::fs::write(&lib, "#[path = \"missing.rs\"] mod external;").unwrap();
    std::fs::write(temp.path().join("external.rs"), "pub fn skipped() {}").unwrap();
    let message = scanner_panic_message(
        std::panic::catch_unwind(|| scan::module_files(&lib))
            .err()
            .expect("missing source was accepted"),
    );
    // The OS error suffix varies by platform; the scanner's exact path-bearing prefix does not.
    assert!(
        message.starts_with(&format!(
            "cannot read {}: ",
            temp.path().join("missing.rs").display()
        )),
        "{message}"
    );
}

/// Unsupported or ambiguous attribute values cannot silently choose a default module file.
#[test]
fn scanner_path_attribute_invalid_values_fail_loudly() {
    let temp = tempfile::tempdir().unwrap();
    let lib = temp.path().join("lib.rs");
    std::fs::write(temp.path().join("external.rs"), "pub fn skipped() {}").unwrap();
    for (attribute, expected) in [
        (
            "#[path = 42]",
            "module external: #[path] must be one non-empty string literal",
        ),
        (
            "#[path = \"\"]",
            "module external: #[path] must be one non-empty string literal",
        ),
        (
            "#[path = \"external.rs\"] #[path = \"other.rs\"]",
            "module external: duplicate #[path] attributes",
        ),
    ] {
        std::fs::write(&lib, format!("{attribute} mod external;")).unwrap();
        let message = scanner_panic_message(
            std::panic::catch_unwind(|| scan::module_files(&lib))
                .err()
                .expect("invalid path attribute was accepted"),
        );
        assert_eq!(message, expected);
    }
}

/// Every row has exactly one function and every function exactly one row.
#[test]
fn every_public_entry_point_has_a_row() {
    let files = scan::module_files(&workspace().join("crates/erp-orm/src/lib.rs"));
    let found = scan::transaction_entry_points(&files);
    assert!(
        found.len() > 100,
        "the scan found only {} entry points: is it reading erp-orm's source?",
        found.len()
    );
    let mut rows: BTreeSet<&str> = BTreeSet::new();
    for (name, class) in ENTRY_POINTS {
        assert!(rows.insert(name), "{name} has two rows");
        match class {
            Unchecked(reason) => assert!(!reason.trim().is_empty(), "{name}: no reason"),
            Gap(reason) => {
                assert!(!reason.trim().is_empty(), "{name}: no reason");
                eprintln!("parity gap: {name}: {reason}");
            }
            Checked(_) | CheckedRefusesSu(_) => {}
        }
    }
    let missing: Vec<String> = found
        .iter()
        .filter(|(name, _)| !rows.contains(name.as_str()))
        .map(|(name, file)| format!("{name} (crates/erp-orm/src/{file})"))
        .collect();
    let stale: Vec<&&str> = rows
        .iter()
        .filter(|name| !found.contains_key(**name))
        .collect();
    assert!(
        missing.is_empty() && stale.is_empty(),
        "public functions taking the transaction without a row in ENTRY_POINTS (add one: Checked \
         with a probe in `probe`, or Unchecked/Gap with the reason): {missing:#?}\nrows without a \
         function: {stale:?}"
    );
}

/// The call sites `scan` finds in every crate and addon of the workspace, outside tests: library
/// roots, binaries and build scripts (crates with no library root too).
fn workspace_sites(
    scan: fn(&[scan::SourceFile], &str) -> BTreeMap<String, usize>,
) -> BTreeMap<String, usize> {
    let mut found: BTreeMap<String, usize> = BTreeMap::new();
    for dir in ["crates", "addons"] {
        let mut roots: Vec<PathBuf> = std::fs::read_dir(workspace().join(dir))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.join("src/lib.rs").exists())
            .collect();
        roots.sort();
        for root in roots {
            let name = root.file_name().unwrap().to_string_lossy().into_owned();
            let files = scan::module_files(&root.join("src/lib.rs"));
            found.extend(scan(&files, &name));
        }
        // binaries and build scripts (crates with no library root too)
        let mut dirs: Vec<PathBuf> = std::fs::read_dir(workspace().join(dir))
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.is_dir())
            .collect();
        dirs.sort();
        for root in dirs {
            let name = root.file_name().unwrap().to_string_lossy().into_owned();
            let files = scan::other_roots(&root);
            found.extend(scan(&files, &name));
        }
    }
    found
}

/// Every `sudo(true)` call site outside tests has a row with its reason and count.
#[test]
fn sudo_sites_are_listed() {
    let found = workspace_sites(scan::sudo_sites);
    let listed: BTreeMap<String, usize> = SUDO_SITES
        .iter()
        .map(|(site, n, _)| ((*site).to_owned(), *n))
        .collect();
    assert_eq!(listed.len(), SUDO_SITES.len(), "a sudo site has two rows");
    assert_eq!(
        found, listed,
        "sudo(true) call sites differ from SUDO_SITES (add or update the row with its reason)"
    );
}

/// Every call site outside tests of `ReadAuditOwner::new`, `read_only_audited` and
/// `Transaction::take_audit_attempt` (`<crate>/<file>::<function> <callee>`, how many): who
/// declares itself the read-audit owner of a read-only transaction, or takes its evidence out,
/// and why. An owner promises to write the attempt evidence before it releases the result, and
/// taking the evidence out of a transaction that is not the caller's own would let an elevated
/// read go without its row (A2, P4; review cycle 10). Native addon code is bounded by
/// the P6 lint; until then this list is the boundary.
const READ_AUDIT_SITES: &[(&str, usize, &str)] = &[
    (
        "erp-orm/transaction.rs::read_only_audited read_only_audited",
        1,
        "`CredentialOptions::read_only_audited` forwards the owner to the `BeginOptions` it wraps; it declares no owner of its own",
    ),
    (
        "erp-rpc/service.rs::attempt ReadAuditOwner::new",
        2,
        "the RPC service is the read-audit owner of every read-effect call, from a constant, never from request input: once for a session call, once for a credential call",
    ),
    (
        "erp-rpc/service.rs::attempt read_only_audited",
        2,
        "declares that owner on the begin options of a session call and on the credential options of a credential call",
    ),
    (
        "erp-rpc/service.rs::evidence_of take_audit_attempt",
        1,
        "the owner takes the attempt evidence of its own transaction after the body, to write the `read_ok` or attempt row before the result is released",
    ),
];

/// Every read-audit owner call site outside tests has a row with its reason and count.
#[test]
fn read_audit_sites_are_listed() {
    let found = workspace_sites(scan::read_audit_sites);
    let listed: BTreeMap<String, usize> = READ_AUDIT_SITES
        .iter()
        .map(|(site, n, _)| ((*site).to_owned(), *n))
        .collect();
    assert_eq!(
        listed.len(),
        READ_AUDIT_SITES.len(),
        "a read-audit site has two rows"
    );
    assert_eq!(
        found, listed,
        "read-audit owner call sites differ from READ_AUDIT_SITES (add or update the row with \
         its reason)"
    );
}

// ----- the recording policy ----------------------------------------------------------------------

/// The (model, operation) pairs the engine asked the policy about.
type Log = Arc<Mutex<Vec<(String, Operation)>>>;

/// A `DomainPolicy` that records every model check and access domain the engine asks for.
struct Recording {
    inner: DomainPolicy,
    log: Log,
}

impl Recording {
    fn note(&self, model: &ModelSpec, op: Operation) {
        self.log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .push((model.name.to_owned(), op));
    }
}

impl AccessPolicy for Recording {
    fn group_refs_are_stable(&self) -> bool {
        self.inner.group_refs_are_stable()
    }

    fn generation(&self) -> PolicyGeneration {
        self.inner.generation()
    }

    fn snapshot(&self) -> SnapshotRef {
        self.inner.snapshot()
    }

    fn needs_resolved_principals(&self) -> bool {
        self.inner.needs_resolved_principals()
    }

    fn intern_groups(&self, groups: &GroupSet) -> erp_fields::Result<InternedGroups> {
        self.inner.intern_groups(groups)
    }

    fn check_model(
        &self,
        b: &PrincipalBinding<'_>,
        model: &ModelSpec,
        op: Operation,
    ) -> erp_fields::Result<()> {
        self.note(model, op);
        self.inner.check_model(b, model, op)
    }

    fn access_domain(
        &self,
        b: &PrincipalBinding<'_>,
        model: &ModelSpec,
        op: Operation,
    ) -> erp_fields::Result<AccessDomain> {
        self.note(model, op);
        self.inner.access_domain(b, model, op)
    }

    fn field_access(
        &self,
        b: &PrincipalBinding<'_>,
        model: &ModelSpec,
    ) -> erp_fields::Result<Arc<erp_orm::FieldMask>> {
        self.inner.field_access(b, model)
    }

    fn groups(&self, direct: &[GroupId]) -> erp_fields::Result<GroupSet> {
        self.inner.groups(direct)
    }

    fn allowing_groups(
        &self,
        model: &ModelSpec,
        op: Operation,
    ) -> erp_fields::Result<Vec<GroupId>> {
        self.inner.allowing_groups(model, op)
    }

    fn has_capability(
        &self,
        b: &PrincipalBinding<'_>,
        cap: &Capability,
    ) -> erp_fields::Result<bool> {
        self.inner.has_capability(b, cap)
    }

    fn explain(&self, req: &ExplainRequest<'_>) -> erp_fields::Result<Explanation> {
        self.inner.explain(req)
    }
}

// ----- the probes --------------------------------------------------------------------------------

/// The fixture: `shown` (val 1) and `hidden` (val -1) objects, a category, a container linking
/// both objects; two counter items, `Shown` and `Hidden`, of one counter.
struct Fixture {
    shown: i64,
    hidden: i64,
    categ: i64,
    container: i64,
    items: [i64; 2],
    /// The keyed object the read rule hides.
    keyed_hidden: i64,
}

/// What a probe saw.
#[derive(Debug)]
enum Seen {
    /// The ids the call returned.
    Ids(Vec<i64>),
    /// A count of objects.
    Count(u64),
    /// A structured answer (groups, web results), as text: the objects' names show in it.
    Text(String),
    /// A yes/no answer about the hidden record.
    Bool(bool),
    /// The call returned nothing to look at.
    Done,
}

fn browse(env: &erp_orm::Env, ids: &[i64]) -> Records {
    env.records(OBJ)
        .unwrap()
        .browse(ids.iter().copied())
        .unwrap()
}

fn vals(pairs: &[(&str, Value)]) -> ValueMap {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn row(pairs: &[(&str, Value)]) -> BTreeMap<String, Value> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn ids_of(rows: &[BTreeMap<String, Value>]) -> Vec<i64> {
    rows.iter()
        .filter_map(|r| match r.get("id") {
            Some(Value::Int(id)) => Some(*id),
            _ => None,
        })
        .collect()
}

/// Run the probe of `name` in `tx`; `None` for a name without a probe.
fn panel_count(value: Value) -> Seen {
    let response = value.dict().expect("panel response dictionary");
    let values = response.get("values").unwrap();
    let Value::Rows(rows) = values else {
        panic!("panel choices must be columnar rows: {values:?}");
    };
    let Value::Int(count) = rows.get(0).unwrap().get("__count").unwrap() else {
        panic!("panel count must be an integer");
    };
    Seen::Count(u64::try_from(count).unwrap())
}

async fn probe(name: &str, tx: &mut Transaction, f: &Fixture) -> Option<erp_fields::Result<Seen>> {
    let env = tx.env();
    let both = [f.shown, f.hidden];
    let hidden = browse(&env, &[f.hidden]);
    let all = browse(&env, &both);
    let objs = |_: &Transaction| env.records(OBJ).unwrap();
    let typed = || env.model::<SomeObj>().unwrap();
    let typed_hidden = typed().browse([f.hidden]).unwrap();
    let typed_all = typed().browse(both).unwrap();
    let everything = Domain::TRUE;
    let opts = SearchOptions::default();
    let named = ["name"];
    let result: erp_fields::Result<Seen> =
        match name {
            "Records::cell" => hidden.cell(tx, "name").await.map(|_| Seen::Done),
            "Records::cells" => all.cells(tx, "name").await.map(|_| Seen::Done),
            "Records::value" => hidden.value(tx, "name").await.map(|_| Seen::Done),
            "Records::values" => all.values(tx, "name").await.map(|_| Seen::Done),
            "Records::read" => all.read(tx, &named).await.map(|_| Seen::Done),
            "Records::read_binary_bounded" => hidden
                .read_binary_bounded(tx, "document", 32, 64)
                .await
                .map(|_| Seen::Done),
            "Records::read_content_binary" => hidden
                .read_content_binary(tx, "document", 32, true)
                .await
                .map(|content| {
                    let content = content.expect("the hidden record has a document");
                    assert_eq!(content.bytes.as_deref(), Some(HIDDEN_DOCUMENT));
                    assert!(content.digest.is_some());
                    Seen::Done
                }),
            "Records::read_with" => all
                .read_with(tx, &named, Load::Raw)
                .await
                .map(|_| Seen::Done),
            "Records::read_rows" => all
                .read_rows(tx, &named, Load::Raw)
                .await
                .map(|_| Seen::Done),
            "Records::fetch" => all.fetch(tx, Some(&named)).await.map(|()| Seen::Done),
            "Records::related" => all.related(tx, "categ_id").await.map(|_| Seen::Done),
            "Records::reference" => hidden.reference(tx, "name").await.map(|_| Seen::Done),
            "Records::filtered_domain" => all
                .filtered_domain(tx, &Domain::condition("val", Operator::Gt, -5).unwrap())
                .await
                .map(|_| Seen::Done),
            "Records::filtered_path" => all.filtered_path(tx, "name").await.map(|_| Seen::Done),
            "Records::filtered_values" => all
                .filtered_values(tx, "val", |_| true)
                .await
                .map(|_| Seen::Done),
            "Records::mapped_path" => all.mapped_path(tx, "name").await.map(|_| Seen::Done),
            "Records::grouped" => all.grouped(tx, "name").await.map(|_| Seen::Done),
            "Records::grouped_records" => all
                .grouped_records(tx, "categ_id")
                .await
                .map(|_| Seen::Done),
            "Records::sorted" => all.sorted(tx, Some("val"), false).await.map(|_| Seen::Done),
            "Records::web_read" => all
                .web_read(tx, Spec::new().field("name"))
                .await
                .map(|_| Seen::Done),
            "Records::get_field_translations" => hidden
                .get_field_translations(tx, "name")
                .await
                .map(|_| Seen::Done),
            "Records::x2many_commands" => {
                let container = env
                    .records("test_access.container")
                    .unwrap()
                    .browse([f.container])
                    .unwrap();
                container
                    .x2many_commands(tx, "some_ids")
                    .await
                    .map(|commands| {
                        Seen::Ids(
                            commands
                                .into_iter()
                                .flat_map(|c| match c {
                                    Command::Set(ids) => ids.iter().map(|i| i.get()).collect(),
                                    Command::Link(id) | Command::Update(id, _) => vec![id.get()],
                                    _ => Vec::new(),
                                })
                                .collect(),
                        )
                    })
            }
            "Records::read_x2many_page" => env
                .records("test_access.container")
                .unwrap()
                .browse([f.container])
                .unwrap()
                .read_x2many_page(tx, "some_ids", 0, 10)
                .await
                .map(Seen::Ids),
            "Records::check_access" => hidden.check_access(tx, Read).await.map(|()| Seen::Done),
            "Records::has_access" => hidden.has_access(tx, Read).await.map(Seen::Bool),
            "Records::filtered_access" => all
                .filtered_access(tx, Read)
                .await
                .map(|r| Seen::Ids(r.ids())),
            "Records::search" => objs(tx)
                .search(tx, &everything)
                .await
                .map(|r| Seen::Ids(r.ids())),
            "Records::search_with" => objs(tx)
                .search_with(tx, &everything, &opts)
                .await
                .map(|r| Seen::Ids(r.ids())),
            "Records::stream" => {
                match objs(tx)
                    .stream(tx, &everything, &named, &StreamOptions::new())
                    .await
                {
                    Ok(mut stream) => {
                        let mut ids = Vec::new();
                        loop {
                            match stream.next(tx).await {
                                Ok(Some(window)) => {
                                    for i in window.indices() {
                                        ids.extend(window.i64(i, "id").unwrap());
                                    }
                                }
                                Ok(None) => break Ok(Seen::Ids(ids)),
                                Err(e) => break Err(e),
                            }
                        }
                    }
                    Err(e) => Err(e),
                }
            }
            "RowsStream::next" => match all.stream_records(&named, &StreamOptions::new()) {
                Ok(mut stream) => stream.next(tx).await.map(|_| Seen::Done),
                Err(e) => Err(e),
            },
            "Records::search_count" => objs(tx)
                .search_count(tx, &everything, None)
                .await
                .map(Seen::Count),
            "Records::search_query" | "SearchQuery::ids" => {
                match objs(tx).search_query(tx, &everything, &opts).await {
                    Ok(mut query) => query
                        .ids(tx)
                        .await
                        .map(|ids| Seen::Ids(ids.iter().map(|i| i.get()).collect())),
                    Err(e) => Err(e),
                }
            }
            "SearchQuery::records" => match objs(tx).search_query(tx, &everything, &opts).await {
                Ok(mut query) => query.records(tx).await.map(|r| Seen::Ids(r.ids())),
                Err(e) => Err(e),
            },
            "SearchQuery::count" => match objs(tx).search_query(tx, &everything, &opts).await {
                Ok(query) => query.count(tx).await.map(Seen::Count),
                Err(e) => Err(e),
            },
            "Records::name_search" => objs(tx)
                .name_search(tx, "")
                .await
                .map(|r| Seen::Ids(r.into_iter().map(|(id, _)| id).collect())),
            "Records::name_search_with" => objs(tx)
                .name_search_with(tx, "", &NameSearch::default())
                .await
                .map(|r| Seen::Ids(r.into_iter().map(|(id, _)| id).collect())),
            "Records::search_read" => objs(tx)
                .search_read(tx, &everything, &named, &opts)
                .await
                .map(|rows| Seen::Ids(ids_of(&rows))),
            "query::run" => erp_orm::query::run(tx, &env, &query_ast())
                .await
                .map(|result| match result {
                    erp_orm::query::QueryResult::Rows { rows, .. } => Seen::Ids(ids_of(&rows)),
                    other => Seen::Text(format!("{other:?}")),
                }),
            "query::check" => erp_orm::query::check(tx, &env, &query_ast())
                .await
                .map(|()| Seen::Done),
            "Records::search_after" => objs(tx)
                .search_after(tx, &everything, &SearchOptions::new().limit(10), None)
                .await
                .map(|page| Seen::Ids(page.records.ids())),
            "Records::web_search_read" => objs(tx)
                .web_search_read(
                    tx,
                    WebSearchRead {
                        domain: everything.clone(),
                        specification: Spec::new().field("name"),
                        offset: 0,
                        limit: None,
                        order: None,
                        count_limit: None,
                    },
                )
                .await
                .map(|v| Seen::Text(format!("{v:?}"))),
            "Records::web_name_search" => objs(tx)
                .web_name_search(
                    tx,
                    WebNameSearch {
                        name: String::new(),
                        specification: Spec::new().field("name"),
                        domain: everything.clone(),
                        operator: Operator::ILike,
                        limit: None,
                    },
                )
                .await
                .map(|v| Seen::Text(format!("{v:?}"))),
            "Records::_read_group" => objs(tx)
                ._read_group(tx, ReadGroup::new(everything.clone()).groupby(["name"]))
                .await
                .map(|g| Seen::Text(format!("{g:?}"))),
            "Records::read_group" => objs(tx)
                .read_group(tx, ReadGroup::new(everything.clone()).groupby(["name"]))
                .await
                .map(|g| Seen::Text(format!("{g:?}"))),
            "Records::_read_grouping_sets" => objs(tx)
                ._read_grouping_sets(
                    tx,
                    ReadGroupingSets::new(everything.clone(), vec![vec!["name"]]),
                )
                .await
                .map(|g| Seen::Text(format!("{g:?}"))),
            "Records::formatted_read_group" => objs(tx)
                .formatted_read_group(tx, FormattedReadGroup::new(everything.clone(), ["name"]))
                .await
                .map(|g| Seen::Text(format!("{g:?}"))),
            "Records::formatted_read_grouping_sets" => objs(tx)
                .formatted_read_grouping_sets(
                    tx,
                    FormattedReadGroupingSets {
                        domain: everything.clone(),
                        grouping_sets: vec![vec!["name".to_owned()]],
                        aggregates: Vec::new(),
                        order: None,
                    },
                )
                .await
                .map(|g| Seen::Text(format!("{g:?}"))),
            "Records::web_read_group" => objs(tx)
                .web_read_group(tx, WebReadGroup::new(everything.clone(), ["name"]))
                .await
                .map(|g| Seen::Text(format!("{g:?}"))),
            "Records::read_progress_bar" => objs(tx)
                .read_progress_bar(
                    tx,
                    ProgressBar {
                        domain: everything.clone(),
                        group_by: "name".to_owned(),
                        field: "name".to_owned(),
                        colors: vec!["Shown".to_owned(), "Hidden".to_owned()],
                    },
                )
                .await
                // the groups (names); the colors of every group name both objects
                .map(|bar| match bar {
                    Value::Map(groups) => {
                        Seen::Text(groups.keys().cloned().collect::<Vec<_>>().join(","))
                    }
                    other => Seen::Text(format!("not a map: {other:?}")),
                }),
            "Records::search_panel_select_range" => {
                let mut args = SearchPanelSelectRange::new("categ_id");
                args.enable_counters = true;
                objs(tx)
                    .search_panel_select_range(tx, args)
                    .await
                    .map(panel_count)
            }
            "Records::search_panel_select_multi_range" => {
                let mut args = SearchPanelSelectMultiRange::new("categ_id");
                args.enable_counters = true;
                objs(tx)
                    .search_panel_select_multi_range(tx, args)
                    .await
                    .map(panel_count)
            }
            "Records::write" => hidden
                .write(tx, RawVals::new().set_cell("val", Cell::Int(5)))
                .await
                .map(|()| Seen::Done),
            "Records::write_base" => hidden
                .write_base(tx, RawVals::new().set_cell("val", Cell::Int(5)))
                .await
                .map(|()| Seen::Done),
            "Records::write_values" => {
                let values = row(&[("val", Value::Int(5))]);
                hidden.write_values(tx, &values).await.map(|()| Seen::Done)
            }
            "Records::set_value" => hidden
                .set_value(tx, "val", Value::Int(5))
                .await
                .map(|()| Seen::Done),
            "Records::assign" => {
                let categ = env
                    .records("test_access.categ")
                    .unwrap()
                    .browse([f.categ])
                    .unwrap();
                hidden
                    .assign(tx, "categ_id", &categ)
                    .await
                    .map(|()| Seen::Done)
            }
            "Records::update_field_translations" => hidden
                .update_field_translations(tx, "name", [("en_US", Value::str("New"))])
                .await
                .map(|_| Seen::Done),
            "Records::web_save" => hidden
                .web_save(
                    tx,
                    WebSave {
                        vals: vals(&[("val", Value::Int(5))]),
                        specification: Spec::new(),
                        next_id: None,
                    },
                )
                .await
                .map(|_| Seen::Done),
            "Records::web_save_multi" => hidden
                .web_save_multi(tx, vec![vals(&[("val", Value::Int(5))])], Spec::new())
                .await
                .map(|_| Seen::Done),
            "Records::web_resequence" => all
                .web_resequence(tx, Spec::new(), "val", 0)
                .await
                .map(|_| Seen::Done),
            "Records::onchange" => hidden
                .onchange(
                    tx,
                    vals(&[("val", Value::Int(5))]),
                    vec!["val".to_owned()],
                    Spec::new(),
                )
                .await
                .map(|_| Seen::Done),
            "Records::onchange_batch" => objs(tx)
                .onchange_batch(
                    tx,
                    vec![vals(&[("val", Value::Int(5))])],
                    vec!["val".to_owned()],
                    Spec::new(),
                )
                .await
                .map(|_| Seen::Done),
            "Records::expect_versions" => env
                .records(KEYED)
                .unwrap()
                .browse([f.keyed_hidden])
                .unwrap()
                .expect_versions(
                    tx,
                    [(erp_fields::RecId::from_real(f.keyed_hidden).unwrap(), 1)],
                )
                .await
                .map(|()| Seen::Done),
            "Records::upsert" => {
                let call = UpsertCall::new("_name_key")
                    .with_rows([RawVals::new()
                        .set_cell("name", Cell::Str("Hidden".into()))
                        .set_cell("val", Cell::Int(5))])
                    .with_update(["val"]);
                env.records(KEYED)
                    .unwrap()
                    .upsert(tx, call)
                    .await
                    .map(|_| Seen::Done)
            }
            "Records::upsert_values" => env
                .records(KEYED)
                .unwrap()
                .upsert_values(
                    tx,
                    "_name_key",
                    &[row(&[
                        ("name", Value::str("Hidden")),
                        ("val", Value::Int(5)),
                    ])],
                    &["val"],
                    &[],
                )
                .await
                .map(|_| Seen::Done),
            "RecordSet::upsert" => {
                let keyed = env.model::<Keyed>().unwrap();
                keyed
                    .upsert(
                        tx,
                        Upsert::on(Keyed::NAME_KEY)
                            .rows([keyed.vals().set(Keyed::NAME, "Hidden").set(Keyed::VAL, 5)])
                            .update([Keyed::VAL]),
                    )
                    .await
                    .map(|_| Seen::Done)
            }
            "Records::create" => objs(tx)
                .create(
                    tx,
                    vec![
                        RawVals::new()
                            .set_cell("name", Cell::Str("New".into()))
                            .set_cell("val", Cell::Int(-2)),
                    ],
                )
                .await
                .map(|_| Seen::Done),
            "Records::create_values" => objs(tx)
                .create_values(
                    tx,
                    &[row(&[("name", Value::str("New")), ("val", Value::Int(-2))])],
                )
                .await
                .map(|_| Seen::Done),
            "Records::unlink" => hidden.unlink(tx).await.map(|()| Seen::Done),
            "Records::web_unlink" => hidden.web_unlink(tx).await.map(|_| Seen::Done),
            "RecordSet::get" => typed_hidden
                .get(tx, SomeObj::NAME)
                .await
                .map(|_| Seen::Done),
            "RecordSet::mapped" => typed_all
                .mapped(tx, SomeObj::NAME)
                .await
                .map(|_| Seen::Done),
            "RecordSet::related" => env
                .model::<CounterItem>()
                .unwrap()
                .browse(f.items)
                .unwrap()
                .related(tx, CounterItem::COUNTER_ID)
                .await
                .map(|_| Seen::Done),
            "RecordSet::filtered_domain" => typed_all
                .filtered_domain(tx, &Domain::condition("val", Operator::Gt, -5).unwrap())
                .await
                .map(|_| Seen::Done),
            "RecordSet::filtered" => typed_all
                .filtered(tx, SomeObj::VAL, |_| true)
                .await
                .map(|_| Seen::Done),
            "RecordSet::sorted" => typed_all
                .sorted(tx, Some("val"), false)
                .await
                .map(|_| Seen::Done),
            "RecordSet::grouped" => typed_all
                .grouped(tx, SomeObj::NAME)
                .await
                .map(|_| Seen::Done),
            "RecordSet::search" => typed()
                .search(tx, &everything)
                .await
                .map(|r| Seen::Ids(r.as_records().ids())),
            "RecordSet::search_with" => typed()
                .search_with(tx, &everything, &opts)
                .await
                .map(|r| Seen::Ids(r.as_records().ids())),
            "RecordSet::search_count" => typed()
                .search_count(tx, &everything, None)
                .await
                .map(Seen::Count),
            "RecordSet::name_search" => typed()
                .name_search(tx, "")
                .await
                .map(|r| Seen::Ids(r.into_iter().map(|(id, _)| id).collect())),
            "RecordSet::name_search_with" => typed()
                .name_search_with(tx, "", &NameSearch::default())
                .await
                .map(|r| Seen::Ids(r.into_iter().map(|(id, _)| id).collect())),
            "RecordSet::search_read" => typed()
                .search_read(tx, &everything, &named, &opts)
                .await
                .map(|rows| Seen::Ids(ids_of(&rows))),
            "RecordSet::write" => typed_hidden
                .write(tx, typed_hidden.vals().set(SomeObj::VAL, 5))
                .await
                .map(|()| Seen::Done),
            "RecordSet::set" => typed_hidden
                .set(tx, SomeObj::VAL, 5)
                .await
                .map(|()| Seen::Done),
            "RecordSet::create" => {
                let set = typed();
                set.create(
                    tx,
                    vec![set.vals().set(SomeObj::NAME, "New").set(SomeObj::VAL, -2)],
                )
                .await
                .map(|_| Seen::Done)
            }
            _ => return None,
        };
    Some(result)
}

/// The record-level refusal's first line (its SEC-009 body is's and changes with it;
/// the probe needs the refusal, its model and its operation).
fn record_header(h: &Harness, model: &str, op: Operation) -> String {
    let spec = h.registry().model(model).unwrap();
    let verb = match op {
        Read => "access",
        Write => "modify",
        Create => "create",
        Unlink => "delete",
    };
    format!(
        "Your access rights do not let you {verb} '{}' ({}) records.",
        spec.description, spec.name
    )
}

/// Whether `seen` holds the hidden record (`shown` must be there either way).
fn sees_hidden(name: &str, seen: &Seen, f: &Fixture) -> bool {
    match seen {
        Seen::Ids(ids) => {
            assert!(
                ids.contains(&f.shown),
                "{name}: the shown record is missing: {ids:?}"
            );
            ids.contains(&f.hidden)
        }
        Seen::Count(n) => {
            assert!(*n >= 1, "{name}: the shown record is missing (count {n})");
            *n == 2
        }
        Seen::Text(text) => {
            assert!(
                text.contains("Shown"),
                "{name}: the shown record is missing: {text}"
            );
            text.contains("Hidden")
        }
        Seen::Bool(yes) => *yes,
        Seen::Done => panic!("{name}: a Hidden probe must return what it saw"),
    }
}

async fn fixture(h: &Harness) -> Fixture {
    let mut tx = h.begin().await.unwrap();
    let categ = tx
        .env()
        .records("test_access.categ")
        .unwrap()
        .create_values(&mut tx, &[row(&[("name", Value::str("c1"))])])
        .await
        .unwrap()
        .ids()[0];
    let created = tx
        .env()
        .records(OBJ)
        .unwrap()
        .create_values(
            &mut tx,
            &[
                row(&[
                    ("name", Value::str("Shown")),
                    ("val", Value::Int(1)),
                    ("categ_id", Value::Int(categ)),
                ]),
                row(&[
                    ("name", Value::str("Hidden")),
                    ("val", Value::Int(-1)),
                    ("categ_id", Value::Int(categ)),
                    ("document", Value::Bytes(Arc::from(HIDDEN_DOCUMENT))),
                ]),
            ],
        )
        .await
        .unwrap()
        .ids();
    let container = tx
        .env()
        .records("test_access.container")
        .unwrap()
        .create_values(&mut tx, &[row(&[("name", Value::str("box"))])])
        .await
        .unwrap();
    let linked = browse(&tx.env(), &created);
    container
        .assign(&mut tx, "some_ids", &linked)
        .await
        .unwrap();
    let container = container.ids()[0];
    let counter = tx
        .env()
        .records("test_rel.counter")
        .unwrap()
        .create_values(&mut tx, &[row(&[("name", Value::str("counter"))])])
        .await
        .unwrap()
        .ids()[0];
    let items = tx
        .env()
        .records(ITEM)
        .unwrap()
        .create_values(
            &mut tx,
            &[
                row(&[
                    ("name", Value::str("Shown")),
                    ("counter_id", Value::Int(counter)),
                ]),
                row(&[
                    ("name", Value::str("Hidden")),
                    ("counter_id", Value::Int(counter)),
                ]),
            ],
        )
        .await
        .unwrap()
        .ids();
    let keyed = tx
        .env()
        .records(KEYED)
        .unwrap()
        .create_values(
            &mut tx,
            &[
                row(&[("name", Value::str("Shown")), ("val", Value::Int(1))]),
                row(&[("name", Value::str("Hidden")), ("val", Value::Int(-1))]),
            ],
        )
        .await
        .unwrap()
        .ids();
    tx.batch(
        "INSERT INTO res_users (id, name, login, active) VALUES (2, 'demo', 'demo', true); \
         SELECT setval(pg_get_serial_sequence('res_users', 'id'), 2)",
    )
    .await
    .unwrap();
    tx.commit().await.unwrap();
    Fixture {
        shown: created[0],
        hidden: created[1],
        categ,
        container,
        items: [items[0], items[1]],
        keyed_hidden: keyed[1],
    }
}

async fn begin_user(h: &Harness) -> Transaction {
    let company = CompanyId::new(1).unwrap();
    let principal = PrincipalBuilder::user(UserId::new(DEMO).unwrap())
        .resolution(
            Resolution::in_id_order(GroupSet::default(), [company], NonZeroU64::MIN).unwrap(),
        )
        .companies(vec![company])
        .build()
        .unwrap();
    h.orm()
        .begin_opts(BeginOptions::for_principal(principal))
        .await
        .unwrap()
}

/// Every `Checked` row: refused or filtered for a user, with the policy asked about the
/// operation; allowed for `System`.
#[tokio::test]
async fn checked_entry_points_go_through_the_engine() {
    let rule = Domain::condition("val", Operator::Gt, 0).unwrap();
    let not_hidden = Domain::condition("name", Operator::Ne, "Hidden").unwrap();
    let log: Log = Arc::default();
    let policy = Recording {
        inner: DomainPolicy::builder(Otherwise::Allow)
            .rule_all(OBJ, &rule)
            .rule_all(ITEM, &not_hidden)
            // only reads are restricted: the hidden object may be written but not read, which the
            // upsert still withholds (review SEC-M1)
            .rule(KEYED, Read, rule.clone())
            .build()
            .unwrap(),
        log: Arc::clone(&log),
    };
    let h = Harness::builder([&base_users::ADDON, &test_access::ADDON, &test_rel::ADDON])
        .policy(policy)
        .build()
        .await
        .expect("harness");
    let f = fixture(&h).await;
    let mut failures = Vec::new();
    for (name, class) in ENTRY_POINTS {
        let (Checked(expect) | CheckedRefusesSu(expect)) = class else {
            continue;
        };
        let refuses_su = matches!(class, CheckedRefusesSu(_));
        let op = match expect {
            Refused(op) | Hidden(op) | Asked(op) | Withheld(op) => *op,
        };
        let model = model_of(name);
        // as a user
        let mut tx = begin_user(&h).await;
        // cleared right before the call under test: only what the probe's own call asks counts
        log.lock().unwrap_or_else(PoisonError::into_inner).clear();
        let Some(user) = probe(name, &mut tx, &f).await else {
            failures.push(format!("{name}: no probe"));
            continue;
        };
        drop(tx);
        let asked = log
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .iter()
            .any(|(m, asked)| m == model && *asked == op);
        if !asked {
            failures.push(format!(
                "{name}: the policy was never asked about ({model}, {op})"
            ));
        }
        match (expect, &user) {
            (Refused(_), Err(e))
                if e.kind() == erp_fields::ErrorKind::Access
                    && e.message().starts_with(&record_header(&h, model, op)) => {}
            (Hidden(_), Ok(seen)) if !sees_hidden(name, seen, &f) => {}
            (Asked(_), Ok(_)) => {}
            (Withheld(_), Err(e))
                if e.kind() == erp_fields::ErrorKind::Validation
                    && e.message()
                        == format!("The database refused the change: {KEYED_MESSAGE}") => {}
            _ => failures.push(format!(
                "{name}: as a user, expected {expect:?}, got {user:?}"
            )),
        }
        // as System: the probe itself works and sees everything
        let mut tx = h.begin().await.unwrap();
        let system = probe(name, &mut tx, &f).await.unwrap();
        drop(tx);
        if refuses_su {
            match &system {
                Err(e) if e.kind() == erp_fields::ErrorKind::Access && e.message() == NO_SUDO => {}
                other => failures.push(format!(
                    "{name}: as System, expected the superuser-mode refusal, got {other:?}"
                )),
            }
            continue;
        }
        match (expect, &system) {
            (Refused(_) | Asked(_) | Withheld(_), Ok(_)) => {}
            (Hidden(_), Ok(seen)) if sees_hidden(name, seen, &f) => {}
            _ => failures.push(format!(
                "{name}: as System, expected success, got {system:?}"
            )),
        }
    }
    assert!(failures.is_empty(), "{failures:#?}");
    h.cleanup().await.unwrap();
}
