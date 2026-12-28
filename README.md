# ForgeDB

[![CI](https://github.com/tatseek/ForgeDB/actions/workflows/ci.yml/badge.svg)](https://github.com/tatseek/ForgeDB/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue.svg)](LICENSE)
[![Rust](https://img.shields.io/badge/rust-1.101%2B-orange.svg)](https://www.rust-lang.org)

A lightweight, self-hostable backend in Rust: a deliberately small subset of
Supabase-like capabilities over an embedded SQLite database, with a documented
and validated path to PostgreSQL.

> **Experimental — pre-release.** Today ForgeDB starts a configurable HTTP
> server with a health endpoint. There is no data API, no authentication, no
> row-level security and no migration tooling yet. See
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
| [COMPATIBILITY.md](docs/COMPATIBILITY.md) | What is proven to work, and known engine limitations |
| [API_SPEC.md](docs/API_SPEC.md) | Endpoint contracts |
| [SECURITY.md](docs/SECURITY.md) | Implemented controls and what is not yet implemented |
| [TESTING_STRATEGY.md](docs/TESTING_STRATEGY.md) | Suites, conventions, commands |
| [ROADMAP.md](docs/ROADMAP.md) | Milestones and exit criteria |
| [DECISIONS.md](docs/DECISIONS.md) | Decision records, including the driver choice |

## License

Apache-2.0. See [LICENSE](LICENSE).
