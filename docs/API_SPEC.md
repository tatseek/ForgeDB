# API specification

> Only endpoints listed under **Implemented** exist. Everything else is a
> placeholder for a later milestone and must not be treated as a contract.

## Conventions

- Base URL: `http://{host}:{port}`, loopback by default.
- Bodies are JSON; responses carry `content-type: application/json`.
- Requests larger than `server.max_body_bytes` (default 1 MiB) are rejected with
  `413 Payload Too Large` before routing or parsing.

### Error format — not yet specified

The JSON error body shape is a public contract and will be defined here *before*
the first route that can return a structured error. PostgREST's
`{code, message, details, hint}` shape is the reference under consideration.
Today's 404 and 413 responses carry no specified body.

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
  "uptime_seconds": 42
}
```

| Field | Type | Notes |
|---|---|---|
| `status` | string | Always `"ok"`; a process that cannot answer does not reply |
| `version` | string | Crate version of the running binary |
| `uptime_seconds` | integer | Seconds since process start |

**Status codes**

| Code | When |
|---|---|
| 200 | Process is serving |
| 404 | Any method other than GET on this path |
| 413 | Request body exceeds `server.max_body_bytes` |

**Example**

```console
$ curl -s http://127.0.0.1:8080/health
{"status":"ok","version":"0.0.1","uptime_seconds":3}
```

---

## Planned — no contract yet

### Data API

`GET`, `POST`, `PATCH`, `DELETE` on `/rest/v1/{table}`.

Each will document: allowed methods, required headers, query grammar, request
body, response body, status codes, error format, behaviour for zero/one/many
affected rows, and returning-representation behaviour — per the project
specification. None of this is designed yet; it is Chunk C.

### Auth API

`POST /auth/v1/signup`, `POST /auth/v1/token`, `POST /auth/v1/logout`,
`GET /auth/v1/user`, `POST /auth/v1/recover`. Chunk D.
