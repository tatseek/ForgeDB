# Testing strategy

Tests are deliverables, not scaffolding. A feature is not complete because it
compiles.

## Commands

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

CI runs all three on Linux and Windows, plus a release build.

## Current coverage

| Layer | Location | Count | What it covers |
|---|---|---|---|
| Unit | `forgedb-core/src/config.rs` | 10 | Defaults, TOML parsing, unknown-key rejection, env override precedence, malformed values, validation, secret non-disclosure |
| Unit | `forgedb-db/src/{schema,migrate}.rs` | 3 | Identifier quoting, checksum stability, missing migration directory |
| Unit | `forgedb-rest/src/json.rs` | 5 | Storage-class mapping, oversized numbers, non-finite reals, blob rendering, nested-value rejection |
| Integration | `forgedb-db/tests/database.rs` | 11 | CRUD, all storage classes, constraints, foreign keys, commit/rollback, concurrent writers and readers, reopen persistence, malformed SQL, external write-lock timeout |
| Integration | `forgedb-db/tests/migrations.rs` | 10 | Apply-once, ordering, drift rejection, failure rollback, directory loading, duplicate versions, bad file names, internal-table hiding, column metadata |
| Integration | `forgedb-rest/tests/health.rs` | 5 | Health body and status, path non-disclosure, 404 routing, body-size limit, graceful shutdown |
| Integration | `forgedb-rest/tests/data.rs` | 15 | Write-then-read over HTTP, empty tables, error shapes, internal-table lockout, identifier and value injection, constraint mapping, body validation |

Total: 59 passing, 0 ignored.

Security-relevant behaviour is covered by named tests today — injection through
identifiers and values, internal-table reachability, driver-message disclosure,
database-path disclosure — but there is no dedicated security *suite* yet, and
no compatibility, property or benchmark suites. Those arrive with the features
they test, not before.

## Conventions

**Ephemeral ports.** Integration tests bind port 0 and read the assigned port
back, so a running development server never causes a collision and tests can run
in parallel.

**No environment mutation.** `Config::apply_env` takes a lookup closure, so
override tests never touch the process environment. Mutating it under
`cargo test`'s thread pool is racy.

**Minimal test dependencies.** The HTTP tests speak HTTP/1.1 over a `TcpStream`
rather than pulling in a client stack. `tests/common/mod.rs` provides a server
bound to an ephemeral port with its own temporary database, torn down on drop.

**Temporary databases.** Database tests run against a `tempfile::TempDir`, so
they leave nothing behind and never touch a developer's `forgedb.db`.

**Real contention, not mocked.** The busy-timeout test opens a second
independent `Database` handle and holds a write transaction open, rather than
simulating the condition.

**Panics are allowed only in tests**, through a narrow commented `#[allow]`
(ADR-0003). A crate-level allowance in library code is a review failure.

## Planned suites

**Compatibility.** Each case records input, expected result, the reference
implementation and version, expected status/headers/body or database state, and
known differences. Cases needing PostgreSQL run against a disposable container.
If the dependency is unavailable the test **skips with an explicit reason** — it
never silently passes.

**Security.** SQL injection in values and identifiers; malformed, expired and
revoked JWTs; refresh-token replay; unauthorized row access; policy bypass;
oversized requests; malformed filters; log redaction.

**Property-based.** Proptest over query parsing, filter serialization, type
conversion and schema translation.

**Benchmarks.** Criterion. Every reported number must carry hardware, OS, Rust
version, build profile, dataset size and the exact command, and compare against a
baseline on the same workload. Numbers without that context do not go in the
documentation.

## Reproductions

`spikes/driver-comparison/` holds runnable reproductions of the engine
limitations recorded in `COMPATIBILITY.md`. They are independent workspaces and
are not part of `cargo test --workspace`.
