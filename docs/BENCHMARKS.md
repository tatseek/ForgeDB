# Benchmarks

> **These numbers describe one machine on one day.** They are a baseline to
> compare a change against, not a claim about ForgeDB's speed, and nothing in
> this project cites them as a performance characteristic. No number appears
> anywhere in ForgeDB's documentation without the context below attached.

Nothing here has been compared against another backend. Doing that honestly
means running both on the same hardware against the same workload, which has
not been done — so no comparison is made.

There are two sets. The Criterion benchmarks measure the database layer in
process; the load generator measures a running server over HTTP. They answer
different questions and are recorded separately below.

## Running them

```bash
cargo bench -p forgedb-db --bench database
```

Criterion writes `target/criterion/` with HTML reports and keeps the previous
run as a baseline, so a second run reports the change as a percentage. That
comparison — *this change, this machine, back to back* — is what the benchmarks
are for.

The load generator needs a running server and is described under
*End to end, over HTTP*.

To compare a branch against `main`:

```bash
git checkout main   && cargo bench -p forgedb-db --bench database -- --save-baseline main
git checkout mine   && cargo bench -p forgedb-db --bench database -- --baseline main
```

## The recorded run — database layer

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

## End to end, over HTTP

The benchmarks above measure the database layer in process. These measure what
an operator deploys: HTTP in, authentication, policy, SQL, SQLite, JSON out.

```bash
# One terminal: a server with the load-test schema applied.
mkdir -p bench/migrations && cd bench
cp ../crates/forgedb-loadtest/bench.sql migrations/0001_bench.sql
cat > forgedb.toml <<'TOML'
[server]
host = "127.0.0.1"
port = 8099
[database]
path = "bench.db"
migrations_path = "migrations"
[auth]
rate_limit_per_minute = 0
TOML
FORGEDB_JWT_SECRET=loadtest-secret-at-least-32-bytes-long forgedb start

# Another terminal: seed and measure.
cargo run --release -p forgedb-loadtest -- \
    --url http://127.0.0.1:8099 --connections 1,8,32,64 --seconds 10 --rows 1000
```

The generator creates its own account, seeds both tables through the API, and
checks every response against the status its case expects. The `unexpected`
and `errors` columns were **0 everywhere** in the run below; a throughput
figure beside a non-zero count there would be meaningless.

`rate_limit_per_minute = 0` is required: the authenticated case would
otherwise be rate limited, which is the limiter working, not a measurement.

### What the numbers are, and are not

**The generator ran on the machine it was measuring.** It competes with the
server for the same six cores, so this is one combined figure for a client and
a server sharing a laptop, not a server's capacity. A second machine would
measure something different, and the difference has not been measured.

**It is a closed loop.** Each worker holds one keep-alive connection and sends
its next request when the previous response arrives. Throughput here is what
the server sustained at that concurrency, not a rate it was asked to keep up
with, so saturation shows up as latency growing rather than as a queue.

**`insert_one` writes during the sweep**, so each concurrency level reads a
larger table than the one before it. Over a run that is a few hundred thousand
rows added to `items`; reads are capped and indexed, so the effect is small,
but it is not nothing and it is why these levels are not strictly comparable.

**Repeatability is much better within a session than across one.** Three
consecutive 8-connection runs against the same database gave 11 563, 11 650
and 11 216 req/s for `select_1_by_pk` — a spread of about 2%. Separate
sessions, with a fresh database and a differently warmed machine, ranged from
about 8 500 to 13 000 req/s for the same case. **Quote a range, not a
figure**, and do not read a 10% difference between two runs as a finding.

### The recorded run

Same hardware, OS, Rust version and profile as the table at the top of this
file; `--rows 1000`, `--seconds 10`, a fresh database, 2026-12-30.

Requests per second:

| Case | 1 conn | 8 conns | 32 conns | 64 conns |
|---|---|---|---|---|
| `health` | 14 213 | 60 055 | 62 612 | 61 982 |
| `select_20_open` | 3 759 | 12 564 | 12 338 | 11 811 |
| `select_1_by_pk` | 4 164 | 13 069 | 12 742 | 12 482 |
| `select_20_rls` | 3 415 | 11 791 | 11 532 | 11 264 |
| `insert_one` | 3 419 | 10 614 | 10 264 | 9 796 |

Latency at 8 connections:

| Case | p50 | p95 | p99 |
|---|---|---|---|
| `health` | 0.125 ms | 0.201 ms | 0.304 ms |
| `select_20_open` | 0.577 ms | 1.012 ms | 1.366 ms |
| `select_1_by_pk` | 0.530 ms | 1.068 ms | 1.471 ms |
| `select_20_rls` | 0.614 ms | 1.104 ms | 1.548 ms |
| `insert_one` | 0.637 ms | 1.291 ms | 2.142 ms |

**It saturates at about 8 connections.** From 8 to 64, throughput is flat
while p50 grows from 0.53 ms to 5.0 ms — the extra concurrency becomes queue,
not work. That is the number to design around: more connections past that
point buy latency, not capacity.

**`health` is four to five times the rest** because it is a nearly empty
handler. It is here as the ceiling imposed by HTTP parsing and the runtime, to
be subtracted from the others — not as a figure to quote.

**An authenticated, policy-filtered read costs about 10% more than an open
one** — 11 791 against 12 564 at 8 connections. That covers verifying a JWT
and ANDing the policy into the query. It is not an isolated cost of row-level
security: the two cases are different tables with different columns.

**Writes reach about 80% of read throughput** while committing each row before
answering. The 17× transaction batching above is not available to the data
API, by [ADR-0003](DECISIONS.md) — a `201` means the row is durable.

### What TLS costs

Two different numbers, and conflating them is the usual mistake.

**On a reused connection: nothing that could be measured.** Two servers were
run side by side, one plain and one TLS, and the same case was alternated
between them three times:

```bash
cargo run --release -p forgedb-loadtest -- --url http://127.0.0.1:8098 \
    --connections 8 --seconds 10 --rows 0
cargo run --release -p forgedb-loadtest -- --url https://localhost:8099 \
    --connect 127.0.0.1:8099 --ca cert.pem --connections 8 --seconds 10 --rows 0
```

| Round | http | https |
|---|---|---|
| 1 | 10 977 req/s | 9 814 req/s |
| 2 | 9 305 req/s | 13 773 req/s |
| 3 | 11 000 req/s | 12 191 req/s |

HTTPS came out ahead on average, which is not a claim that TLS makes anything
faster — it is what it looks like when a difference is smaller than the noise.
Two servers sharing six cores is noisier than one, and the spread here is
wider than in the single-server runs above. The finding is the absence of a
penalty large enough to see, not a measurement of zero.

**Per new connection: about 1.9 ms.** Connection setup, measured sequentially
so that the operating system's retry timer is not what gets timed:

```bash
cargo run --release -p forgedb-loadtest -- --url https://localhost:8099 \
    --connect 127.0.0.1:8099 --ca cert.pem --handshake 100
```

| | p50 | p95 |
|---|---|---|
| TCP only | 0.45 ms | 0.65 ms |
| TCP + TLS | 2.37 ms | 2.95 ms |

RSA-2048, loopback, two runs agreeing within 0.1 ms. A client that opens a
connection per request pays this every time; one that keeps connections open
pays it once. That is the whole of the TLS cost story on this machine.

**`--connect` is not optional on Windows** for an `https://localhost` URL:
`localhost` resolves to `::1` first, a server bound to `127.0.0.1` never
answers there, and each connection then waits for the OS to give up — which
measures the retry timer rather than the handshake. The flag keeps the URL's
host for the certificate check and the `Host` header while dialling an address
the server is actually on.

## Rules for adding a number to this file

1. The command must be in the file, and running it must produce the number.
2. Hardware, OS, Rust version and profile go with it.
3. A comparison against anything else requires both sides measured on the same
   machine, in the same run, and both sides shown.
4. A number without the above does not go in this file, and never goes in
   `README.md`.
