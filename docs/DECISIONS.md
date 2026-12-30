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


---

## ADR-0007 — Declared types are enforced by ForgeDB, and unmapped types are refused

**Date:** 2026-12-28 · **Status:** Accepted

### Context

SQLite has five storage classes and does not enforce declared types: a column
declared `UUID` will happily store `"nope"`. PostgreSQL enforces its types. If
ForgeDB passes values through unchecked, a migration to PostgreSQL fails much
later, on a much larger dataset, with no way to tell which rows are at fault.

### Decision

`forgedb-sql::types` reads each column's **declared** type, maps it to a
`LogicalType`, and enforces the corresponding semantics itself — validating on
write and rendering a canonical form on read.

| Declared | Stored as | Canonical form |
|---|---|---|
| `TEXT`, `VARCHAR`, `CHAR` | TEXT | — |
| `SMALLINT`…`BIGSERIAL` | INTEGER | 64-bit signed; wider values refused |
| `REAL`, `DOUBLE PRECISION` | REAL | — |
| `BOOLEAN`, `BOOL` | INTEGER 0/1 | JSON `true`/`false` |
| `UUID` | TEXT | lowercase 8-4-4-4-12 |
| `JSON`, `JSONB` | TEXT | parsed structure, client key order |
| `TIMESTAMP`, `TIMESTAMPTZ` | TEXT | `YYYY-MM-DDTHH:MM:SS.ffffff+00:00` |
| `DATE` | TEXT | `YYYY-MM-DD` |
| `BYTEA`, `BLOB` | BLOB | `\xdeadbeef` |

**An unmapped declared type is an error, not a passthrough.** `NUMERIC`,
`MONEY`, `INET` and arrays return 501 `unsupported_type` naming the column. An
*undeclared* type is also unsupported: a column ForgeDB cannot reason about is
one whose migration behaviour it cannot promise. Selecting only the mappable
columns remains a workaround, so one odd column does not make a table unusable.

`NUMERIC` is the case worth naming: it is exact in PostgreSQL and has no SQLite
equivalent. Treating it as a float would silently lose precision in money
columns, which is exactly the kind of failure a migration tool must not cause.

### Evidence

The canonical forms are not guesses. `scripts/capture-postgres-fixtures.sh`
captures PostgreSQL's own `to_json()` output — which is what PostgREST returns —
into `crates/forgedb-sql/tests/fixtures/postgres_types.json`, recording the
server version. `tests/postgres_parity.rs` asserts ForgeDB produces the same
bytes.

Against PostgreSQL 17.12, ForgeDB matches on every captured case. The single
documented deviation is jsonb key ordering (below).

### Consequences

- Validation happens on write, where the offending row is identifiable.
- Comparison operands go through the same validation, so `?id=eq.not-a-uuid` is
  a 400 rather than a query that quietly matches nothing.
- Adding a type means adding a fixture case, so a compatibility claim always has
  captured evidence behind it.

---

## ADR-0008 — Timestamps are stored fixed width and rendered PostgreSQL's way

**Date:** 2026-12-28 · **Status:** Accepted

### Context

PostgreSQL renders `to_json(timestamptz)` with a variable-length fraction:
`...:09+00:00`, `...:09.5+00:00`, `...:09.123456+00:00`. SQLite compares TEXT
lexicographically, and those three forms do not sort chronologically — `.` is
below `+` in ASCII, so `...:09.5` sorts *before* `...:09`, inverting a range
filter.

Matching PostgreSQL's output byte for byte and having correct `gt`/`lt` looked
mutually exclusive.

### Decision

They are not, because storage and rendering need not be the same string.

- **Stored:** `YYYY-MM-DDTHH:MM:SS.ffffff+00:00`, fixed width, fraction always
  present, offsets converted to UTC. Lexicographic order is chronological order.
- **Rendered:** trailing zeros trimmed and a zero fraction omitted, which is
  exactly what PostgreSQL emits.

Microsecond resolution matches PostgreSQL's. Fractions are truncated rather than
rounded, so a value never moves forward past a boundary a range filter depends
on.

### Consequences

`tests/postgres_parity.rs` asserts the rendered form matches PostgreSQL exactly,
and a separate test asserts the stored form is fixed width and sorts correctly.
Both properties are pinned, so a change to one cannot quietly break the other.

The storage form is what a PostgreSQL migration will carry, and it re-parses as
a valid `timestamptz`.

---

## ADR-0009 — Unfiltered `PATCH` and `DELETE` are refused

**Date:** 2026-12-28 · **Status:** Accepted · **Deviates from PostgREST**

### Context

PostgREST applies a `PATCH` or `DELETE` with no filter to **every row** in the
table. ForgeDB has no authentication and no row-level security yet, so anything
that can reach the port can issue one.

### Decision

A `PATCH` or `DELETE` with no filter returns 400 `unfiltered_mutation` with a
hint, and changes nothing. There is no override.

