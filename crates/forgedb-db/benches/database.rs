//! Benchmarks for the database layer.
//!
//! # Reading these numbers
//!
//! A number here measures *this machine, this build, this dataset*. It is a
//! baseline to compare against after a change, not a claim about ForgeDB's
//! speed, and the project does not publish one without the context the
//! specification requires: hardware, OS, Rust version, build profile, dataset
//! size and the exact command. `docs/BENCHMARKS.md` records a run with all of
//! that attached, and says plainly that it is one machine's result.
//!
//! What is measured and why:
//!
//! - **`open`** — the cost of starting: pragmas, pool construction, the first
//!   connection. Paid on every `forgedb start`.
//! - **`insert`** — one row through the public API, including the
//!   `spawn_blocking` hop. This is the per-write overhead the async boundary
//!   adds over a bare driver call.
//! - **`insert_transaction`** — the same rows inside one transaction, which is
//!   the honest comparison for bulk work and shows what the per-statement
//!   commit costs.
//! - **`query_indexed` / `query_scan`** — a point lookup against a growing
//!   table, with and without an index. The pair is the point: it shows the
//!   measurement is sensitive to something real.
//! - **`schema`** — schema introspection, which the data API performs on every
//!   request, so its cost is on the critical path of every query.

// A benchmark that cannot set itself up has nothing to measure, so panicking
// is the right failure. The workspace-wide bans exist to protect
// request-handling paths, not harness code (ADR-0003).
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::hint::black_box;

use criterion::{BenchmarkId, Criterion, criterion_group, criterion_main};
use forgedb_core::config::DatabaseConfig;
use forgedb_db::{Database, Migration, Value};

/// Rows seeded before the read benchmarks.
const ROWS: [usize; 3] = [100, 1_000, 10_000];

/// A runtime for the async API. Single-threaded: the benchmark measures the
/// database, not the scheduler's work-stealing.
fn runtime() -> tokio::runtime::Runtime {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("build runtime")
}

/// Opens a database in a fresh temporary directory.
async fn fresh(dir: &std::path::Path) -> Database {
    Database::open(&DatabaseConfig {
        path: dir.join("bench.db"),
        ..Default::default()
    })
    .await
    .expect("open database")
}

/// The schema every benchmark uses.
async fn prepare(database: &Database) {
    database
        .migrate(vec![Migration {
            version: 1,
            name: "bench".into(),
            sql: "CREATE TABLE items (
                      id    INTEGER PRIMARY KEY,
                      kind  TEXT NOT NULL,
                      score DOUBLE PRECISION
                  );
                  CREATE INDEX items_by_kind ON items (kind);
                  CREATE TABLE unindexed (
                      id    INTEGER PRIMARY KEY,
                      kind  TEXT NOT NULL
                  );"
            .into(),
        }])
        .await
        .expect("bench schema applies");
}

/// Fills both tables with `rows` rows.
async fn seed(database: &Database, rows: usize) {
    database
        .transaction(move |tx| {
            for n in 0..rows {
                let kind = format!("kind-{}", n % 10);
                tx.execute(
                    "INSERT INTO items (id, kind, score) VALUES (?1, ?2, ?3)",
                    &[
                        Value::Integer(n as i64),
                        Value::Text(kind.clone()),
                        Value::Real(n as f64),
                    ],
                )?;
                tx.execute(
                    "INSERT INTO unindexed (id, kind) VALUES (?1, ?2)",
                    &[Value::Integer(n as i64), Value::Text(kind)],
                )?;
            }
            Ok(())
        })
        .await
        .expect("seed");
}

fn bench_open(c: &mut Criterion) {
    let runtime = runtime();
    c.bench_function("open", |b| {
        b.iter_batched(
            || tempfile::tempdir().expect("temp dir"),
            |dir| {
                runtime.block_on(async {
                    let database = fresh(dir.path()).await;
                    database.close().await;
                });
                dir
            },
            criterion::BatchSize::PerIteration,
        );
    });
}

