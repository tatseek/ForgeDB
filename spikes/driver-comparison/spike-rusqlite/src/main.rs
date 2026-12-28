use rusqlite::{params, Connection};
use std::time::Instant;

fn open(path: &str) -> rusqlite::Result<Connection> {
    let c = Connection::open(path)?;
    c.pragma_update(None, "journal_mode", "WAL")?;
    c.pragma_update(None, "foreign_keys", "ON")?;
    c.pragma_update(None, "busy_timeout", 5000)?;
    Ok(c)
}

fn main() -> rusqlite::Result<()> {
    let dir = std::env::args().nth(1).expect("db dir");
    let path = format!("{dir}/rusqlite.db");
    let _ = std::fs::remove_file(&path);

    let c = open(&path)?;
    c.execute_batch(
        "CREATE TABLE parent(id TEXT PRIMARY KEY, n INTEGER NOT NULL);
         CREATE TABLE child(id TEXT PRIMARY KEY, parent_id TEXT NOT NULL REFERENCES parent(id));",
    )?;

    // bound parameter insert + readback
    c.execute("INSERT INTO parent(id, n) VALUES (?1, ?2)", params!["a", 1i64])?;
    let n: i64 = c.query_row("SELECT n FROM parent WHERE id = ?1", params!["a"], |r| r.get(0))?;
    println!("RESULT bound_param_roundtrip={}", n == 1);

    // foreign key enforcement
    let fk = c.execute("INSERT INTO child(id, parent_id) VALUES ('c','nope')", []);
    println!("RESULT fk_enforced={}", fk.is_err());

    // rollback
    let mut c2 = open(&path)?;
    {
        let tx = c2.transaction()?;
        tx.execute("INSERT INTO parent(id,n) VALUES ('rb', 9)", [])?;
        // dropped without commit => rollback
    }
    let cnt: i64 = c2.query_row("SELECT count(*) FROM parent WHERE id='rb'", [], |r| r.get(0))?;
    println!("RESULT rollback_works={}", cnt == 0);

    // commit
    {
        let tx = c2.transaction()?;
        tx.execute("INSERT INTO parent(id,n) VALUES ('cm', 9)", [])?;
        tx.commit()?;
    }
    let cnt: i64 = c2.query_row("SELECT count(*) FROM parent WHERE id='cm'", [], |r| r.get(0))?;
    println!("RESULT commit_works={}", cnt == 1);

    // concurrent writers (separate connections, threads)
    let t0 = Instant::now();
    let mut handles = vec![];
    for t in 0..8 {
        let p = path.clone();
        handles.push(std::thread::spawn(move || {
            let c = open(&p).unwrap();
            let mut ok = 0;
            let mut busy = 0;
            for i in 0..100 {
                match c.execute("INSERT INTO parent(id,n) VALUES (?1,?2)", params![format!("t{t}-{i}"), i as i64]) {
                    Ok(_) => ok += 1,
                    Err(_) => busy += 1,
                }
            }
            (ok, busy)
        }));
    }
    let (mut ok, mut busy) = (0, 0);
    for h in handles { let (o, b) = h.join().unwrap(); ok += o; busy += b; }
    println!("RESULT concurrent_writes ok={ok} failed={busy} elapsed_ms={}", t0.elapsed().as_millis());

    drop(c);
    drop(c2);
    // persistence across reopen
    let c3 = open(&path)?;
    let total: i64 = c3.query_row("SELECT count(*) FROM parent", [], |r| r.get(0))?;
    println!("RESULT persisted_rows={total}");
    Ok(())
}
