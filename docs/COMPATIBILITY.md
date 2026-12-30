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

As of Chunk F, ForgeDB has a persistent embedded database, schema migrations,
full CRUD over a PostgREST-shaped query grammar, a PostgreSQL-facing type
mapping verified against a real PostgreSQL instance, password-based
authentication with rotating refresh tokens, row-level security enforced on
every data route, a verified migration to PostgreSQL, and a command-line tool
covering the operational surface.

**The query grammar composes.** `and=(...)`, `or=(...)` and `not.` build
conditions beyond a flat conjunction, nesting up to eight levels. The caller's
condition is bracketed in the generated SQL before a row-level-security
predicate is ANDed onto it, so a disjunction constrains rows the policy already
allows rather than escaping it. See [ADR-0029](DECISIONS.md).

A table with no policy is **unrestricted**: row-level security is opt in, per
table, through a migration. Until a project enables it, any caller can read and
write that table — which is why ForgeDB binds loopback by default.

**A browser application on another origin is refused until its origin is
listed.** `server.cors_allowed_origins` is empty by default, and an empty list
sends no CORS headers at all, so the preflight fails. Add the origin and it
works; there is no credentials mode, because ForgeDB authenticates with headers
rather than cookies. Server-side callers, native applications and `curl` are
unaffected either way. See [ADR-0026](DECISIONS.md).

**The port is plain HTTP until ForgeDB is given a certificate.** Set
`server.tls_certificate_path` and `server.tls_key_path` together and it serves
HTTPS over TLS 1.2 or 1.3; set one of them and it refuses to start rather than
serving cleartext on a port believed to be encrypted. HTTP/2 is not advertised
and client certificates are not accepted. See [ADR-0027](DECISIONS.md).

### Reference evidence

Type renderings are checked against **PostgreSQL 17.12**, captured by
`scripts/capture-postgres-fixtures.sh` into
`crates/forgedb-sql/tests/fixtures/postgres_types.json` and asserted by
`crates/forgedb-sql/tests/postgres_parity.rs`. The fixture records the server
version, so every claim below traces to a specific build. ForgeDB matches
PostgreSQL on **every captured case**; the one deviation is jsonb key ordering,
listed under known differences.

## Operational surface

| Feature | Reference | Status | Test | Differences | Risk |
|---|---|---|---|---|---|
| `GET /health` returns 200 + JSON | none (ForgeDB-specific) | Supported | `forgedb-rest/tests/health.rs::health_reports_ok_with_a_reachable_database` | Not a PostgREST or Supabase endpoint | none |
| Unknown route returns 404 | PostgREST returns 404 | Supported | `forgedb-rest/tests/health.rs::unknown_route_is_not_found` | Body format not yet specified | none |
| Graceful shutdown drains in flight | n/a | Supported | `forgedb-rest/tests/health.rs::server_stops_on_shutdown_signal` | Bounded by `shutdown_grace_seconds` | reliability |
| Request body size limit | PostgREST has no equivalent default | Supported | `forgedb-rest/tests/health.rs::oversized_body_is_rejected` | Returns 413 above `server.max_body_bytes` | DoS |
| Health reports database reachability | n/a | Supported | `health.rs::health_reports_ok_with_a_reachable_database` | 503 + `degraded` when unreachable | reliability |
| Health does not disclose the database path | n/a | Supported | `health.rs::health_does_not_disclose_the_database_path` | — | disclosure |
| TLS off until a certificate is configured | n/a (ForgeDB-specific) | Supported | `tls.rs::tls_is_off_until_a_certificate_is_configured` | Plain HTTP by default, as before | cleartext traffic |
| HTTPS is served, and verified by the client | n/a | Supported | `tls.rs::a_configured_certificate_serves_https` | TLS 1.2 and 1.3 only; `http/1.1` ALPN | cleartext traffic |
| Cleartext is refused on the TLS port | n/a | Supported | `tls.rs::plain_http_to_a_tls_port_is_refused_rather_than_served` | No protocol sniffing, no downgrade | downgrade |
| Half a TLS configuration refuses to start | n/a | Supported | `tls.rs::half_a_configuration_refuses_to_start` | Also a mismatched, missing or malformed pair | cleartext traffic |
| Migration over a verified TLS connection | `sslmode=verify-full` | Supported | `postgres.rs::a_migration_runs_over_a_verified_tls_connection` | No `require` equivalent: verification is not optional | cleartext traffic |
| An unverifiable target is refused | `sslmode=verify-full` | Supported | `postgres.rs::tls_to_an_untrusted_server_fails_rather_than_falling_back` | No fall back to cleartext | downgrade |
| CORS off until origins are configured | n/a (ForgeDB-specific) | Supported | `cors.rs::cors_is_off_until_an_origin_is_configured` | No comparison with PostgREST's default is claimed; none was measured | cross-origin read |
| An unlisted origin is never allowed | n/a | Supported | `cors.rs::an_origin_that_is_not_listed_gets_no_permission` | No reflection, no wildcard subdomains | cross-origin read |
| CORS grants no access of its own | n/a | Supported | `cors.rs::an_allowed_origin_still_has_to_authenticate` | Auth and RLS run unchanged | privilege escalation |
| `Access-Control-Allow-Credentials` never sent | n/a | Supported | `cors.rs::credentials_are_never_allowed` | No cookie authentication exists | CSRF |