fn bench_writes(c: &mut Criterion) {
    let runtime = runtime();
    let mut group = c.benchmark_group("write");

    group.bench_function("insert", |b| {
        let dir = tempfile::tempdir().expect("temp dir");
        let database = runtime.block_on(async {
            let database = fresh(dir.path()).await;
            prepare(&database).await;
            database
        });
        let mut next = 0_i64;
        b.iter(|| {
            next += 1;
            runtime.block_on(async {
                database
                    .execute(
                        "INSERT INTO items (id, kind, score) VALUES (?1, 'k', 1.0)",
                        vec![Value::Integer(next)],
                    )
                    .await
                    .expect("insert");
            });
        });
        runtime.block_on(database.close());
    });

    // 100 rows one statement at a time, versus the same 100 in one
    // transaction. The ratio is what a bulk loader is choosing between.
    {
        let batch = 100_usize;
        group.bench_with_input(
            BenchmarkId::new("insert_each_committed", batch),
            &batch,
            |b, &batch| {
                let dir = tempfile::tempdir().expect("temp dir");
                let database = runtime.block_on(async {
                    let database = fresh(dir.path()).await;
                    prepare(&database).await;
                    database
                });
                let mut base = 0_i64;
                b.iter(|| {
                    base += batch as i64;
                    runtime.block_on(async {
                        for n in 0..batch as i64 {
                            database
                                .execute(
                                    "INSERT INTO items (id, kind, score) VALUES (?1, 'k', 1.0)",
                                    vec![Value::Integer(base + n)],
                                )
                                .await
                                .expect("insert");
                        }
                    });
                });
                runtime.block_on(database.close());
            },
        );

        group.bench_with_input(
            BenchmarkId::new("insert_one_transaction", batch),
            &batch,
            |b, &batch| {
                let dir = tempfile::tempdir().expect("temp dir");
                let database = runtime.block_on(async {
                    let database = fresh(dir.path()).await;
                    prepare(&database).await;
                    database
                });
                let mut base = 0_i64;
                b.iter(|| {
                    base += batch as i64;
                    let start = base;
                    runtime.block_on(async {
                        database
                            .transaction(move |tx| {
                                for n in 0..batch as i64 {
                                    tx.execute(
                                        "INSERT INTO items (id, kind, score) \
                                         VALUES (?1, 'k', 1.0)",
                                        &[Value::Integer(start + n)],
                                    )?;
                                }
                                Ok(())
                            })
                            .await
                            .expect("transaction");
                    });
                });
                runtime.block_on(database.close());
            },
        );
    }

    group.finish();
}

fn bench_reads(c: &mut Criterion) {
    let runtime = runtime();
    let mut group = c.benchmark_group("read");

    for rows in ROWS {
        let dir = tempfile::tempdir().expect("temp dir");
        let database = runtime.block_on(async {
            let database = fresh(dir.path()).await;
            prepare(&database).await;
            seed(&database, rows).await;
            database
        });

        group.bench_with_input(BenchmarkId::new("query_indexed", rows), &rows, |b, _| {
            b.iter(|| {
                runtime.block_on(async {
                    let found = database
                        .query(
                            "SELECT id, kind, score FROM items WHERE kind = ?1 LIMIT 100",
                            vec![Value::Text("kind-3".into())],
                        )
                        .await
                        .expect("query");
                    black_box(found.len());
                });
            });
        });

        group.bench_with_input(BenchmarkId::new("query_scan", rows), &rows, |b, _| {
            b.iter(|| {
                runtime.block_on(async {
                    let found = database
                        .query(
                            "SELECT id, kind FROM unindexed WHERE kind = ?1 LIMIT 100",
                            vec![Value::Text("kind-3".into())],
                        )
                        .await
                        .expect("query");
                    black_box(found.len());
                });
            });
        });

        group.bench_with_input(BenchmarkId::new("schema", rows), &rows, |b, _| {
            b.iter(|| {
                runtime.block_on(async {
                    black_box(database.schema().await.expect("schema").len());
                });
            });
        });

        runtime.block_on(database.close());
    }

    group.finish();
}

criterion_group!(benches, bench_open, bench_writes, bench_reads);
criterion_main!(benches);
