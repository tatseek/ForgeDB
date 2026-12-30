# Notes — a worked example

A shared notes service: several people, each seeing only their own rows,
enforced by the database rather than by the client.

It exists to be *run*, not read. `walkthrough.sh` starts a real server, makes
real requests, and prints each one with its answer — including the requests
that are supposed to be refused, which are the interesting half.

```bash
cargo build --release          # from the repository root
./examples/notes/walkthrough.sh
```

The script exits non-zero if any step behaves differently from the comment
above it, so it is an end-to-end test as well as a demonstration. CI runs it.

## What is here

| File | |
|---|---|
| `forgedb.toml` | Only the keys that differ from the defaults |
| `migrations/0001_notes.sql` | The table, its indexes, and the policy that makes it multi-user |
| `walkthrough.sh` | Fifteen steps against a live server |

## The part worth copying

Three statements turn a table anyone can read into one that enforces
ownership:

```sql
INSERT INTO _forgedb_rls (table_name) VALUES ('notes');

INSERT INTO _forgedb_policies
    (table_name, name, command, using_expression, check_expression)
VALUES
    ('notes', 'owner_only', 'all', 'owner = auth.uid()', 'owner = auth.uid()');
```

`using_expression` decides which existing rows a caller may see or target.
`check_expression` decides which rows a write may leave behind. Both are
needed: without the first, anyone reads anything; without the second, `owner`
is just a column a client can set to whatever it likes.

Policies live in ordinary tables written by ordinary migrations, so they are
versioned and reviewed alongside the schema they protect.

## What the walkthrough shows

1. Health, the one endpoint needing no credentials
2. Two people signing up
3. Writing a note
4. **Refused:** writing a note owned by someone else
5. The second person writing their own
6. The same request returning different rows to each of them
7. **Refused:** an anonymous caller reading the table
8. Filtering and ordering with the PostgREST-shaped grammar
9. `or=` composing a union, and failing to reach another account's row
10. **Refused:** a filter operand of the wrong type
11. Updating, and an update of someone else's row quietly matching nothing
12. **Refused:** a `DELETE` with no filter
13. Refreshing a session
14. **Refused:** replaying the spent refresh token
15. The service role bypassing policy
16. A browser on another origin: allowed, refused, and granted nothing by it
17. `forgedb status` and `forgedb inspect`

## Then try

```bash
cd examples/notes

forgedb inspect --counts            # the schema as the data API sees it
forgedb migrate postgres --dry-run  # the PostgreSQL schema this becomes
forgedb reset                       # throw it away and rebuild from migrations
```

## Calling this from a browser

Most of the walkthrough is `curl`, which no browser rule applies to. Step 15 is
the exception: `forgedb.toml` here lists one origin,

```toml
[server]
cors_allowed_origins = ["http://localhost:5173"]
```

and the step shows a preflight from it being answered, the same preflight from
`https://not-listed.example` getting nothing, and an unauthenticated request
from the *listed* origin still being refused — because CORS decides what a
browser may read, not what the server will serve.

Scheme, host and port, with no trailing slash: ForgeDB refuses to start on an
entry a browser would never send, rather than leaving a policy that matches
nothing. The access token goes in the `Authorization` header exactly as it does
elsewhere; there is no cookie mode. See `docs/SECURITY.md`.

Everything here is plain HTTP on loopback, which is where that is fine. For a
port anything else can reach, give ForgeDB a certificate:

```toml
[server]
tls_certificate_path = "cert.pem"
tls_key_path         = "key.pem"
```

Both or neither — one alone will not start. See `docs/SECURITY.md`.