## REST data API

### Methods

| Feature | Reference | Status | Test | Differences |
|---|---|---|---|---|
| `GET /rest/v1/{table}` | PostgREST | Supported | `query.rs::equality_and_inequality_filter_rows` | Capped at 1000 rows |
| `POST /rest/v1/{table}` → 201 | PostgREST | **Partial** | `data.rs::a_row_written_over_http_can_be_read_back_over_http` | Single row; no bulk insert, no upsert |
| `PATCH /rest/v1/{table}` → 204 | PostgREST | **Partial** | `query.rs::patch_updates_only_matching_rows` | A filter is required |
| `DELETE /rest/v1/{table}` → 204 | PostgREST | **Partial** | `query.rs::delete_removes_only_matching_rows` | A filter is required |
| Other methods → 405 + `Allow` | PostgREST | Supported | `query.rs::an_unsupported_method_reports_what_is_allowed` | — |
| Mutation matching no rows is not an error | PostgREST | Supported | `query.rs::a_mutation_that_matches_nothing_is_not_an_error` | — |

### Query operators

All tested by `crates/forgedb-sql/tests/grammar.rs` and
`crates/forgedb-rest/tests/query.rs`.

| Operator | Status | Notes |
|---|---|---|
| `eq`, `neq`, `gt`, `gte`, `lt`, `lte` | Supported | `neq` does not match NULL, as in SQL and PostgREST |
| `like` | Supported | Case-sensitive; `PRAGMA case_sensitive_like` ([ADR-0010](DECISIONS.md)) |
| `ilike` | Supported | ASCII case-insensitive |
| `in` | Supported | Quoted elements may contain commas; `in.()` rejected |
| `is` | Supported | `null`, `not.null`, `true`, `false` |
| `not.` prefix | Supported | On any operator; `is.not.null` keeps its own `not` |
| `and=`, `or=`, `not.and=`, `not.or=` | Supported | Nesting capped at 8 levels ([ADR-0029](DECISIONS.md)) |
| `fts`, `plfts`, `cs`, `cd`, `ov` | **Unsupported** | No full-text or range operators |

| Parameter | Status | Differences |
|---|---|---|
| `select=` | **Partial** | Column lists only; renaming (`alias:col`) and embedding rejected |
| `order=` | Supported | `.asc`, `.desc`, `.nullsfirst`, `.nullslast` |
| `limit=`, `offset=` | **Partial** | `limit` capped at 1000; no `Content-Range` header |
| `Prefer: return=` | Supported | `minimal` (default) and `representation`, via SQL `RETURNING` |
| `Prefer: count=exact` | **Planned** | |
| `Prefer: resolution=merge-duplicates` | **Planned** | No upsert |

### Behaviour

