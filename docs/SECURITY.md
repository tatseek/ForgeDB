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

## Secret handling

Signing keys and database credentials are read from the environment only. The
TOML schema has no field for them, and `deny_unknown_fields` means adding one by
hand is a load error rather than a silent success. No code path formats a secret
into a log line, an error message or a startup banner.

Connection strings will never be printed, including on failure.

## Not implemented

Authentication, row-level security, rate limiting, identifier validation and
parameterized query construction do not exist yet. Nothing in this repository
should be read as providing them.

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
