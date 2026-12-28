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
| `forgedb-sql` | Query AST, supported SQL subset, SQL generation | planned |
| `forgedb-db` | Database abstraction, connection lifecycle, SQLite adapter | planned |
| `forgedb-core` | Configuration, errors, telemetry, shared domain types | exists |

Only the crates with working functionality exist in the workspace. Empty
placeholder crates are not created ahead of need.

Rules that hold regardless of milestone:

- `forgedb-core` depends on no other ForgeDB crate, and on no HTTP or database
  types.
- `forgedb-sql` must not depend on Axum request types. Query planning is
  testable without constructing an HTTP request.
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
```

**Planned** insertions, in order: token verification after the trace layer;
request parsing into a query AST; policy enforcement between the AST and the
database adapter.

Every route is registered inside `forgedb_rest::server::router`. That is a single
function on purpose: when authentication and policy enforcement become layers,
there must be no second place where a route can be added that skips them.

## Database adapter boundary — planned

`forgedb-db` will expose an interface in terms of a stable, driver-neutral row
representation. Nothing above it sees `rusqlite` types.

The adapter chosen in [ADR-0002](DECISIONS.md) is synchronous, so the adapter
owns a connection pool and performs every call inside
`tokio::task::spawn_blocking`. The boundary must make the blocking call
unreachable from outside: a caller that can obtain a raw `Connection` can block
the async runtime.

## Error propagation

Each layer defines its own `thiserror` enum and converts at its boundary:

```
forgedb_core::Error      config, telemetry, I/O
forgedb_rest::ServeError bind and serve failures
         (planned) ApiError -> HTTP status + JSON body
```

Error *types* are internal. The HTTP error *format* is a public contract and will
be specified in `API_SPEC.md` before any route can return a non-trivial error.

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

Planned, and not to be described as working until tested: authentication, RLS,
rate limiting, identifier validation, parameterized query construction.

## Trade-offs

- **Synchronous driver on an async server.** Accepted for footprint and
  correctness reasons (ADR-0002); the cost is `spawn_blocking` plumbing.
- **Hand-written config overrides** instead of a layered-config crate: more code,
  but an explicit and documentable set of variables (ADR-0001).
- **Crates created on demand** rather than scaffolding all eight up front: the
  dependency graph stays honest about what exists.