| Feature | Status | Test |
|---|---|---|
| Filters combine with AND | Supported | `query.rs::filters_combine_with_and` |
| A group combines with a filter by AND | Supported | `query.rs::a_group_and_a_plain_filter_combine_with_and` |
| Groups nest | Supported | `query.rs::a_group_nests_inside_a_group` |
| A NULL satisfies neither a filter nor its negation | Supported | `query.rs::a_null_column_satisfies_neither_a_filter_nor_its_negation` |
| A group is bracketed before a policy is ANDed on | Supported | `grammar.rs::a_group_is_parenthesised_so_a_policy_cannot_be_escaped` |
| An `or` group cannot widen a policy | Supported | `rls.rs::an_or_group_cannot_widen_a_policy` |
| Nesting past the cap is refused | Supported | `query.rs::a_group_nested_past_the_cap_is_refused` |
| Operands validated against column type | Supported | `grammar.rs::filter_operands_are_validated_against_the_column_type` |
| `select=` preserves requested column order | Supported | `query.rs::select_returns_only_the_requested_columns_in_order` |
| Unqualified select uses schema column order | Supported | `grammar.rs::select_projects_named_columns_in_order` |
| Every value is bound, never formatted | Supported | `grammar.rs::generated_sql_binds_every_value` |
| Identifier injection rejected | Supported | `data.rs::injection_through_the_table_name_is_rejected` |
| Value injection stored as data | Supported | `query.rs::values_are_still_bound_under_the_new_grammar` |
| Internal and engine tables unreachable | Supported | `data.rs::internal_tables_are_not_reachable` |
| Grammar errors carry actionable codes | Supported | `query.rs::bad_grammar_is_reported_with_an_actionable_code` |
| Driver text never echoed to clients | Supported | `data.rs::constraint_violation_is_409_without_leaking_driver_text` |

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

## Authentication

| Capability | Status | Notes |
|---|---|---|
| `POST /auth/v1/signup` | Supported | 409 for an existing address; see "Known differences" |
| `POST /auth/v1/token?grant_type=password` | Supported | |
| `POST /auth/v1/token?grant_type=refresh_token` | Supported | rotating, single use |
| `POST /auth/v1/logout` | Supported | revokes the session family |
| `GET /auth/v1/user` | Supported | id, email, created_at only |
| `POST /auth/v1/recover` | Partial | issues a token; ForgeDB cannot deliver it |
| `POST /auth/v1/reset` | Supported | ForgeDB-specific path; GoTrue uses `PUT /user` |
| Access token as HS256 JWT | Supported | algorithm pinned; `role` verified |
| `apikey` header | Supported | carries the service-role key |
| User metadata, `app_metadata` | Unsupported | |
| Phone, magic link, OTP, MFA | Unsupported | |
| OAuth providers | Unsupported | |
| Email delivery | Unsupported | no mail transport, by design |
| Anonymous sign-in | Unsupported | an anonymous caller needs no session |

## Type mapping

Verified against PostgreSQL 17.12. "Matches PostgreSQL" means ForgeDB's JSON
output is byte-identical to `to_json()` on the same input, which is what
PostgREST returns.

| Type | Status | Matches PostgreSQL | Test |
|---|---|---|---|
| `UUID` | Supported | yes, all 4 input forms | `postgres_parity.rs::uuid_canonicalisation_matches_postgresql_exactly` |
| `BOOLEAN` | Supported | yes | `types.rs::booleans_store_as_integers_and_render_as_json_booleans` |
| `TIMESTAMP`, `TIMESTAMPTZ` | Supported | yes, all 8 cases | `postgres_parity.rs::timestamp_rendering_matches_postgresql_exactly` |
| `DATE` | Supported | yes | `types.rs::dates_validate_month_length_and_leap_years` |
| `BYTEA`, `BLOB` | Supported | yes, incl. empty | `postgres_parity.rs::bytea_rendering_matches_postgresql_exactly` |
| `SMALLINT`…`BIGSERIAL` | Supported | yes, incl. i64 bounds | `types.rs::integers_reject_lossy_and_wrong_shaped_input` |
| `TEXT`, `VARCHAR`, `CHAR` | Supported | yes | `types.rs::text_columns_do_not_accept_other_json_types` |
| `REAL`, `DOUBLE PRECISION` | Supported | — | `types.rs::declared_types_map_to_logical_types` |
| `JSON` | Supported | yes, incl. key order | `postgres_parity.rs::json_key_ordering_matches_postgresqls_json_type` |
| `JSONB` | **Partial** | value yes, key order no | `postgres_parity.rs::jsonb_key_ordering_is_the_one_documented_deviation` |
| `NUMERIC`, `DECIMAL`, `MONEY` | **Unsupported** | — | `query.rs::an_unsupported_declared_type_is_reported_not_guessed` |
| Arrays, `INET`, enums, ranges, custom types | **Unsupported** | — | same |
| Undeclared columns | **Unsupported** | — | `types.rs::unmapped_types_are_rejected_not_guessed` |

