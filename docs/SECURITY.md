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
| A caller's `or` group is bracketed before a policy is ANDed on | `build::render_condition` | `rls.rs::an_or_group_cannot_widen_a_policy` |
| A negated filter cannot reach rows a policy forbids | `build::render_condition` | `rls.rs::a_negated_filter_cannot_widen_a_policy` |
| Filter nesting capped so the parser cannot be driven to recurse | `parse::MAX_DEPTH` | `query.rs::a_group_nested_past_the_cap_is_refused` |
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
| No credential reaches the log in a full account lifecycle | every `tracing` call site | `logging.rs::no_credential_reaches_the_log_during_a_full_account_lifecycle` |
| No filter value is ever written into SQL as text | `forgedb-sql::build` | `properties.rs::a_filter_value_is_always_bound_and_never_written` (generated input) |
| An unknown identifier is refused in filter, select and order | `forgedb-sql::parse` | `properties.rs::an_unknown_column_never_reaches_sql` (generated input) |
| The row cap cannot be raised from a request | `data::MAX_LIMIT` | `properties.rs::the_row_cap_cannot_be_raised_from_a_request` (generated input) |
| A primary key the engine will not supply is required | `data::require_primary_key` | `hardening.rs::an_insert_without_a_primary_key_is_refused_rather_than_stored_as_null` |
| A schema ForgeDB cannot store faithfully stops the server | `forgedb_sql::check_schema` | `guard.rs` (7 cases) |
| `init` writes no secret to any file | `init::print_secrets` | `cli.rs::init_prints_secrets_it_does_not_store` |
| `status` prints whether a secret is set, never its value | `status::secret_state` | `cli.rs::status_never_prints_a_secret_only_whether_it_is_set` |
| `reset` refuses a file ForgeDB did not create | `reset::identify` | `cli.rs::reset_refuses_a_file_forgedb_did_not_create` |
| `reset` refuses without a terminal unless `--yes` | `reset::confirm` | `cli.rs::reset_refuses_without_a_terminal_and_changes_nothing` |
| An acknowledged write survives a killed process | WAL + per-request commit | `cli.rs::a_killed_server_keeps_every_row_it_acknowledged` |
| TLS is off until a certificate is configured | `forgedb_core::tls::paths` | `tls.rs::tls_is_off_until_a_certificate_is_configured` |
| Half a TLS configuration will not start | `Config::validate`, `Server::bind` | `tls.rs::half_a_configuration_refuses_to_start` |
| A mismatched, missing or malformed pair will not start | `rest::tls::server_config` | `tls.rs` (4 cases) |
| No error ever carries key material | errors name paths only | `tls.rs::an_error_never_carries_the_key_itself` |
| Cleartext is refused on the TLS port | one listener, one protocol | `tls.rs::plain_http_to_a_tls_port_is_refused_rather_than_served` |
| A migration will not fall back to cleartext | `migrate::tls`; no `require` mode | `postgres.rs::tls_to_an_untrusted_server_fails_rather_than_falling_back` |
| CORS sends no header until an origin is configured | `cors::layer` returns `None` | `cors.rs::cors_is_off_until_an_origin_is_configured` |
| An unlisted origin is never granted access | `AllowOrigin::list`, never reflection | `cors.rs::an_origin_that_is_not_listed_gets_no_permission` |
| A listed origin still passes every auth and policy check | CORS is a browser rule, not a gate | `cors.rs::an_allowed_origin_still_has_to_authenticate` |
| `Access-Control-Allow-Credentials` is never sent | never set; [ADR-0026](DECISIONS.md) | `cors.rs::credentials_are_never_allowed` |
| An origin a browser could never send refuses to start | `forgedb_core::cors::parse` | `cors.rs` (12 cases), `cors.rs::binding_refuses_a_policy_that_could_never_match` |

## Transport security

ForgeDB serves plain HTTP until it is given both
`server.tls_certificate_path` and `server.tls_key_path`. Then it serves HTTPS
on the same port, over TLS 1.2 or 1.3 — which is not a setting, because rustls
does not implement the older versions.

What is enforced rather than advised:

- **Both files or neither.** One alone is refused by the config loader and
  again by `Server::bind`. The failure this prevents is the silent one: a
  server that starts, looks configured, and serves cleartext on a port the
  operator believes is encrypted.
- **Everything detectable is detected before the port is bound.** A missing
  file, a file that is not PEM, the two swapped, or a key that does not belong
  to its certificate — all refused at startup rather than at the first
  handshake a client attempts.
- **The key stays in its file.** ForgeDB reads it once and never logs, prints
  or copies it, and no error carries file contents. On Unix a key readable by
  anyone but its owner draws a warning.
- **The cryptography is named, not ambient.** rustls can take its provider from
  a process-global default; ForgeDB passes `aws-lc-rs` explicitly, with
  post-quantum key exchange preferred.
