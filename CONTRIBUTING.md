# Contributing

## Before a change

State the intended change, the files it touches, and its acceptance criteria.
Implement one vertical slice at a time rather than whole crates at once.

## Before opening a pull request

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

Report what passed, failed, or could not be run. Do not weaken an assertion or
skip a test to get a green run, and do not describe a feature as complete
because it compiles.

## Rules that reviews enforce

- **Parameterized SQL** for every user-controlled value. Identifiers cannot be
  bound, so validate them against schema metadata instead.
- **No panics in library code.** `unwrap`, `expect`, `panic` and `todo` are
  denied workspace-wide; return typed errors. Test modules carry a narrow,
  commented allowance ([ADR-0003](docs/DECISIONS.md)).
- **No `unsafe`.** Forbidden workspace-wide.
- **No broad `allow` attributes.** Scope and justify every exception.
- **No secrets in logs or errors.** Errors name configuration keys, not values.
- **Fail closed** on authorization.
- **Dependencies point inward.** `forgedb-core` depends on nothing in the
  workspace; `forgedb-sql` must not depend on HTTP types; `forgedb-cli` holds no
  business logic. No cycles.

## Documentation is part of the change

A change to behaviour updates the relevant document in the same pull request:
`README.md`, `ARCHITECTURE.md`, `COMPATIBILITY.md`, `API_SPEC.md`,
`SECURITY.md`, `TESTING_STRATEGY.md`, `ROADMAP.md`, `DECISIONS.md`.

A row in the compatibility matrix may say *Supported* only when it names a
passing test. Architecture decisions get an ADR with context, alternatives and
consequences.

## Measurements

Never quote a benchmark, test result or compatibility claim that did not come
from a command you ran. Numbers carry hardware, OS, Rust version, build profile,
dataset size and the exact command.

## Database layer rules

- Never return a `rusqlite::Connection` from `forgedb-db`. Every call goes
  through `with_reader` or `with_writer`, which run inside `spawn_blocking`. A
  caller holding a connection can block a runtime worker thread.
- Classify driver errors by SQLite error *code*, never by message text.
- Resolve every table and column name against `Schema` before it reaches SQL,
  then quote it. `quoted_name()` exists only on values obtained from a schema
  lookup — keep it that way.
- Add new internal tables with the `_forgedb_` prefix so schema introspection
  hides them from the data API.

## Query engine rules

- Keep parsing and generation separate. `parse_query` takes key/value pairs, not
  an HTTP request; `build_*` takes a parsed query, not a request. Both are
  testable without the other.
- Never format a caller's value into SQL text. Bind it.
- A new type means a new fixture case: add it to
  `scripts/capture-postgres-fixtures.sh`, re-run the script, and let
  `postgres_parity.rs` prove the rendering matches PostgreSQL.
- A deliberate difference from PostgREST needs an ADR *and* a row in
  `COMPATIBILITY.md`'s known-differences table. `postgres_parity.rs` fails if a
  documented difference silently disappears, so remove the entry when you fix it.
