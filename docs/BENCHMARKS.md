# Benchmarks

> **These numbers describe one machine on one day.** They are a baseline to
> compare a change against, not a claim about ForgeDB's speed, and nothing in
> this project cites them as a performance characteristic. No number appears
> anywhere in ForgeDB's documentation without the context below attached.

Nothing here has been compared against another backend. Doing that honestly
means running both on the same hardware against the same workload, which has
not been done — so no comparison is made.

## Running them

```bash
cargo bench -p forgedb-db --bench database
```

Criterion writes `target/criterion/` with HTML reports and keeps the previous
run as a baseline, so a second run reports the change as a percentage. That
comparison — *this change, this machine, back to back* — is what the benchmarks
are for.

To compare a branch against `main`:

```bash
git checkout main   && cargo bench -p forgedb-db --bench database -- --save-baseline main
git checkout mine   && cargo bench -p forgedb-db --bench database -- --baseline main
```

## The recorded run

| | |
|---|---|
| CPU | AMD Ryzen 5 7535HS, 6 cores / 12 threads |
| Memory | 23.2 GiB |
| Storage | WD PC SN810 NVMe SSD, 512 GB |
| OS | Windows 11 Home Single Language, 10.0.26300 |
| Rust | 1.101.0 (4fe83d837, 2026-12-22), `x86_64-pc-windows-msvc` |
| Profile | `bench` (optimised, debug assertions off) |
| SQLite | bundled with `rusqlite` 0.44, WAL, `synchronous=NORMAL` |
| Command | `cargo bench -p forgedb-db --bench database` |
| Date | 2026-12-29 |

A laptop, on battery-capable hardware with thermal limits, running a desktop OS
with other processes on it. Treat the absolute values accordingly; the ratios
below are the durable part.

Criterion reports `[lower estimate upper]`; the middle figure is quoted.

### Starting up

| Benchmark | Time | What it is |
|---|---|---|
| `open` | 2.24 ms | Create the file, apply pragmas, build the pool |

Paid once per `forgedb start`.

### Writing

| Benchmark | Time | Per row |
|---|---|---|
| `write/insert` | 53.3 µs | 53.3 µs |
| `write/insert_each_committed/100` | 6.17 ms | 61.7 µs |
| `write/insert_one_transaction/100` | 367 µs | 3.7 µs |

**The ratio is the finding.** The same 100 rows cost 6.17 ms one statement at a
time and 367 µs in a single transaction — **17× less**. That gap is the
per-commit cost: a WAL write and a flush per statement, against one for the
batch.

This is why `forgedb-migrate` batches its transfer, and it is the first thing
to reach for in any bulk path. It is *not* a reason to widen the data API's
transaction boundary: a request that commits before answering is what makes a
`201` mean the row is durable, which
`cli.rs::a_killed_server_keeps_every_row_it_acknowledged` holds ForgeDB to.

### Reading

Each query returns at most 100 rows from a table of the stated size.

| Benchmark | 100 rows | 1 000 rows | 10 000 rows |
|---|---|---|---|
| `read/query_indexed` | 44.9 µs | 76.6 µs | 72.2 µs |
| `read/query_scan` | 39.2 µs | 98.7 µs | 93.1 µs |
| `read/schema` | 60.2 µs | 61.1 µs | 53.8 µs |

Three things worth saying plainly:

**The index advantage here is small, and that is expected.** Both queries stop
at 100 matching rows, and one row in ten matches, so the scan examines about a
thousand rows however large the table is. This benchmark does not measure what
an index is for — a selective predicate over a large table — and should not be
quoted as evidence that indexes do not matter.

**Nothing grows with the table**, because nothing in the measured path reads
more than it returns. A benchmark that did grow would mean the row cap was not
doing its job.

**Schema introspection is ~55 µs, and the data API does it on every request.**
That is the single largest fixed cost in a small query: comparable to the query
itself. It is the obvious optimisation — the schema changes only when a
migration runs — and it is deliberately not done yet, because a cache with no
invalidation story is how a stale schema starts authorizing requests. Recorded
here as a measured fact, not a plan.

## Rules for adding a number to this file

1. The command must be in the file, and running it must produce the number.
2. Hardware, OS, Rust version and profile go with it.
3. A comparison against anything else requires both sides measured on the same
   machine, in the same run, and both sides shown.
4. A number without the above does not go in this file, and never goes in
   `README.md`.
