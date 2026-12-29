# Command-line reference

```
forgedb [--config <PATH>] <COMMAND>
```

`--config` defaults to `forgedb.toml` in the working directory and may also
come from `FORGEDB_CONFIG`. A missing file is not an error: the built-in
defaults apply, and `forgedb status` says so.

| Command | |
|---|---|
| [`init`](#forgedb-init) | Create a project |
| [`start`](#forgedb-start) | Run the server |
| [`status`](#forgedb-status) | Configuration, database and migration state |
| [`inspect`](#forgedb-inspect) | The schema as the data API sees it |
| [`reset`](#forgedb-reset) | Delete the database and rebuild it |
| [`migrate postgres`](#forgedb-migrate-postgres) | Copy everything into PostgreSQL |

Every command exits 0 on success and non-zero on failure, with the reason on
stderr. `status` and `inspect` take `--json` for scripting.

---

## `forgedb init`

```
forgedb init [DIRECTORY] [--force] [--no-secrets] [--no-example]
```

Writes `forgedb.toml` and `migrations/0001_example.sql`, then prints the two
environment-only secrets and what to do next. The directory defaults to `.` and
is created if absent.

Existing files are **kept**, and named, unless `--force` is given.

The generated config is parsed before the command returns, so `init` cannot
produce a project the loader would reject.

### The secrets

Generated with the same CSPRNG that mints refresh tokens, printed once, and
**written nowhere** — `forgedb.toml` is meant to be committed and has no field
for a secret ([ADR-0025](DECISIONS.md)).

```
    export FORGEDB_JWT_SECRET=cf1fafdc…
    export FORGEDB_SERVICE_ROLE_KEY=dcc093d2…
```

Leaving them unset is allowed and not silently insecure: tokens are signed with
an ephemeral key, with a warning, and the service role is unavailable.

`--no-secrets` skips generation entirely.

---

## `forgedb start`

```
forgedb start [--host <IP>] [--port <PORT>] [--skip-migrations]
```

Opens the database, applies ForgeDB's internal migrations, then the project's,
then serves until interrupted. `--port 0` lets the OS choose.

Two things happen before the listener binds, and either can stop it:

- **pending migrations are applied** — unless `--skip-migrations`, which warns;
- **the schema is checked** for column defaults ForgeDB cannot store
  faithfully. Any failure names the column and the replacement, and the server
  does not start ([ADR-0022](DECISIONS.md)).

Shutdown is graceful: in-flight requests drain, bounded by
`server.shutdown_grace_seconds`.

---

## `forgedb status`

```
forgedb status [--json]
```

Answers "is this project in the state I think it is?" — configuration in
effect, where the database is and how big, which migrations have run and which
have not, which tables have row-level security, whether the port is encrypted,
which browser origins may call the server, and whether each secret is set.

**It applies nothing.** A `status` that migrated as a side effect would be a
trap, and a test asserts it does not create the database.

Secret *values* are never printed, in either format — only `set` or `unset`.
Pinned by `cli.rs::status_never_prints_a_secret_only_whether_it_is_set`.

```
Database
--------
  path          notes.db
  size          4.0 KiB
  tables        notes (1)
  protected     notes (1)

Migrations
----------
  directory     migrations
  applied          1  notes                        2026-12-29T17:56:22.085Z
```

---

## `forgedb inspect`

```
forgedb inspect [TABLE] [--json] [--counts]
```

Prints the schema **as the data API sees it**, which is not quite what the SQL
said: a column's declared type decides which filter operands are accepted, and
a table absent from this view cannot be reached over HTTP at all. ForgeDB's own
`_forgedb_*` tables are invisible here, exactly as they are to the API.

`--counts` adds a row count per table — a full scan each, so it is off by
default.

```
notes  (2 row(s))  [row-level security ON]
    id       UUID              primary key
    owner    UUID              not null
    title    TEXT              not null
    body     TEXT              optional on insert
    pinned   BOOLEAN           not null, default, optional on insert
```

`optional on insert` means a `POST` may omit the column. A primary key is
listed as optional only when the engine supplies it
([ADR-0023](DECISIONS.md)).

Naming a table that does not exist lists the ones that do.

---

## `forgedb reset`

```
forgedb reset [--yes] [--no-backup] [--no-migrate]
```

Deletes the database and rebuilds it from the migrations. The most destructive
command here, and the one with the most friction ([ADR-0024](DECISIONS.md)):

1. **Confirms** by asking for the database's file name. Without a terminal it
   refuses rather than assuming consent — pass `--yes` in a script.
2. **Identifies the file first.** Anything that is not a SQLite database
   carrying ForgeDB's migration ledger is refused, so a mistyped `--config`
   cannot delete something else.
3. **Backs up** beside the original as `<name>.backup-<epoch>`, including the
   `-wal` and `-shm` sidecars. `--no-backup` skips it and says the data will
   not be recoverable.
4. **Rebuilds**, in the same order `start` uses. `--no-migrate` leaves the
   database to be recreated on the next start.

---

## `forgedb migrate postgres`

```
forgedb migrate postgres [--url <URL>] [--dry-run] [--schema-only]
                         [--allow-unsupported] [--no-verify]
                         [--report <PATH>] [--schema-sql <PATH>]
```

Copies the schema and every row into PostgreSQL, then proves the result by
comparing both databases row by row. Full description in
[`MIGRATION_DESIGN.md`](MIGRATION_DESIGN.md).

`--tls` encrypts the connection and verifies the server against the public
roots; `--tls-root-certificate PATH` verifies against a private authority
instead and implies `--tls`. There is deliberately no mode that encrypts
without verifying — that is the setting that looks secure and defends against
nothing ([ADR-0028](DECISIONS.md)). The report's `Transport:` line says which
of the two happened, so a migration that moved rows in cleartext says so.

Prefer `FORGEDB_POSTGRES_URL` over `--url`: an argument is visible in the
process list to every other user on the machine, and in shell history.

`--dry-run` contacts no target. It still introspects, renders the DDL and
counts the rows it *would* copy, and its summary reads "to copy" rather than
"copied".

---

## Environment

| Variable | |
|---|---|
| `FORGEDB_CONFIG` | Config file path; same as `--config` |
| `FORGEDB_JWT_SECRET` | Signs access tokens. Unset: an ephemeral key, with a warning |
| `FORGEDB_SERVICE_ROLE_KEY` | Bypasses row-level security. Unset: the service role is unavailable |
| `FORGEDB_POSTGRES_URL` | Migration target |
| `RUST_LOG` | Overrides `log.filter` |

Every `forgedb.toml` key also has a `FORGEDB_*` override; see the table in
[`README.md`](../README.md). Secrets have no config-file equivalent.