This is a deliberate, documented deviation from the compatibility target. The
reasoning: a client that drops a query parameter — a bug, a mis-built URL, a
missing variable — turns an intended single-row delete into a table wipe, and
the mistake is not recoverable from the API. Every other deviation in ForgeDB is
in the direction of refusing what it cannot do correctly; this one refuses what
it *can* do, because the failure mode is unrecoverable data loss.

### Alternatives considered

- **Match PostgREST exactly.** Rejected for the reason above. PostgREST is
  normally deployed behind authentication and RLS, which ForgeDB does not have.
- **An explicit opt-in**, such as a `Prefer` token or a config flag. Reasonable,
  and the likely resolution — but adding an escape hatch before anyone has asked
  for the behaviour is speculative. Revisit when RLS lands, since RLS changes
  who can issue one at all.

### Consequences

Client code written against PostgREST that relies on whole-table mutations will
get a 400 with an actionable message rather than silent data loss. Recorded in
`COMPATIBILITY.md` as a known deviation, and tested by
`query.rs::unfiltered_mutations_are_refused`.

---

## ADR-0010 — `LIKE` is made case-sensitive

**Date:** 2026-12-28 · **Status:** Accepted

### Context

SQLite's `LIKE` ignores ASCII case by default. PostgreSQL's does not — that is
the entire difference between `like` and `ilike`. Left alone, ForgeDB's two
operators would have been the same operator, and `?name=like.*AM*` would have
matched `Damson`.

This was found by a test, not by reading: an assertion about `ilike` failed for
an unrelated reason, and checking why surfaced that `like` was not
case-sensitive either.

### Decision

Every connection sets `PRAGMA case_sensitive_like = ON`. `ilike` compares
`UPPER(column) LIKE UPPER(pattern)`, so it is unaffected.

### Consequences

`like` now means what it means in PostgREST. The pragma is set in the one
function that opens connections, alongside the other pragmas, so no connection
can be missing it. Tested by `query.rs::like_is_case_sensitive_and_ilike_is_not`.

Pattern translation also escapes a literal `%` or `_` in the caller's text and
declares the escape character in the generated SQL, so searching for a percent
sign does not become a wildcard search.

---

## ADR-0011 — Row-level security is enforced through the type system

**Date:** 2026-12-29 · **Status:** Accepted

### Context

The usual way to add authorization to a data API is a middleware that computes a
filter and a convention that handlers apply it. Conventions hold until someone
adds a route in a hurry. An authorization bug of that shape is invisible: the
endpoint works, the tests pass, and the only symptom is that it returns rows it
should not.

### Decision

Every `forgedb_sql::build_*` function takes an `&Access` argument and returns a
`Result`. There is no overload without it, no `Default` implementation, and no
constructor that yields `Access::Unrestricted` implicitly — that value has to be
written out, which makes it greppable in review.

A handler that has not called `forgedb_rls::resolve` has nothing to pass, so it
does not compile.

### Alternatives considered

- **Middleware that rewrites the query.** Rejected: the enforcement point and
  the generation point are different places, and nothing ties them together.
- **A wrapper type around `Database` that only RLS-aware code can construct.**
  Closer, but it guards the connection rather than the statement, and a
  correctly-constructed statement can still be missing its predicate.

### Consequences

Adding a route costs one extra line and one decision. The cost is paid once per
route; the alternative is paid once per mistake, silently.

---

## ADR-0012 — The service role is a separate key, not a claim

**Date:** 2026-12-29 · **Status:** Accepted

### Context

Supabase distinguishes the anon, authenticated and service roles by a `role`
claim inside a JWT, all signed with the same key. That makes the signing key the
only thing standing between a user token and unrestricted database access, and
it makes every piece of claim-handling code security-critical: a mistake that
lets `role` be influenced by request data is a full compromise.

### Decision

ForgeDB's service role is a separate opaque credential, read from
`FORGEDB_SERVICE_ROLE_KEY` and compared in constant time. It is not a JWT, is
not signed, and carries no claims. An access token's `role` claim is verified to
be exactly `authenticated`; a token claiming anything else is refused, so
knowledge of the signing key does not produce an elevated session.

If `FORGEDB_SERVICE_ROLE_KEY` is unset, the service role is unavailable and
every presented key is refused.

### Alternatives considered

- **Match Supabase exactly.** Rejected for the reason above. The compatibility
  cost is small: clients send the key in the same `apikey` or `Authorization`
  header either way, and ForgeDB accepts both.
- **A second signing key for service tokens.** More machinery, same exposure,
  and still asks the JWT layer to be the authorization boundary.

### Consequences

Recorded in `COMPATIBILITY.md` as a deliberate deviation. A deployment that
forgets the variable has no bypass at all, rather than one anybody can use —
the fail-closed direction. Tested by
`rls.rs::the_service_role_bypasses_policy_and_an_ordinary_token_does_not` and
`secrets.rs::a_token_claiming_a_role_it_was_not_issued_is_refused`.

