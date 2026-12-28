//! The authentication service: everything a route handler needs, and nothing
//! that knows about HTTP.
//!
//! Keeping HTTP out means these rules can be tested directly, and that a second
//! front end — a CLI command, say — cannot reach a weaker version of them.

use forgedb_core::AuthConfig;
use forgedb_db::{Database, Value};
use serde::Serialize;

use crate::error::{AuthError, Result};
use crate::ids;
use crate::password;
use crate::store::{self, Credentials, RECOVERY_TABLE, SESSIONS_TABLE, USERS_TABLE, User};
use crate::token::{ServiceRoleKey, TokenSigner, unix_now};

/// How long a password-recovery token stays usable, in seconds.
const RECOVERY_TTL_SECONDS: u64 = 60 * 60;

/// What a successful sign-in, signup or refresh returns.
#[derive(Debug, Clone, Serialize)]
pub struct Session {
    /// The bearer token to send on data requests.
    pub access_token: String,
    /// Always `bearer`.
    pub token_type: &'static str,
    /// Seconds until the access token expires.
    pub expires_in: u64,
    /// When the access token expires, as Unix seconds.
    pub expires_at: u64,
    /// The token that buys the next access token. Single use.
    pub refresh_token: String,
    /// The account this session belongs to.
    pub user: User,
}

/// A recovery token, returned only to a service-role caller.
#[derive(Debug, Clone, Serialize)]
pub struct RecoveryToken {
    /// The secret to deliver to the account's owner.
    pub token: String,
    /// When it stops working, as Unix seconds.
    pub expires_at: u64,
    /// The account it recovers.
    pub user_id: String,
}

/// Accounts, sessions and tokens.
#[derive(Debug)]
pub struct AuthService {
    database: Database,
    config: AuthConfig,
    signer: TokenSigner,
    service_role: ServiceRoleKey,
}

impl AuthService {
    /// Builds a service over an open database.
    pub fn new(
        database: Database,
        config: AuthConfig,
        signer: TokenSigner,
        service_role: ServiceRoleKey,
    ) -> Self {
        Self {
            database,
            config,
            signer,
            service_role,
        }
    }

    /// The signer, for verifying access tokens on incoming requests.
    pub fn signer(&self) -> &TokenSigner {
        &self.signer
    }

    /// The service-role credential.
    pub fn service_role(&self) -> &ServiceRoleKey {
        &self.service_role
    }

    /// The effective auth configuration.
    pub fn config(&self) -> &AuthConfig {
        &self.config
    }

    /// Creates an account and signs it in.
    pub async fn signup(&self, email: &str, pass: &str) -> Result<Session> {
        if !self.config.signup_enabled {
            return Err(AuthError::SignupDisabled);
        }

        let email = password::normalize_email(email)?;
        password::validate(pass, self.config.password_min_length)?;
        let hash = password::hash(pass)?;

        let id = ids::uuid_v4();
        let inserted = self
            .database
            .execute_returning(
                format!(
                    "INSERT INTO {USERS_TABLE} (id, email, password_hash)
                     VALUES (?1, ?2, ?3)
                     RETURNING id, email, created_at"
                ),
                vec![Value::Text(id), Value::Text(email), Value::Text(hash)],
            )
            .await;

        let rows = match inserted {
            Ok(rows) => rows,
            // The unique index on `email` is the only constraint on this
            // statement, so a violation means the address is taken.
            Err(error) if error.is_constraint() => return Err(AuthError::UserExists),
            Err(error) => return Err(error.into()),
        };

        let user = store::user_from_row(&rows)
            .ok_or_else(|| AuthError::unavailable("the new account could not be read back"))?;
        tracing::info!(user_id = %user.id, "account created");
        self.open_session(user, ids::uuid_v4()).await
    }

