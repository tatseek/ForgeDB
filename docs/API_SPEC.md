# API specification

> Only endpoints listed under **Implemented** exist. Everything else is a
> placeholder for a later milestone and must not be treated as a contract.

## Conventions

- Base URL: `http://{host}:{port}`, loopback by default — `https` once
  `server.tls_certificate_path` and `server.tls_key_path` are set. Nothing else
  about the API changes; TLS protects the channel and decides nothing about
  who may read what.
- Bodies are JSON; responses carry `content-type: application/json`.
- Requests larger than `server.max_body_bytes` (default 1 MiB) are rejected with
  `413 Payload Too Large` before routing or parsing.
- **Cross-origin requests** carry CORS headers only when the calling origin is
  listed in `server.cors_allowed_origins`, which is empty by default. A
  preflight (`OPTIONS` with `Access-Control-Request-Method`) is then answered
  with the methods below, the request headers `Authorization`, `apikey`,
  `Content-Type` and `Prefer`, `Access-Control-Expose-Headers: allow`, and a
  600-second `Access-Control-Max-Age`. `Access-Control-Allow-Credentials` is
  never sent: tokens travel in headers, not cookies. CORS changes nothing about
  what is served — every check below still runs ([ADR-0026](DECISIONS.md)).

### Error format

Every error raised by a ForgeDB handler returns this body:

```json
{
  "code": "undefined_table",
  "message": "no table named `notes`",
  "hint": "check the table name, or apply the migration that creates it"
}
```

| Field | Type | Notes |
|---|---|---|
| `code` | string | Stable, machine-readable. Match on this, not on `message`. |
| `message` | string | Human-readable description of what went wrong |
| `details` | string | Optional extra context; omitted when absent |
| `hint` | string | Optional suggested next step; omitted when absent |

Shaped after PostgREST so that client error handling written against PostgREST
keeps working. The *codes* are ForgeDB's own and are not PostgreSQL SQLSTATE
values.

Two guarantees hold for every message: it never contains a value the caller did
not already send, and it never contains a driver message verbatim or a path on
the host. Internal failures are logged and returned as a generic 500.

| `code` | Status | Meaning |
|---|---|---|
| `undefined_table` | 404 | No such table, or the name is internal to ForgeDB |
| `undefined_column` | 400 | The table has no such column |
| `invalid_group` | 400 | An `and=`/`or=` group is malformed, empty, or holds a member that is not a condition |
| `filter_too_deep` | 400 | Groups nested more than 8 levels |
| `invalid_body` | 400 | Body is not valid JSON, not an object, empty, or holds an unsupported value |
| `constraint_violation` | 409 | Unique, foreign-key, not-null or check constraint |
| `database_busy` | 503 | Write lock held by another process beyond the busy timeout |
| `internal_error` | 500 | Unexpected failure; the cause is logged, not returned |
| `invalid_token` | 401 | An access token was presented and rejected — expired, forged, malformed, or not ours. One code for every reason. |
| `not_authenticated` | 401 | The route requires a credential and none was sent |
| `invalid_credentials` | 400 | Wrong password, or no such address. Deliberately not distinguished. |
| `invalid_refresh_token` | 401 | The refresh or recovery token is unknown, expired, or already used |
| `invalid_email` | 400 | The address is not usable |
| `weak_password` | 400 | The password does not meet `auth.password_min_length` |
| `user_already_exists` | 409 | An account already exists for this address |
| `signup_disabled` | 403 | `auth.signup_enabled` is false |
| `unsupported_grant_type` | 400 | `grant_type` is neither `password` nor `refresh_token` |
| `insufficient_privilege` | 403 | Row-level security refuses this operation on this table. Uniform: it never says which policy, or whether one exists. |
| `too_many_requests` | 429 | The auth rate limit for this client address was reached |

Responses produced *before* a handler runs — a 404 from routing, a 413 from the
body-size layer — carry no body.

---

## Implemented

### `GET /health`

Liveness probe. Deliberately exposes no configuration: it is unauthenticated, so
it must not become a reconnaissance surface.

**Authentication:** none. **RLS:** not applicable.

**Response — `200 OK`**

```json
{
  "status": "ok",
  "version": "0.0.1",
  "uptime_seconds": 42,
  "database": "ok"
}
```

| Field | Type | Notes |
|---|---|---|
| `status` | string | `"ok"`, or `"degraded"` when the database is unreachable |
| `version` | string | Crate version of the running binary |
| `uptime_seconds` | integer | Seconds since process start |
| `database` | string | `"ok"` or `"unreachable"`, from a real `SELECT 1` |