Unsupported types return **501 `unsupported_type`** naming the column, rather
than passing values through. `?select=` of only the mappable columns is the
documented workaround.

### Validation

SQLite does not enforce declared types, so ForgeDB does, on write — where the
offending row can still be identified. A `UUID` column rejects `"nope"`; an
integer column rejects `1.5`, `true`, `"42"` and values above `i64::MAX`; a
`BOOLEAN` column rejects `1` and `"true"`.

## Known differences

| Difference | ForgeDB | PostgreSQL / PostgREST | Why |
|---|---|---|---|
| Unfiltered `PATCH`/`DELETE` | 400 `unfiltered_mutation` | applies to every row | Unrecoverable data loss with no auth in front ([ADR-0009](DECISIONS.md)) |
| `jsonb` key order | the client's order | reordered by (length, bytes) | Reproducing it means rewriting a document the client sent, for no semantic gain |
| `select=alias:col`, embedding | 400 | supported | Not implemented; rejected rather than misread as a column name |
| Bulk insert | 400 | supported | Not implemented |
| Read cap | 1000 rows | unbounded | Bounded memory per request |
| Error `code` values | ForgeDB's own | PostgreSQL SQLSTATE | Shape matches; values do not |
| `Content-Range` on paged reads | absent | present | Planned with `Prefer: count=exact` |
| Service role | separate opaque key | a `role` claim in a signed JWT | The signing key should not be the only thing between a user token and unrestricted access ([ADR-0012](DECISIONS.md)) |
| Policy expressions | a closed grammar | arbitrary SQL | Arbitrary SQL would have to be spliced as text ([ADR-0013](DECISIONS.md)) |
| A policy that cannot be parsed | denies the table | — | A typo must not widen access ([ADR-0014](DECISIONS.md)) |
| Refresh tokens | rotate; replay revokes the family | GoTrue also rotates | Same direction; ForgeDB's revocation is family-wide ([ADR-0016](DECISIONS.md)) |
| Password recovery | token returned to a service-role caller | emailed by GoTrue | ForgeDB has no mail transport and will not log a credential |
| Signup for an existing address | 409 `user_already_exists` | 200 with an obfuscated user | Documented trade-off; see `SECURITY.md` |
| Access-token expiry | checked with zero leeway | 60-second leeway is common | A configured lifetime should mean what it says |

## Row-level security

| Capability | Status | Notes |
|---|---|---|
| Per-table enable | Supported | `_forgedb_rls`, written by a migration |
| Per-command policies | Supported | `select`, `insert`, `update`, `delete`, `all` |
| `USING` and `WITH CHECK` | Supported | check falls back to using, as in PostgreSQL |
| Permissive policies combined with `OR` | Supported | |
| `auth.uid()`, `auth.role()` | Supported | bound as parameters, never spliced |
| Service-role bypass | Supported | separate key, not a claim — [ADR-0012](DECISIONS.md) |
| Restrictive policies (`AS RESTRICTIVE`) | Unsupported | all policies are permissive |
| `FORCE ROW LEVEL SECURITY` | Unsupported | no table-owner concept |
| `TO <role>` clause | Unsupported | use `auth.role()` in the expression |
| Arbitrary SQL in a policy | Unsupported | closed grammar — [ADR-0013](DECISIONS.md) |
| `or` inside one policy | Unsupported | write one policy per alternative |
| Subqueries, joins, arithmetic in a policy | Unsupported | |

