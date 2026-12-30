# ForgeDB

[![CI](https://github.com/tatseek/ForgeDB/actions/workflows/ci.yml/badge.svg)](https://github.com/tatseek/ForgeDB/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.101%2B-orange.svg)](https://www.rust-lang.org)

A lightweight, self-hostable backend in Rust: a deliberately small subset of
Supabase-like capabilities over an embedded SQLite database, with a documented
and validated path to PostgreSQL.

> **Experimental — pre-release.** Today ForgeDB runs a persistent embedded
> SQLite database with schema migrations, full CRUD over a PostgREST-shaped
> query grammar, a PostgreSQL-facing type mapping verified against a real
> PostgreSQL instance, email-and-password authentication, row-level security,
> a one-command migration to PostgreSQL that verifies every row it moved, and
> a command-line tool for the operational surface.
>
> **It has not been audited.** ForgeDB binds loopback by default and serves
> plain HTTP until it is given a certificate; a browser application on another
> origin is refused until its origin is listed. Both are one config key each,
> and both are off in a fresh project. See
> [`docs/SECURITY.md`](docs/SECURITY.md) for the implemented controls and the
> deliberate trade-offs, [`docs/ROADMAP.md`](docs/ROADMAP.md) for what is being
> built, and [`docs/COMPATIBILITY.md`](docs/COMPATIBILITY.md) for what is
> actually proven to work.
>
> ForgeDB is **not** a drop-in replacement for Supabase, PostgREST, GoTrue or
> PostgreSQL, and will not be described as one without conformance evidence.

## Requirements

- Rust stable 1.101 or newer
- A C toolchain and CMake: SQLite and the TLS backend are compiled from source
- Docker and OpenSSL, only to run the PostgreSQL compatibility tests

## Build and run

```bash
git clone https://github.com/tatseek/ForgeDB.git
cd ForgeDB
cargo build --release
```

Then scaffold a project and start it:

```console
$ ./target/release/forgedb init my-app
created  my-app/forgedb.toml
created  my-app/migrations/0001_example.sql

Secrets — ForgeDB reads these from the environment, never from a file.
They are shown once and stored nowhere. Save them now.

    export FORGEDB_JWT_SECRET=cf1fafdc…
    export FORGEDB_SERVICE_ROLE_KEY=dcc093d2…

Next:
    cd my-app
    forgedb start

$ cd my-app && forgedb start
ForgeDB listening on http://127.0.0.1:8080  (health: http://127.0.0.1:8080/health)
```

The generated project is not a stub: it has a `notes` table with row-level
security switched on and a policy restricting every caller to their own rows.
Sign up, write a note, and a second account cannot see it.

`Ctrl-C` shuts down gracefully, draining in-flight requests.

### See all of it working

```bash
./examples/notes/walkthrough.sh
```

Fifteen steps against a real server, each printed with its answer — including
the ones that are supposed to be refused, which are over half. Every step
asserts the behaviour it describes, so the script is an end-to-end test as well,
and CI runs it. See [`examples/notes/`](examples/notes/).

## A first table

Create a migration, then start the server — pending migrations are applied at
startup.

```bash
mkdir -p migrations
cat > migrations/0001_create_people.sql <<'SQL'
CREATE TABLE people (
    id      UUID PRIMARY KEY,
    name    TEXT NOT NULL,
    active  BOOLEAN NOT NULL DEFAULT 1,
    joined  TIMESTAMPTZ,
    profile JSONB
);
SQL

cargo run -p forgedb-cli -- start
```

```console
$ curl -s -X POST http://127.0.0.1:8080/rest/v1/people \
    -H 'Content-Type: application/json' -H 'Prefer: return=representation' \
    -d '{"id":"550E8400-E29B-41D4-A716-446655440000","name":"Ada",
         "joined":"2026-12-28T12:24:09-05:00","profile":{"b":[1,2],"a":"x"}}'
[{"id":"550e8400-e29b-41d4-a716-446655440000","name":"Ada","active":true,
  "joined":"2026-12-28T17:24:09+00:00","profile":{"b":[1,2],"a":"x"}}]
```

Note what happened on the way in: the UUID was canonicalised, the timestamp was
converted to UTC, and the boolean came back as `true` rather than `1` — the
forms PostgreSQL would produce. SQLite enforces none of that; ForgeDB does.

```console
$ curl -s 'http://127.0.0.1:8080/rest/v1/people?select=name,active&order=name.desc&limit=10'
[{"name":"Grace","active":false},{"name":"Ada","active":true}]

$ curl -s -X PATCH 'http://127.0.0.1:8080/rest/v1/people?name=eq.Grace' \
    -H 'Content-Type: application/json' -d '{"active":true}'
```

The rows are in `forgedb.db` and survive a restart.

Migrations are forward-only and checksummed: editing one that has already been
applied fails startup rather than leaving the schema and the files disagreeing.

## Accounts and row-level security

Signing up returns a session. The access token goes on data requests; the
refresh token buys the next one.

```console
$ curl -s -X POST http://127.0.0.1:8080/auth/v1/signup \
    -H 'Content-Type: application/json' \
    -d '{"email":"ada@example.com","password":"correct horse battery staple"}'
{"access_token":"eyJ...","token_type":"bearer","expires_in":3600,
 "expires_at":1798761600,"refresh_token":"9f3c...",
 "user":{"id":"3f1c...","email":"ada@example.com","created_at":"..."}}
```

Policies are written in migrations, so they are versioned and reviewed with the
schema they protect:

```sql
INSERT OR IGNORE INTO _forgedb_rls (table_name) VALUES ('notes');

INSERT INTO _forgedb_policies
    (table_name, name, command, using_expression, check_expression)
VALUES
    ('notes', 'select_own', 'select', 'owner = auth.uid()', NULL),
    ('notes', 'insert_own', 'insert', NULL, 'owner = auth.uid()');
```

```console
$ curl -s http://127.0.0.1:8080/rest/v1/notes -H "Authorization: Bearer $TOKEN"
[{"id":1,"owner":"3f1c...","body":"ada's note"}]
```

Ada sees her own rows and no others. An attempt to insert a row owned by someone
else is refused and rolled back; an anonymous request gets a 403 that names no
policy and reveals nothing about whether one exists.

Three things worth knowing before relying on it:

- **A table without RLS enabled is unrestricted**, exactly as in PostgreSQL.
  Enabling it is an explicit act.
- **Enabling RLS with no policy locks the table.** A typo in a policy locks it
  too, rather than opening it ([ADR-0014](docs/DECISIONS.md)).
- **The service role is a separate key**, `FORGEDB_SERVICE_ROLE_KEY`, not a
  claim inside a token. Unset means the bypass does not exist
  ([ADR-0012](docs/DECISIONS.md)).

The policy language is a small closed grammar, not SQL — it compiles to bound
parameters and nothing in a policy is ever spliced into a statement as text.
Full reference: [`docs/RLS_DESIGN.md`](docs/RLS_DESIGN.md) and
[`docs/AUTH_DESIGN.md`](docs/AUTH_DESIGN.md).

### Query grammar

`eq`, `neq`, `gt`, `gte`, `lt`, `lte`, `like`, `ilike`, `in`, `is`, any of them
negatable with `not.`, plus `select=`, `order=`, `limit=`, `offset=` and
`Prefer: return=representation`.

Several parameters combine with AND. `and=`, `or=` and `not.` build the rest:

```bash
$ curl -s 'http://127.0.0.1:8080/rest/v1/people?or=(name.eq.Grace,and(active.is.true,age.gte.18))'
```

Groups nest 8 levels deep, and are always bracketed in the generated SQL so a
row-level-security policy constrains the whole group rather than one branch of
it ([ADR-0029](docs/DECISIONS.md)). Full reference:
[`docs/API_SPEC.md`](docs/API_SPEC.md).

### Two things that differ from PostgREST

**An unfiltered `PATCH` or `DELETE` is refused** with 400, where PostgREST
applies it to every row. A client that drops a query parameter would otherwise
wipe a table ([ADR-0009](docs/DECISIONS.md)).

**Unmapped column types are refused**, not passed through. `NUMERIC` is exact in
PostgreSQL and has no SQLite equivalent, so ForgeDB returns 501 rather than
quietly storing a float ([ADR-0007](docs/DECISIONS.md)).

### Serving HTTPS

Plain HTTP until ForgeDB is given a certificate and a key:

```toml
[server]
tls_certificate_path = "cert.pem"   # certificate, then any intermediates
tls_key_path         = "key.pem"    # the matching private key
```

Both or neither. One alone is a startup error, not a server that quietly
speaks HTTP on a port you believe is encrypted — and so is a missing file, a
file that is not PEM, or a key that does not belong to its certificate. All of
it is checked before the port is bound.

The key stays in its file: ForgeDB reads it at startup and never logs, prints
or copies it, and no error carries file contents. TLS 1.2 and 1.3 only, which
is not a setting — rustls does not implement the older versions, so they cannot
be switched on by mistake. Certificates are read once, so renewing one needs a
restart ([ADR-0027](docs/DECISIONS.md)).

### Calling it from a browser

Cross-origin requests are refused until an operator says otherwise:

```toml
[server]
cors_allowed_origins = ["https://app.example.com", "http://localhost:5173"]
```

An empty list — the default — sends no CORS header at all. An origin is allowed
because it is on this list, never because the request carried it, and
`Access-Control-Allow-Credentials` is never sent: tokens travel in the
`Authorization` header, not in cookies. An entry a browser could never send (a
trailing slash, a written-out `:443`, a `*.example.com` wildcard) stops the
server at startup rather than becoming a policy that silently matches nothing.

Being listed grants nothing. Authentication and every row-level security policy
run exactly as they do for `curl` ([ADR-0026](docs/DECISIONS.md)).

### Not implemented yet

Bulk insert, upsert, resource embedding, `select=alias:column`, and
`Content-Range` counts. Reads are capped at 1000 rows. These are absent rather than half-working: an unsupported request shape
returns an actionable error instead of being guessed at.

Also absent: OAuth providers, magic links, MFA, email delivery, an audit log,
and rate limiting on the data API. CORS and TLS are both supported but off
until configured. CORS has no credentials mode — tokens travel in headers,
never cookies ([ADR-0026](docs/DECISIONS.md)) — and TLS offers no HTTP/2, no
client certificates, no HSTS and no certificate reloading
([ADR-0027](docs/DECISIONS.md)).
[`docs/ROADMAP.md`](docs/ROADMAP.md) lists the full set, so nobody has to read
the code to find out.

## Commands

```
forgedb init      create a project: config, migrations directory, first migration
forgedb start     run the server
forgedb status    configuration, database and migration state
forgedb inspect   the schema as the data API sees it
forgedb reset     delete the database and rebuild it from the migrations
forgedb migrate postgres   copy everything into PostgreSQL, and verify it
```

`status` and `inspect` take `--json`. Full reference:
[`docs/CLI.md`](docs/CLI.md).

`reset` is the destructive one, so it confirms by asking for the database's
file name, refuses a file ForgeDB did not create, and backs up before deleting
— including the WAL sidecars, without which a restore loses every write since
the last checkpoint ([ADR-0024](docs/DECISIONS.md)).

## Growing out of SQLite

The embedded database is a starting point, not a trap.

```bash
export FORGEDB_POSTGRES_URL='postgres://user:pass@host/db'
forgedb migrate postgres --dry-run     # the plan, and the DDL, contacting nothing
forgedb migrate postgres               # the real thing
```

The migration creates the schema, moves every row, adds the foreign keys and
indexes, and advances identity sequences past the imported keys — all inside
**one transaction**, so a failure leaves the target as empty as it found it.

Then it proves the move. Every row is read back out of *both* databases and
compared: row counts, contents, NULLs per column, primary-key uniqueness.
Floats are compared as IEEE-754 bits, not as printed decimals, because a value
that round-tripped through a decimal string and came back one ulp different is
exactly what a weaker check misses.

Anything that cannot be translated faithfully — a view, a trigger, a generated
column, a `CHECK` constraint, a column type outside the mapping — **stops the
migration** and is named in the report. `--allow-unsupported` proceeds and lists
every omission. The alternative, migrating what fits and mentioning the rest at
the end, produces a target that looks complete and is not.

```
Target: PostgreSQL 17.12 on x86_64-pc-linux-musl …
Status: applied and verified

Tables
------
  comments          2 row(s) copied  verified, ordered digest 465d3baf21e287f5
  posts             3 row(s) copied  verified, ordered digest a68ab5b58c76cb26

  5 row(s) across 2 table(s); 1 foreign key(s) validated, 1 index(es) created
```

`--report <path>` writes the same thing as JSON; `--schema-sql <path>` writes
the DDL alone. The connection string appears in none of them, nor in any log
line or error.

Two things the migration does **not** move: ForgeDB's own accounts, sessions and
policies, and your access control. A migrated database is unprotected until you
write its policies in PostgreSQL's terms.

Details in [`docs/MIGRATION_DESIGN.md`](docs/MIGRATION_DESIGN.md).

## Configuration

Optional `forgedb.toml` in the working directory; see the commented example at
the repository root. Precedence is defaults < file < environment.

| Key | Environment variable | Default |
|---|---|---|
| `server.host` | `FORGEDB_SERVER_HOST` | `127.0.0.1` |
| `server.port` | `FORGEDB_SERVER_PORT` | `8080` |
| `server.max_body_bytes` | `FORGEDB_SERVER_MAX_BODY_BYTES` | `1048576` |
| `server.shutdown_grace_seconds` | `FORGEDB_SERVER_SHUTDOWN_GRACE_SECONDS` | `10` |
| `server.cors_allowed_origins` | `FORGEDB_SERVER_CORS_ALLOWED_ORIGINS` | `[]` (CORS off) |
| `server.tls_certificate_path` | `FORGEDB_SERVER_TLS_CERTIFICATE_PATH` | unset (plain HTTP) |
| `server.tls_key_path` | `FORGEDB_SERVER_TLS_KEY_PATH` | unset (plain HTTP) |
| `database.path` | `FORGEDB_DATABASE_PATH` | `forgedb.db` |
| `database.migrations_path` | `FORGEDB_DATABASE_MIGRATIONS_PATH` | `migrations` |
| `database.busy_timeout_ms` | `FORGEDB_DATABASE_BUSY_TIMEOUT_MS` | `5000` |
| `database.max_readers` | `FORGEDB_DATABASE_MAX_READERS` | `4` |
| `auth.signup_enabled` | `FORGEDB_AUTH_SIGNUP_ENABLED` | `true` |
| `auth.access_token_ttl_seconds` | `FORGEDB_AUTH_ACCESS_TOKEN_TTL_SECONDS` | `3600` |
| `auth.refresh_token_ttl_seconds` | `FORGEDB_AUTH_REFRESH_TOKEN_TTL_SECONDS` | `2592000` |
| `auth.password_min_length` | `FORGEDB_AUTH_PASSWORD_MIN_LENGTH` | `8` |
| `auth.issuer` | `FORGEDB_AUTH_ISSUER` | `forgedb` |
| `auth.rate_limit_per_minute` | `FORGEDB_AUTH_RATE_LIMIT_PER_MINUTE` | `30` |
| `log.filter` | `FORGEDB_LOG_FILTER` | `info` |
| `log.json` | `FORGEDB_LOG_JSON` | `false` |

These secrets are environment-only and have no config-file equivalent:

| Variable | Effect if unset |
|---|---|
| `FORGEDB_JWT_SECRET` | an ephemeral key is used, with a warning; every restart signs everyone out |
| `FORGEDB_SERVICE_ROLE_KEY` | the service role is unavailable and policy cannot be bypassed |
| `FORGEDB_POSTGRES_URL` | `forgedb migrate postgres` needs `--url` instead |

`RUST_LOG` overrides `log.filter`. The config file path itself comes from
`--config` or `FORGEDB_CONFIG`.

Secrets are never read from the config file — only from the environment.

## Tests

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

358 tests, including property-based suites over the binding and canonicalisation
invariants, a log-capture test that fails if any credential reaches the log, and
a durability test that kills a real server and checks every acknowledged row
survived.

Eight tests migrate into a real PostgreSQL server; without one they **skip with
a printed reason** rather than passing quietly. To run them:

```bash
eval "$(./scripts/postgres-test.sh)"   # starts postgres:17-alpine, needs Docker
cargo test -p forgedb-migrate
./scripts/postgres-test.sh stop
```

Benchmarks are Criterion, and their numbers are published only with the context
that makes them mean something:

```bash
cargo bench -p forgedb-db --bench database
```

See [`docs/BENCHMARKS.md`](docs/BENCHMARKS.md).

## Layout

```
crates/forgedb-core/   configuration, errors, telemetry
crates/forgedb-db/     connection pool, transactions, migrations, schema
crates/forgedb-sql/    query grammar, type mapping, SQL generation
crates/forgedb-auth/   passwords, access tokens, sessions
crates/forgedb-rls/    policy parsing, resolution, enforcement decisions
crates/forgedb-migrate/ schema model, DDL export, transfer, verification
crates/forgedb-rest/   routes, request parsing, response formatting
crates/forgedb-cli/    the `forgedb` binary
crates/forgedb-loadtest/ end-to-end load generator for a running server
docs/                  architecture, compatibility, API, security, decisions
examples/notes/        a worked example that is also an end-to-end test
spikes/                runnable reproductions behind recorded decisions
scripts/               PostgreSQL fixture capture and a test server
```

Crates are created when they have working functionality, not ahead of need. See
[`docs/ARCHITECTURE.md`](docs/ARCHITECTURE.md) for the full planned layout and
the dependency rules.

## Documentation

| Document | Contents |
|---|---|
| [ARCHITECTURE.md](docs/ARCHITECTURE.md) | Components, dependency direction, request lifecycle, boundaries |
| [DATABASE_DESIGN.md](docs/DATABASE_DESIGN.md) | Engine, pooling, transactions, migrations, type handling |
| [COMPATIBILITY.md](docs/COMPATIBILITY.md) | What is proven to work, and known engine limitations |
| [API_SPEC.md](docs/API_SPEC.md) | Endpoint contracts |
| [AUTH_DESIGN.md](docs/AUTH_DESIGN.md) | Identities, passwords, tokens, sessions, recovery |
| [RLS_DESIGN.md](docs/RLS_DESIGN.md) | The policy grammar, enforcement, and how it fails closed |
| [SECURITY.md](docs/SECURITY.md) | Implemented controls, trade-offs, and what is absent |
| [TESTING_STRATEGY.md](docs/TESTING_STRATEGY.md) | Suites, conventions, commands |
| [MIGRATION_DESIGN.md](docs/MIGRATION_DESIGN.md) | How the PostgreSQL migration works, and how it is proven |
| [CLI.md](docs/CLI.md) | Every command, flag and environment variable |
| [BENCHMARKS.md](docs/BENCHMARKS.md) | One machine's numbers, with the context that makes them mean something |
| [ROADMAP.md](docs/ROADMAP.md) | Milestones and exit criteria |
| [DECISIONS.md](docs/DECISIONS.md) | Decision records, including the driver choice |

## License

Apache-2.0. See [LICENSE](LICENSE).