The check runs a query rather than inspecting pool bookkeeping: a pool can look
healthy while the file underneath it has gone away.

**Status codes**

| Code | When |
|---|---|
| 200 | Process and database are both serving |
| 503 | The database could not be reached; `status` is `degraded` |
| 404 | Any method other than GET on this path |
| 413 | Request body exceeds `server.max_body_bytes` |

A load balancer can act on the status code alone. The database *path* is never
disclosed, only its reachability.

**Example**

```console
$ curl -s http://127.0.0.1:8080/health
{"status":"ok","version":"0.0.1","uptime_seconds":3,"database":"ok"}
```

---

### Authentication

Shapes follow Supabase's GoTrue closely enough that its client libraries work.
The deviations are listed in `COMPATIBILITY.md`; the design is in
`AUTH_DESIGN.md`.

Every route below is rate-limited per client address
(`auth.rate_limit_per_minute`, default 30), answering 429 when the window is
full.

#### How a caller identifies itself

| Header | Carries |
|---|---|
| `Authorization: Bearer <access token>` | an authenticated user |
| `Authorization: Bearer <service-role key>` | the service role |
| `apikey: <service-role key>` | the service role |

A credential that is present and wrong is **401**, never a fall back to
anonymous. Sending no credential at all is anonymous, which is a valid identity
that policies can admit or refuse.

#### `POST /auth/v1/signup`

Body: `{"email": "...", "password": "..."}` → **200** with a session.

| Code | When |
|---|---|
| 200 | Account created and signed in |
| 400 | `invalid_email`, `weak_password`, `invalid_body` |
| 403 | `signup_disabled` |
| 409 | `user_already_exists` |

#### `POST /auth/v1/token?grant_type=password`

Body: `{"email": "...", "password": "..."}` → **200** with a session.
A wrong password and an unknown address both return 400 `invalid_credentials`,
with identical bodies.

#### `POST /auth/v1/token?grant_type=refresh_token`

Body: `{"refresh_token": "..."}` → **200** with a session.

The presented token is consumed and replaced. Presenting a spent one returns 401
and revokes every session descended from the same sign-in — see
[ADR-0016](DECISIONS.md).

#### The session body

```json
{
  "access_token": "<jwt>",
  "token_type": "bearer",
  "expires_in": 3600,
  "expires_at": 1798761600,
  "refresh_token": "<64 hex characters>",
  "user": { "id": "<uuid>", "email": "ada@example.com", "created_at": "..." }
}
```

#### `POST /auth/v1/logout`

Body: `{"refresh_token": "..."}` → **204**, whether or not the token was known.
Revokes the whole session family.

#### `GET /auth/v1/user`

Requires a user access token. → **200** `{"id", "email", "created_at"}`, or 401.
The service role has no account, so it gets 401 here too.

#### `POST /auth/v1/recover`

Body: `{"email": "..."}` → **200**.

- Anonymous caller: always `{}`, registered or not.
- Service-role caller: `{"recovery": {"token", "expires_at", "user_id"}}` or
  `{"recovery": null}`. ForgeDB has no mail transport and will not log a
  credential, so the token is handed to the operator to deliver.

#### `POST /auth/v1/reset`

Body: `{"token": "<recovery token>", "password": "..."}` → **204**. Single use,
expires after an hour, and revokes every session for the account.

---

### Row-level security

Every data request resolves an access decision before any SQL is built. For a
table **without** RLS enabled nothing changes. For one with it enabled:

| Outcome | Response |
|---|---|
| A policy admits some rows | the policy predicate is ANDed with the caller's filters |
| A policy admits no rows | 403 `insufficient_privilege` |
| No policy covers the command | 403 `insufficient_privilege` |
| A write produces a row the policy refuses | 403, and the write is rolled back |

The 403 is uniform: it names no policy, no column, and does not reveal whether a
policy exists. Policies are declared in migrations; see `RLS_DESIGN.md`.

---

### Query grammar

Applies to `GET`, `PATCH` and `DELETE`. Several parameters combine with
**AND**; `and=`, `or=` and `not.` build anything else.

#### Filters — `?column=operator.value`

| Operator | Example | SQL |
|---|---|---|
| `eq` | `?id=eq.1` | `=` |
| `neq` | `?status=neq.disabled` | `<>` |
| `gt` | `?age=gt.18` | `>` |
| `gte` | `?age=gte.18` | `>=` |
| `lt` | `?age=lt.65` | `<` |
| `lte` | `?age=lte.65` | `<=` |
| `like` | `?name=like.*sam*` | `LIKE` — case-sensitive |
| `ilike` | `?name=ilike.*sam*` | case-insensitive |
| `in` | `?id=in.(a,b,c)` | `IN` |
| `is` | `?deleted_at=is.null` | `IS NULL` |

