# Optional monthly transaction tables

A normal install, schema sync, module upgrade and server startup leave ordinary
transaction tables in place. They retain their public primary keys and incoming
foreign keys. Installing accounting projections in `erp_htap` is independent
of this storage migration.

## Before opting in

Conversion changes the public SQL contract for each selected table. The original
relation moves to `erp_keys`, keeping its original OID, primary key, incoming
foreign keys, deletion actions and fields for global uniqueness or exclusion.
Only incoming references to `id` are supported. New references to converted
models target the corresponding private key table. The public range-partitioned
parent has a unique index on `(id, time_column) NULLS NOT DISTINCT`. Triggers
maintain the global keys in the same transaction, including cross-month updates.

Use the ORM for writes. Review external SQL using `ON CONFLICT (id)`, direct
foreign keys, direct table grants, views or `TRUNCATE CASCADE` before opting in.
Leave a table unconverted if those integrations require its public primary key.
Never write to private key tables or partition leaves directly.

Test a restored dump with the target build first. Allow space for a second
copy, rebuilt indexes and WAL. Check PostgreSQL lock capacity. Conversion takes
exclusive locks and rewrites each selected table regardless of the ORM's
`large_table_rows` setting. Back up the database and release together, stop
application processes and writers, and schedule a maintenance window.

## Adding a document model

Measure a slow date-bounded query and the cost of posting before selecting a table.
A native addon can opt a model into the migration planner with one declaration.

```rust
erp_sdk::monthly_table!("example.order", "date_order");
```

Use a stored date or datetime field. For unique or exclusion constraints that span
months, declare the extra stored columns and global index names as in
`addons/account/src/lib.rs`. Do not combine this with leaf retention. The existing
leaf policy can retire data. Monthly document storage keeps all history.

Ask the ORM for the SQL from the installed registry. This call only returns text.

```rust
let sql = erp_sdk::monthly_migration_sql(orm.registry(), "example.order")?;
```

Review the statement and the dependencies below. Compare plans, latency and
write throughput on a disposable copy before scheduling an owner migration.

## Point reads and writes

For declared models, a sequential ORM fetch by record ID can include the stored
time key when every requested record has the same clean value in the transaction
cache. PostgreSQL can then exclude unrelated months. The ORM retries missing IDs
with the original predicate and access checks, so a stale hint cannot hide a
record. Missing, null, dirty and mixed keys use the original query. The ORM does
not need read privileges on the private keys or leaves.

When a single document operation repeats many prepared lookups, use
`tx.with_monthly_point_plans(&["example.order"], orders.len(), async |tx| { … })`
around that work. Measure the operation on the converted database first. The
helper checks the declared public parents and temporarily requests generic plans
only for one document in a write transaction with automatic plan selection. It
leaves explicit planner settings intact. Cancellation requires rollback. Keep
range reports and bulk processing outside that scope.

In a write transaction, a fetch for one ID with a clean time key can reuse a
prepared statement when all rule parameters are lists of integer IDs. Each
execution binds the current rule values, record ID and time key. A miss still
checks the same access rules without the time key. The default connection pool
uses the most recently returned idle session first to reuse prepared statements
after a burst. This choice does not change the order of waiting writers.

Journal creation and posting use this scope for the header and line models.
Posting checks for earlier posted entries only for journals whose accounting
date must move past a lock date, in one lookup for the affected journals.
Posting still reads the complete set of lines, including when a lock date moves
a journal to a different month. For analytical routing see
[accounting projections](../addons/account_htap/README.md).

When native writers queue on the same `RunOptions::serialize_on` key, the
top-level General Ledger and Balance Sheet reports share a
limit on concurrent history scans. The limit is local to one ORM and uses
the ERP process's available CPUs, setting aside a third (rounded down)
for other work. It applies to read-only transactions on the primary.
Short queries, drill-downs, reads on a replica and writes stay outside
this queue. A waiting reader keeps its connection and a wait past the
transaction's lock timeout returns a lock error. The permit is released
on completion, error or cancellation. Avoid nested waits.

## Owner migration

Run `psql -X -v ON_ERROR_STOP=1` from the release source root with the database
owner connection. Select only installed tables that have been reviewed. For
example, to convert sales orders and their lines together, run

```sql
BEGIN;
\i crates/erp-orm/src/partition/monthly.sql
SELECT erp_keys.convert('sale_order','date_order','{}','{}');
SELECT erp_keys.convert('sale_order_line','date_order','{}','{}');
COMMIT;
```

The declarations live in the owning addons. Supply the exact key,
extra columns and global indexes for the selected table.

| Table | Key | Extra columns | Global indexes |
| --- | --- | --- | --- |
| sale_order, sale_order_line, purchase_order | date_order | `{}` | `{}` |
| purchase_order_line, crm_lead | create_date | `{}` | `{}` |
| hr_attendance | check_in | `{employee_id,check_out}` | `{hr_attendance_overlap,hr_attendance_one_open}` |
| account_move | date | `{full_reversal_of_id,state}` | `{account_move_full_reversal}` |
| account_move_line | date | `{bill_source_line_id,dimension_set_id}` | `{account_move_line_bill_source_set}` |

Refresh the owner functions from the matching SQL file before upgrading any
previously converted installation. Run normal schema sync and privilege
publication. Check key counts, constraint enforcement and analytical totals
before restarting processes. Include both private schemas in backups. Restore
the matching database and release together for rollback. Dropped columns can
retain disk space until a later table rewrite.

When installing an addon with new indexes on an existing monthly parent, allow
the owner to complete concurrent index creation in the leaf schemas. Check the
post-commit steps before restoring traffic. The build tracks the leaf OID and
schema when checking, attaching or cleaning up a child index. A replacement
partition requires another synchronization.

## Rollover

Conversion prepares existing months, last month and the current month through
twelve months ahead. Missing dates and outliers remain readable in the default
leaf. Upkeep extends the window on converted tables only. If a month is already
occupied in the default leaf, upkeep logs a warning and leaves the rows there.
No transaction history expires.

To prepare a range before importing history or promote an occupied month,
stop writers and run the following as owner in a maintenance window. Moving
rows between detached leaves avoids firing business triggers and cascading
deletions. The operation reattaches both leaves atomically.

```sql
SELECT erp_keys.ensure_months('sale_order', DATE '2038-10-01', DATE '2038-10-01');
```

Run the regressions on an isolated PostgreSQL 18 instance.

```sh
psql -X -v ON_ERROR_STOP=1 -f crates/erp-orm/src/partition/monthly_test.sql
cargo test -p erp-suite-account --test monthly
```
