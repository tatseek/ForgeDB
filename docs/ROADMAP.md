# Roadmap

Milestones are gated by exit criteria, not by dates. A later chunk does not start
because the previous one ran long; it starts when the previous one's criteria are
met.

This roadmap groups the project specification's eleven phases into six chunks,
on the basis of which decisions must be settled before the next piece can be
built without rework.

### Chunk A — Decisions and skeleton ✅ complete

Spec phases 0 and 1, plus the driver spike.

Cargo workspace, shared config/error/telemetry, Axum health endpoint, tracing,
graceful shutdown, CI, and the architecture, compatibility and decision records.

*Exit criteria, all met:* clean build; health endpoint serving; crate boundaries
documented; CI running fmt, clippy and tests; driver chosen on evidence.

### Chunk B — Database layer and first vertical slice ✅ complete

Spec phase 2 plus day 7. `forgedb-db`: open and configure (FK enforcement, WAL,
busy timeout), parameterized execute and query, a driver-neutral row
representation, transactions, migration tracking — and one HTTP endpoint that
writes and reads a real row.

The central design problem is the `spawn_blocking` boundary around the
synchronous driver ([ADR-0002](DECISIONS.md)).

*Exit criteria, all met:* tested adapter with CRUD, transactions, concurrency
and persistence across restart; a request writes and reads a row from a
persistent file; migrations tracked and checksummed; `DATABASE_DESIGN.md`
written.

### Chunk C — REST engine and type mapping ✅ complete

Spec phases 3 and 5, merged. Query parameter parser, query AST, filtering,
ordering, limit, offset, selection, CRUD, standardized errors, HTTP integration
tests — together with the PostgreSQL↔SQLite type mapping.

Merged because the two are the same problem from different directions: what
`?id=eq.<uuid>` means depends on how a UUID is stored and compared. The largest
chunk.

*Exit criteria, all met:* documented REST subset working end to end with
parameterised SQL; compatibility matrix populated with passing tests;
`API_SPEC.md` grammar and error format specified; type mapping verified against
a real PostgreSQL instance with checked-in fixtures.

### Chunk D — Authentication and RLS ✅ complete

Spec phases 4 and 6. User and session schema, Argon2id, access and refresh
tokens with rotation and revocation, logout, protected-route middleware; policy
representation, identity resolution, enforcement on every data route,
service-role separation, negative and bypass tests.

Merged because RLS is meaningless without a verified identity and auth without
RLS has no consumer. Code review and dedicated negative tests are mandatory
before this chunk is marked done.

*Exit criteria, all met:* complete password-based session lifecycle — signup,
sign-in, refresh with rotation, logout, recovery and reset; a policy subset that
fails closed at every branch and cannot be bypassed through any supported route,
because `&Access` is required to build a statement at all. 179 tests, including
dedicated negative suites for forged and expired tokens, refresh replay, policy
bypass attempts and malformed policies. Documented in `AUTH_DESIGN.md`,
`RLS_DESIGN.md` and ADRs 0011–0017.

### Chunk E — PostgreSQL migration ✅ complete

Spec phase 7. Engine-neutral schema model, DDL export, data export and import,
validation (row counts, primary-key uniqueness, foreign-key integrity, null
counts, checksums), and the migration report.

*Exit criteria, all met:* a representative fixture database — every supported
type, single and composite keys, an identity column, foreign keys, indexes,
quoted identifiers, a table with no primary key — migrated to PostgreSQL 17.12
in a container and compared row by row against the source; a report that names
every unsupported object and every widening, and carries no connection string.
226 tests, 8 of them against a live server, which skip with a printed reason
rather than passing quietly when none is configured. Documented in
`MIGRATION_DESIGN.md` and ADRs 0018–0021.

Verification earned its keep on its first run against a real server, catching an
ordering bug that made a sound migration look corrupt
([ADR-0021](DECISIONS.md)).

### Chunk F — CLI, hardening and release ✅ complete

Spec phases 8, 9 and 10. `init`, `start`, `status`, database migration commands,
safe `reset` and `inspect`; property and security suites, concurrency and
recovery tests, Criterion benchmarks; example application and documentation
assembly.

