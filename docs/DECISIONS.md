# Decision log

Each record states context, the decision, alternatives considered, consequences,
and the date. Records are append-only: supersede rather than rewrite.

---

## ADR-0001 — Configuration is TOML plus a fixed set of environment overrides

**Date:** 2026-12-28 · **Status:** Accepted

### Context

The specification calls for "TOML plus environment overrides, if appropriate".
Layered-config crates (`figment`, `config`) resolve precedence automatically but
make it hard to see which environment variables exist, and they encourage
loading secrets from files.

### Decision

`forgedb-core::config` parses a TOML document with `serde`, then applies a short,
explicitly enumerated list of `FORGEDB_*` overrides. Precedence is defaults <
file < environment. Unknown TOML keys are rejected (`deny_unknown_fields`) so a
typo is an error rather than a silently ignored setting.

Secrets are **not** representable in the TOML schema. Signing keys and database
credentials will be environment-only, so a committed `forgedb.toml` cannot carry
them.

`Config::apply_env` takes a lookup closure rather than reading
`std::env` directly, because mutating the process environment inside parallel
tests is racy.

### Alternatives considered

- **`figment`/`config` crates.** Less code, but the set of valid environment
  variables becomes implicit and harder to document.
- **Environment only.** Poor developer experience for a tool whose selling point
  is local startup.

### Consequences

Adding a config key means adding an override arm by hand. That is deliberate
friction: it keeps `docs/` and the code in step. A missing config file is not an
error — defaults apply — so `forgedb start` works in an empty directory.

---

## ADR-0002 — Use `rusqlite` (bundled SQLite) as the initial embedded driver

**Date:** 2026-12-28 · **Status:** Proposed — awaiting approval

### Context

The specification requires a technical spike before picking a driver, and warns
against mixing SQLx, rusqlite and libSQL clients. Three candidates were built and
run through an identical scenario; see `spikes/driver-comparison/`.

### Measurements

Environment: Windows 11 (10.0.26300), x86_64, rustc 1.101.0 (msvc), release
profile, cold `cargo build` per workspace, local NVMe. Single run each —
treat build seconds as indicative, not as a benchmark.

| | rusqlite 0.44 (bundled) | sqlx 0.9 (sqlite) | libsql 0.10 (local) |
|---|---|---|---|
| Cold release build | 31 s | 63 s | 44 s |
| Unique transitive deps | 28 | 116 | 75 |
| Release binary | 1.83 MiB | 3.37 MiB | 2.30 MiB |
| Bound-parameter round trip | pass | pass | pass |
| Foreign keys enforced | pass | pass | pass |
| Rollback / commit | pass | pass | pass |
| 8 writers × 100 inserts | **800 ok, 0 failed** (559 ms) | **800 ok, 0 failed** (553 ms) | **100 ok, 700 failed** (48 ms) |
| Rows after reopen | correct | correct | correct |
| Native async | no (blocking; needs `spawn_blocking`) | yes | yes |

### The libSQL finding

Under eight concurrent writers, libsql 0.10 failed 700 of 800 inserts with
`SQLite failure: database is locked`, returned immediately rather than after a
wait. The spike verifies by reading the pragmas back that the connection really
is in `wal` mode with `busy_timeout=5000` and `foreign_keys=1`, so this is not a
misconfigured test: **the busy timeout is not being honoured on the local-file
path.** Exactly one writer completed its full run; the rest were rejected
outright.

rusqlite and sqlx, given the same pragmas and the same workload, lost no writes.

This is a reproduction of a real engine/driver limitation, which Phase 5 of the
specification requires us to produce; it is preserved in
`spikes/driver-comparison/spike-libsql`.

### A packaging constraint found along the way

`rusqlite` 0.44 and `sqlx-sqlite` 0.9 **cannot appear in the same dependency
graph**. Both link the native `sqlite3` library via `libsqlite3-sys`, and their
version requirements are disjoint (`^0.41` versus `>=0.30.1, <0.38`). Cargo's
`links` rule rejects the graph outright. Choosing one driver is therefore not
merely a style preference — the two are mutually exclusive.

### Decision

Adopt **`rusqlite` with the `bundled` feature** as ForgeDB's single embedded
driver.

Rationale, in priority order:

1. **Correctness under concurrency.** It honours `busy_timeout`; libsql did not.
2. **Deployment footprint.** 28 dependencies and a 1.83 MiB binary, against 116
   and 3.37 MiB for sqlx. "Small footprint" is a stated product promise.
3. **Bundled SQLite pins the engine version**, so compatibility claims are made
   against a known build rather than whatever the host provides.
4. **Direct access to SQLite C APIs** (`sqlite3_*` introspection, backup API,
   authorizer hooks) that the migration and RLS milestones are likely to want.

### Consequences

- **rusqlite is synchronous.** `forgedb-db` must own a connection pool and run
  every call inside `tokio::task::spawn_blocking`. This is the main cost of the
  decision and is Chunk B's central design problem; done wrong it will block the
  runtime under load. The database adapter boundary must make the blocking call
  impossible to bypass.
- `bundled` compiles SQLite from C, so a C toolchain is a build requirement.
- Dropping libSQL means no Turso replication story. That is consistent with the
  specification's non-goals, and the adapter boundary leaves the door open.
- A future Postgres adapter will not share sqlx with the embedded path. It can
  depend on `sqlx` with only the `postgres` feature, which does not link
  `libsqlite3-sys` and so does not reintroduce the conflict above.

### Alternatives considered

- **sqlx (sqlite).** Native async and compile-time-checked queries. Rejected on
  footprint, and because compile-time checking buys little here: ForgeDB builds
  SQL dynamically from a query AST, not from literal query strings.
- **libsql.** Rejected on the concurrency result above. Worth re-testing when the
  busy-timeout behaviour is fixed upstream.

---

## ADR-0003 — Panics are banned in library code, allowed in tests

**Date:** 2026-12-28 · **Status:** Accepted

### Context

The specification forbids `unwrap()`/`expect()` in request-handling paths and
warns against broad `allow` attributes that hide warnings. Test assertions,
however, signal failure precisely by panicking.

### Decision

`[workspace.lints]` sets `clippy::unwrap_used`, `expect_used`, `panic` and `todo`
to `warn`, and `unsafe_code` to `forbid`. CI promotes warnings to errors with
`-D warnings`. Test modules and integration-test files carry a narrow, commented
`#[allow(...)]` for the three panic lints.

### Consequences

The allowance is scoped to test code and must be justified wherever it appears; a
crate-level allowance in library code is a review failure.