- **No client certificates, no HSTS, and HTTP/2 is not advertised.** The last
  because nothing here tests it, and this project does not claim what it has
  not demonstrated.

The migration has its own transport. `forgedb migrate postgres --tls` encrypts
*and verifies*; `--tls-root-certificate PATH` verifies against a private
authority and implies `--tls`. There is no mode that encrypts without
verifying, because that is the setting that looks secure and defends against
nothing. The report's `Transport:` line states which of the two happened. See
[ADR-0027](DECISIONS.md) and [ADR-0028](DECISIONS.md).

## Cross-origin access

CORS decides what a *browser* lets a script on another origin read. It grants
nothing: authentication, the service-role check and every row-level security
policy run exactly as they would for `curl`. An operator who adds their front
end to `server.cors_allowed_origins` has not given it access to any data.

Four properties, each enforced in code rather than documented as advice:

- **Off until configured.** The default is `[]`, which produces no layer and no
  header — not an empty policy.
- **Never reflected.** An origin is allowed because it is on the list. `*` is
  supported alone, and logs a warning at every startup naming what it permits;
  listing it alongside other origins is a load error.
- **No credentials.** Tokens travel in the `Authorization` and `apikey` headers,
  which a page must add deliberately and can only add if it already holds the
  token. There is no cookie, so there is nothing ambient to allow.
- **A malformed origin stops startup.** A trailing slash, a written-out `:443`,
  a wildcard subdomain, userinfo, a non-HTTP scheme or a repeated entry are each
  refused by name, because every one of them would otherwise be a policy that
  silently matches nothing.

Allowed methods, allowed request headers and the 600-second preflight max-age
follow from what the router serves and what the handlers read, so none of them
is configurable. See [ADR-0026](DECISIONS.md).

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

**`forgedb init` prints secrets to a terminal.** They may reach shell history
or a scrollback buffer. Accepted because the alternative — a secret in
`forgedb.toml` — is a secret in version control ([ADR-0025](DECISIONS.md)).
`--no-secrets` opts out.

**A migration's defaults are validated, its logic is not.** The schema guard
catches column defaults ForgeDB cannot store faithfully
([ADR-0022](DECISIONS.md)). It does not and cannot check that a migration's
policies say what their author meant.

## Not implemented — read this before exposing ForgeDB

ForgeDB still binds loopback by default and must not be placed on a network it
does not trust. It has not been audited.

Absent, and relevant to anyone considering otherwise:

- No certificate reloading and no expiry check. ForgeDB reads the certificate
  once, at startup: a renewal needs a restart, and an expired certificate is
  something a client notices before ForgeDB does.
- No HTTP/2, no client certificates and no HSTS; see *Transport security*.
- No CORS credentials mode and no wildcard subdomains. Cross-origin access is
  available, but only for origins listed verbatim, and never with cookies; see
  *Cross-origin access* above.
- No OAuth providers, magic links, MFA or email delivery.
- No restrictive policies, and no `FORCE ROW LEVEL SECURITY` equivalent
  (`RLS_DESIGN.md` lists the full set of omissions).
- No audit log of who read or changed what.
- No rate limiting on the data API.
- The migration is cleartext unless `--tls` is passed. The default suits a
  loopback socket and nothing on a network.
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

## Defects found by hardening

Chunk F's exit criterion is *no known critical security issue in implemented
scope*. Two defects were found and fixed; both are recorded here because a
security document that lists only successes is not evidence of anything.

**A NULL primary key was accepted on insert** ([ADR-0023](DECISIONS.md)).
SQLite tolerates NULL in a primary key, and ForgeDB passed it through: a
`POST` omitting the key returned 201 and stored a row nothing could address,
that collided with no other, and that made the whole database unmigratable.
Not a privilege escalation — the row was still subject to policy — but a
correctness failure reachable from `forgedb init`'s own template, and one that
broke the project's central promise about PostgreSQL. Now a 400 naming the
column.

**A `DEFAULT CURRENT_TIMESTAMP` column silently broke ordering and range
filters** ([ADR-0022](DECISIONS.md)). SQLite writes `YYYY-MM-DD HH:MM:SS`;
ForgeDB stores `YYYY-MM-DDTHH:MM:SS.ffffff+00:00`. A space sorts before `T`,
so `order=created.asc` returned rows in the wrong order and a `gt` filter
silently excluded matching rows. No error anywhere. The server now refuses to
start on such a schema, naming the column and the replacement.

Both were found by running the scaffolded example rather than by a unit test,
because both lived in the interaction between what `init` generated and what
the data API did with it. Both now have regression tests.

## Reporting

This is a pre-release experiment with no disclosure process yet. Open an issue
for anything found in the implemented scope.
