use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions};
use sqlx::{Row, SqlitePool};
use std::str::FromStr;
use std::time::Instant;

async fn pool(path: &str) -> sqlx::Result<SqlitePool> {
    let opts = SqliteConnectOptions::from_str(&format!("sqlite://{path}"))?
        .create_if_missing(true)
        .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
        .foreign_keys(true)
        .busy_timeout(std::time::Duration::from_secs(5));
    SqlitePoolOptions::new().max_connections(8).connect_with(opts).await
}

#[tokio::main]
async fn main() -> sqlx::Result<()> {
    let dir = std::env::args().nth(1).expect("db dir");
    let path = format!("{dir}/sqlx.db");
    let _ = std::fs::remove_file(&path);

    let p = pool(&path).await?;
    sqlx::raw_sql(
        "CREATE TABLE parent(id TEXT PRIMARY KEY, n INTEGER NOT NULL);
         CREATE TABLE child(id TEXT PRIMARY KEY, parent_id TEXT NOT NULL REFERENCES parent(id));",
    ).execute(&p).await?;

    sqlx::query("INSERT INTO parent(id,n) VALUES (?,?)").bind("a").bind(1i64).execute(&p).await?;
    let n: i64 = sqlx::query("SELECT n FROM parent WHERE id = ?").bind("a").fetch_one(&p).await?.get(0);
    println!("RESULT bound_param_roundtrip={}", n == 1);

    let fk = sqlx::query("INSERT INTO child(id,parent_id) VALUES ('c','nope')").execute(&p).await;
    println!("RESULT fk_enforced={}", fk.is_err());

    // rollback
    let mut tx = p.begin().await?;
    sqlx::query("INSERT INTO parent(id,n) VALUES ('rb',9)").execute(&mut *tx).await?;
    tx.rollback().await?;
    let c: i64 = sqlx::query("SELECT count(*) FROM parent WHERE id='rb'").fetch_one(&p).await?.get(0);
    println!("RESULT rollback_works={}", c == 0);

    // commit
    let mut tx = p.begin().await?;
    sqlx::query("INSERT INTO parent(id,n) VALUES ('cm',9)").execute(&mut *tx).await?;
    tx.commit().await?;
    let c: i64 = sqlx::query("SELECT count(*) FROM parent WHERE id='cm'").fetch_one(&p).await?.get(0);
    println!("RESULT commit_works={}", c == 1);

    // concurrent writers through the pool
    let t0 = Instant::now();
    let mut set = vec![];
    for t in 0..8 {
        let p = p.clone();
        set.push(tokio::spawn(async move {
            let (mut ok, mut bad) = (0, 0);
            for i in 0..100 {
                let r = sqlx::query("INSERT INTO parent(id,n) VALUES (?,?)")
                    .bind(format!("t{t}-{i}")).bind(i as i64).execute(&p).await;
                if r.is_ok() { ok += 1 } else { bad += 1 }
            }
            (ok, bad)
        }));
    }
    let (mut ok, mut bad) = (0, 0);
    for h in set { let (o, b) = h.await.unwrap(); ok += o; bad += b; }
    println!("RESULT concurrent_writes ok={ok} failed={bad} elapsed_ms={}", t0.elapsed().as_millis());

    p.close().await;
    let p2 = pool(&path).await?;
    let total: i64 = sqlx::query("SELECT count(*) FROM parent").fetch_one(&p2).await?.get(0);
    println!("RESULT persisted_rows={total}");
    Ok(())
}
