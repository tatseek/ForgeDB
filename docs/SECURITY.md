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
| Passwords hashed with Argon2id and a random salt | `forgedb-auth::password` | `secrets.rs::a_hash_is_salted_and_verifies_only_the_right_password` |
| A corrupt stored hash verifies nothing | `password::verify` | `secrets.rs::a_corrupt_stored_hash_verifies_nothing` |
| Unknown address costs the same time as a wrong password | `password::verify_absent` | `auth.rs::a_wrong_password_and_an_unknown_address_answer_identically` |
| JWT algorithm pinned to HS256 on both sides | `TokenSigner::verify` | `secrets.rs::an_unsigned_token_is_refused` |
| `role` claim verified; a forged elevated claim is refused | `TokenSigner::verify` | `secrets.rs::a_token_claiming_a_role_it_was_not_issued_is_refused` |
| Token expiry checked with zero leeway | `TokenSigner::verify` | `secrets.rs::an_expired_token_is_refused` |
| A present-but-invalid credential is 401, never anonymous | `identity::resolve` | `rls.rs::an_expired_or_tampered_token_is_refused_rather_than_downgraded` |
| Service role is a separate key, compared in constant time | `ServiceRoleKey::matches` | `secrets.rs::the_service_role_key_matches_only_itself` |
| Unset service-role key disables the bypass entirely | `ServiceRoleKey::from_env` | `secrets.rs::an_unset_service_role_key_refuses_everything` |
| Refresh tokens stored hashed, rotated on use | `forgedb-auth::service` | `auth.rs::refreshing_rotates_the_token_and_replay_revokes_the_family` |
| Replayed refresh token revokes the whole session family | `AuthService::refresh` | same |
| Password reset revokes every existing session | `AuthService::reset_password` | `auth.rs::a_password_reset_revokes_existing_sessions` |
| Recovery answers identically for known and unknown addresses | `auth::recover` | `auth.rs::recovery_answers_the_same_for_known_and_unknown_addresses` |
| Policy enforcement cannot be omitted from a route | `&Access` in every `build_*` | compile-time; [ADR-0011](DECISIONS.md) |
| Policy values bound, never spliced into SQL | `forgedb-sql::build` | `policy.rs::a_policy_compiles_to_a_bound_comparison_not_text` |
| A malformed policy denies rather than being ignored | `PolicySet::compile` | `policy.rs::a_malformed_policy_denies_rather_than_being_ignored` |
| RLS enabled with no policy locks the table | `PolicySet::compile` | `rls.rs::enabling_rls_without_a_policy_locks_the_table` |
| `WITH CHECK` evaluated on the stored row, rolled back on failure | `data::run_checked` | `rls.rs::an_insert_cannot_write_a_row_the_caller_could_not_read` |
| Denials are uniform and describe no policy | `ApiError::access_denied` | `rls.rs::an_anonymous_caller_sees_nothing_and_is_told_nothing` |
| Auth routes rate-limited per client address | `ratelimit::RateLimiter` | `auth.rs::auth_routes_are_rate_limited` |
| Key material absent from `Debug` output | `TokenSigner`, `ServiceRoleKey` | `secrets.rs::debug_output_never_carries_key_material` |
| Auth tables unreachable through the data API | `_forgedb_` filter | `auth.rs::the_auth_tables_are_not_reachable_through_the_data_api` |
| Migration target URL absent from the report, logs and errors | `forgedb-migrate::target` | `postgres.rs::the_report_never_carries_the_connection_string` |
| Migration binds every transferred value as a parameter | `transfer::insert_chunk` | `postgres.rs::a_representative_database_migrates_and_verifies` |
| Migration introspection binds table names as parameters | `pragma_*` table-valued functions | `postgres.rs::a_representative_database_migrates_and_verifies` (the fixture holds a table named `od"d`) |
| Generated DDL quotes identifiers and doubles embedded quotes | `ddl::quote` | `schema.rs::ddl_quotes_identifiers_and_doubles_embedded_quotes` |
| A failed migration leaves the target empty, not half-written | one transaction; [ADR-0019](DECISIONS.md) | `postgres.rs::a_failure_leaves_the_target_untouched` |
| A migration into a non-empty target is refused | `run::migrate` | `postgres.rs::a_target_that_already_holds_the_table_is_refused` |

## Secret handling

Signing keys and database credentials are read from the environment only. The
TOML schema has no field for them, and `deny_unknown_fields` means adding one by
hand is a load error rather than a silent success. No code path formats a secret
into a log line, an error message or a startup banner.

Connection strings are never printed, including on failure. The PostgreSQL
migration target is passed straight to the driver; `Target`'s hand-written
`Debug` prints only the server version, and the URL appears in no log line, no
error and no field of the report. A test asserts the report — the artefact most likely to
be pasted into an issue — contains neither the host nor the password.

Three environment variables carry secrets. None has a TOML equivalent.

| Variable | Effect if unset |
| --- | --- |
| `FORGEDB_JWT_SECRET` | an ephemeral random key is used, with a loud warning; every restart signs everyone out |
| `FORGEDB_SERVICE_ROLE_KEY` | the service role is unavailable and every presented key is refused |
| `FORGEDB_POSTGRES_URL` | `forgedb migrate postgres` requires `--url` instead |

`--url` exists because a flag is sometimes the only option, but the help text
says to prefer the variable: an argument is visible in the process list to every
other user on the machine. Shell history keeps it too.

`TokenSigner` and `ServiceRoleKey` have hand-written `Debug` implementations that
print no key material, and a test asserts it.

## Deliberate trade-offs

**Signup discloses whether an address is registered.** `POST /auth/v1/signup`
answers 409 for an existing account. A silent success would leave a legitimate
new user with no session and no explanation. The leak is bounded by rate
limiting, and avoided everywhere it costs nothing: sign-in and recovery answer
identically either way. See `AUTH_DESIGN.md`.

**The rate limiter is per-process and in memory.** It stops machine-speed
guessing from one address. It is not a defence against a distributed attack and
is not shared between replicas.

**An access token cannot be revoked.** Its one-hour default lifetime is its only
bound. Revocation applies to refresh tokens and sessions.

## Not implemented — read this before exposing ForgeDB

ForgeDB still binds loopback by default and must not be placed on a network it
does not trust. It has not been audited.

Absent, and relevant to anyone considering otherwise:

- No TLS. Put a reverse proxy in front of it, or do not expose it.
- No OAuth providers, magic links, MFA or email delivery.
- No restrictive policies, and no `FORCE ROW LEVEL SECURITY` equivalent
  (`RLS_DESIGN.md` lists the full set of omissions).
- No audit log of who read or changed what.
- No rate limiting on the data API.
- No TLS to the migration target. `tokio-postgres` is used with `NoTls`, so
  migrate over a trusted network or a local socket, not the open internet.
- The migration moves data, not access control. ForgeDB's accounts, sessions
  and RLS policies stay behind, and PostgreSQL's own row-level security is not
  configured for you: a migrated database is **unprotected** until you write
  its policies in PostgreSQL's terms.

These rules apply to everything already built and are non-negotiable:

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
