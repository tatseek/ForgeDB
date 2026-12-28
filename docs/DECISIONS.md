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

**Date:** 2026-12-28 · **Status:** Accepted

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


---

## ADR-0004 — A purpose-built reader/writer pool, not a generic connection pool

**Date:** 2026-12-28 · **Status:** Accepted

### Context

`rusqlite` is synchronous and single-connection. ForgeDB needs pooling and an
async boundary. The obvious options were `r2d2` + `r2d2_sqlite` and
`deadpool-sqlite`.

Both were ruled out on a fact, not a preference: as of this date
`r2d2_sqlite` 0.38 and `deadpool-sqlite` 0.15 **both require `rusqlite ^0.43`**,
which does not resolve against the 0.44 selected in ADR-0002. Taking either one
would mean pinning the driver a minor version back.

### Decision

`forgedb-db` implements its own pool, shaped to SQLite's concurrency model
rather than to the generic one:

- **One writer connection** behind a `tokio::sync::Mutex`. All ForgeDB writes
  queue on it.
- **A bounded set of reader connections**, created lazily up to
  `database.max_readers`, handed out under a `Semaphore`.
- Every call runs inside `tokio::task::spawn_blocking`. No `Connection` is ever
  returned to a caller outside the crate.

### Why serialise writes rather than pool them

SQLite permits exactly one writer at a time. Several connections racing for the
write lock produce `SQLITE_BUSY`, which then has to be retried. Serialising
inside the process converts that contention into a queue, so a ForgeDB write
never fails because another ForgeDB write was in progress. The busy timeout then
only has to cover contention with processes *outside* ForgeDB — which is exactly
what the test `an_external_write_lock_times_out_as_busy` exercises.

The cost is that writes do not scale across cores. For SQLite they could not
have anyway.

### Consequences

- The pool is ForgeDB's code to maintain. It is small — one mutex, one
  semaphore, one lazily filled vector — and is covered by concurrency,
  persistence and busy-timeout tests.
- Both failure modes are handled: a reader lost to a panicking blocking task is
  re-created on next use, and a writer lost the same way is reopened rather than
  leaving the database permanently unwritable.
- Reconsider if a pooling crate catches up to the current `rusqlite`, though by
  then the writer-serialisation behaviour would still have to be rebuilt on top
  of it.

---

## ADR-0005 — Migrations are forward-only, checksummed, and applied at startup

**Date:** 2026-12-28 · **Status:** Accepted

### Context

Phase 2 requires schema migration tracking. Two questions needed answering: what
identifies a migration, and when do migrations run.

### Decision

Migrations are `NNNN_description.sql` files in `database.migrations_path`,
applied in version order, each inside its own transaction, and recorded in
`_forgedb_migrations` with a SHA-256 checksum of its text.

**Editing an applied migration is an error, not a warning.** If the recorded
checksum does not match the file, startup fails with `MigrationDrift`. The
alternative — logging and carrying on — leaves a schema on disk that the files
no longer describe, which is the condition every later migration silently
assumes away.

Pending migrations are applied automatically when `forgedb start` runs.
`--skip-migrations` opts out, and logs a warning when used.

There is no `down` migration. Reversing a migration in SQLite often means
rebuilding a table, and a `down` that is never exercised is not a rollback plan.

### Alternatives considered

- **Explicit `forgedb db migrate up` only.** Safer for production, worse for the
  local-first workflow this release targets. The CLI command arrives in the CLI
  milestone; automatic application can become opt-in then if operating
  experience argues for it.
- **Name-based identity instead of checksums.** Cheaper, but renaming a file
  would then silently re-run it.

### Consequences

- A deployment cannot drift from its migration files without being told.
- Internal tables use the `_forgedb_` prefix and are filtered out of schema
  introspection, so they are unreachable through the data API. Tested.

---

## ADR-0006 — The data API slice is narrow and says so

**Date:** 2026-12-28 · **Status:** Accepted

### Context

The milestone's acceptance test requires writing and reading a record over HTTP.
That needs *some* data API, but the query engine is a later milestone and
designing it now would be guesswork.

### Decision

Ship exactly two operations: `GET /rest/v1/{table}` returning every column of up
to `READ_LIMIT` (1000) rows, and `POST /rest/v1/{table}` inserting one row from a
flat JSON object. No filters, no `select=`, no ordering, no pagination, no
`PATCH`, no `DELETE`, no bulk insert.

Absent, not half-present: an unrecognised request shape is rejected with an
actionable error rather than guessed at. A JSON array posted to the insert route
returns 400 saying bulk insert is not supported, instead of inserting the first
element.

The 1000-row cap is a cap, not a page size. With no `limit`/`offset` there is no
way to reach past it, so an unbounded read cannot exhaust memory; real pagination
arrives with the query engine.

### Security

Identifiers cannot be bound as SQL parameters, so every table and column name is
resolved against live schema introspection before it reaches a statement, then
quoted with embedded quotes doubled. A name absent from the schema never reaches
SQL. Values are always bound. Both paths are tested with injection payloads.

**There is no authentication or row-level security yet**, so any caller can read
and write any user table. This is why ForgeDB binds loopback by default, and it
is stated in `README.md`, `SECURITY.md` and `COMPATIBILITY.md` rather than left
to be discovered.

### Consequences

The query engine milestone extends these routes rather than replacing them. The
JSON↔storage-class mapping in `forgedb-rest::json` is deliberately minimal and
moves into the type-mapping layer when that exists.
