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
| Unit | `forgedb-core/src/config.rs` | 10 | Config defaults, parsing, env overrides, validation, secret non-disclosure |
| Unit | `forgedb-db/src/{schema,migrate}.rs` | 3 | Identifier quoting, checksum stability, missing migration directory |
| Unit | `forgedb-rest/src/prefer.rs` | 4 | `Prefer` header parsing |
| Integration | `forgedb-db/tests/database.rs` | 11 | CRUD, storage classes, constraints, transactions, concurrency, persistence, busy timeout |
| Integration | `forgedb-db/tests/migrations.rs` | 10 | Apply-once, ordering, drift, rollback, directory loading, schema metadata |
| Unit | `forgedb-sql/tests/types.rs` | 15 | Type mapping, canonicalisation, validation, rejection of unmapped types |
| Unit | `forgedb-sql/tests/grammar.rs` | 15 | Every operator, `select`/`order`/`limit`/`offset`, SQL generation, binding, unfiltered-mutation refusal |
| Compatibility | `forgedb-sql/tests/postgres_parity.rs` | 7 | ForgeDB output vs captured PostgreSQL output |
| Integration | `forgedb-rest/tests/health.rs` | 5 | Health, path non-disclosure, routing, body limit, shutdown |
| Integration | `forgedb-rest/tests/data.rs` | 17 | Write-then-read, error shapes, internal-table lockout, injection, type round-trips |
| Integration | `forgedb-rest/tests/query.rs` | 17 | Filters, ordering, pagination, PATCH/DELETE, `Prefer`, grammar errors |

Total: 114 passing, 0 ignored.

## Compatibility testing

Type claims are checked against a real PostgreSQL instance, not against
hand-written expectations.

```bash
./scripts/capture-postgres-fixtures.sh            # requires Docker
cargo test -p forgedb-sql --test postgres_parity
```

The script starts PostgreSQL in a container, runs each case through `to_json()`
— which is what PostgREST returns to a client — and writes
`crates/forgedb-sql/tests/fixtures/postgres_types.json`, recording the server
version. The fixture is checked in, so the parity tests run in CI without
Docker; re-run the script when the type mapping changes.

Deliberate deviations are not allowed to hide. `postgres_parity.rs` fails both
when an undocumented difference appears **and** when a documented one silently
disappears, so the list stays honest in both directions.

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

**Grammar tested without a server.** `parse_query` takes key/value pairs, so
`forgedb-sql/tests/grammar.rs` exercises the whole grammar — including SQL
generation — without binding a port.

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
