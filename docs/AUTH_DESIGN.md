# Authentication design

ForgeDB authenticates with email and password, issues short-lived access tokens,
and keeps sessions alive with rotating refresh tokens. There are no OAuth
providers, no magic links and no mail transport. What is here is meant to be
correct and inspectable rather than complete.

Implementation: `crates/forgedb-auth`. HTTP surface: `crates/forgedb-rest/src/auth.rs`.

---

## The three identities

| Identity | How it is presented | What it means |
| --- | --- | --- |
| Anonymous | no credential | `auth.uid()` is NULL, `auth.role()` is `anon` |
| Authenticated | `Authorization: Bearer <access token>` | `auth.uid()` is the account id, `auth.role()` is `authenticated` |
| Service role | `apikey: <key>` or `Authorization: Bearer <key>` | bypasses policy entirely |

A credential that is **present and wrong** is a 401. It never falls back to
anonymous: an expired token read as "no token" would silently downgrade a
request instead of failing it, and on an unprotected table that downgrade would
succeed.

The service role is a separate opaque key rather than a claim inside a JWT. The
reasoning is in [ADR-0012](DECISIONS.md). Unset means unavailable.

---

## Passwords

Stored as Argon2id PHC strings with a fresh random salt and the `argon2` crate's
default parameters. The PHC string carries the algorithm, version, parameters
and salt, so changing parameters later still verifies old hashes.

The policy is length only: at least `auth.password_min_length` characters
(default 8, and the config refuses anything below 8), at most 1024. Composition
rules are not imposed — NIST SP 800-63B does not require them, and they push
people towards predictable substitutions.

A stored hash that cannot be parsed is a failed verification, not an error: a
corrupted row must not become a way in.

### Timing

Signing in with an unknown address verifies the password against a hash of a
value nobody knows, generated once per process. Without it, response time alone
would enumerate accounts. A malformed address takes the same path.

---

## Access tokens

HS256 JWTs. The algorithm is pinned on both sides: `Validation::algorithms` is
set to exactly `[HS256]`, so a token whose header says `none` or `RS256` is
refused before its signature is examined.

```
{ "sub": "<account id>", "role": "authenticated", "iss": "forgedb",
  "iat": ..., "exp": ..., "jti": "<unique>" }
```

- `role` is verified to be exactly `authenticated`. A correctly-signed token
  claiming anything else is refused, so knowledge of the signing key does not
  produce an elevated session.
- `iss` is checked against `auth.issuer`.
- Expiry is checked with **zero leeway**. The library's 60-second default would
  quietly extend every token's life; ForgeDB verifies tokens it issued itself
  and has no clock skew to absorb.

The signing key comes from `FORGEDB_JWT_SECRET` and must be at least 32 bytes.
If it is unset the process signs with an ephemeral random key and logs a warning
— a first run works, but every restart signs everyone out, and a second process
rejects this one's tokens.

An access token cannot be revoked. Its lifetime is its only bound, which is why
the default is an hour.

---

## Refresh tokens and sessions

A refresh token is 256 bits from the OS CSPRNG, hex-encoded. Only its SHA-256 is
stored, so a stolen database does not yield usable tokens. SHA-256 rather than a
password hash because there is nothing to brute-force in a 256-bit random value,
and because a lookup must be a single indexed query.

Each session row carries a **family id**, shared by every token rotated from one
sign-in:

1. Refreshing revokes the presented token and inserts its replacement in the
   same family, in one transaction. A concurrent second use finds it revoked
   rather than rotating it twice.
2. Presenting a **spent** token revokes the entire family. Either the holder or
   a thief has a copy and the server cannot tell which, so both are signed out.
3. `POST /auth/v1/logout` revokes the family.
4. A password reset revokes every session for the account.

Expired rows are deleted by `AuthService::prune`.

---

## Password recovery

ForgeDB has no way to send mail, and it will not log a credential. So:

- `POST /auth/v1/recover` from an anonymous caller always answers `200 {}`,
  whether or not the address is registered.
- The same call carrying the **service-role key** returns the token, for an
  operator's own delivery integration to send.
- `POST /auth/v1/reset` consumes the token, sets the password, and revokes every
  session. The token is single use and expires after an hour.

---

## Rate limiting

A fixed window, in memory, per client address, over the auth routes only
(`auth.rate_limit_per_minute`, default 30; `0` disables it). This is honest
about what ForgeDB is — a single self-hosted process. It is not a defence
against a distributed attack and is not shared between replicas; it is there so
that a password cannot be guessed at machine speed from one address.

The tracked-address map is bounded, so varying the source address cannot make
the server spend unbounded memory.

---

## What is never logged or returned

Passwords, refresh tokens, recovery tokens, signing keys and the service-role
key. `TokenSigner` and `ServiceRoleKey` have hand-written `Debug`
implementations that print no key material, tested by
`secrets.rs::debug_output_never_carries_key_material`. A malformed credential
body is reported without echoing the body, because `details` would otherwise
carry the password straight back into a client's logs.

---

## Known trade-off: signup and account enumeration

`POST /auth/v1/signup` answers `409 user_already_exists` for a registered
address. That does tell an unauthenticated caller whether an address has an
account. The alternative — a silent success — leaves a legitimate new user with
no session and no explanation. ForgeDB accepts the narrower leak, bounds it with
rate limiting, and avoids it everywhere it costs nothing: sign-in and recovery
answer identically either way.
