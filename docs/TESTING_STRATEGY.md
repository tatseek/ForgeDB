# Testing strategy

Tests are deliverables, not scaffolding. A feature is not complete because it
compiles.

## Commands

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

CI runs all three on Linux and Windows, plus a release build. A second job runs
the migration suite against a PostgreSQL service container, and fails if that
suite skips.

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
| Security | `forgedb-auth/tests/secrets.rs` | 17 | Hashing and salting, corrupt hashes, password and email policy, identifier uniqueness, token round-trip, `alg: none`, expiry, forged role claim, foreign issuer, key handling, `Debug` redaction |
| Security | `forgedb-rls/tests/policy.rs` | 18 | Every fail-closed branch, permissive combination, `auth.*` resolution, `USING` vs `WITH CHECK`, grammar refusals, quote handling |
| Security | `forgedb-rest/tests/auth.rs` | 16 | Signup, sign-in, enumeration parity, refresh rotation and replay, logout, recovery, reset, rate limiting, internal-table lockout, forged and tampered tokens |
| Security | `forgedb-rest/tests/rls.rs` | 14 | Per-caller visibility, cross-account read/update/delete attempts, `WITH CHECK` rollback, service-role bypass and near-miss keys, locked tables, broken policies |
| Unit | `forgedb-migrate/src/verify.rs` | 5 | Target ordering: qualified terms, byte collation, `NULLS FIRST`, NULL vs empty string |
| Unit | `forgedb-migrate/tests/schema.rs` | 22 | Introspection, type mapping and widenings, every refusal, DDL generation, identity detection, quoting |
| Unit | `forgedb-migrate/tests/values.rs` | 11 | Value rendering both ways: NULLs, booleans, bytes, float bits, non-finite floats, timestamps, JSON canonicalisation |
| Compatibility | `forgedb-migrate/tests/postgres.rs` | 8 | Live migration of a representative database, verification, identity sequences, foreign-key enforcement, refusals, rollback, non-empty target, secret non-disclosure |
| Doc | `forgedb-migrate/src/lib.rs` | 1 | The documented entry point compiles |

Total: 226 passing, 0 ignored. Without a PostgreSQL server, 7 of the 8 live
tests skip with a printed reason; the dry-run test needs no server.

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

The PostgreSQL **migration** is tested against a live server rather than a
fixture, because the claim is about what a real server accepts and returns:

```bash
eval "$(./scripts/postgres-test.sh)"   # starts postgres:17-alpine on 55433
cargo test -p forgedb-migrate
./scripts/postgres-test.sh stop
```

Without `FORGEDB_TEST_POSTGRES_URL` each of those tests prints `SKIPPED <name>:
<reason>` and returns. A compatibility claim that silently stops being tested is
worse than no claim — which is why CI's migration job does not merely set the
variable, it greps the output for `SKIPPED` and fails if it finds one. A green
job that tested nothing is the failure mode worth guarding against.

That suite is also where the strategy paid for itself. The row-by-row
verification caught an ordering bug in its own first run against a real server —
`ORDER BY "id"` binding to a cast's output column, so the two sides were
compared in different orders. Row counts, null counts and primary-key uniqueness
all passed. Only the digests disagreed.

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

**Security.** The suites listed above cover SQL injection in values and
identifiers, malformed, expired, unsigned and forged JWTs, refresh-token replay,
unauthorized row access, policy bypass attempts, oversized requests and
malformed filters.

Still to add: an assertion over captured log output, rather than the current
`Debug`-level redaction tests; and a timing test for the unknown-address path,
which needs a statistical harness rather than a single measurement.

Two rules apply to every security test here. It must fail for the *right*
reason — several assert on the specific error code, not merely on a non-2xx —
and it must check the side effect as well as the response, because a 403 with
the row written anyway is the failure that matters.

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
