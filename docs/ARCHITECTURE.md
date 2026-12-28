# Architecture

> Status: describes what exists today (Chunk A) and the boundaries planned for
> later milestones. Sections marked **planned** are not implemented; do not cite
> them as working behaviour.

## System context

ForgeDB is a single process that serves an HTTP API backed by an embedded
database file. There is no separate database server, no control plane and no
cluster. A project is a directory containing `forgedb.toml` and a database file.

```
developer / application
          |
          v
   forgedb (one process)
          |
          v
   ./forgedb.db  (SQLite, WAL)
```

## Crate layout and dependency direction

Dependencies point inward. A crate may depend on crates listed below it, never
above. Cycles are prohibited.

| Crate | Responsibility | Status |
|---|---|---|
| `forgedb-cli` | Argument parsing, process lifecycle, command orchestration | exists |
| `forgedb-rest` | Routes, request parsing, response and error formatting | exists |
| `forgedb-auth` | Signup, login, password hashing, tokens, sessions | planned |
| `forgedb-rls` | Policy representation, evaluation, enforcement | planned |
| `forgedb-migrate` | Schema/data export, PostgreSQL translation, validation | planned |
| `forgedb-sql` | Query grammar, type mapping, SQL generation | exists |
| `forgedb-db` | Database abstraction, connection lifecycle, SQLite adapter | exists |
| `forgedb-core` | Configuration, errors, telemetry, shared domain types | exists |

Only the crates with working functionality exist in the workspace. Empty
placeholder crates are not created ahead of need.

Rules that hold regardless of milestone:

- `forgedb-core` depends on no other ForgeDB crate, and on no HTTP or database
  types.
- `forgedb-sql` must not depend on Axum request types, and does not: `parse_query`
  takes a list of key/value pairs, so the whole grammar is tested without a
  server (`crates/forgedb-sql/tests/grammar.rs`).
- `forgedb-rest` depends on service interfaces, never on `rusqlite` directly.
- `forgedb-cli` contains no business logic. A command handler wires arguments to
  a service call and reports the outcome.

## Request lifecycle

Today only `GET /health` exists, but the layering it establishes is the one later
routes must follow:

```
TCP accept
  -> RequestBodyLimitLayer      (bounded before any parsing)
  -> TraceLayer                 (structured span; never records bodies)
  -> route match
  -> handler
       -> schema lookup          (identifier validation)
       -> parse_query            (forgedb-sql: grammar + type checking)
       -> build_*                (forgedb-sql: SQL with bound values)
       -> Database (spawn_blocking)
       -> render                 (logical types -> JSON)
```

**Planned** insertions, in order: token verification after the trace layer;
policy enforcement between the parsed query and the database adapter — the
`Query` value is the natural place to attach policy predicates, which is part of
why parsing and generation are separate steps.

Every route is registered inside `forgedb_rest::server::router`. That is a single
function on purpose: when authentication and policy enforcement become layers,
there must be no second place where a route can be added that skips them.

## Database adapter boundary

`forgedb-db` exposes `Value`, `Row` and `Rows`. Nothing above it sees a
`rusqlite` type.

The driver is synchronous ([ADR-0002](DECISIONS.md)), so every call runs inside
`tokio::task::spawn_blocking` and no `Connection` escapes the crate:
`with_reader` and `with_writer` are crate-private, and `Transaction` borrows the
driver transaction so a closure cannot retain or commit it. This is enforced by
visibility rather than convention — a caller holding a `Connection` could block a
runtime worker, and review discipline elsewhere would not prevent it.

The pool is purpose-built rather than generic: one writer connection behind a
mutex, a lazily filled set of readers behind a semaphore
([ADR-0004](DECISIONS.md)). Full detail in [DATABASE_DESIGN.md](DATABASE_DESIGN.md).

## Error propagation

Each layer defines its own `thiserror` enum and converts at its boundary:

```
forgedb_core::Error      config, telemetry, I/O
forgedb_db::DbError      open, query, constraint, busy, migration
forgedb_sql::QueryError  grammar, identifiers, type mismatches
forgedb_rest::ServeError bind and serve failures
forgedb_rest::ApiError   HTTP status + JSON body
```

