# Payroll batch benchmark

[ERPForAll](https://erfora.org/) · [Payroll workflow](../../../docs/payroll.md) · [Benchmark index](../../../docs/README.md#operate-and-extend-the-system)

Run against an initialized, disposable Odoo 16 or 20 Enterprise database with the official payroll addon and a local ERPForAll server with `hr_payroll` installed. Both drivers generate synthetic company payroll for 1,000 employees in January 2025. Every employee has a different monthly wage. Each structure produces 30 lines, including basic pay, 23 signed fixed components, five wage percentages using Python or Luau, and a final net summary. Leave and attendance tables have no entries in this fixture.

Both timings include creating the slips, computing their lines and committing the batch. The batch header, contracts and rules are prepared outside the timer. ERPForAll includes one loopback JSON-2 round trip. Odoo 16 creates slips and calls `compute_sheet`. Odoo 20 invokes the pay run’s `action_open_payslips` on a draft run with the fixture’s employee versions. Both enter through the installed Enterprise payroll code in an Odoo shell transaction. After each sample, the drivers read persisted values, check each employee and rule against independent arithmetic, verify every net amount and emit a common SHA-256 digest. SQL counts come from the Odoo cursor and PostgreSQL `pg_stat_statements` on the isolated ERPForAll database, respectively.

For comparable database-wide SQL counts, enable `pg_stat_statements` in both disposable databases and set `PAYROLL_BENCH_PG_STATS=1` for the Odoo driver. Set `PGHOST`, `PGPORT` and `PGUSER` to its PostgreSQL instance. The Odoo driver also records its own cursor count.

From the repository root, set `PAYROLL_BENCH_TAG` to a fresh fixture name on each run. Optional `PAYROLL_BENCH_COUNT` and `PAYROLL_BENCH_REPEATS` default to 1,000 and five. Write raw results to a private directory with `PAYROLL_BENCH_OUTPUT`. Use disposable database names starting with `payrollbench_`. The ERPForAll runner also accepts the local `payrollqa` and `payrollfinal` test databases.

```sh
export PAYROLL_BENCH_TAG=measurement1
PAYROLL_BENCH_OUTPUT=/tmp/payroll-odoo.json "$ODOO_PYTHON" "$ODOO_BIN" shell \
  -d "$ODOO_DATABASE" --db_host="$PGHOST" --db_port="$PGPORT" \
  --addons-path="$ODOO_ADDONS,$ODOO_ENTERPRISE" --no-http \
  < scripts/benchmarks/payroll/odoo.py
```

For ERPForAll, start the PostgreSQL test cluster with `pg_stat_statements` loaded and enable the extension in the test database. Set PostgreSQL client variables for the local diagnostic reader. Give the JSON-2 user the payroll manager and HR manager roles for the chosen test company. Payroll amounts are stored encrypted when the server has a `field_key_file` (give it a disposable test key to measure that mode, none to measure clear columns); the driver reads the computed lines back through JSON-2 after each sample, outside its timer and statement count, which works in both modes.

```sh
export PAYROLL_BENCH_URL=http://127.0.0.1:8069
export PAYROLL_BENCH_DB=payrollbench_erpforall
export PAYROLL_BENCH_COMPANY=1
export PAYROLL_BENCH_KEY_FILE=/private/test-api-key
PAYROLL_BENCH_OUTPUT=/tmp/payroll-erpforall.json python3 scripts/benchmarks/payroll/erpforall.py
```

An existing local session can be supplied through `PAYROLL_BENCH_COOKIE_FILE` containing the Cookie header value. Use matching hardware and run the engines sequentially. Compare median elapsed times and p95 (nearest rank), the employee/rule counts, and all sample digests. Record the build profile and PostgreSQL version with the measurements. The threefold target requires the ERPForAll median to be at most one third of the Odoo median.

## ORM create benchmark

The PostgreSQL fixture also measures a bulk insert shared by payroll and other addons. Each sample creates and commits 10,000 children in one ORM call, with 10,000 distinct persisted parents whose inverse relations are uncached. The fixture executes seven samples after preparing the parents. Run it on both revisions using the same profile and isolated PostgreSQL cluster.

```sh
cargo test -p erp-test-models --test rel_unlink \
  measure_many2one_create_with_distinct_uncached_owners -- --ignored --nocapture
```

## Measured on December 3, 2026

On an Apple M3 Pro with 12 logical CPUs, macOS 26.6.2 and PostgreSQL 18.1, the optimized ERPForAll executable completed the batch in **1.161 seconds median**, compared with **8.047 seconds** for Odoo 16. The median speedup was **6.93×**. Each engine started with an initialized database containing no previous benchmark payroll. The runs used the same local PostgreSQL cluster sequentially.

| Run | ERPForAll seconds | ERPForAll SQL | Odoo seconds | Odoo SQL |
| --- | ---: | ---: | ---: | ---: |
| 1 | 1.126 | 82 | 14.645 | 12,907 |
| 2 | 1.246 | 90 | 7.841 | 12,389 |
| 3 | 1.088 | 123 | 7.995 | 12,389 |
| 4 | 1.161 | 82 | 8.047 | 12,389 |
| 5 | 1.199 | 82 | 8.274 | 12,389 |
| Median | 1.161 | 82 | 8.047 | 12,389 |
| p95, nearest rank | 1.246 | | 14.645 | |

Each run verified 30,000 persisted component amounts and 1,000 employee net amounts. All ten runs produced SHA-256 `164d4ed89a880822c96ee4deeaffc13830d0e9c22a05df39b4aa95b59acb545b` for the ordered employee and rule amounts.

ERPForAll used Rust 1.98.1 and the workspace `release` profile. The measured local build used base revision `24aa919d729ae484ec9acd8058fa45841aa80c67` plus the payroll and framework changes in this tree. The executable SHA-256 was `ea498dafafaa448f75b4fba7e1d298afd5efe7c16a169cb2284274085e3fe8a9`. Odoo used Python 3.11.14, the Odoo 16 server at `57d348c517cbe1533f536cd4e55370d17bf35dcd` and the official Enterprise payroll addon at `9d481a613027ca5ddd2c807e578e7e5f7661c0ac`.

The standalone ORM benchmark used the normal Rust test profile and the same PostgreSQL cluster. The retained baseline and candidate executables ran back-to-back after the payroll comparison. The change reduced the median time to create and commit 10,000 children across 10,000 distinct parents by **3.01×**.

| ORM version | Individual samples in seconds | Median seconds | p95 seconds |
| --- | --- | ---: | ---: |
| Before | 0.4491, 0.4404, 0.4317, 0.4325, 0.4332, 0.4120, 0.4125 | 0.4325 | 0.4491 |
| After | 0.1438, 0.1460, 0.1489, 0.1434, 0.1408, 0.1503, 0.1416 | 0.1438 | 0.1503 |

## Indonesian payroll and web forms

The Indonesian fixture calculates March 2026 pay for 1,000 employees with 23 rules each and verifies the stored calculation evidence as well as the amounts. With the history addon installed, the median of three release runs was 971 ms from transaction open through commit, with 42 ORM statements per batch. [Workload, samples and audit digest](../../../.ecc/benchmarks/indonesian-payroll.json)

The separate Chromium benchmark times applying server changes to an already loaded form with 5,000 relation rows. Updating every row fell from a median of 87.3 ms to 1.2 ms, and projecting new links fell from 13.8 ms to 1.1 ms. [Browser, fixture and samples](../../../.ecc/benchmarks/web-one2many-onchange.json) · [Benchmark driver](../../../web/scripts/benchmark-relation-onchange.mjs)


## Odoo 20 Enterprise comparison

Using the shared January fixture, ERPForAll computed and committed 1,000 slips in a median of **1.160 s**, compared with **8.507 s** for Odoo 20 Enterprise (**7.33×**). Across five batches per engine, every one of the 30,000 salary lines and 1,000 net amounts per batch matched the independent calculation.

| Engine | Median | p95 (nearest rank, five samples) | Median PostgreSQL statements |
| --- | ---: | ---: | ---: |
| ERPForAll release | 1.160 s | 1.188 s | 82 |
| Odoo 20 Enterprise | 8.507 s | 8.547 s | 700 |

Both engines ran on the same Apple M3 Pro and PostgreSQL 18.1, with fresh databases and the five Odoo repetitions followed by the five ERPForAll repetitions. The ERPForAll measurement includes the loopback JSON-2 request. Odoo invokes its draft pay-run action directly in its shell. This fixture measures payroll computation and persistence. [Raw samples, source revisions and verification digest](../../../.ecc/benchmarks/payroll-odoo20-enterprise.json)

### Measured hardware use

On the same 12-core, 18 GiB Mac, five additional batches were run per engine. The other application was stopped, and PostgreSQL was restarted before each engine. CPU-seconds include PostgreSQL and all application threads. Memory is macOS physical footprint. Each column reports medians across the five batches. The combined footprint uses simultaneous samples.

| Per batch | ERPForAll | Odoo 20 Enterprise |
| --- | ---: | ---: |
| Total CPU-seconds | 1.586 | 8.547 |
| Average logical cores during computation | 1.27 | 0.99 |
| Peak application footprint, MiB | 106.1 | 292.7 |
| Peak PostgreSQL footprint, MiB | 291.3 | 183.5 |
| Peak combined footprint, MiB | 413.3 | 454.1 |
| Process-attributed disk reads / writes, MiB | 10.0 / 41.9 | 8.8 / 49.1 |
| WAL generated, MiB | 24.0 | 42.7 |
| Payslip and line table growth including indexes, MiB | 13.5 | 13.5 |

Disk counters cover the sampled interval. Filesystem caching and deferred write-back affect the amount attributed during that interval. The instrumented batch medians were 1.248 s and 8.572 s respectively. The latency comparison above uses the separate runs without instrumentation.

To collect hardware counters on macOS, export `PAYROLL_BENCH_POSTMASTER_PID` to the PID of the isolated PostgreSQL postmaster. For ERPForAll, also export `PAYROLL_BENCH_APP_PID` to the running server PID. The Odoo shell measures its own process. Use the database connection environment that the SQL driver uses for the WAL and relation-size snapshots. Run `python3 scripts/benchmarks/payroll/test_hardware.py` to check CPU units and child-process memory accounting.