*Exit criteria, all met:* `forgedb init` scaffolds a project that starts,
authenticates and enforces its policy without an edit; `status`, `inspect` and
a four-guard `reset` cover the operational surface; 273 tests, including
property-based suites over the binding and canonicalisation invariants, a
log-capture leak test, durability across a genuinely killed server, and a
worked example whose every step asserts the behaviour it demonstrates;
benchmarks with their full context recorded in `BENCHMARKS.md`.

Hardening found two defects, both producing **silently wrong answers** rather
than errors, and both reachable from `init`'s own template: a NULL primary key
accepted on insert, and a `DEFAULT CURRENT_TIMESTAMP` that broke ordering and
range filters. Fixed, with regression tests and
[ADR-0022](DECISIONS.md)/[ADR-0023](DECISIONS.md).

### After the chunks

**Cross-origin resource sharing** ✅ — `server.cors_allowed_origins`, empty by
default. The policy never reflects the request's `Origin`, never sends
`Access-Control-Allow-Credentials`, and refuses at startup any entry a browser
could not send, so a typo is an error rather than a policy that silently matches
nothing. 29 tests across `forgedb-core/src/cors.rs`, `forgedb-cli/tests/cli.rs` and
`forgedb-rest/tests/cors.rs`, one of which asserts directly that a listed origin
still has to authenticate and still meets every policy
([ADR-0026](DECISIONS.md)). Total: 302 tests.

**Transport security** ✅ — `server.tls_certificate_path` and
`server.tls_key_path`, both unset by default. Half a configuration is a startup
error rather than a server quietly speaking HTTP on a port believed to be
encrypted, and so is a missing file, a file that is not PEM, or a key that does
not belong to its certificate. `forgedb migrate postgres --tls` encrypts the
migration too, and verifies: there is deliberately no mode that encrypts
without checking who is on the other end ([ADR-0027](DECISIONS.md),
[ADR-0028](DECISIONS.md)). 27 tests, including a real migration over a verified
connection. Total: 329 tests.

**Boolean composition** ✅ — `and=(...)`, `or=(...)`, their `not.` forms, and
`not.` on any operator. Groups nest eight levels deep; past that a request is
refused, because the parser recurses on text the caller controls.

The caller's condition is parsed into a tree of its own and bracketed before
the policy predicate is ANDed onto it. That is the whole feature: `AND` binds
tighter than `OR`, so an unbracketed disjunction would have returned every row
matching its first branch regardless of row-level security, with a 200 and no
sign of a fault ([ADR-0029](DECISIONS.md)). 23 tests, two of which were
confirmed to fail — one by returning another account's row — when the brackets
are taken away. Total: 358 tests.

## What is not built

Scope that remains deliberately absent, so nobody has to read the code to find
out:

- **No certificate reloading, and no expiry check.** ForgeDB reads the
  certificate once, at startup: a renewal needs a restart, and an expired
  certificate is something a client notices first.
- **No HTTP/2, no client certificates and no HSTS.** HTTP/2 over TLS is not
  advertised because nothing tests it; the other two are deliberate
  ([ADR-0027](DECISIONS.md)).
- **No CORS credentials mode, and no wildcard subdomains.** Cross-origin access
  works, but only for origins listed verbatim in `server.cors_allowed_origins`,
  and never with cookies ([ADR-0026](DECISIONS.md)).
- **No bulk insert, no upsert and no resource embedding.**
- **No OAuth, magic links, MFA or email delivery.**
- **No restrictive policies** and no `FORCE ROW LEVEL SECURITY` equivalent.
- **No audit log**, and no rate limiting on the data API.
- **No published performance comparison** against any other backend. Nothing
  has been measured against one, so nothing is claimed.

## Documentation

Documentation is not deferred to Chunk F. Each document is written in the chunk
that creates its subject: `DATABASE_DESIGN.md` in B, `API_SPEC.md` and
`COMPATIBILITY.md` in C, `AUTH_DESIGN.md`, `RLS_DESIGN.md` and `SECURITY.md` in
D, `MIGRATION_DESIGN.md` in E. Chunk F assembled rather than reconstructed,
adding `CLI.md` and `BENCHMARKS.md` for its own subjects.