`*` is the wildcard, as in PostgREST. A literal `%` or `_` in the value is
escaped, so `?name=like.100%25*` searches for a percent sign rather than
matching everything.

`is.` accepts `null`, `not.null`, `true`, `false` and nothing else.

Any operator may be prefixed with `not.`: `?quantity=not.gte.10` is
`NOT (quantity >= 10)`. The `not` in `is.not.null` belongs to the operator, so
only a *leading* `not.` negates — `?note=not.is.null` and `?note=is.not.null`
mean the same thing by different routes.

`in.(...)` elements may be double-quoted to carry a comma: `in.("a,b",c)`. An
empty list `in.()` is rejected rather than matching nothing.

`neq` does not match rows where the column is NULL — SQL three-valued logic,
same as PostgREST. The same applies to a negated filter: `NOT (col = x)` is
NULL rather than true when `col` is NULL, so a NULL row satisfies neither
`?col=eq.x` nor `?col=not.eq.x`.

#### Boolean composition — `?and=(...)`, `?or=(...)`

A group takes a comma-separated list of conditions in parentheses:

| Parameter | Meaning |
|---|---|
| `?or=(a.eq.1,b.eq.2)` | `a = 1 OR b = 2` |
| `?and=(a.eq.1,b.eq.2)` | `a = 1 AND b = 2` — the same as writing both as plain filters |
| `?not.or=(a.eq.1,b.eq.2)` | `NOT (a = 1 OR b = 2)` |
| `?not.and=(a.eq.1,b.eq.2)` | `NOT (a = 1 AND b = 2)` |

Inside a group a condition is written `column.operator.value` — one string,
because the column is no longer the parameter name. Nested groups drop the `=`:

```
?or=(name.eq.cherry,and(active.is.true,quantity.gte.10))
```

Groups and plain filters combine with AND, so
`?active=is.true&or=(a.eq.1,b.eq.2)` means `active AND (a OR b)`.

**A group is always bracketed in the generated SQL**, so a policy ANDed onto it
constrains the whole group rather than one branch of it. That is the difference
between `or` working and `or` being a row-level-security bypass; see
[ADR-0029](DECISIONS.md).

Groups may nest **8 levels deep**. Past that the request is refused with
`filter_too_deep`, because the parser recurses on text the caller controls.

An empty group — `?or=()` — is refused rather than silently matching nothing.
Commas inside a quoted `in.` list do not split a group:
`?or=(name.in.("a,b",c),id.eq.1)` has two members.

A column whose name begins with `and`, `or` or `not` is still a column: a group
is only recognised when a `(` follows the keyword. A column named exactly
`and`, `or`, `select`, `order`, `limit` or `offset` cannot be filtered on
directly, since the parameter name is taken — reach it inside a group instead,
as `?and=(or.eq.1)`.

**Operands are validated against the column's type.** `?id=eq.not-a-uuid` on a
`UUID` column returns 400 `invalid_value`, rather than a query that silently
matches nothing.

#### Other parameters

| Parameter | Example | Notes |
|---|---|---|
| `select` | `?select=id,name` | Returned in the order requested. `*` means all. Renaming (`alias:col`) and embedding are **not** supported and are rejected. |
| `order` | `?order=created_at.desc` | Comma-separated. `.asc` (default), `.desc`, `.nullsfirst`, `.nullslast`. |
| `limit` | `?limit=20` | Max 1000. |
| `offset` | `?offset=40` | |

A request with no `limit` is still bounded at 1000 rows.

#### The `Prefer` header

| Value | Effect |
|---|---|
| `return=minimal` | Default. `POST` → 201 empty, `PATCH`/`DELETE` → 204 empty. |
| `return=representation` | Affected rows in the body. `POST` → 201, `PATCH`/`DELETE` → 200. |

Rows come back via SQL `RETURNING`, so the mutation and the read of its result
are one statement. Unrecognised preferences are ignored, per RFC 7240.

---

### `GET /rest/v1/{table}`

> **No authentication and no row-level security exist yet**, so any caller may
> read any table. ForgeDB binds loopback by default for this reason.

**Response — `200 OK`:** a JSON array of objects. An empty table returns `[]`.