---

## ADR-0013 — The policy language is a closed grammar, not SQL

**Date:** 2026-12-29 · **Status:** Accepted

### Context

PostgreSQL policies are arbitrary SQL expressions. ForgeDB cannot accept that:
the expression would have to be spliced into generated SQL as text, which is
exactly the injection surface the rest of the system is built to avoid, and it
would make the PostgreSQL migration claim unverifiable for anything but the
simplest policies.

### Decision

A policy is a conjunction of simple comparisons over the row's own columns,
`auth.uid()`, `auth.role()` and literals. No `or`, no nesting, no subqueries, no
function calls beyond those two. Each accepted expression compiles to a
structured `Predicate`, which the SQL generator renders with bound parameters.
No part of a policy ever reaches a statement as text.

Several permissive policies on one table combine with `OR`, as PostgreSQL does,
which is how an alternative is expressed instead of `or` inside one policy.

### Consequences

Policies that PostgreSQL would accept may be refused here, which is the right
direction: a refused policy is visible, and an approximated one is not. The
grammar is documented in `RLS_DESIGN.md` and in the `forgedb_rls::parse` module.

---

## ADR-0014 — An unreadable or unparseable policy denies

**Date:** 2026-12-29 · **Status:** Accepted

### Context

Policy data can be wrong in ways that have an obvious-looking "skip it" branch:
a typo in an expression, a command name ForgeDB does not know, a policy table
that cannot be read. Each skip turns a restriction into no restriction.

### Decision

Every such case denies. A malformed expression denies the whole table for that
command and logs the reason. An unknown command name is an error from the policy
loader rather than a row to ignore. A failure to read the policy tables refuses
the request.

Enabling RLS on a table with no policy for a command denies that command, which
is PostgreSQL's behaviour too.

### Consequences

A typo locks a table rather than opening it, and the log says why. Tested by
`policy.rs::a_malformed_policy_denies_rather_than_being_ignored`,
`policy.rs::rls_enabled_with_no_policy_denies` and
`rls.rs::a_broken_policy_closes_the_table_rather_than_opening_it`.

---

## ADR-0015 — `WITH CHECK` is evaluated on the stored row, inside the transaction

**Date:** 2026-12-29 · **Status:** Accepted

### Context

A write has to be checked against the row it produces, not the row the caller
sent. The two differ whenever a column has a default, and a check that only sees
the request would be satisfied by omitting the field it guards.

### Decision

When a `WITH CHECK` predicate applies, the insert or update runs inside a
transaction with a `RETURNING` clause — added whether or not the caller asked
for the rows. Each returned row is evaluated in memory against the same
predicate. A row that fails rolls the transaction back, and the caller gets the
same 403 as any other refusal.

A column the returned row does not carry evaluates to `false`: an unanswerable
check fails closed. `like`/`ilike` are not evaluable in memory and likewise
return `false`, which is why they are outside the policy grammar.

### Consequences

A write that a policy refuses was never visible to another reader. The cost is
one transaction per checked write, which SQLite handles on the single writer
connection ForgeDB already serialises through. Tested by
`rls.rs::an_insert_cannot_write_a_row_the_caller_could_not_read` and
`rls.rs::an_update_cannot_hand_a_row_to_another_account`.

---

## ADR-0016 — Refresh tokens rotate, and replay revokes the family

**Date:** 2026-12-29 · **Status:** Accepted

### Context

A refresh token is a long-lived credential sitting in client storage. If one is
copied, the copy works until it expires, and nothing in the server's view
distinguishes the thief from the owner.

### Decision

A refresh token is 256 bits of opaque randomness; only its SHA-256 is stored.
Each refresh revokes the presented token and issues a new one in the same
*family*, atomically. Presenting a spent token revokes the whole family.

A password reset revokes every session for the account.

### Alternatives considered

- **Long-lived, non-rotating refresh tokens.** Simpler, and gives theft an
  unbounded window.
- **Revoking only the presented token on replay.** Leaves the thief's rotated
  token working, which is the wrong half.

### Consequences

A legitimate client that loses the response carrying its new token is signed
out. That is the intended trade: the two cases are indistinguishable from the
server, and signing out is the recoverable one. Tested by
`auth.rs::refreshing_rotates_the_token_and_replay_revokes_the_family`.

---

## ADR-0017 — ForgeDB's own tables are migrated through a second ledger

**Date:** 2026-12-29 · **Status:** Accepted

### Context

Auth and policy tables have to exist before the server serves a request. Putting
them in the operator's `migrations/` directory would mean shipping files a
project must copy and must not edit, and their version numbers would collide
with the project's own.

### Decision

`Database::migrate_internal` applies a separate list recorded in
`_forgedb_internal_migrations`. ForgeDB's tables are versioned, checksummed and
drift-checked exactly like a project's, but in their own namespace. They run at
startup, before the listener binds.

