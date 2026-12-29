//! Property-based tests.
//!
//! The example-based suites check the cases somebody thought of. These check
//! the ones nobody did, over generated input, and they target the invariants
//! that would be *security* failures rather than merely wrong answers:
//!
//! - no user-supplied value ever reaches SQL as text;
//! - an identifier is either resolved against the live schema or refused;
//! - canonical forms are stable, so a value that round-trips does not drift.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use forgedb_core::config::DatabaseConfig;
use forgedb_db::{Database, Migration, Value};
use forgedb_sql::{Access, LogicalType, Statement, build_select, parse_query};
use proptest::prelude::*;

/// A table covering every logical type, shared by the generated cases.
const FIXTURE: &str = "CREATE TABLE items (
    id      INTEGER PRIMARY KEY,
    name    TEXT NOT NULL,
    note    TEXT,
    score   DOUBLE PRECISION,
    live    BOOLEAN,
    ref     UUID,
    at      TIMESTAMPTZ,
    day     DATE,
    payload JSONB,
    blob    BYTEA
);";

/// Opens the fixture once per process; proptest runs many cases per test.
fn fixture() -> &'static forgedb_db::Schema {
    use std::sync::OnceLock;
    static SCHEMA: OnceLock<forgedb_db::Schema> = OnceLock::new();
    SCHEMA.get_or_init(|| {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async {
            // Leaked deliberately: the directory must outlive the database for
            // the whole test binary, and this is a test harness.
            let dir = Box::leak(Box::new(tempfile::tempdir().unwrap()));
            let database = Database::open(&DatabaseConfig {
                path: dir.path().join("p.db"),
                ..Default::default()
            })
            .await
            .unwrap();
            database
                .migrate(vec![Migration {
                    version: 1,
                    name: "fixture".into(),
                    sql: FIXTURE.to_owned(),
                }])
                .await
                .unwrap();
            let schema = database.schema().await.unwrap();
            database.close().await;
            schema
        })
    })
}

/// Text that stresses the quoting and binding paths.
fn hostile_text() -> impl Strategy<Value = String> {
    prop_oneof![
        // Arbitrary text, including control characters and non-ASCII.
        ".{0,40}",
        // Shapes that would end a string literal, a statement or an identifier.
        Just("' OR 1=1 --".to_owned()),
        Just("'; DROP TABLE items; --".to_owned()),
        Just("\"; DROP TABLE items; --".to_owned()),
        Just("\\".to_owned()),
        Just("''".to_owned()),
        Just("%_".to_owned()),
        Just("\0".to_owned()),
    ]
}