```console
$ curl -s 'http://127.0.0.1:8080/rest/v1/people?select=name,active&order=name.desc'
[{"name":"Grace","active":false},{"name":"Ada","active":true}]
```

| Code | When |
|---|---|
| 200 | Rows returned, possibly none |
| 400 | Grammar or operand error |
| 404 | `undefined_table` |
| 501 | `unsupported_type` — a projected column declares a type ForgeDB cannot map |

---

### `POST /rest/v1/{table}`

Inserts one row from a flat JSON object. Omitted columns take their database
default.

```console
$ curl -s -X POST http://127.0.0.1:8080/rest/v1/people \
    -H 'Content-Type: application/json' \
    -H 'Prefer: return=representation' \
    -d '{"id":"550E8400-E29B-41D4-A716-446655440000","name":"Ada"}'
[{"id":"550e8400-e29b-41d4-a716-446655440000","name":"Ada","active":true}]
```

Values are validated against each column's declared type — see the type table
below. Bulk insert is not supported: a JSON array returns 400 rather than
inserting its first element.

| Code | When |
|---|---|
| 201 | Row inserted |
| 400 | `invalid_body`, `undefined_column`, `invalid_value` |
| 404 | `undefined_table` |
| 409 | `constraint_violation` |
| 413 | Body exceeds `server.max_body_bytes` |
| 501 | `unsupported_type` |

---

### `PATCH /rest/v1/{table}`

Updates matching rows. Body is a JSON object of columns to set.

```console
$ curl -s -X PATCH 'http://127.0.0.1:8080/rest/v1/people?name=eq.Grace' \
    -H 'Content-Type: application/json' -d '{"active":true}'
```

> **At least one filter is required.** An unfiltered `PATCH` returns 400
> `unfiltered_mutation` and changes nothing. This is a deliberate deviation from
> PostgREST, which updates every row; see [ADR-0009](DECISIONS.md).

| Code | When |
|---|---|
| 204 | Applied, `return=minimal` |
| 200 | Applied, `return=representation` |
| 400 | `unfiltered_mutation`, grammar, body or value errors |
| 404 | `undefined_table` |
| 409 | `constraint_violation` |

Matching no rows is **not** an error, as in PostgREST.

---

### `DELETE /rest/v1/{table}`

Deletes matching rows. Same filter requirement as `PATCH`.

| Code | When |
|---|---|
| 204 | Applied, `return=minimal` |
| 200 | Applied, `return=representation` |
| 400 | `unfiltered_mutation` or grammar errors |
| 404 | `undefined_table` |

---

### Other methods

Any other method on a table route returns `405` with an `Allow` header.

---

## Type mapping

A column's **declared** type decides how values are validated and rendered.
SQLite enforces nothing, so ForgeDB does.

| Declared type | JSON in | JSON out |
|---|---|---|
| `TEXT`, `VARCHAR(n)`, `CHAR` | string | string |
| `SMALLINT`, `INT`, `BIGINT`, `SERIAL` | number (whole, 64-bit signed) | number |
| `REAL`, `DOUBLE PRECISION` | number | number |
| `BOOLEAN`, `BOOL` | `true` / `false` | `true` / `false` |
| `UUID` | string, any accepted form | canonical lowercase |
| `JSON`, `JSONB` | any JSON value | the same structure |
| `TIMESTAMP`, `TIMESTAMPTZ` | ISO-8601 string | `2026-12-28T17:24:09+00:00` |
| `DATE` | `YYYY-MM-DD` | `YYYY-MM-DD` |
| `BYTEA`, `BLOB` | `"\xdeadbeef"` | `"\xdeadbeef"` |

`NULL` is accepted and returned for every type.

UUIDs accept hyphenated, unhyphenated, braced and upper-case input and are
stored canonically — the same normalisation PostgreSQL performs. Timestamps
accept an offset and are converted to UTC.

**Unmapped declared types are refused**, not passed through: `NUMERIC`,
`DECIMAL`, `MONEY`, `INET`, arrays and undeclared columns return 501
`unsupported_type` naming the column. `?select=` of only the mappable columns is
the workaround. Rationale: [ADR-0007](DECISIONS.md).

These renderings are verified against a real PostgreSQL instance; see
`docs/COMPATIBILITY.md`.

---

## Planned — no contract yet

Bulk insert, upsert (`Prefer: resolution=merge-duplicates`),
`Prefer: count=exact`, resource embedding, computed columns, and single-object
responses (`Accept: application/vnd.pgrst.object+json`).

On the auth side: OAuth providers, magic links, MFA, email delivery, and user
metadata beyond id, address and creation time.
