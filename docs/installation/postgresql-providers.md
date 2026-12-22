---
schema: 1
id: developer/installation/postgresql-providers
title: "PostgreSQL 18 Providers and Setup Guide"
description: "ERPForAll requires PostgreSQL 18 as its foundation (ADR 0028 (docs/adr/0028-postgresql-feature-baseline.md, not part of the published documentation)). This document provides requirements, connection pooler architecture, and provider verification details."
audience: developer
kind: reference
module: core
version: next
lang: en
models: []
rpc: []
spec_ids: []
---
# PostgreSQL 18 Providers and Setup Guide

ERPForAll requires **PostgreSQL 18** as its foundation (ADR 0028 (`docs/adr/0028-postgresql-feature-baseline.md`, not part of the published documentation)).
This document provides requirements, connection pooler architecture, and provider verification details.

---

<a id="1-version-requirement-postgresql-18-minimum"></a>
## 1. Version Requirement: PostgreSQL 18 Minimum

- **Minimum Version**: PostgreSQL 18.0 (`server_version_num >= 180000`).
- **Connection Gate** (in review): enforced on every physical connection via the pool's
  connection hook (ADR 0028 (`docs/adr/0028-postgresql-feature-baseline.md`, not part of the published documentation) §1). Any connection to a server with `server_version_num < 180000`
  is refused with a typed error naming the found and required versions.
- **PostgreSQL 19 Compatibility**: Servers reporting `server_version_num >= 190000` are accepted and logged once
  per pool as "untested" until a compatibility check passes following 19's GA.
- **Core PG 18 Primitives**: The ORM relies on native PG 18 capabilities including `RETURNING OLD/NEW`
  (for atomic upsert, tracking, and the transactional outbox without pre-reads), `uuidv7()`, `WITHOUT OVERLAPS`
  temporal constraints, btree skip scan, and asynchronous I/O.

---

<a id="2-extensions-and-server-capabilities-policy"></a>
## 2. Extensions and Server Capabilities Policy

Per ADR 0028 §2, optional extensions and server features are **probed, recorded, and reported at startup**,
**NOT required for server startup**:

- **No Startup Exits**: The server never exits on startup merely because an extension is absent.
- **Probed Extensions**: At pool initialization, the ORM records the presence of `pg_trgm`, `btree_gist`,
  `unaccent`, and `pg_stat_statements`, along with settings for `wal_level`, `io_method`, and `max_locks_per_transaction`.
- **Feature-Specific Enforcement**:
  - `pg_trgm`: Installed when a database is created, as Odoo does (the create path is in review). If an addon declares a trigram
    index (`index = "trigram"`) on a database where `pg_trgm` is missing, the operation returns an error naming the
    field and the missing extension.
  - `btree_gist`: Installed automatically by schema sync when a model declares an exclusion or temporal constraint
    requiring equality GiST indexing.
  - `pg_stat_statements`: Recommended for production observability and query cost monitoring; optional in operation.
  - `io_method`: Recorded in telemetry and benchmarks. Values such as `sync` or `worker` are valid across providers;
    `io_uring` is never mandatory.

---

<a id="3-connection-pooling-and-pgbouncer-configuration"></a>
## 3. Connection Pooling and PgBouncer Configuration

<a id="31-pgbouncer-version-and-prepared-statements"></a>
### 3.1 PgBouncer Version and Prepared Statements

When placing PgBouncer in front of PostgreSQL:
- **PgBouncer Version**: ≥ 1.21 (required for prepared statement support).
- **Prepared Statement Limit**: `max_prepared_statements` must be **explicitly configured** to at least `1024`
  (to match the ORM connection statement cache limit). The default of `200` introduced in PgBouncer 1.24 is too small
  for active ERP workloads.