Every internal table is named `_forgedb_*`, which the schema reader already
filters out of the user-visible schema — so the data API cannot see them, let
alone select from them.

### Consequences

An upgrade that changes an internal table is caught by the same drift check as
any other migration. Tested by
`auth.rs::the_auth_tables_are_not_reachable_through_the_data_api`.

---

## ADR-0018 — An object that cannot be translated stops the migration

**Date:** 2026-12-29 · **Status:** Accepted

### Context

A SQLite database can hold things PostgreSQL has no faithful equivalent for, or
that ForgeDB's translator does not understand: views, triggers, virtual tables,
generated columns, `CHECK` constraints, expression and partial indexes,
non-default collations, defaults that are expressions rather than literals, and
column types outside the mapping. Something has to happen when one appears.

### Decision

The migration refuses, naming every object and why. `--allow-unsupported`
proceeds and lists every omission in the report, so skipping is a choice an
operator makes with the list in front of them rather than a default.

### Alternatives considered

- **Migrate what fits and summarise the rest at the end.** This is what most
  tools do, and it produces a target that *looks* complete. The operator
  discovers the gap when an application misbehaves in production, not when the
  migration runs.
- **Best-effort translation of expressions.** A `CHECK` constraint or a
  generated column that means something slightly different on the target is
  worse than one that is absent, because absence is visible.

### Consequences

A database with a single view cannot be migrated without a flag. That is the
intended friction: the operator has to decide what happens to the view. Tested
by `postgres.rs::unsupported_objects_stop_the_migration_by_default`.

---

## ADR-0019 — Schema, data, constraints and verification are one transaction

**Date:** 2026-12-29 · **Status:** Accepted

### Context

A half-migrated database is the worst possible outcome, because it looks like a
database. An operator who points an application at one finds out which tables
arrived by watching queries fail.

### Decision

Everything from `CREATE TABLE` to the last digest comparison runs inside one
PostgreSQL transaction. PostgreSQL's DDL is transactional, so a failure anywhere
— including a verification mismatch — rolls the target back to empty. The target
is also checked up front: a migration into a database that already holds one of
the tables is refused before the transaction opens.

### Alternatives considered

- **A transaction per table.** Cheaper on a large database, and leaves exactly
  the half-migrated state this decision exists to prevent.
- **Verify after committing.** The report would then say the data is wrong and
  the data would still be there.

### Consequences

A very large migration holds one transaction for its duration, which on a busy
target delays vacuum and holds locks. ForgeDB's scale — an embedded SQLite
database being promoted — makes that an acceptable trade; a tool for terabyte
migrations would decide differently. Tested by
`postgres.rs::a_failure_leaves_the_target_untouched` and
`postgres.rs::a_target_that_already_holds_the_table_is_refused`.

---

## ADR-0020 — Foreign keys are added after the data, not before

**Date:** 2026-12-29 · **Status:** Accepted

### Context

Transferring tables with foreign keys already in place requires inserting
parents before children, which means a topological sort of the schema — and a
cycle, which SQLite permits, has no valid order at all.

### Decision

Tables are created without their foreign keys, every row is transferred in any
order, and the constraints are added afterwards with `ALTER TABLE`.

### Consequences

Two problems disappear together. The transfer needs no ordering and handles
cyclic references without special cases. And because PostgreSQL validates every
existing row as it accepts each constraint, *adding the constraints is the
referential-integrity check* — there is no separate orphan scan to write and
none to get wrong. A source holding an orphaned row fails the `ALTER TABLE`, and
the whole migration rolls back by ADR-0019. Tested by
`postgres.rs::foreign_keys_are_enforced_on_the_target`.

---

## ADR-0021 — The transfer is verified by digesting both sides, not by counting

**Date:** 2026-12-29 · **Status:** Accepted

### Context

The specification requires validating row counts, primary-key uniqueness,
foreign-key integrity, null counts and checksums. Counts and uniqueness are
cheap and prove little: a column that lost its fractional seconds, or a float
that round-tripped through a decimal string and came back one ulp different,
passes every count.

### Decision

Every row is read back out of **both** databases, each value rendered through a
form chosen to be byte-identical across the two engines, and the results
digested and compared. Floats are compared as IEEE-754 bits
(`encode(float8send(col), 'hex')`), `bytea` as hex, timestamps through `to_json`
— the rendering already pinned against a real PostgreSQL server by the Chunk C
parity fixtures. JSON is normalised first, because `jsonb` reordering keys is a
documented difference rather than a transfer failure.

A table with a primary key gets an ordered digest, covering row order as well as
contents. A table without one gets an additive digest — each row hashed, the
hashes summed — because such a table has no order both engines agree on, and
ordering by every column is not dependable when one is `json`, which PostgreSQL
cannot sort at all. A duplicated row still changes the sum.

### Alternatives considered

- **Counts and checksums of a sample.** Cheaper, and the migration either
  happened correctly or it did not; a sample cannot tell you which.
