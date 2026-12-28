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
| Unit | `crates/forgedb-core/src/config.rs` | 8 | Defaults, TOML parsing, unknown-key rejection, env override precedence, malformed values, validation, secret non-disclosure |
| Integration | `crates/forgedb-rest/tests/health.rs` | 4 | Health body and status, 404 routing, graceful shutdown, body-size limit |

Total: 12 passing, 0 ignored.

There are no compatibility, security, property or benchmark suites yet, because
there is no REST, auth, RLS or migration functionality to exercise. Those arrive
with the features they test, not before.

## Conventions

**Ephemeral ports.** Integration tests bind port 0 and read the assigned port
back, so a running development server never causes a collision and tests can run
in parallel.

**No environment mutation.** `Config::apply_env` takes a lookup closure, so
override tests never touch the process environment. Mutating it under
`cargo test`'s thread pool is racy.

**Minimal test dependencies.** The HTTP tests speak HTTP/1.1 over a `TcpStream`
rather than pulling in a client stack to read two endpoints.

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
