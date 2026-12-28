# Row-level security design

A policy decides which rows a caller may see and which rows a write may leave
behind. ForgeDB's model is narrower than PostgreSQL's and deliberately so: every
accepted policy compiles to a parameterised SQL fragment, and anything that
cannot be compiled is refused rather than approximated.

Implementation: `crates/forgedb-rls`. Enforcement point: `forgedb_sql::Access`.

---

## Why this cannot be skipped

Every `forgedb_sql::build_*` function takes an `&Access` and returns a `Result`.
There is no variant without it and no implicit `Unrestricted`. A handler that
has not called `forgedb_rls::resolve` has nothing to pass, so it does not
compile. See [ADR-0011](DECISIONS.md).

```rust
let access = forgedb_rls::resolve(&policies, table, Command::Select, &identity);
let statement = build_select(table, &query, MAX_LIMIT, &access)?;
```

`Access` has three shapes:

| Shape | Meaning | What the handler does |
| --- | --- | --- |
| `Unrestricted` | no restriction | builds the statement unchanged |
| `Restricted(Predicate)` | rows must satisfy the predicate | ANDs it with the caller's filters |
| `Denied` | nothing is permitted | the statement is never built; 403 |

A caller's own filters and the policy predicate are combined with `AND`, and the
policy half is parenthesised. Asking for someone else's row therefore returns
nothing rather than an error.

---

## Turning it on

Policies live in ordinary tables (`_forgedb_rls`, `_forgedb_policies`) written by
ordinary migrations, so they are versioned and reviewed alongside the schema they
protect. `forgedb-rls` provides the SQL:

```rust
forgedb_rls::enable_rls_sql("notes");
forgedb_rls::policy_sql("notes", "select_own", Command::Select,
                        Some("owner = auth.uid()"), None);
```

A table **without** RLS enabled is unrestricted, exactly as in PostgreSQL.
Enabling it is an explicit act. A table **with** RLS enabled and no policy for a
command denies that command.

---

## The grammar

```
expression := term ("and" term)*
term       := "true" | "false"
            | column "is" ["not"] "null"
            | column op operand
            | auth_call op operand
op         := "=" | "<>" | "!=" | ">" | ">=" | "<" | "<="
operand    := auth_call | string | number | "true" | "false"
auth_call  := "auth.uid()" | "auth.role()"
```

String literals use SQL quoting, with `''` for an embedded quote. Numbers are
integers or floats. Booleans are stored as `0`/`1`, as SQLite does.

Not available: `or`, parentheses, nesting, subqueries, arithmetic, `like`, joins,
column-to-column comparison, any other function. Each omission is a thing that
would otherwise have to be spliced as text or evaluated in a way that could not
be checked in memory.

`or` within one policy is refused outright rather than parsed loosely, because
reading it as `and` would widen access. Write one policy per alternative
instead: several permissive policies on one table combine with `OR`, as in
PostgreSQL.

### How `auth.*` resolves

| | `auth.uid()` | `auth.role()` |
| --- | --- | --- |
| Anonymous | NULL → the term becomes `false` | `'anon'` |
| Authenticated | the account id, as a bound parameter | `'authenticated'` |
| Service role | — | — (policy is bypassed) |

A policy naming `auth.uid()` therefore admits nothing to an anonymous caller,
and ForgeDB folds that to a denial rather than running a query that cannot
match.

---

## `USING` and `WITH CHECK`

| Command | `USING` | `WITH CHECK` |
| --- | --- | --- |
| `SELECT` | which rows are visible | — |
| `INSERT` | — | which rows may be created |
| `UPDATE` | which rows may be targeted | which rows may result |
| `DELETE` | which rows may be removed | — |

`WITH CHECK` falls back to `USING` when it is not given, as PostgreSQL does.

The check runs on the row the database actually stored — after defaults — inside
the same transaction as the write; a row that fails rolls it back. See
[ADR-0015](DECISIONS.md). This is what stops a caller from writing a row they
could not read back, or handing one of their rows to someone else.

---

## Failing closed

- RLS enabled, no policy for the command → denied.
- A policy that cannot be parsed → denied for the whole table, and logged.
- An unknown command name in `_forgedb_policies` → the policy load fails.
- The policy tables cannot be read → the request is refused.
- A `WITH CHECK` predicate that names a column the returned row does not carry →
  the check fails.

A denial is always the same 403 with the same message: distinguishing "no policy
covers you" from "a policy covers you but matches no rows" would let a caller map
out the policy set.

---

## What ForgeDB does not implement

- **Restrictive policies** (`AS RESTRICTIVE`). All policies here are permissive.
- **`FORCE ROW LEVEL SECURITY`** — the service role bypasses policy, and there is
  no table owner concept to force.
- **Policies on roles other than the three above.**
- **`TO <role>` clauses.** Use `auth.role()` in the expression.

---

## Performance

Policies are read from the database on each request, alongside the schema read
that was already there: two small indexed queries. The property bought is that
enabling a policy takes effect immediately rather than at the next restart.
Caching is future work and needs an invalidation story that cannot fail open.
