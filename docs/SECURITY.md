# Security

> ForgeDB is experimental and has not been audited. Do not place it on an
> untrusted network or use it for production data.

## Implemented controls

| Control | Where | Evidence |
|---|---|---|
| Binds loopback by default | `ServerConfig::default` | `config::tests::defaults_bind_loopback_only` |
| Request bodies bounded before parsing | `server::router` | `tests/health.rs::oversized_body_is_rejected` |
| `unsafe` code forbidden workspace-wide | `[workspace.lints.rust]` | build fails otherwise |
| `unwrap`/`expect`/`panic` denied in library code | `[workspace.lints.clippy]` + CI `-D warnings` | CI |
| Config errors name keys, never values | `Error::ConfigValue` | `config::tests::config_value_error_does_not_leak_the_value` |
| Secrets not representable in the config file | `config` schema (`deny_unknown_fields`) | `config::tests::rejects_unknown_toml_keys` |
| Unknown config keys rejected rather than ignored | `#[serde(deny_unknown_fields)]` | same |
| Identifiers validated against the live schema before reaching SQL | `forgedb-db::schema` | `data.rs::injection_through_the_table_name_is_rejected` |
| Identifiers quoted with embedded quotes doubled | `Table::quoted_name` | `schema.rs::tests::quoting_doubles_embedded_quotes` |
| All user values bound as SQL parameters | `forgedb-db::database` | `data.rs::injection_through_a_value_is_stored_as_data` |
| ForgeDB's own tables unreachable via the data API | `_forgedb_` filter in `Schema::read` | `data.rs::internal_tables_are_not_reachable` |
| SQLite's catalogue unreachable via the data API | `sqlite_%` filter in `Schema::read` | `data.rs::sqlite_internal_tables_are_not_reachable` |
| Driver messages not echoed to clients | `ApiError::from(DbError)` | `data.rs::constraint_violation_is_409_without_leaking_driver_text` |
| Database path not disclosed by health | `health::health` | `health.rs::health_does_not_disclose_the_database_path` |
| Reads bounded so one request cannot exhaust memory | `data::READ_LIMIT` | — hard cap of 1000 rows |
| Applied migrations are immutable | checksum in `_forgedb_migrations` | `migrations.rs::editing_an_applied_migration_is_rejected` |
| Query values bound, never formatted into SQL | `forgedb-sql::build` | `grammar.rs::generated_sql_binds_every_value` |
| Filter operands validated against column types | `forgedb-sql::types` | `grammar.rs::filter_operands_are_validated_against_the_column_type` |
| `LIKE` patterns escape literal wildcards | `forgedb-sql::parse` | `grammar.rs::like_patterns_translate_wildcards_and_escape_literals` |
| Unfiltered `PATCH`/`DELETE` refused | `forgedb-sql::build` | `query.rs::unfiltered_mutations_are_refused` |
| Result sets bounded at 1000 rows | `data::MAX_LIMIT` | `grammar.rs::generated_sql_binds_every_value` |

## Secret handling

Signing keys and database credentials are read from the environment only. The
TOML schema has no field for them, and `deny_unknown_fields` means adding one by
hand is a load error rather than a silent success. No code path formats a secret
into a log line, an error message or a startup banner.

Connection strings will never be printed, including on failure.

## Not implemented — read this before exposing ForgeDB

**There is no authentication and no row-level security.** Any caller that can
reach the port can read and write every user table through `/rest/v1/{table}`.
ForgeDB binds loopback by default and must not be placed on a network it does
not trust.

Rate limiting is also absent.

When they land, these rules apply and are non-negotiable:

- All user-controlled values bind as SQL parameters. Identifiers, which cannot
  be bound, validate against schema metadata instead.
- Authorization is server-side and fails closed.
- Passwords hash with Argon2id; refresh tokens are stored hashed.
- Accepted JWT algorithms are pinned; the token header never selects the
  algorithm.
- Recovery responses do not reveal whether an account exists.
- Secrets never reach logs.

## Reporting

This is a pre-release experiment with no disclosure process yet. Open an issue
for anything found in the implemented scope.
