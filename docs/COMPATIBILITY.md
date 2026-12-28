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

As of Chunk A, ForgeDB implements **no** REST data API, authentication, RLS or
migration functionality. The matrix below is therefore almost entirely *Planned*.
It is published in this state on purpose: the structure is agreed before the
rows are filled, and an empty matrix is more honest than an aspirational one.

## Operational surface

| Feature | Reference | Status | Test | Differences | Risk |
|---|---|---|---|---|---|
| `GET /health` returns 200 + JSON | none (ForgeDB-specific) | Supported | `forgedb-rest/tests/health.rs::health_reports_ok` | Not a PostgREST or Supabase endpoint | none |
| Unknown route returns 404 | PostgREST returns 404 | Supported | `forgedb-rest/tests/health.rs::unknown_route_is_not_found` | Body format not yet specified | none |
| Graceful shutdown drains in flight | n/a | Supported | `forgedb-rest/tests/health.rs::server_stops_on_shutdown_signal` | Bounded by `shutdown_grace_seconds` | reliability |
| Request body size limit | PostgREST has no equivalent default | Supported | `forgedb-rest/tests/health.rs::oversized_body_is_rejected` | Returns 413 above `server.max_body_bytes` | DoS |

## REST data API — all Planned

`GET`/`POST`/`PATCH`/`DELETE` on `/rest/v1/{table}`; the `select`, `eq`, `neq`,
`gt`, `gte`, `lt`, `lte`, `like`, `ilike`, `in`, `is`, `order`, `limit` and
`offset` parameters; `Prefer: return=representation`; error body shape; and
status codes for zero, one and many affected rows.

Nested boolean `and`/`or` grammar is explicitly deferred until the flat grammar
is tested, per the specification.

## Authentication — all Planned

`POST /auth/v1/signup`, `/auth/v1/token`, `/auth/v1/logout`, `/auth/v1/recover`
and `GET /auth/v1/user`. OAuth providers are **Unsupported** for the first
release.

## Type mapping — all Planned

UUID, BOOLEAN, JSON/JSONB, TIMESTAMP, BIGINT, TEXT, BYTEA and identity columns.
The mapping in the project specification is provisional and has not been
validated against a running PostgreSQL instance.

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
