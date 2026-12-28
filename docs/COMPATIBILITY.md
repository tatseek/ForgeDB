# Compatibility matrix

> **ForgeDB is not a drop-in replacement for Supabase, PostgREST, GoTrue or
> PostgreSQL, and this document will not say otherwise.** A row may claim
> *Supported* only when a named, passing test demonstrates the behaviour. Until
> then its status is *Planned*.

Status values:

| Status | Meaning |
|---|---|
| Supported | Implemented, and a named test proves the behaviour |
| Partial | Implemented with documented deviations |
| Unsupported | Deliberately out of scope; fails with an actionable error |
| Planned | Not implemented; no claim is made |

## Current state

As of Chunk B, ForgeDB has a persistent embedded database, schema migrations,
and a two-operation data API. There is still **no authentication and no
row-level security**: any caller can read and write any user table, which is why
ForgeDB binds loopback by default.

## Operational surface

| Feature | Reference | Status | Test | Differences | Risk |
|---|---|---|---|---|---|
| `GET /health` returns 200 + JSON | none (ForgeDB-specific) | Supported | `forgedb-rest/tests/health.rs::health_reports_ok` | Not a PostgREST or Supabase endpoint | none |
| Unknown route returns 404 | PostgREST returns 404 | Supported | `forgedb-rest/tests/health.rs::unknown_route_is_not_found` | Body format not yet specified | none |
| Graceful shutdown drains in flight | n/a | Supported | `forgedb-rest/tests/health.rs::server_stops_on_shutdown_signal` | Bounded by `shutdown_grace_seconds` | reliability |
| Request body size limit | PostgREST has no equivalent default | Supported | `forgedb-rest/tests/health.rs::oversized_body_is_rejected` | Returns 413 above `server.max_body_bytes` | DoS |
| Health reports database reachability | n/a | Supported | `health.rs::health_reports_ok_with_a_reachable_database` | 503 + `degraded` when unreachable | reliability |
| Health does not disclose the database path | n/a | Supported | `health.rs::health_does_not_disclose_the_database_path` | — | disclosure |

## REST data API

| Feature | Reference | Status | Test | Differences | Risk |
|---|---|---|---|---|---|
| `GET /rest/v1/{table}` returns rows as a JSON array | PostgREST returns a JSON array | **Partial** | `data.rs::a_row_written_over_http_can_be_read_back_over_http` | No filters, `select=`, `order=`, pagination. Hard cap of 1000 rows. | correctness |
| Empty table returns `[]`, not 404 | matches PostgREST | Supported | `data.rs::an_empty_table_returns_an_empty_array` | — | none |
| `POST /rest/v1/{table}` inserts one row, 201 | PostgREST returns 201 | **Partial** | `data.rs::a_row_written_over_http_can_be_read_back_over_http` | Single row only; no bulk insert; `Prefer` ignored | correctness |
| Unknown table returns 404 + structured error | PostgREST returns 404 | Supported | `data.rs::unknown_table_is_404_with_a_structured_error` | Codes are ForgeDB's own, not SQLSTATE | none |
| Unknown column returns 400 | PostgREST returns 400 | Supported | `data.rs::unknown_column_is_rejected` | Code differs from PostgREST's | none |
| Constraint violation returns 409 | PostgREST returns 409 | Supported | `data.rs::constraint_violation_is_409_without_leaking_driver_text` | Driver text is not echoed | disclosure |
| Error body is `{code, message, details, hint}` | PostgREST's shape | **Partial** | `data.rs::unknown_table_is_404_with_a_structured_error` | Shape matches; values do not | migration |
| Internal tables unreachable via the data API | n/a | Supported | `data.rs::internal_tables_are_not_reachable` | `_forgedb_*` hidden | security |
| Engine catalogue unreachable | n/a | Supported | `data.rs::sqlite_internal_tables_are_not_reachable` | `sqlite_*` hidden | security |
| Identifier injection rejected | n/a | Supported | `data.rs::injection_through_the_table_name_is_rejected` | Validated against live schema | security |
| Value injection stored as data | n/a | Supported | `data.rs::injection_through_a_value_is_stored_as_data` | All values bound | security |
| Nested JSON rejected, not stringified | PostgREST stores it in a json column | **Unsupported** | `data.rs::nested_values_are_rejected_rather_than_stringified` | Returns 400; JSON columns are planned | correctness |
| Bulk insert | PostgREST accepts an array | **Unsupported** | `data.rs::non_object_and_empty_bodies_are_rejected` | Returns 400 rather than inserting the first element | correctness |

Still **Planned**: `PATCH`, `DELETE`, the filter grammar (`eq`, `neq`, `gt`,
`gte`, `lt`, `lte`, `like`, `ilike`, `in`, `is`), `select=`, `order=`, `limit=`,
`offset=`, and `Prefer: return=representation`.

Nested boolean `and`/`or` grammar is explicitly deferred until the flat grammar
is tested, per the specification.

## Embedded database