- **Comparing rendered decimals for floats.** Readable in a failure message,
  and blind to exactly the one-ulp drift worth catching.

### Consequences

Verification costs a full read of both databases and can be turned off with
`--no-verify`, which the help text describes as reporting what the migration did
rather than that it was correct. The ordering required to make the two sides
comparable is subtle — text `COLLATE "C"`, `NULLS FIRST`, and ordering terms
qualified with the table name so they cannot bind to a cast's output column —
and that last point was a real bug this verification caught in its own first
run. See `MIGRATION_DESIGN.md`.

---

## ADR-0022 — A column default ForgeDB cannot store faithfully is refused at startup

**Date:** 2026-12-29 · **Status:** Accepted

### Context

ForgeDB stores timestamps in one fixed-width form so that a text comparison is
a chronological comparison ([ADR-0008]), and renders them the way PostgreSQL
renders them. SQLite, however, evaluates `DEFAULT` clauses itself, and
`DEFAULT CURRENT_TIMESTAMP` — the obvious spelling, the one every tutorial
uses — writes `YYYY-MM-DD HH:MM:SS`.

Found in Chunk F by scaffolding a project with `forgedb init` and using it.
The consequences were silent and wrong:

- a space sorts before `T`, so `order=created.asc` placed a row written at
  17:35 *before* one written at 17:00;
- `created=gt.…T17:30:00+00:00` returned nothing for a row written at 17:35;
- the value was rendered back to the client in SQLite's spelling, breaking the
  PostgreSQL parity the type mapping is built on.

No error was raised anywhere. The answers were simply incorrect.

### Decision

`forgedb_sql::check_schema` inspects every column's default against the storage
convention for its type, and `forgedb start` refuses to serve when any column
fails, naming each one and the replacement:

```
notes.created has DEFAULT CURRENT_TIMESTAMP: SQLite writes `YYYY-MM-DD
HH:MM:SS`, but ForgeDB stores timestamps as `YYYY-MM-DDTHH:MM:SS.ffffff+00:00`
so that ordering and range filters are correct. Write
`DEFAULT (strftime('%Y-%m-%dT%H:%M:%f000+00:00','now'))` instead.
```

Every offending column is reported, not just the first: an operator fixing a
schema wants the list, not one per restart.

### Alternatives considered

- **Canonicalise on read.** Fixes the rendering and leaves ordering and range
  filters broken, which is the worse half. A value that displays correctly and
  sorts incorrectly is harder to diagnose than one that does neither.
- **Rewrite the default at migration time.** Editing an operator's SQL on its
  way into the database means the schema ForgeDB runs is not the schema the
  migration says. ADR-0005 makes migrations immutable and checksummed for
  exactly that reason.
- **Warn and carry on.** A warning at startup is read once. Wrong query results
  are read for months.

### Consequences

An existing database with such a column stops the server until the schema is
fixed — deliberately, since that database is already returning wrong answers.
`forgedb init`'s template uses the sanctioned spelling. Tested by
`forgedb-sql/tests/guard.rs` (7 cases) and
`forgedb-rest/tests/hardening.rs::a_defaulted_timestamp_sorts_and_filters_with_the_explicit_ones`.

[ADR-0008]: #adr-0008--timestamps-are-stored-fixed-width-and-rendered-on-the-way-out

---

## ADR-0023 — A primary key the engine will not supply is required on insert

**Date:** 2026-12-29 · **Status:** Accepted

### Context

SQLite accepts NULL in a `PRIMARY KEY` column — a documented quirk kept for
backwards compatibility since before `NOT NULL` was enforced on them. ForgeDB
passed that through: `POST /rest/v1/notes` with the key omitted returned 201
and stored a row with no key.

Also found in Chunk F, with `forgedb init`'s own template. The row could not be
addressed by any filter on its key, a second such row collided with it on
nothing, and `forgedb migrate postgres` refused the entire database, because
PostgreSQL will not accept the row. The data API could therefore produce a
database that could not be migrated — against the project's central promise.

### Decision

An insert must supply every primary-key column, unless the engine supplies it:
SQLite's `INTEGER PRIMARY KEY` rowid alias, or a key carrying a `DEFAULT`.
Omitting one, or sending an explicit `null`, is a 400 naming the column.

`Column::is_optional` was corrected to match, and `Column::rowid_alias` added
to tell a self-assigning key from an ordinary one — a single-column key
declared exactly `INTEGER`. A composite key is never a rowid alias, even when
one of its columns is an integer.

### Alternatives considered

