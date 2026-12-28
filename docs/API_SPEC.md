# API specification

> Only endpoints listed under **Implemented** exist. Everything else is a
> placeholder for a later milestone and must not be treated as a contract.

## Conventions

- Base URL: `http://{host}:{port}`, loopback by default.
- Bodies are JSON; responses carry `content-type: application/json`.
- Requests larger than `server.max_body_bytes` (default 1 MiB) are rejected with
  `413 Payload Too Large` before routing or parsing.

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
| `invalid_body` | 400 | Body is not valid JSON, not an object, empty, or holds an unsupported value |
| `constraint_violation` | 409 | Unique, foreign-key, not-null or check constraint |
| `database_busy` | 503 | Write lock held by another process beyond the busy timeout |
| `internal_error` | 500 | Unexpected failure; the cause is logged, not returned |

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

### `GET /rest/v1/{table}`

Returns every column of up to 1000 rows.

> **No authentication and no row-level security exist yet**, so any caller may
> read any user table. ForgeDB binds loopback by default for this reason.

**Authentication:** none yet. **RLS:** not implemented.

**Query parameters:** none. Filtering, column selection, ordering and pagination
are the query-engine milestone; an unrecognised parameter is ignored today and
will become an error when the grammar exists.

**Response — `200 OK`:** a JSON array of objects, one per row. An empty table
returns `[]`, not `404`.

```console
$ curl -s http://127.0.0.1:8080/rest/v1/notes
[{"id":1,"title":"first","body":"hello","created_at":"2026-12-28T17:24:09Z"}]
```

Values map by storage class: NULL to `null`, INTEGER to a number, REAL to a
number, TEXT to a string. A BLOB renders as `{"encoding":"hex","data":"..."}`
rather than a bare string, so an encoded blob cannot be mistaken for text that
happened to look encoded.

| Code | When |
|---|---|
| 200 | Rows returned, possibly none |
| 404 | `undefined_table` — unknown, internal (`_forgedb_*`), or engine (`sqlite_*`) |

**The 1000-row cap is a cap, not a page size.** With no `limit`/`offset` there is
no way to reach past it; real pagination arrives with the query engine.

---

### `POST /rest/v1/{table}`

Inserts one row from a flat JSON object.

> Same caveat: no authentication, no row-level security.

**Request body:** a JSON object of column names to scalar values. Columns are
validated against the live schema. Omitted columns take their database default.

```console
$ curl -s -X POST http://127.0.0.1:8080/rest/v1/notes \
    -H 'Content-Type: application/json' \
    -d '{"title":"first","body":"hello"}'
```

Accepted value types: string, number, boolean (stored as 0/1), and null. Nested
objects and arrays are **rejected**, not stringified — accepting them would imply
JSON column support that does not exist, and a client could not tell the
difference. Numbers above `i64::MAX` are rejected rather than stored as a lossy
float.

**Response — `201 Created`:** empty body. `Prefer: return=representation` is not
implemented; the header is currently ignored.

| Code | When |
|---|---|
| 201 | Row inserted |
| 400 | `invalid_body` — malformed JSON, not an object, no fields, or an unsupported value |
| 400 | `undefined_column` — a field is not a column of the table |
| 404 | `undefined_table` |
| 409 | `constraint_violation` |
| 413 | Body exceeds `server.max_body_bytes` |
| 503 | `database_busy` |

Bulk insert is not supported: a JSON array returns 400 rather than inserting its
first element.

---

## Planned — no contract yet

### Data API

`PATCH` and `DELETE` on `/rest/v1/{table}`; the filter grammar (`eq`, `neq`,
`gt`, `gte`, `lt`, `lte`, `like`, `ilike`, `in`, `is`), `select=`, `order=`,
`limit=`, `offset=`, and `Prefer: return=representation`. Chunk C.

### Auth API

`POST /auth/v1/signup`, `POST /auth/v1/token`, `POST /auth/v1/logout`,
`GET /auth/v1/user`, `POST /auth/v1/recover`. Chunk D.
