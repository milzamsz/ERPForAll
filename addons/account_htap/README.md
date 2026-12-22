# Accounting HTAP

Install `account_htap` explicitly to enable the projections. Installing or upgrading
`account_reporting` alone continues to use the public ledger. Run the module lifecycle
and runtime grants as the schema owner. Allow a maintenance window for
the initial copy and index build. The source tables are locked against concurrent writes
until the install transaction commits. Plan space for a second copy of journal rows,
its indexes and WAL. Validate on a recent staging copy before production deployment.

## Storage and consistency

The PostgreSQL database contains two monthly range-partitioned reporting tables,
`erp_htap.account_move` and `erp_htap.account_move_line`. Installing projections leaves the public ledger's primary and foreign keys intact.
Converting the source tables separately changes the foreign key target. See
[monthly transactions](../../docs/monthly-transactions.md) before planning that migration.

Row triggers propagate journal changes in the same transaction. A synchronization
failure aborts the posting. This trades additional posting I/O for consistent reads.
Reports keep the caller's ORM permissions, domains and record rules. The dynamic report
runtime checks viewer access and resolves options before choosing a source. The same
policy covers options, lines, expansions, drill actions and exports. Opening a document
uses the public ledger.

## Report routing

With this addon installed, the following single-company, single-period reports use
projections when their external ID and provider match the shipped pair.

- Posted Journal Activity, Account Movements, Trial Balance and Balance Sheet
- Profit and Loss, Tax Report and Invoice Analysis

Cash Flow, General Ledger, Partner Ledger, aged reports, other definitions,
period comparisons and custom provider filters stay on the source. This avoids
scanning every month for reports with costly cross-period joins. The server checks
the installed addon's `reporting.projected_reports` declarations on each request.
Display names and client-supplied routing hints do not select a schema.

The invoice pivot and graph use projections for the posted invoice domain grouped by
partner and invoice type with the covered sums and count. Drafts, additional filters
and other groupings use the source. Revenue by category, journal dashboard totals
and dimension grouping retain their explicit projection scope. Related masters and
reconciliation history remain in public.

Only the schema owner should have CREATE on erp_htap. Runtime roles need USAGE on
that schema and SELECT on both parents and their source tables. Rerun runtime grants
after any change to source privileges. Missing permissions, row-level security on a
source or missing parents prevent routing to projections.
Do not disable triggers during bulk imports. After an import that bypasses triggers,
rebuild from the authoritative tables before reopening reporting.

## Monthly maintenance

Provisioning creates historical months with data, last month, the current month and
twelve months ahead. New dates outside that range remain immediately visible through
the default partition. Undated rows stay there until their related date is populated.
Run the following as schema owner monthly in a low-traffic window. The source locks
prevent concurrent writes while outlying dates move to their monthly partitions.

```sql
BEGIN;
SELECT erp_htap.provision('account_move');
SELECT erp_htap.provision('account_move_line');
COMMIT;
ANALYZE erp_htap.account_move;
ANALYZE erp_htap.account_move_line;
```

If a stored field changes, provisioning rebuilds the affected projection and restores
reader grants. To check a migration, compare both directions with EXCEPT ALL under
one snapshot. Compare account totals by company, posted status and accounting period.
Measure posting throughput as well as reporting latency before adjusting indexes.

## Reproducible tests

Run each SQL fixture with psql -X -v ON_ERROR_STOP=1 -f against a disposable PostgreSQL
18 database as its owner with permission to create roles. Both fixtures roll back in default mode.
The projection test covers backfill, date changes, cascading deletes, rollback,
schema extensions, read-only grants and truncation. The benchmark compares a single
month of synthetic activity against an unpartitioned table with the posted company and account indexes.
Use `-v large=1` with benchmark.sql for two million rows, VACUUM ANALYZE and
three warm samples. That mode commits its fixtures in the disposable database.
The benchmark does not measure a full statement or predict production latency.

Run `cargo test -p erp-suite-account --test htap` with the repository test database
configuration to exercise the module installer and read-only transaction guard.

## Full report benchmark

Run the following from the repository root with the test cluster set up as described in
the development guide. The ignored test creates its own PostgreSQL 18 database, installs
the addons, posts four seed entries and loads synthetic data. It does not take an existing
ERP database as input, and it never writes synthetic rows to Main Company or another
production database. Allow space for both the ledger and its projections, indexes and WAL.

```sh
cargo test --locked -p erp-suite-account --test htap -- --ignored --nocapture
```

Set `ERP_HTAP_BENCH_ROWS=4000` for a smoke test. The default is 2,000,000 moves
and 4,000,000 lines across 1,095 days. Each block of 400 generated entries has
396 ordinary journals, two cash adjustments, one customer invoice and one vendor bill.
The cash adjustment template includes a sales tax credit. The source is loaded in
batches before rebuilding both projections, so this measures reporting after backfill.
It excludes posting throughput and the one-time cost of installation.

For eligible reports the test alternates between the monthly tables and simple,
security-invoker views over the original ledger. Reports routed to the source use it
in both runs. Both paths use the same reader, ORM, permissions and report options.
The test checks the routing SQL and compares the returned data from every run except
for the calculation timestamp. There is one warm-up and three timed runs per path.
The printed medians are milliseconds, source first and routed configuration second.

The benchmark includes option resolution and the initial report request, or the
formatted grouping sets used by the invoice pivot. It excludes browser rendering,
PDF/XLSX generation and expanding individual rows. Range reports cover the last
30 days including the database date. The balance sheet and aged reports use the
database date. The invoice pivot includes all posted invoice types without a date
restriction. Opening a source document still reads the authoritative public table.