Error *types* are internal; the HTTP error *format* is a public contract,
specified in [API_SPEC.md](API_SPEC.md).

`DbError` classifies driver failures by SQLite error *code*, never message text,
so a driver upgrade cannot silently reclassify them. `ApiError::from(DbError)`
then maps only the categories a caller can act on — constraint, busy —
and turns everything else into a logged 500, so an internal message cannot leak
through the conversion by default.

Two rules apply to every error type:

1. Errors carry keys and context, never values. `Error::ConfigValue` names the
   rejected key and the reason, and deliberately omits the value, because config
   may hold secrets and errors reach logs. A unit test enforces this.
2. Errors returned to clients must not distinguish cases an unauthenticated
   caller should not be able to distinguish.

## Configuration and startup

1. `forgedb-cli` parses arguments and resolves the config path.
2. `Config::load` reads TOML if present, applies `FORGEDB_*` overrides, validates.
3. Telemetry is installed; `RUST_LOG` takes precedence over `log.filter`.
4. The Tokio runtime is built.
5. The listener binds *before* serving, so the real port can be reported when
   the configured port is `0`.
6. The server runs until a shutdown signal, then drains.

CLI flags bypass the loader, so `Config::validate` runs again after they are
applied.

## Shutdown

`SIGINT` (and `SIGTERM` on Unix) triggers a graceful shutdown: the listener stops
accepting, in-flight requests drain, and the process exits. Draining is bounded
by `server.shutdown_grace_seconds`; connections still open when it elapses are
dropped and the event is logged at `warn`.

If a signal handler cannot be installed, the shutdown future never resolves,
rather than resolving immediately — a broken handler must not cause spurious
shutdowns.

## Security boundaries

Implemented today:

- Binds loopback by default; exposure is opt-in.
- Request bodies are bounded before parsing.
- `unsafe_code` is forbidden workspace-wide.
- Panic-producing calls are denied in library code (ADR-0003).
- Config errors name keys, never values.
- Secrets are not representable in the config file schema.

- Identifiers are validated against live schema introspection before reaching
  SQL, then quoted with embedded quotes doubled. `quoted_name()` exists only on
  values obtained from a schema lookup, so the unvalidated path is hard to write
  by accident.
- All user-supplied values are bound as SQL parameters.
- ForgeDB's own tables (`_forgedb_*`) and SQLite's catalogue (`sqlite_*`) are
  filtered out at the single source of schema truth, so every consumer inherits
  the exclusion.
- Driver messages are never returned to clients.
- Reads are capped, so one request cannot exhaust memory.

Planned, and not to be described as working until tested: **authentication,
RLS** and rate limiting. Until they exist, any caller that can reach the port can
read and write every user table.

## Trade-offs

- **Synchronous driver on an async server.** Accepted for footprint and
  correctness reasons (ADR-0002); the cost is `spawn_blocking` plumbing.
- **Hand-written config overrides** instead of a layered-config crate: more code,
  but an explicit and documentable set of variables (ADR-0001).
- **Crates created on demand** rather than scaffolding all eight up front: the
  dependency graph stays honest about what exists.
- **Writes serialised on one connection** instead of pooled: write throughput is
  bounded by a single connection, which SQLite requires anyway, and in exchange a
  ForgeDB write never fails because another ForgeDB write was in progress.
- **A narrow data API** rather than a speculative one: the query engine extended
  these routes rather than replacing them (ADR-0006).
- **Parsing separated from generation**: more types to maintain, but the grammar
  is testable without a database and generation without a request — and the
  parsed `Query` is where RLS predicates will attach.
- **Types enforced by ForgeDB, not the engine** (ADR-0007): work SQLite does not
  ask for, done so that a PostgreSQL migration cannot fail on data ForgeDB
  accepted.
- **Two timestamp forms**, stored and rendered (ADR-0008): slightly more code,
  in exchange for correct range filters *and* byte-identical output.
