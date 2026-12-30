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
| Unit | `forgedb-core/src/config.rs` | 17 | Config defaults, parsing, env overrides, validation, secret non-disclosure, CORS and TLS keys |
| Security | `forgedb-core/src/tls.rs` | 3 | Both files or neither; one alone is refused |
| Security | `forgedb-core/src/cors.rs` | 12 | Origin parsing and normalisation, every refusal, wildcard handling, duplicates |
| Unit | `forgedb-db/src/{schema,migrate}.rs` | 3 | Identifier quoting, checksum stability, missing migration directory |
| Unit | `forgedb-rest/src/prefer.rs` | 4 | `Prefer` header parsing |
| Integration | `forgedb-db/tests/database.rs` | 11 | CRUD, storage classes, constraints, transactions, concurrency, persistence, busy timeout |
| Integration | `forgedb-db/tests/migrations.rs` | 10 | Apply-once, ordering, drift, rollback, directory loading, schema metadata |
| Unit | `forgedb-sql/tests/types.rs` | 15 | Type mapping, canonicalisation, validation, rejection of unmapped types |
| Unit | `forgedb-sql/tests/grammar.rs` | 26 | Every operator, `select`/`order`/`limit`/`offset`, SQL generation, binding, unfiltered-mutation refusal, boolean groups and the bracketing that keeps them inside a policy |
| Compatibility | `forgedb-sql/tests/postgres_parity.rs` | 7 | ForgeDB output vs captured PostgreSQL output |
| Integration | `forgedb-rest/tests/health.rs` | 5 | Health, path non-disclosure, routing, body limit, shutdown |
| Integration | `forgedb-rest/tests/data.rs` | 17 | Write-then-read, error shapes, internal-table lockout, injection, type round-trips |
| Integration | `forgedb-rest/tests/query.rs` | 25 | Filters, ordering, pagination, PATCH/DELETE, `Prefer`, grammar errors, `and`/`or`/`not` end to end including three-valued logic under negation |
| Security | `forgedb-auth/tests/secrets.rs` | 17 | Hashing and salting, corrupt hashes, password and email policy, identifier uniqueness, token round-trip, `alg: none`, expiry, forged role claim, foreign issuer, key handling, `Debug` redaction |
| Security | `forgedb-rls/tests/policy.rs` | 18 | Every fail-closed branch, permissive combination, `auth.*` resolution, `USING` vs `WITH CHECK`, grammar refusals, quote handling |
| Security | `forgedb-rest/tests/auth.rs` | 16 | Signup, sign-in, enumeration parity, refresh rotation and replay, logout, recovery, reset, rate limiting, internal-table lockout, forged and tampered tokens |
| Security | `forgedb-rest/tests/rls.rs` | 18 | Per-caller visibility, cross-account read/update/delete attempts, `WITH CHECK` rollback, service-role bypass and near-miss keys, locked tables, broken policies, `or` groups and negation attempting to widen a policy |
| Unit | `forgedb-migrate/src/verify.rs` | 5 | Target ordering: qualified terms, byte collation, `NULLS FIRST`, NULL vs empty string |
| Security | `forgedb-migrate/src/tls.rs` | 4 | Flag resolution, a root certificate implying TLS, refusal of one that is not a certificate |
| Unit | `forgedb-migrate/tests/schema.rs` | 22 | Introspection, type mapping and widenings, every refusal, DDL generation, identity detection, quoting |
| Unit | `forgedb-migrate/tests/values.rs` | 11 | Value rendering both ways: NULLs, booleans, bytes, float bits, non-finite floats, timestamps, JSON canonicalisation |
| Compatibility | `forgedb-migrate/tests/postgres.rs` | 11 | Live migration of a representative database, verification, identity sequences, foreign-key enforcement, refusals, rollback, non-empty target, secret non-disclosure, a migration over verified TLS and one refused for an unverifiable server |
| Doc | `forgedb-migrate/src/lib.rs` | 1 | The documented entry point compiles |
| Property | `forgedb-sql/tests/properties.rs` | 9 | Binding and canonicalisation invariants over generated input |
| Unit | `forgedb-sql/tests/guard.rs` | 7 | Column defaults ForgeDB refuses, and the ones it accepts |
| Security | `forgedb-auth/tests/logging.rs` | 2 | No credential reaches the log in a full account lifecycle |
| Regression | `forgedb-rest/tests/hardening.rs` | 5 | The two Chunk F defects, and the cases next to them |
| Recovery | `forgedb-db/tests/recovery.rs` | 6 | Unclean shutdown, abandoned transactions, atomic migrations, two handles |
| CLI | `forgedb-cli/tests/cli.rs` | 20 | Every command through the real binary, including a killed server |
| Unit | `forgedb-loadtest/src/main.rs` | 6 | URL splitting, the percentile convention the published latencies use, token subject decoding |
| Security | `forgedb-rest/tests/cors.rs` | 12 | Off by default, no reflection, near-miss origins, preflight contents, no credentials, CORS grants no access |
| Security | `forgedb-rest/tests/tls.rs` | 13 | Off by default, real HTTPS, verified handshake, cleartext refused on the TLS port, every startup refusal, no key in any error |

