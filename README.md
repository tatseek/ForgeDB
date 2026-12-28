# ForgeDB

[![CI](https://github.com/tatseek/ForgeDB/actions/workflows/ci.yml/badge.svg)](https://github.com/tatseek/ForgeDB/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.101%2B-orange.svg)](https://www.rust-lang.org)

A lightweight, self-hostable backend in Rust: a deliberately small subset of
Supabase-like capabilities over an embedded SQLite database, with a documented
and validated path to PostgreSQL.

> **Experimental — pre-release.** Today ForgeDB runs a persistent embedded
> SQLite database with schema migrations and a two-operation data API: read a
> table, insert a row.
>
> **There is no authentication and no row-level security.** Any caller that can
> reach the port can read and write any table. ForgeDB binds loopback by default
> for this reason; do not expose it. See
> [`docs/ROADMAP.md`](docs/ROADMAP.md) for what is being built and
> [`docs/COMPATIBILITY.md`](docs/COMPATIBILITY.md) for what is actually proven
> to work.
>
> ForgeDB is **not** a drop-in replacement for Supabase, PostgREST, GoTrue or
> PostgreSQL, and will not be described as one without conformance evidence.

## Requirements

- Rust stable 1.101 or newer
- A C toolchain (needed from Chunk B onward: SQLite is compiled from source)

## Build and run

```bash
git clone https://github.com/tatseek/ForgeDB.git
cd ForgeDB
cargo build --workspace
cargo run -p forgedb-cli -- start
```

```console
$ cargo run -p forgedb-cli -- start --port 8137
ForgeDB listening on http://127.0.0.1:8137  (health: http://127.0.0.1:8137/health)

$ curl -s http://127.0.0.1:8137/health
{"status":"ok","version":"0.0.1","uptime_seconds":3}
```

`Ctrl-C` shuts down gracefully, draining in-flight requests.

## A first table

Create a migration, then start the server — pending migrations are applied at
startup.

```bash
mkdir -p migrations
cat > migrations/0001_create_notes.sql <<'SQL'
CREATE TABLE notes (
    id         INTEGER PRIMARY KEY,
    title      TEXT NOT NULL UNIQUE,
    body       TEXT,
    created_at TEXT NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%SZ','now'))
);
SQL

cargo run -p forgedb-cli -- start
```

```console
$ curl -s -X POST http://127.0.0.1:8080/rest/v1/notes \
    -H 'Content-Type: application/json' \
    -d '{"title":"first","body":"hello"}'

$ curl -s http://127.0.0.1:8080/rest/v1/notes
[{"id":1,"title":"first","body":"hello","created_at":"2026-12-28T17:24:09Z"}]
```

The row is in `forgedb.db` and survives a restart.

Migrations are forward-only and checksummed: editing one that has already been
applied fails startup rather than leaving the schema and the files disagreeing.

### What the data API does not do yet

No filters, no `select=`, no ordering, no pagination, no `PATCH` or `DELETE`, no
bulk insert. Reads are capped at 1000 rows. These are absent rather than
half-working: an unsupported request shape returns an actionable error instead of
being guessed at. See [`docs/API_SPEC.md`](docs/API_SPEC.md).

## Configuration

Optional `forgedb.toml` in the working directory; see the commented example at
the repository root. Precedence is defaults < file < environment.

| Key | Environment variable | Default |
|---|---|---|
| `server.host` | `FORGEDB_SERVER_HOST` | `127.0.0.1` |
| `server.port` | `FORGEDB_SERVER_PORT` | `8080` |
| `server.max_body_bytes` | `FORGEDB_SERVER_MAX_BODY_BYTES` | `1048576` |
| `server.shutdown_grace_seconds` | `FORGEDB_SERVER_SHUTDOWN_GRACE_SECONDS` | `10` |
| `database.path` | `FORGEDB_DATABASE_PATH` | `forgedb.db` |
| `database.migrations_path` | `FORGEDB_DATABASE_MIGRATIONS_PATH` | `migrations` |
| `database.busy_timeout_ms` | `FORGEDB_DATABASE_BUSY_TIMEOUT_MS` | `5000` |
| `database.max_readers` | `FORGEDB_DATABASE_MAX_READERS` | `4` |
| `log.filter` | `FORGEDB_LOG_FILTER` | `info` |
| `log.json` | `FORGEDB_LOG_JSON` | `false` |

`RUST_LOG` overrides `log.filter`. The config file path itself comes from
`--config` or `FORGEDB_CONFIG`.

Secrets are never read from the config file — only from the environment.

## Tests

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

## Layout

```
crates/forgedb-core/   configuration, errors, telemetry
crates/forgedb-db/     connection pool, transactions, migrations, schema
crates/forgedb-rest/   routes, request parsing, response formatting
crates/forgedb-cli/    the `forgedb` binary
docs/                  architecture, compatibility, API, security, decisions
spikes/                runnable reproductions behind recorded decisions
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
| [SECURITY.md](docs/SECURITY.md) | Implemented controls and what is not yet implemented |
| [TESTING_STRATEGY.md](docs/TESTING_STRATEGY.md) | Suites, conventions, commands |
| [ROADMAP.md](docs/ROADMAP.md) | Milestones and exit criteria |
| [DECISIONS.md](docs/DECISIONS.md) | Decision records, including the driver choice |

## License

Apache-2.0. See [LICENSE](LICENSE).