The full grammar and the reasoning are in `RLS_DESIGN.md`.

## Migration to PostgreSQL

`forgedb migrate postgres`. Design and rationale in
[`MIGRATION_DESIGN.md`](MIGRATION_DESIGN.md); decisions in ADRs 0018–0021.

Every row below is exercised against **PostgreSQL 17.12** in a container by
`crates/forgedb-migrate/tests/postgres.rs`, which skips with a printed reason
when `FORGEDB_TEST_POSTGRES_URL` is unset rather than passing quietly. CI runs
it against a service container on Linux.

### Schema

| Capability | Status | Test | Notes |
|---|---|---|---|
| Tables, columns, nullability | Supported | `a_representative_database_migrates_and_verifies` | |
| Single and composite primary keys | Supported | `a_representative_database_migrates_and_verifies` | |
| `UNIQUE` constraints and plain indexes | Supported | `a_representative_database_migrates_and_verifies` | |
| `INTEGER PRIMARY KEY` → identity column | Supported | `an_identity_column_continues_from_where_the_source_left_off` | Sequence advanced past the largest imported key |
| Foreign keys, with `ON DELETE`/`ON UPDATE` | Supported | `foreign_keys_are_enforced_on_the_target` | Added after the data ([ADR-0020](DECISIONS.md)) |
| Column defaults both engines spell alike | Supported | `schema.rs::the_defaults_both_engines_spell_alike_survive_and_the_rest_are_refused` | Literals, `CURRENT_TIMESTAMP`, `CURRENT_DATE`, `CURRENT_TIME` |
| Boolean defaults | Supported | `schema.rs::a_boolean_default_is_translated_out_of_sqlites_spelling` | SQLite's `0`/`1` become `FALSE`/`TRUE` |
| Descending indexes | Partial | `schema.rs::a_descending_index_is_created_ascending_and_the_difference_is_noted` | Created ascending, and noted; PostgreSQL scans backwards just as readily |
| Identifiers needing quotes | Supported | `a_representative_database_migrates_and_verifies` | Including embedded `"` |
| ForgeDB's own `_forgedb_*` tables | Excluded | `schema.rs::forgedbs_own_tables_are_excluded_and_said_so` | Named in the report |
| Views, triggers, virtual tables | **Refused** | `unsupported_objects_stop_the_migration_by_default` | `--allow-unsupported` to skip and list |
| Generated columns | **Refused** | `schema.rs::generated_columns_are_refused` | The expression grammar is not translated |
| `CHECK` constraints | **Refused** | `schema.rs::views_triggers_and_check_constraints_are_reported` | Same |
| Expression indexes | **Refused** | `schema.rs::an_expression_index_is_refused` | The indexed expression is arbitrary SQL |
| Partial indexes | **Refused** | `schema.rs::a_partial_index_is_refused_rather_than_created_in_full` | Created in full it would enforce uniqueness the source never did |
| Non-default index collations | **Refused** | `schema.rs::a_collated_index_is_refused_because_it_decides_which_rows_collide` | Ordering, and for a unique index which rows collide |
| Expression defaults | **Refused** | `schema.rs::the_defaults_both_engines_spell_alike_survive_and_the_rest_are_refused` | `DEFAULT (abs(-3))` means SQLite's function library |

### Types

Every supported logical type crosses. Widenings are reported as notes.