proptest! {
    /// No filter value ever appears in the generated SQL.
    ///
    /// This is the invariant the whole data API rests on. The check is that
    /// the value is in `params` and *not* in `sql`, for any text at all —
    /// including text engineered to end a literal.
    #[test]
    fn a_filter_value_is_always_bound_and_never_written(text in hostile_text()) {
        let schema = fixture();
        let table = schema.table("items").unwrap();

        for operator in ["eq", "neq", "gt", "gte", "lt", "lte", "like", "ilike"] {
            let query = parse_query(
                table,
                &[("name".to_owned(), format!("{operator}.{text}"))],
                1000,
            );
            // A value the grammar refuses is fine; one it accepts must bind.
            let Ok(query) = query else { continue };
            let Ok(Statement { sql, params }) =
                build_select(table, &query, 1000, &Access::Unrestricted)
            else {
                continue;
            };

            prop_assert!(
                !params.is_empty(),
                "{operator} on {text:?} produced no bound parameter: {sql}",
            );

            // The generated SQL carries exactly one literal, and it is not the
            // caller's: `ESCAPE '\\'` is fixed text that makes a LIKE pattern's
            // wildcards escapable. Remove it, and no quote may remain —
            // nothing else is ever spliced.
            let skeleton = sql.replace("ESCAPE '\\'", "");
            prop_assert!(
                !skeleton.contains('\''),
                "{operator} on {text:?} wrote a literal into SQL: {sql}",
            );

            // For the operators that do not rewrite their operand, the value
            // itself must be among the bound parameters, byte for byte.
            if matches!(operator, "eq" | "neq" | "gt" | "gte" | "lt" | "lte") {
                prop_assert!(
                    params.iter().any(|param| {
                        matches!(param, Value::Text(bound) if bound == &text)
                    }),
                    "{operator} on {text:?} did not bind the value: {params:?}",
                );
            }
        }
    }

    /// An unknown column is refused, whatever it is called.
    #[test]
    fn an_unknown_column_never_reaches_sql(name in "[^\\s]{1,30}") {
        let schema = fixture();
        let table = schema.table("items").unwrap();
        prop_assume!(table.column(&name).is_none());
        // `*` is PostgREST's "every column", not a column name.
        prop_assume!(name != "*");

        let filtered = parse_query(table, &[(name.clone(), "eq.1".to_owned())], 1000);
        prop_assert!(filtered.is_err(), "unknown column {name:?} was accepted as a filter");

        let selected = parse_query(table, &[("select".to_owned(), name.clone())], 1000);
        prop_assert!(selected.is_err(), "unknown column {name:?} was accepted in select");

        let ordered = parse_query(table, &[("order".to_owned(), format!("{name}.asc"))], 1000);
        prop_assert!(ordered.is_err(), "unknown column {name:?} was accepted in order");
    }

    /// A column name that exists is quoted, never concatenated raw.
    #[test]
    fn a_selected_column_appears_only_inside_quotes(
        columns in proptest::collection::vec(
            proptest::sample::select(vec!["id", "name", "note", "score", "live"]),
            1..5,
        )
    ) {
        let schema = fixture();
        let table = schema.table("items").unwrap();
        let select = columns.join(",");

        let query = parse_query(table, &[("select".to_owned(), select)], 1000).unwrap();
        let Statement { sql, .. } = build_select(table, &query, 1000, &Access::Unrestricted).unwrap();

        for column in &columns {
            prop_assert!(
                sql.contains(&format!("\"{column}\"")),
                "{column} was not quoted in {sql}",
            );
        }
    }

    /// The row limit is never exceeded, whatever the caller asks for.
    #[test]
    fn the_row_cap_cannot_be_raised_from_a_request(limit in 0_u64..1_000_000) {
        let schema = fixture();
        let table = schema.table("items").unwrap();

        let Ok(query) = parse_query(table, &[("limit".to_owned(), limit.to_string())], 1000) else {
            return Ok(());
        };
        let Statement { sql, .. } =
            build_select(table, &query, 1000, &Access::Unrestricted).unwrap();

        let written: u64 = sql
            .rsplit("LIMIT ")
            .next()
            .and_then(|tail| tail.split_whitespace().next())
            .and_then(|number| number.parse().ok())
            .unwrap_or(0);
        prop_assert!(written <= 1000, "limit {limit} produced LIMIT {written}");
    }

    /// Canonicalisation is idempotent for every type.
    ///
    /// A value that changed on a second pass would mean a row rewritten by an
    /// unrelated UPDATE could stop matching a filter it used to match.
    #[test]
    fn canonicalisation_is_stable(text in hostile_text()) {
        for logical in [
            LogicalType::Text,
            LogicalType::Uuid,
            LogicalType::Timestamp,
            LogicalType::Date,
            LogicalType::Json,
        ] {
            let json = serde_json::Value::String(text.clone());
            let Ok(once) = forgedb_sql::from_json("c", logical, &json) else {
                continue;
            };
            let rendered = forgedb_sql::to_json(logical, &once);
            let Ok(twice) = forgedb_sql::from_json("c", logical, &rendered) else {
                // Refusing on the second pass would be a round-trip failure.
                prop_assert!(false, "{logical:?} rendered {once:?} into something it then refused");
                unreachable!()
            };
            prop_assert_eq!(
                format!("{once:?}"), format!("{twice:?}"),
                "{:?} is not stable for {:?}", logical, text,
            );
        }
    }

    /// An integer survives storage and rendering exactly.
    ///
    /// JSON numbers are the classic place to lose precision: a 64-bit integer
    /// that goes through an `f64` comes back changed.
    #[test]
    fn an_integer_round_trips_without_passing_through_a_float(n in any::<i64>()) {
        let json = serde_json::Value::from(n);
        let stored = forgedb_sql::from_json("c", LogicalType::Integer, &json).unwrap();
        prop_assert_eq!(stored.clone(), Value::Integer(n));

        let rendered = forgedb_sql::to_json(LogicalType::Integer, &stored);
        prop_assert_eq!(rendered.as_i64(), Some(n));
    }

    /// A float survives as its exact bits.
    #[test]
    fn a_finite_float_round_trips_bit_for_bit(bits in any::<u64>()) {
        let value = f64::from_bits(bits);
        prop_assume!(value.is_finite());

        let json = serde_json::Number::from_f64(value)
            .map(serde_json::Value::Number);
        let Some(json) = json else { return Ok(()) };

        let stored = forgedb_sql::from_json("c", LogicalType::Double, &json).unwrap();
        let Value::Real(back) = stored else {
            prop_assert!(false, "a double did not store as a real");
            unreachable!()
        };
        prop_assert_eq!(back.to_bits(), value.to_bits());
    }

    /// Bytes survive the hex round trip exactly.
    #[test]
    fn bytes_round_trip(bytes in proptest::collection::vec(any::<u8>(), 0..64)) {
        let stored = Value::Blob(bytes.clone());
        let rendered = forgedb_sql::to_json(LogicalType::Bytea, &stored);
        let back = forgedb_sql::from_json("c", LogicalType::Bytea, &rendered).unwrap();
        prop_assert_eq!(back, Value::Blob(bytes));
    }

    /// A migration's checksum changes whenever its SQL does.
    ///
    /// The drift check is only as good as this: two different migrations that
    /// hashed alike would let an edited file pass unnoticed.
    #[test]
    fn a_migration_checksum_tracks_its_sql(a in ".{0,60}", b in ".{0,60}") {
        let one = Migration { version: 1, name: "m".into(), sql: a.clone() };
        let two = Migration { version: 1, name: "m".into(), sql: b.clone() };

        prop_assert_eq!(one.checksum(), one.checksum(), "a checksum must be stable");
        if a == b {
            prop_assert_eq!(one.checksum(), two.checksum());
        } else {
            prop_assert_ne!(
                one.checksum(), two.checksum(),
                "different SQL hashed alike: {:?} and {:?}", a, b,
            );
        }
    }
}