Total: 358 passing, 0 ignored. Without a PostgreSQL server, 10 of the 11 live
migration tests skip with a printed reason; the dry-run test needs no server.
`scripts/postgres-test.sh` starts one and gives it a certificate, because the
three TLS tests need a chain to verify rather than a server to reach.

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

## Property-based testing

`forgedb-sql/tests/properties.rs` targets the invariants whose failure would be
a *security* problem rather than a wrong answer, over generated input rather
than chosen examples:

- **no filter value ever reaches SQL as text** — for arbitrary strings,
  including ones engineered to end a literal, the generated statement carries
  exactly one literal (`ESCAPE '\'`, which is fixed) and the value is among the
  bound parameters byte for byte;
- **an unknown identifier is refused** wherever it appears — filter, `select`
  or `order`;
- **the row cap cannot be raised** from a request, for any requested limit;
- **canonicalisation is idempotent** for every logical type, so a row rewritten
  by an unrelated update cannot stop matching a filter it used to match;
- **integers do not pass through a float**, and floats round-trip bit for bit;
- **a migration checksum tracks its SQL**, which is all the drift check rests
  on.

Two seeds are checked in alongside the suite, in
`properties.proptest-regressions`. Both came from assertions that were wrong
rather than from product defects — `select=*` is valid PostgREST, and
`ESCAPE '\'` is not user data — and both are kept because the inputs that
found them (the empty string, `*`) are worth re-running.

## Testing the tests

Two suites here could pass while measuring nothing, so each carries a check
that it is still looking:

- `logging.rs::the_capture_would_notice_a_leak` writes a known marker through
  the same subscriber and insists on finding it. A log-scanning test over an
  empty capture would otherwise pass forever.
- CI's migration job greps its own output for `SKIPPED` and fails if it finds
  one, because those tests skip rather than fail when no server is configured.

## Recovery and durability

`forgedb-db/tests/recovery.rs` covers abandoned transactions, atomic
migrations, two handles on one file, and contention between them.

It is explicit about what it cannot do: dropping a handle is **not** a crash,
because SQLite closes the connection in `Drop` and checkpoints the WAL. The
test says so and asserts the checkpoint, rather than claiming a crash it did
not cause.

The real thing lives in
`forgedb-cli/tests/cli.rs::a_killed_server_keeps_every_row_it_acknowledged`,
which starts the actual binary, writes rows over HTTP, terminates the process
outright, then reopens the file and requires every row the server answered
`201` to be present — because that is what `201` promised. A power-loss test
needs hardware this suite does not have, and no claim is made about it.

## The worked example as a test

`examples/notes/walkthrough.sh` starts a server and runs fifteen steps against
it, asserting the status code each step's comment describes — including the
refusals, which are over half of them. It exits non-zero on any difference, and
CI runs it.

It earns its place: it exercises the path a new user actually takes, which is
how both Chunk F defects were found. Neither was reachable by a unit test,
because both were in the interaction between `forgedb init`'s template and the
data API's handling of what that template produced.

## Benchmarks

Criterion, in `forgedb-db/benches/database.rs`. `cargo bench -p forgedb-db
--bench database`. CI compiles them but does not time them: a shared runner
cannot produce a number worth recording.

Rules for publishing a number are in [`BENCHMARKS.md`](BENCHMARKS.md) and are
enforced socially, not mechanically: hardware, OS, Rust version, profile,
dataset and the exact command, or it does not go in the documentation.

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

The log assertion is now `forgedb-auth/tests/logging.rs`: it captures every
event a full account lifecycle emits — signup, sign-in, refresh, a wrong
password, an unknown address, recovery, reset, logout — at every level, and
fails if any password, signing key, service-role key, refresh token, access
token or recovery token appears in it. It is deliberately blunt: it does not
care *how* a secret reached the log, only that none did.

Still to add: a timing test for the unknown-address path, which needs a
statistical harness rather than a single measurement.

Two rules apply to every security test here. It must fail for the *right*
reason — several assert on the specific error code, not merely on a non-2xx —
and it must check the side effect as well as the response, because a 403 with
the row written anyway is the failure that matters.

**Fuzzing.** Not done. The property suite covers the same parsers with
structured input; a `cargo-fuzz` target over the raw query string would reach
cases it does not.

## Reproductions

`spikes/driver-comparison/` holds runnable reproductions of the engine
limitations recorded in `COMPATIBILITY.md`. They are independent workspaces and
are not part of `cargo test --workspace`.