- **Leave it to the migration's `NOT NULL`.** Operators do not write `NOT
  NULL` on a primary key, because every other engine implies it. Requiring
  them to is a trap, not a fix.
- **Generate a UUID when one is omitted.** The client would then not know the
  key of the row it just created, and ForgeDB would be inventing identity for
  a column whose type it only infers from a declaration SQLite does not
  enforce.

### Consequences

A client that relied on the old behaviour now gets a 400 with the reason. The
error says what SQLite would have done and why ForgeDB will not, because the
surprising part is that this ever worked. Tested by
`forgedb-rest/tests/hardening.rs`, including that the rowid alias and a
defaulted key may still be omitted, and that every column of a composite key is
required.

---

## ADR-0024 — `reset` confirms, verifies and backs up before deleting

**Date:** 2026-12-29 · **Status:** Accepted

### Context

`forgedb reset` deletes a database. It is the most destructive thing the tool
can do, and the usual design — a `--force` flag and a warning — fails in the
two ways that matter: a mistyped `--config` points it at the wrong file, and a
script written last week runs it against production today.

### Decision

Four guards, none of which `--yes` removes except the first:

1. **Confirmation** by typing the database's file name. Without a terminal
   there is nobody to ask, so it refuses rather than assuming consent —
   `--yes` is required in a script.
2. **Identification** before deletion: the file is opened and asked what it is.
   Anything that is not a readable SQLite database carrying ForgeDB's migration
   ledger is refused. A mistyped `--config` cannot delete an unrelated file.
3. **A backup**, beside the original with a timestamp, including the `-wal` and
   `-shm` sidecars — a database restored without its WAL loses every write
   since the last checkpoint, which is exactly what an operator most wants
   back. `--no-backup` exists and says plainly that the data will not be
   recoverable.
4. **Rebuild** from the migrations, in the same order `start` uses, so the
   project is usable immediately rather than on next start.

### Consequences

`reset` is slower and wordier than `rm forgedb.db`, which is the point: the
latter remains available to anyone who wants it. Tested by
`forgedb-cli/tests/cli.rs`, including that a non-ForgeDB file survives, that
the backup holds the rows the live database lost, and that a non-terminal
invocation without `--yes` changes nothing.

---

## ADR-0025 — `init` prints secrets and stores none

**Date:** 2026-12-29 · **Status:** Accepted

### Context

A project started without `FORGEDB_JWT_SECRET` signs tokens with an ephemeral
key: every restart signs every user out, and a second process rejects the
first's tokens. ForgeDB warns about this, loudly, but a warning at `init` time
that is acted on at deploy time is a warning nobody acts on.

The config file cannot hold the answer. `forgedb.toml` is meant to be
committed, and its schema has no field for a secret ([ADR-0001]).

### Decision

`forgedb init` generates both environment-only secrets with the same CSPRNG
that mints refresh tokens, prints them as `export` lines ready to paste, and
writes them nowhere. The output says they are shown once, says what each one
does, and says what happens if they are left unset — so an operator who
discards them has made a choice rather than an omission.

`--no-secrets` skips it, for scripted initialisation that supplies its own.

### Alternatives considered

- **Write them to a `.env`.** It would be committed. That is not a prediction;
  it is what happens.
- **Say nothing and let the warning do the work.** Tried implicitly before this
  decision: the warning appears at startup, by which point the operator is
  looking at something else.

### Consequences

Secrets pass through a terminal and may reach shell history or a scrollback
buffer. That is a real cost, accepted because the alternative is a secret in a
file under version control. Tested by
`forgedb-cli/tests/cli.rs::init_prints_secrets_it_does_not_store`, which reads
the printed key back out and asserts it appears in no file the command wrote,
and that two runs do not produce the same one.

[ADR-0001]: #adr-0001--configuration-is-toml-plus-a-fixed-set-of-environment-overrides

---

## ADR-0026 — CORS is off by default, never reflects, and never allows credentials

**Date:** 2026-12-30 · **Status:** Accepted

### Context

ForgeDB serves a browser-shaped API, and until now it sent no CORS headers at
all. That is safe and unusable together: a page on `http://localhost:3000`
talking to a server on `http://localhost:8080` is refused by the browser, which
is the first thing anyone building a front end hits.

The usual fix is the wrong one. A server that echoes back whatever `Origin` it
was sent — reflection — has no policy; it is `*` written in a way that looks
deliberate. And `Access-Control-Allow-Credentials: true` alongside reflection is
the classic account-takeover shape: any site a signed-in user visits can read
their data.

### Decision

Four rules, all enforced in code rather than documented as advice:

1. **Off unless configured.** `server.cors_allowed_origins` defaults to `[]`,
   and an empty list produces no layer at all — not an inert one. A server with
   no browser front end behaves exactly as it did before this existed.
2. **No reflection, ever.** An origin is allowed because the operator listed it.
   `*` is supported, alone, and logs a warning at startup naming what it
   permits; combining it with other entries is an error, because that
   combination means the operator believes it restricts something.
3. **No credentials.** ForgeDB authenticates with the `Authorization` and
   `apikey` headers, which a page must add deliberately and can only add if it
   already holds the token. There is no cookie, so there is no ambient
   credential to allow — and the absence is what keeps `*` merely noisy rather
   than dangerous.