| Feature | Status | Test | Notes |
|---|---|---|---|
| CRUD through bound parameters | Supported | `forgedb-db/tests/database.rs::create_read_update_delete` | |
| All five storage classes round trip | Supported | `database.rs::all_storage_classes_round_trip` | Includes non-ASCII text and blobs |
| Foreign keys enforced on every connection | Supported | `database.rs::foreign_keys_are_enforced_on_every_connection` | Readers too |
| Unique constraints reported as constraint errors | Supported | `database.rs::unique_constraint_is_reported_as_a_constraint_error` | Classified by error code, not message |
| Transaction commit and rollback | Supported | `database.rs::transaction_commits_on_success`, `::transaction_rolls_back_on_error` | |
| Concurrent writers lose no rows | Supported | `database.rs::concurrent_writers_do_not_lose_rows` | 8 writers × 50 inserts, writes serialised |
| Readers run during writes | Supported | `database.rs::concurrent_readers_run_during_writes` | WAL |
| Data survives reopen | Supported | `database.rs::data_survives_reopen` | |
| Malformed SQL errors rather than panics | Supported | `database.rs::invalid_sql_is_a_query_error_not_a_panic` | |
| External write lock times out as busy | Supported | `database.rs::an_external_write_lock_times_out_as_busy` | 503 at the HTTP layer |

## Migrations

| Feature | Status | Test | Notes |
|---|---|---|---|
| Applied once, recorded with a checksum | Supported | `migrations.rs::migrations_apply_once_and_are_recorded` | |
| Applied in version order | Supported | `migrations.rs::migrations_apply_in_version_order` | Sorted, not directory order |
| Editing an applied migration is rejected | Supported | `migrations.rs::editing_an_applied_migration_is_rejected` | Fails startup, exit code 1 |
| A failing migration rolls back entirely | Supported | `migrations.rs::a_failing_migration_rolls_back_entirely` | No partial schema |
| Duplicate versions rejected | Supported | `migrations.rs::duplicate_versions_are_rejected` | Ambiguous order |
| Missing directory is not an error | Supported | `migrations.rs::a_missing_migrations_directory_is_not_an_error` | |
| No `down` migrations | **Unsupported** | — | Deliberate; see ADR-0005 |

## Authentication — all Planned

`POST /auth/v1/signup`, `/auth/v1/token`, `/auth/v1/logout`, `/auth/v1/recover`
and `GET /auth/v1/user`. OAuth providers are **Unsupported** for the first
release.

## Type mapping

Only the **storage-class** mapping exists: JSON string to TEXT, JSON number to
INTEGER or REAL, JSON boolean to INTEGER 0/1, JSON null to NULL, BLOB to a
hex-tagged object.

| Feature | Status | Test | Notes |
|---|---|---|---|
| Scalars map to storage classes | Supported | `forgedb-rest/src/json.rs::tests::scalars_round_trip` | |
| Numbers above `i64::MAX` rejected | Supported | `json.rs::tests::oversized_numbers_are_rejected` | Not stored as a lossy float |
| Non-finite reals render as null | Supported | `json.rs::tests::non_finite_reals_render_as_null` | JSON has no NaN or infinity |
| BLOB renders as a tagged object | Supported | `json.rs::tests::blobs_render_as_tagged_objects` | Not a bare string |
| UUID, BOOLEAN, JSON/JSONB, TIMESTAMP, BIGINT, BYTEA, identity | **Planned** | — | The specification's mapping table is provisional and unvalidated against PostgreSQL |

SQLite does not enforce declared types — a `TEXT` column accepts an integer.
Validating that is ForgeDB's job and is the reason the type-compatibility
milestone exists.

## Row-level security — all Planned

Policy storage, `auth.uid()` resolution, per-operation policies, service-role
separation and bypass prevention.

## Migration to PostgreSQL — all Planned

Schema export, data export, import, and validation of row counts, primary-key
uniqueness, foreign-key integrity, null counts and checksums.

## Known engine limitations

| Engine | Limitation | Reproduction | Impact |
|---|---|---|---|
| libsql 0.10 (local file) | `busy_timeout` is not honoured: concurrent writers get an immediate `database is locked` instead of waiting. 700 of 800 concurrent inserts failed, with pragmas verified as applied. | `spikes/driver-comparison/spike-libsql` | Contributed to selecting rusqlite ([ADR-0002](DECISIONS.md)) |
| rusqlite 0.44 / sqlx-sqlite 0.9 | Cannot coexist in one dependency graph; both link native `sqlite3` through incompatible `libsqlite3-sys` versions. | `spikes/driver-comparison` | Driver choice is mutually exclusive, not stylistic |

## Non-goals

Full PostgreSQL wire-protocol compatibility; complete PostgREST or GoTrue
compatibility; the full PostgreSQL SQL grammar; realtime subscriptions; storage;
edge functions; analytics; billing; a multi-tenant control plane; automatic
translation of arbitrary PostgreSQL extensions or custom types.
