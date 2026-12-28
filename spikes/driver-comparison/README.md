# Driver comparison spike

Reproduction code for the embedded-driver decision recorded in
[`../../docs/DECISIONS.md`](../../docs/DECISIONS.md) (ADR-0002).

Each directory is an **independent** Cargo workspace. They cannot be members of
one workspace: `rusqlite` 0.44 and `sqlx-sqlite` 0.9 both link the native
`sqlite3` library through incompatible `libsqlite3-sys` versions, and Cargo
rejects the graph. That incompatibility is itself one of the spike's findings.

Each binary performs the same scenario against a local database file:

1. open the file and set `journal_mode=WAL`, `foreign_keys=ON`, `busy_timeout=5000`
2. create a parent/child schema with a foreign key
3. insert through a bound parameter and read the value back
4. attempt a foreign-key violation
5. roll back a transaction, then commit one
6. run 8 concurrent writers × 100 inserts each
7. reopen the file and count the rows

## Running

```bash
mkdir -p dbs
for p in rusqlite sqlx libsql; do
  (cd "spike-$p" && cargo build --release)
  "./spike-$p/target/release/spike-$p" "$(pwd)/dbs"
done
```

Results are not checked in. Re-run on your own hardware and record the
environment alongside any numbers you quote.