4. **A malformed origin is a startup error, not a miss.**
   `https://app.example.com/` is not an origin and no browser will send it.
   Accepting it quietly would give an operator a policy that matches nothing
   while looking exactly like one that works. The same applies to a written-out
   default port (`:443`), a wildcard subdomain, userinfo, a non-HTTP scheme and
   a repeated entry. Each error names the fix.

Methods, allowed request headers and the 600-second preflight max-age are fixed
rather than configurable: they follow from what the router serves and what the
handlers read, so a configurable value could only ever be wrong.

### Alternatives considered

- **Reflect the `Origin` when a list is configured.** Equivalent to the list
  only until someone makes a mistake, and indistinguishable from `*` in a
  packet capture.
- **Support `*.example.com`.** Requires inventing a matching rule, and the rule
  is where the bugs live. The error for a wildcard host says to list the
  origins instead.
- **Accept a trailing slash and strip it.** Hides the mistake rather than
  fixing the operator's mental model, and leaves every other near-miss —
  `:443`, a path, mixed case — still silently broken.

### Consequences

CORS cannot grant access to anything: every authentication and row-level
security check runs unchanged, which
`forgedb-rest/tests/cors.rs::an_allowed_origin_still_has_to_authenticate`
asserts directly against a table with a policy. An operator with a typo gets a
refusal at startup instead of a browser error later. An operator who genuinely
wants a public API types `"*"` and sees a warning in the log every time the
server starts.

---

## ADR-0027 — TLS is off by default, and half a configuration is a startup error

**Date:** 2026-12-30 · **Status:** Accepted

### Context

ForgeDB served plain HTTP only. The README said so, and said to put a reverse
proxy in front of it. That is sound advice and an incomplete answer: a single
binary that cannot encrypt its own port is one that cannot be deployed without
a second piece of infrastructure, and "there is no TLS" sat alongside tokens
and whole tables of rows travelling in cleartext.

### Decision

`server.tls_certificate_path` and `server.tls_key_path`, both unset by default.

- **Both or neither.** One without the other is refused by `Config::validate`
  and again by `Server::bind`. The alternative is a server that starts, looks
  configured, and serves plain HTTP on a port the operator believes is
  encrypted — the one failure in this area that is silent.
- **Paths live in the TOML; the key lives in its file.** This is not an
  exception to [ADR-0001]: a path is not a secret, and the key never enters the
  config. ForgeDB reads it at startup and never logs, prints or copies it, and
  no error carries file contents. On Unix a key readable by anyone but its
  owner draws a warning — a warning rather than a refusal, because the right
  mode depends on how the deployment runs ForgeDB.
- **Everything detectable is detected at startup.** A missing file, a file that
  is not PEM, a certificate and key that do not belong together: all refused
  before the port is bound, rather than at the first handshake a client makes.
- **The provider is named, not ambient.** rustls can take its cryptography from
  a process-global default installed by whichever dependency got there first.
  ForgeDB passes `aws-lc-rs` explicitly. This project has already lost an
  afternoon to an ambient provider: `jsonwebtoken` panicked at its first
  signature because none was installed, which is why the workspace manifest
  pins its backend by name too.
- **`aws-lc-rs` rather than `ring`.** ring's rustls provider is deprecated for
  having no post-quantum key exchange, and `prefer-post-quantum` turns that on
  by default. The cost is CMake at build time, on top of the C compiler
  `rusqlite/bundled` already required.
- **TLS 1.2 and 1.3 only**, which is not a setting: rustls does not implement
  1.0 or 1.1, so they cannot be re-enabled by misconfiguration.
- **ALPN offers `http/1.1` and nothing else.** HTTP/2 over TLS would very
  likely work, and is not advertised, because nothing here tests it and this
  project does not claim what it has not demonstrated.
- **No client certificates, and no HSTS.** ForgeDB authenticates with tokens,
  and a second silent authentication mechanism is a way to be wrong twice.
  HSTS belongs to whoever owns the domain; a `Strict-Transport-Security` header
  from a development server pins a browser against a host the operator may want
  back on HTTP tomorrow.

Plain HTTP remains the default, and both listeners stop the same way: one
serving implementation drives them, so their shutdown behaviour cannot drift
apart and leave only one of them covered by the tests.

### Alternatives considered

- **Reverse proxy only.** Still the right answer for a fleet. It is the wrong
  answer for one binary on one host, which is what ForgeDB is for.
- **Fall back to HTTP when the certificate is missing.** The failure mode this
  whole decision exists to prevent.
- **Generate a self-signed certificate in `forgedb init`.** It would be used in
  production. That is not a prediction; it is what happens.

### Consequences

A deployment can now terminate TLS in ForgeDB itself. Certificate renewal is
the operator's business: ForgeDB reads the files once, at startup, so a renewed
certificate needs a restart, and ForgeDB does not check expiry — the first
thing to notice an expired certificate will be a client. Both omissions are
listed in `SECURITY.md` rather than left to be discovered.

