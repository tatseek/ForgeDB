//! Authentication for ForgeDB: accounts, passwords, access tokens and sessions.
//!
//! # Shape
//!
//! - Passwords are stored as Argon2id PHC strings. The plaintext is never
//!   written anywhere, including logs.
//! - An access token is a short-lived HS256 JWT. The algorithm is pinned on
//!   both sides, so a token declaring `none` or `RS256` is refused before its
//!   signature is examined.
//! - A refresh token is 256 bits of opaque randomness. Only its SHA-256 is
//!   stored, so a stolen database does not yield usable tokens. It is single
//!   use: refreshing rotates it, and presenting a spent one revokes every
//!   session descended from the same sign-in.
//! - The service role is a separate opaque key, not a claim inside a JWT. See
//!   docs/DECISIONS.md ADR-0012.
//!
//! # What is deliberately absent
//!
//! No mail transport, no OAuth providers, no magic links. ForgeDB issues a
//! recovery token and hands it to a service-role caller; delivery belongs to
//! whatever the deployment already uses to send mail.

pub mod error;
pub mod ids;
pub mod password;
pub mod service;
pub mod store;
pub mod token;

pub use error::{AuthError, Result};
pub use service::{AuthService, RecoveryToken, Session};
pub use store::{User, internal_migrations};
pub use token::{Claims, JWT_SECRET_ENV, SERVICE_ROLE_ENV, ServiceRoleKey, TokenSigner};
