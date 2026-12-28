use libsql::{params, Builder};
use std::time::Instant;

#[tokio::main]
async fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = std::env::args().nth(1).expect("db dir");
    let path = format!("{dir}/libsql.db");
    let _ = std::fs::remove_file(&path);

    let db = Builder::new_local(&path).build().await?;
    let conn = db.connect()?;
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON; PRAGMA busy_timeout=5000;").await?;
    for pragma in ["journal_mode", "busy_timeout", "foreign_keys"] {
        let mut r = conn.query(&format!("PRAGMA {pragma}"), ()).await?;
        let row = r.next().await?.unwrap();
        println!("RESULT pragma_{pragma}={:?}", row.get_value(0)?);
    }
    conn.execute_batch(
        "CREATE TABLE parent(id TEXT PRIMARY KEY, n INTEGER NOT NULL);
         CREATE TABLE child(id TEXT PRIMARY KEY, parent_id TEXT NOT NULL REFERENCES parent(id));",
    ).await?;

    conn.execute("INSERT INTO parent(id,n) VALUES (?1,?2)", params!["a", 1i64]).await?;
    let mut rows = conn.query("SELECT n FROM parent WHERE id = ?1", params!["a"]).await?;
    let n: i64 = rows.next().await?.unwrap().get(0)?;
    println!("RESULT bound_param_roundtrip={}", n == 1);

    let fk = conn.execute("INSERT INTO child(id,parent_id) VALUES ('c','nope')", ()).await;
    println!("RESULT fk_enforced={}", fk.is_err());

    // rollback
    let tx = conn.transaction().await?;
    tx.execute("INSERT INTO parent(id,n) VALUES ('rb',9)", ()).await?;
    tx.rollback().await?;
    let mut rows = conn.query("SELECT count(*) FROM parent WHERE id='rb'", ()).await?;
    let c: i64 = rows.next().await?.unwrap().get(0)?;
    println!("RESULT rollback_works={}", c == 0);

    // commit
    let tx = conn.transaction().await?;
    tx.execute("INSERT INTO parent(id,n) VALUES ('cm',9)", ()).await?;
    tx.commit().await?;
    let mut rows = conn.query("SELECT count(*) FROM parent WHERE id='cm'", ()).await?;
    let c: i64 = rows.next().await?.unwrap().get(0)?;
    println!("RESULT commit_works={}", c == 1);

    // concurrent writers
    let t0 = Instant::now();
    let mut set = vec![];
    for t in 0..8 {
        let conn = db.connect()?;
        set.push(tokio::spawn(async move {
            let (mut ok, mut bad) = (0, 0);
            for i in 0..100 {
                let r = conn.execute("INSERT INTO parent(id,n) VALUES (?1,?2)", params![format!("t{t}-{i}"), i as i64]).await;
                match r { Ok(_) => ok += 1, Err(e) => { if bad == 0 { eprintln!("FIRST_ERR: {e}"); } bad += 1 } }
            }
            (ok, bad)
        }));
    }
    let (mut ok, mut bad) = (0, 0);
    for h in set { let (o, b) = h.await.unwrap(); ok += o; bad += b; }
    println!("RESULT concurrent_writes ok={ok} failed={bad} elapsed_ms={}", t0.elapsed().as_millis());

    drop(conn);
    let db2 = Builder::new_local(&path).build().await?;
    let conn2 = db2.connect()?;
    let mut rows = conn2.query("SELECT count(*) FROM parent", ()).await?;
    let total: i64 = rows.next().await?.unwrap().get(0)?;
    println!("RESULT persisted_rows={total}");
    Ok(())
}
