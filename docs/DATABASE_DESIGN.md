# Database design

## Engine and driver

SQLite, compiled from source via `rusqlite`'s `bundled` feature. Bundling pins
the engine version, so compatibility claims are made against a known build
rather than whatever the host happens to provide. The choice and the evidence
behind it are in [ADR-0002](DECISIONS.md); the alternatives are reproducible
under `spikes/driver-comparison/`.

## Connection lifecycle

Every connection — reader or writer — is opened through one function and
receives the same pragmas. A connection that skipped `foreign_keys` would
silently accept rows the others reject, so there is no second path.

| Pragma | Value | Why |
|---|---|---|
| `journal_mode` | `WAL` | Readers proceed during a write. Persists on the file. |
| `foreign_keys` | `ON` | SQLite defaults this off for backwards compatibility. |
| `busy_timeout` | `database.busy_timeout_ms` (5000) | Wait for an external writer rather than failing instantly. |
| `synchronous` | `NORMAL` | The documented companion to WAL: durable across process crashes; only the most recent commits are at risk if the host loses power. |

The writer connection is opened eagerly during `Database::open`, so a bad path or
an unreadable file fails at startup rather than on the first request. Readers are
opened lazily up to `database.max_readers`.

## Concurrency model

SQLite permits many concurrent readers but exactly one writer.

```
     callers (async)
   ┌────────┴────────┐
   │                 │
readers           writer
Semaphore(N)      Mutex<Connection>
lazy pool         single connection
   │                 │
   └──── spawn_blocking ────┐
                            v
                      SQLite (WAL)
```

ForgeDB serialises its own writes on a single connection rather than letting
several connections race for the write lock. Contention becomes a queue instead
of a `SQLITE_BUSY` that the caller must retry. The busy timeout then covers only
contention with processes outside ForgeDB — which is what
`an_external_write_lock_times_out_as_busy` exercises. Rationale and trade-offs:
[ADR-0004](DECISIONS.md).

Writes do not scale across cores. With SQLite they could not.

## The async boundary

`rusqlite` is synchronous. Every database call therefore runs inside
`tokio::task::spawn_blocking`, and no `Connection` is reachable from outside
`forgedb-db` — `with_reader` and `with_writer` are crate-private, and
`Transaction` *borrows* the driver transaction so a closure cannot retain it,
commit it, or roll it back.

This is enforced by visibility rather than by convention, because a caller
holding a `Connection` could block a runtime worker thread and no amount of
review discipline elsewhere would prevent it.

### Failure handling

A blocking task that panics takes its connection with it. Both cases are
handled: a lost reader is re-created on next use (the semaphore permit
guarantees capacity, not an existing connection), and a lost writer is reopened
before the error returns, so the database does not become permanently
unwritable.

## Transaction semantics

`Database::transaction` commits when the closure returns `Ok` and rolls back when
it returns `Err`. The rollback is explicit rather than left to `Drop`, so a
failure *to roll back* is reported instead of being swallowed.

Each migration runs in its own transaction: a failure leaves earlier migrations
applied and the failing one fully rolled back, with no partial schema.

## Result representation

Results cross the boundary as `Rows` — shared column names plus rows of `Value`,
which models SQLite's five storage classes:

| `Value` | Storage class |
|---|---|
| `Null` | NULL |
| `Integer(i64)` | INTEGER |
| `Real(f64)` | REAL |
| `Text(String)` | TEXT |
| `Blob(Vec<u8>)` | BLOB |

Richer PostgreSQL-facing types — UUID, JSON, timestamps — are a mapping *on top
of* these and belong to the type-compatibility milestone. Nothing in this crate
should be mistaken for that mapping.

Text that is not valid UTF-8 produces `DbError::Conversion` naming the column,
rather than a lossy conversion.

## Schema metadata

`Schema::read` lists user tables from `sqlite_master` and their columns via
`pragma_table_info`, which is a table-valued function, so the table name binds as
a parameter instead of being interpolated.

Two kinds of table are excluded: SQLite's own `sqlite_%` tables and ForgeDB's
`_forgedb_%` tables. Exclusion happens here, at the single source of schema
truth, so every consumer inherits it — which is why the data API cannot read or
write `_forgedb_migrations`.

Table and column lookup is **exact and case-sensitive**, although SQLite resolves
names case-insensitively. Accepting case-insensitive matches would mean the name
used for authorization need not be the name used for storage, which matters once
policies attach to table names.

## Identifier handling

SQL parameters cannot bind identifiers. The rule is therefore: a name reaches
generated SQL only after being found in the schema, and is then quoted with
embedded quotes doubled. `quoted_name()` exists only on `Table` and `Column`
values, which can only be obtained from a lookup — so the type system makes the
unvalidated path hard to write by accident.

## Error translation

Driver errors are classified at this boundary using SQLite's structured error
codes, never message text, so a driver upgrade cannot silently reclassify
failures.

| Driver condition | `DbError` | HTTP |
|---|---|---|
| `ConstraintViolation` | `Constraint` | 409 |
| `DatabaseBusy` / `DatabaseLocked` | `Busy` | 503 |
| other driver errors | `Query` | 500, logged not returned |
| non-UTF-8 text column | `Conversion` | 500, logged not returned |
| checksum mismatch | `MigrationDrift` | startup failure |

## Migrations

Forward-only `NNNN_description.sql` files, applied in version order, each
recorded with a SHA-256 checksum of its text. Editing an applied migration fails
startup. Duplicate version numbers are rejected as ambiguous. See
[ADR-0005](DECISIONS.md).

```sql
CREATE TABLE _forgedb_migrations (
    version    INTEGER PRIMARY KEY,
    name       TEXT    NOT NULL,
    checksum   TEXT    NOT NULL,
    applied_at TEXT    NOT NULL DEFAULT (strftime('%Y-%m-%dT%H:%M:%fZ','now'))
)
```

## Known engine limitations

- **One writer.** Write throughput is bounded by a single connection.
- **Declared types are not enforced.** SQLite's type affinity means a `TEXT`
  column accepts an integer. Validation is ForgeDB's job, not the engine's — and
  is why the type-compatibility milestone exists.
- **64-bit integers only.** No native `u64`; values above `i64::MAX` are
  rejected rather than stored lossily.
- **No native boolean, UUID, JSON or timestamp types.** All are representations
  over the five storage classes.
- WAL writes two sidecar files (`-wal`, `-shm`) next to the database. Backups
  must account for them.