    /// Verifies a password and starts a session.
    pub async fn sign_in(&self, email: &str, pass: &str) -> Result<Session> {
        // A malformed address is answered exactly as a wrong one, so the
        // shape of a request cannot be used to probe for accounts.
        let Ok(email) = password::normalize_email(email) else {
            password::verify_absent(pass);
            return Err(AuthError::InvalidCredentials);
        };

        let Some(found) = self.credentials_for(&email).await? else {
            password::verify_absent(pass);
            return Err(AuthError::InvalidCredentials);
        };

        if !password::verify(pass, &found.password_hash) {
            return Err(AuthError::InvalidCredentials);
        }

        self.open_session(found.user, ids::uuid_v4()).await
    }

    /// Exchanges a refresh token for a new session.
    ///
    /// The presented token is consumed. Presenting it a second time is treated
    /// as theft: the whole chain of sessions descended from one sign-in is
    /// revoked, because either the holder or the attacker has a copy and there
    /// is no way to tell which is which.
    pub async fn refresh(&self, refresh_token: &str) -> Result<Session> {
        let fingerprint = ids::fingerprint(refresh_token);
        let now = unix_now();
        let secret = ids::opaque_secret();
        let next_fingerprint = ids::fingerprint(&secret);
        let next_id = ids::uuid_v4();
        let refresh_expires_at = now.saturating_add(self.config.refresh_token_ttl_seconds);

        enum Outcome {
            Rotated(User),
            Reused { family: String, user_id: String },
            Invalid,
        }

        let outcome = self
            .database
            .transaction(move |transaction| {
                let rows = transaction.query(
                    &format!(
                        "SELECT id, user_id, family_id, expires_at, revoked_at
                         FROM {SESSIONS_TABLE} WHERE token_hash = ?1"
                    ),
                    &[Value::Text(fingerprint)],
                )?;

                let Some(row) = rows.first() else {
                    return Ok(Outcome::Invalid);
                };
                let (Some(session_id), Some(user_id), Some(family), Some(expires_at)) = (
                    store::text(row.at(0)),
                    store::text(row.at(1)),
                    store::text(row.at(2)),
                    store::integer(row.at(3)),
                ) else {
                    return Ok(Outcome::Invalid);
                };

                if store::integer(row.at(4)).is_some() {
                    // Already used or already revoked. Either someone replayed
                    // a stolen token, or the legitimate holder lost the reply
                    // that carried its replacement. Both are handled the same
                    // way, because they are indistinguishable here.
                    return Ok(Outcome::Reused { family, user_id });
                }
                if expires_at <= 0 || (expires_at as u64) <= now {
                    return Ok(Outcome::Invalid);
                }

                // Revoking the old token and minting its replacement happen in
                // one transaction, so a second, concurrent use of the same
                // token finds it revoked rather than rotating it twice.
                transaction.execute(
                    &format!("UPDATE {SESSIONS_TABLE} SET revoked_at = ?1 WHERE id = ?2"),
                    &[Value::Integer(now as i64), Value::Text(session_id)],
                )?;
                transaction.execute(
                    &format!(
                        "INSERT INTO {SESSIONS_TABLE}
                             (id, user_id, family_id, token_hash, issued_at, expires_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
                    ),
                    &[
                        Value::Text(next_id),
                        Value::Text(user_id.clone()),
                        Value::Text(family),
                        Value::Text(next_fingerprint),
                        Value::Integer(now as i64),
                        Value::Integer(refresh_expires_at as i64),
                    ],
                )?;

                let user_rows = transaction.query(
                    &format!("SELECT id, email, created_at FROM {USERS_TABLE} WHERE id = ?1"),
                    &[Value::Text(user_id)],
                )?;
                match store::user_from_row(&user_rows) {
                    Some(user) => Ok(Outcome::Rotated(user)),
                    // The foreign key makes this unreachable, but a rotation
                    // that cannot name its account must not succeed.
                    None => Ok(Outcome::Invalid),
                }
            })
            .await?;

        match outcome {
            Outcome::Invalid => Err(AuthError::InvalidRefreshToken),
            Outcome::Reused { family, user_id } => {
                tracing::warn!(
                    %user_id,
                    "a spent refresh token was presented; revoking the whole session family"
                );
                self.revoke_family(&family).await?;
                Err(AuthError::InvalidRefreshToken)
            }
            Outcome::Rotated(user) => {
                let (access_token, expires_at) = self.signer.issue(&user.id)?;
                Ok(Session {
                    access_token,
                    token_type: "bearer",
                    expires_in: self.signer.ttl_seconds(),
                    expires_at,
                    refresh_token: secret,
                    user,
                })
            }
        }
    }

    /// Ends a session and every session rotated from the same sign-in.
    pub async fn logout(&self, refresh_token: &str) -> Result<()> {
        let fingerprint = ids::fingerprint(refresh_token);
        let rows = self
            .database
            .query(
                format!("SELECT family_id FROM {SESSIONS_TABLE} WHERE token_hash = ?1"),
                vec![Value::Text(fingerprint)],
            )
            .await?;

        // An unknown token logs out nothing and still answers success: whether
        // a token exists is not something an unauthenticated caller may learn.
        if let Some(family) = rows.first().and_then(|row| store::text(row.at(0))) {
            self.revoke_family(&family).await?;
        }
        Ok(())
    }

    /// The account behind a verified access token.
    pub async fn user(&self, user_id: &str) -> Result<User> {
        let rows = self
            .database
            .query(
                format!("SELECT id, email, created_at FROM {USERS_TABLE} WHERE id = ?1"),
                vec![Value::Text(user_id.to_owned())],
            )
            .await?;
        // The token verified, so the account existed when it was issued. If it
        // is gone now the token is stale, which is a token problem.
        store::user_from_row(&rows).ok_or(AuthError::InvalidToken)
    }

    /// Issues a password-recovery token, if the address is registered.
    ///
    /// Returns `None` for an unknown address, and the caller answers
    /// identically either way. ForgeDB delivers nothing itself: it has no mail
    /// transport, and the token is handed only to a service-role caller, which
    /// is what makes "always answer the same" possible without also publishing
    /// a credential.
    pub async fn start_recovery(&self, email: &str) -> Result<Option<RecoveryToken>> {
        let Ok(email) = password::normalize_email(email) else {
            return Ok(None);
        };
        let Some(found) = self.credentials_for(&email).await? else {
            return Ok(None);
        };

        let secret = ids::opaque_secret();
        let now = unix_now();
        let expires_at = now.saturating_add(RECOVERY_TTL_SECONDS);

        self.database
            .execute(
                format!(
                    "INSERT INTO {RECOVERY_TABLE} (id, user_id, token_hash, issued_at, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5)"
                ),
                vec![
                    Value::Text(ids::uuid_v4()),
                    Value::Text(found.user.id.clone()),
                    Value::Text(ids::fingerprint(&secret)),
                    Value::Integer(now as i64),
                    Value::Integer(expires_at as i64),
                ],
            )
            .await?;

        tracing::info!(user_id = %found.user.id, "issued a password-recovery token");
        Ok(Some(RecoveryToken {
            token: secret,
            expires_at,
            user_id: found.user.id,
        }))
    }

    /// Consumes a recovery token and sets a new password.
    ///
    /// Every existing session is revoked: if the account was taken over, a
    /// password change has to end the attacker's sessions too.
    pub async fn reset_password(&self, recovery_token: &str, new_password: &str) -> Result<()> {
        password::validate(new_password, self.config.password_min_length)?;
        let hash = password::hash(new_password)?;
        let fingerprint = ids::fingerprint(recovery_token);
        let now = unix_now();

        let user_id = self
            .database
            .transaction(move |transaction| {
                let rows = transaction.query(
                    &format!(
                        "SELECT user_id, expires_at, used_at FROM {RECOVERY_TABLE}
                         WHERE token_hash = ?1"
                    ),
                    &[Value::Text(fingerprint.clone())],
                )?;

                let Some(row) = rows.first() else {
                    return Ok(None);
                };
                let (Some(user_id), Some(expires_at)) =
                    (store::text(row.at(0)), store::integer(row.at(1)))
                else {
                    return Ok(None);
                };
                if store::integer(row.at(2)).is_some() || (expires_at as u64) <= now {
                    return Ok(None);
                }

                transaction.execute(
                    &format!("UPDATE {RECOVERY_TABLE} SET used_at = ?1 WHERE token_hash = ?2"),
                    &[Value::Integer(now as i64), Value::Text(fingerprint)],
                )?;
                transaction.execute(
                    &format!(
                        "UPDATE {USERS_TABLE}
                         SET password_hash = ?1,
                             updated_at = strftime('%Y-%m-%dT%H:%M:%fZ','now')
                         WHERE id = ?2"
                    ),
                    &[Value::Text(hash), Value::Text(user_id.clone())],
                )?;
                transaction.execute(
                    &format!(
                        "UPDATE {SESSIONS_TABLE} SET revoked_at = ?1
                         WHERE user_id = ?2 AND revoked_at IS NULL"
                    ),
                    &[Value::Integer(now as i64), Value::Text(user_id.clone())],
                )?;
                Ok(Some(user_id))
            })
            .await?;

        match user_id {
            Some(user_id) => {
                tracing::info!(%user_id, "password reset; all sessions revoked");
                Ok(())
            }
            None => Err(AuthError::InvalidRefreshToken),
        }
    }

    /// Deletes expired and long-revoked session and recovery rows.
    ///
    /// Nothing depends on them after expiry, and keeping them would let the
    /// tables grow without bound.
    pub async fn prune(&self) -> Result<u64> {
        let now = unix_now() as i64;
        let sessions = self
            .database
            .execute(
                format!("DELETE FROM {SESSIONS_TABLE} WHERE expires_at <= ?1"),
                vec![Value::Integer(now)],
            )
            .await?;
        let recoveries = self
            .database
            .execute(
                format!("DELETE FROM {RECOVERY_TABLE} WHERE expires_at <= ?1"),
                vec![Value::Integer(now)],
            )
            .await?;
        Ok(sessions + recoveries)
    }

    /// Looks up an account by normalised address.
    async fn credentials_for(&self, email: &str) -> Result<Option<Credentials>> {
        let rows = self
            .database
            .query(
                format!(
                    "SELECT id, email, created_at, password_hash FROM {USERS_TABLE}
                     WHERE email = ?1"
                ),
                vec![Value::Text(email.to_owned())],
            )
            .await?;

        let Some(row) = rows.first() else {
            return Ok(None);
        };
        let (Some(id), Some(email), Some(created_at), Some(password_hash)) = (
            store::text(row.at(0)),
            store::text(row.at(1)),
            store::text(row.at(2)),
            store::text(row.at(3)),
        ) else {
            return Ok(None);
        };
        Ok(Some(Credentials {
            user: User {
                id,
                email,
                created_at,
            },
            password_hash,
        }))
    }

    /// Issues an access token and a fresh refresh token in `family`.
    async fn open_session(&self, user: User, family: String) -> Result<Session> {
        let secret = ids::opaque_secret();
        let now = unix_now();
        let refresh_expires_at = now.saturating_add(self.config.refresh_token_ttl_seconds);

        self.database
            .execute(
                format!(
                    "INSERT INTO {SESSIONS_TABLE}
                         (id, user_id, family_id, token_hash, issued_at, expires_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)"
                ),
                vec![
                    Value::Text(ids::uuid_v4()),
                    Value::Text(user.id.clone()),
                    Value::Text(family),
                    Value::Text(ids::fingerprint(&secret)),
                    Value::Integer(now as i64),
                    Value::Integer(refresh_expires_at as i64),
                ],
            )
            .await?;

        let (access_token, expires_at) = self.signer.issue(&user.id)?;
        Ok(Session {
            access_token,
            token_type: "bearer",
            expires_in: self.signer.ttl_seconds(),
            expires_at,
            refresh_token: secret,
            user,
        })
    }

    /// Revokes every live session descended from one sign-in.
    async fn revoke_family(&self, family: &str) -> Result<()> {
        self.database
            .execute(
                format!(
                    "UPDATE {SESSIONS_TABLE} SET revoked_at = ?1
                     WHERE family_id = ?2 AND revoked_at IS NULL"
                ),
                vec![
                    Value::Integer(unix_now() as i64),
                    Value::Text(family.to_owned()),
                ],
            )
            .await?;
        Ok(())
    }
}