- Use **session pooling** (`pool_mode = session`) for application connections.
  During a [journal numbering retry](../addon-guide/accounting-numbering.md#concurrency)
  the same backend must hold the queue position across two transactions. Transaction pooling can leave
  a session lock on a different backend.

<a id="32-bypassing-transaction-mode-pgbouncer-for-listen"></a>
### 3.2 Bypassing Transaction-Mode PgBouncer for `LISTEN`

> [!IMPORTANT]
> The `LISTEN` connection of the cross-process signal must bypass transaction-mode PgBouncer (ADR 0028 §3.1 (`docs/adr/0028-postgresql-feature-baseline.md`, not part of the published documentation),
> pg-features.md:213 (`docs/design/pg-features.md`, not part of the published documentation),
> m3-signal.md:356 (`docs/design/m3-signal.md`, not part of the published documentation)).

- **Reason**: PostgreSQL `LISTEN` requires a dedicated, persistent session. In transaction-mode pooling, backend
  connections are released after each transaction commit, terminating or misrouting asynchronous notifications.
- **Architecture**: The long-running `LISTEN` connection (responsible for registry invalidation, policy generation
  bumps, and realtime bus notifications) must connect:
  1. **Directly** to the PostgreSQL primary instance; or
  2. Through a dedicated **session-mode pool** (`pool_mode = session`).
- Requests and background jobs that post documents need the same session affinity.

---

<a id="4-managed-postgresql-providers-matrix"></a>
## 4. Managed PostgreSQL Providers Matrix

All GA claims below are sourced or labeled *unverified* (ADR 0028 §1, `docs/design/pg-features.md` §1.4).

| Provider | PG 18 Status | Extensions (`pg_trgm`, `btree_gist`, `pg_stat_statements`) | Documentation / Source | Notes |
|---|---|---|---|---|
| **AWS RDS for PostgreSQL** | **GA** (since 2025-11-14 with 18.1; 18.6 current) | All three supported | [AWS RDS Release Calendar](https://docs.aws.amazon.com/AmazonRDS/latest/PostgreSQLReleaseNotes/postgresql-release-calendar.html), [Extensions](https://docs.aws.amazon.com/AmazonRDS/latest/UserGuide/CHAP_PostgreSQL.html#PostgreSQL.Concepts.General.FeatureSupport.Extensions) | Logical replication supported via `rds.logical_replication`; `io_uring` support *unverified*. |
| **Amazon Aurora PostgreSQL** | **GA** (since 2026-06-11, starting with 18.3+) | Available | [Aurora PG 18 Announcement](https://aws.amazon.com/about-aws/whats-new/2026/06/amazon-aurora-postgresql-major-version-18/) | `io_method` configuration reportedly not exposed (*unverified*). |
| **Google Cloud SQL** | **GA and default** for new instances (18.6 current) | All three supported | [Cloud SQL PG Versions](https://docs.cloud.google.com/sql/docs/postgres/db-versions), [Extensions](https://docs.cloud.google.com/sql/docs/postgres/extensions) | Regular support listed from 2025-09-25. `pgoutput` supported. |
| **Google AlloyDB** | **GA** (since 2026-03-18) | Available | [AlloyDB Version Policies](https://docs.cloud.google.com/alloydb/docs/db-version-policies) | Defaults new clusters to PG 17; select PostgreSQL 18 explicitly during cluster provisioning. |
| **Azure Flexible Server** | **GA** (18.6 current) | All three supported | [Azure Supported Versions](https://learn.microsoft.com/en-us/azure/postgresql/configure-maintain/concepts-supported-versions), [Extensions](https://learn.microsoft.com/en-us/azure/postgresql/extensions/concepts-extensions-versions) | Azure documentation notes that `io_method = io_uring` cannot be set. |
| **DigitalOcean Managed Databases** | **GA** (Standard edition) | All three supported | [DigitalOcean Supported Extensions](https://docs.digitalocean.com/products/databases/postgresql/details/supported-extensions/) | Standard managed cluster provisioning. |
| **Neon** | **GA** (since 2026-05-01) | All three supported | [Neon Changelog 2026-05-01](https://neon.com/docs/changelog/2026-05-01), [Extensions](https://neon.com/docs/extensions/pg-extensions) | Serverless PostgreSQL; logical replication supported. |
| **Crunchy Bridge** | **GA** (lists 15–18) | Available | [Crunchy Bridge Postgres Versions](https://docs.crunchybridge.com/concepts/postgres-versions) | GA release date *unverified* (not stated on versions documentation page). |
| **Heroku Postgres** | **GA and default** (since 2026-08-04) | All three supported | [Heroku Changelog #3751](https://devcenter.heroku.com/changelog-items/3751), [Version Support](https://devcenter.heroku.com/articles/heroku-postgres-version-support) | Logical replication available on Advanced tier and above. |
| **Supabase (Hosted)** | **Unsupported** | `pg_stat_statements` only | [Supabase Upgrading Guide](https://supabase.com/docs/guides/platform/upgrading) | Hosted platform offers only PG 15 and 17 (no PG 18 announcement). Self-hosted Supabase on PG 18 is supported. |
| **Self-Hosted (Linux / Docker)** | **Supported** | All supported | [Official PostgreSQL 18 Downloads](https://www.postgresql.org/download/) | Official Debian/Ubuntu/RHEL packages or official Docker image `postgres:18`. |