| Source | Target | Status | Note |
|---|---|---|---|
| `TEXT`, `VARCHAR(n)`, `CHAR(n)` | `TEXT` | Supported | Length limit dropped and noted |
| `INTEGER`, `SMALLINT`, `SERIAL`, … | `BIGINT` | Supported | Widened and noted |
| `BIGINT` | `BIGINT` | Supported | |
| `REAL`, `FLOAT` | `DOUBLE PRECISION` | Supported | Widened and noted |
| `DOUBLE PRECISION` | `DOUBLE PRECISION` | Supported | Compared bit-for-bit |
| `BOOLEAN` | `BOOLEAN` | Supported | 0/1 becomes `false`/`true` |
| `UUID` | `UUID` | Supported | |
| `JSON`, `JSONB` | `JSON`, `JSONB` | Supported | `jsonb` reorders keys; see "Known differences" |
| `TIMESTAMP`, `TIMESTAMPTZ`, `DATE` | same | Supported | Microsecond precision preserved |
| `BLOB` | `BYTEA` | Supported | Compared as hex |
| Anything else | — | **Refused** | `schema.rs::an_unmapped_column_type_is_unsupported_not_guessed`; guessing a type guesses the data |

### Verification

Run by default; `--no-verify` turns it off.

| Check | Status | Notes |
|---|---|---|
| Row counts, both sides | Supported | |
| Row contents, both sides | Supported | Digest over every rendered value |
| Order-independent digest for unkeyed tables | Supported | A duplicated row still changes it |
| NULL counts per column, both sides | Supported | |
| Primary-key uniqueness on the target | Supported | |
| Foreign-key integrity | Supported | PostgreSQL validates every row as each constraint is added |
| NULL in a source primary key | **Refused up front** | SQLite permits it; PostgreSQL does not |
| Failure leaves the target empty | Supported | One transaction ([ADR-0019](DECISIONS.md)) |

### Not carried across

Data only. The migration moves the schema and the rows; it does **not** move
ForgeDB's accounts, sessions or RLS policies, and PostgreSQL's own row-level
security is not configured for you. A project that migrates keeps its data and
rebuilds its access control in PostgreSQL's terms.

## Command-line surface

Full reference in [`CLI.md`](CLI.md).

| Command | Status | Test |
|---|---|---|
| `forgedb init` | Supported | `cli.rs::init_writes_a_project_that_the_config_loader_accepts` |
| `forgedb start` | Supported | `examples/notes/walkthrough.sh`, run by CI |
| `forgedb status` | Supported | `cli.rs::status_reports_applied_migrations_and_protected_tables` |
| `forgedb inspect` | Supported | `cli.rs::inspect_shows_columns_and_whether_the_table_is_protected` |
| `forgedb reset` | Supported | `cli.rs::reset_with_yes_backs_up_then_rebuilds` |
| `forgedb migrate postgres` | Supported | `forgedb-migrate/tests/postgres.rs` |
| Shell completions | Planned | — |
| `forgedb migrate` to any other engine | Unsupported | — |

## Schema rules ForgeDB enforces

SQLite accepts things that would make ForgeDB answer incorrectly. These are
refused rather than tolerated.

| Rule | Status | Test | Why |
|---|---|---|---|
| A primary key the engine will not supply must be given on insert | Supported | `hardening.rs::an_insert_without_a_primary_key_is_refused_rather_than_stored_as_null` | SQLite stores NULL; the row is then unaddressable and unmigratable ([ADR-0023](DECISIONS.md)) |
| `INTEGER PRIMARY KEY` and defaulted keys may be omitted | Supported | `hardening.rs::a_key_the_engine_assigns_may_still_be_omitted` | The engine assigns them |
| Every column of a composite key is required | Supported | `hardening.rs::every_column_of_a_composite_key_is_required` | A composite key is never a rowid alias |
| `DEFAULT CURRENT_TIMESTAMP` on a timestamp column refuses startup | Supported | `guard.rs::current_timestamp_on_a_timestamp_column_is_refused_with_the_replacement` | SQLite's spelling breaks ordering and range filters ([ADR-0022](DECISIONS.md)) |
| `DEFAULT CURRENT_DATE` on a date column is accepted | Supported | `guard.rs::current_date_is_right_for_a_date_and_wrong_for_a_timestamp` | It already matches what a date stores |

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

No performance comparison against another backend appears anywhere in this
repository, because none has been run. [`BENCHMARKS.md`](BENCHMARKS.md) records
one machine's absolute numbers and says so.