[ADR-0001]: #adr-0001--configuration-is-toml-plus-a-fixed-set-of-environment-overrides

---

## ADR-0028 — The migration encrypts and verifies, or does neither

**Date:** 2026-12-30 · **Status:** Accepted

### Context

`forgedb migrate postgres` carries every row of a database over one connection,
and that connection was `NoTls`. On a loopback socket that is correct and
costs nothing. Over anything else it puts the entire dataset, and the
connection string's password, on the wire in cleartext.

### Decision

`--tls` encrypts the connection and verifies the server; `--tls-root-certificate
PATH` does the same against a private certificate authority and implies
`--tls`, because an operator who supplies a root certificate and gets a
cleartext connection has been silently overruled.

**There is deliberately no "encrypt but do not verify" mode.** PostgreSQL's
`sslmode=require` is exactly that, and it is the setting that looks secure
while defending against nothing: an attacker who can redirect the connection
presents their own certificate and reads the rows as they pass. ForgeDB either
verifies the server's identity or does not use TLS, and the migration report
says in words which of the two happened.

A private root *replaces* the public roots rather than being added to them. A
server that should present an internal certificate has no business presenting a
publicly-issued one.

### Alternatives considered

- **Honour `sslmode=` from the connection string.** Familiar, and it would mean
  implementing `require`, whose whole purpose is the mode rejected above.
- **Default to TLS.** It would break every existing loopback migration, and
  loopback is where most of them run.

### Consequences

The report gained a `Transport:` line, so a migration that moved rows in
cleartext says so rather than leaving it to be assumed. Tested against a
PostgreSQL holding a real certificate — `scripts/postgres-test.sh` builds a
small CA and signs one, because the certificate chain is the thing under test
and a service container cannot be given one. Three tests cover it, including a
migration that is refused because the server could not be verified, which then
asserts the target was left empty.

---

## ADR-0029 — The caller's condition is bracketed before a policy is applied

**Date:** 2026-12-31 · **Status:** Accepted

### Context

Until now the query grammar was a flat conjunction: every filter ANDed with
every other, and then with the row-level-security predicate. That is a safe
shape by accident — a list of terms joined by `AND` cannot be reassociated into
something weaker — and it was the reason boolean composition was deferred
rather than the reason it was hard.

`or=` removes that accident. `AND` binds tighter than `OR` in SQL, so a
caller's disjunction emitted as bare text and joined to a policy produces:

```sql
WHERE owner = ?1 OR id >= ?2 AND owner = ?3
          -- the caller's or --      -- the policy --
```

which SQL reads as `owner = ?1 OR (id >= ?2 AND owner = ?3)`. Every row
matching the first branch is returned, whatever the policy says. The request
succeeds, the status is 200, and the response contains other accounts' rows.
Nothing in the system reports a fault.

### Decision

The caller's condition is a tree ([`Condition`]), parsed separately from the
policy predicate and **rendered with parentheses around every compound form**.
The two are joined with `AND` only at the moment the `WHERE` clause is written,
and the policy is bracketed on its own side for the symmetrical reason.

Negation is a node in that tree rather than a flag on `Operator`. An operator
carrying its own negation would have to be checked for it at every point an
operator is read — in SQL generation, in `WITH CHECK` evaluation, in any future
reader — and the first place that forgot would fail open.

Nesting is capped at **8 levels**. The parser recurses on caller-supplied text,
and so does dropping the tree it builds, so depth is a denial-of-service
parameter the caller would otherwise control. The check happens before
recursing, so a query that is too deep is refused without first being built.

### Alternatives considered

- **Reuse the policy's `Predicate` type for caller conditions.** One type, one
  renderer, and one bug away from a policy and a filter being indistinguishable
  at the point where keeping them apart is the whole safety argument.
- **Normalise the caller's condition into conjunctive normal form.** It would
  make the parentheses unnecessary, at the cost of an expression rewriter
  between the caller and the policy — considerably more code in which to make
  exactly the mistake being avoided, and a query plan the caller did not write.
- **Flatten a single-member group.** `or=(a.eq.1)` could collapse to a bare
  filter. Left alone: the shape the caller wrote is the shape that is rendered,
  and one less transformation sits between the request and the SQL.

### Consequences

Twenty-three tests, of which the load-bearing ones are a generation test
asserting the exact bracketed SQL and an end-to-end test in which one account
asks for another's rows through an `or` group and a `DELETE`. Both were
confirmed to fail — the end-to-end one by returning the other account's row —
when the parentheses are removed, which is the only evidence that either test
is doing anything.

A column named exactly `and` or `or` cannot be filtered on by parameter name,
joining `select`, `order`, `limit` and `offset` in that respect; it remains
reachable inside a group. A column whose name merely *begins* with a keyword is
unaffected, because a group is recognised only when `(` follows.

