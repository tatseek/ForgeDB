//! Unit tests for the PostgreSQL-facing type mapping.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use forgedb_db::Value;
use forgedb_sql::{LogicalType, from_json, to_json};
use serde_json::json;

fn parse(declared: &str) -> Option<LogicalType> {
    LogicalType::from_declared(declared)
}

#[test]
fn declared_types_map_to_logical_types() {
    assert_eq!(parse("TEXT"), Some(LogicalType::Text));
    assert_eq!(
        parse("varchar(255)"),
        Some(LogicalType::Text),
        "qualifiers are ignored"
    );
    assert_eq!(parse("BIGINT"), Some(LogicalType::Integer));
    assert_eq!(parse("serial"), Some(LogicalType::Integer));
    assert_eq!(parse("BOOLEAN"), Some(LogicalType::Boolean));
    assert_eq!(parse("bool"), Some(LogicalType::Boolean));
    assert_eq!(parse("UUID"), Some(LogicalType::Uuid));
    assert_eq!(parse("jsonb"), Some(LogicalType::Json));
    assert_eq!(parse("TIMESTAMPTZ"), Some(LogicalType::Timestamp));
    assert_eq!(parse("DATE"), Some(LogicalType::Date));
    assert_eq!(parse("BYTEA"), Some(LogicalType::Bytea));
    assert_eq!(parse("DOUBLE PRECISION"), Some(LogicalType::Double));
}

#[test]
fn unmapped_types_are_rejected_not_guessed() {
    // NUMERIC is exact in PostgreSQL and has no SQLite equivalent; silently
    // treating it as a float would lose precision during migration.
    assert_eq!(parse("NUMERIC"), None);
    assert_eq!(parse("DECIMAL(10,2)"), None);
    assert_eq!(parse("MONEY"), None);
    assert_eq!(parse("INET"), None);
    assert_eq!(parse("TEXT[]"), None, "arrays are not supported");
    assert_eq!(
        parse(""),
        None,
        "an undeclared type is not a supported type"
    );
}

#[test]
fn uuids_are_canonicalised_the_way_postgresql_does() {
    let canonical = "550e8400-e29b-41d4-a716-446655440000";
    for input in [
        "550e8400-e29b-41d4-a716-446655440000",
        "550E8400-E29B-41D4-A716-446655440000",
        "550e8400e29b41d4a716446655440000",
        "{550e8400-e29b-41d4-a716-446655440000}",
    ] {
        assert_eq!(
            from_json("id", LogicalType::Uuid, &json!(input)).unwrap(),
            Value::Text(canonical.to_owned()),
            "`{input}` should canonicalise",
        );
    }
}

#[test]
fn malformed_uuids_are_rejected() {
    for input in [
        "not-a-uuid",
        "550e8400-e29b-41d4-a716",
        "550e8400-e29b-41d4-a716-44665544000",
        "550e8400-e29b-41d4-a716-4466554400zz",
        "550e8400-e29b-41d4-a7164-46655440000",
    ] {
        assert!(
            from_json("id", LogicalType::Uuid, &json!(input)).is_err(),
            "`{input}` should be rejected",
        );
    }
}

#[test]
fn booleans_store_as_integers_and_render_as_json_booleans() {
    assert_eq!(
        from_json("f", LogicalType::Boolean, &json!(true)).unwrap(),
        Value::Integer(1)
    );
    assert_eq!(
        from_json("f", LogicalType::Boolean, &json!(false)).unwrap(),
        Value::Integer(0)
    );
    assert_eq!(
        to_json(LogicalType::Boolean, &Value::Integer(1)),
        json!(true)
    );
    assert_eq!(
        to_json(LogicalType::Boolean, &Value::Integer(0)),
        json!(false)
    );

    // A boolean column must not silently accept 1/0 or "true" as JSON input.
    assert!(from_json("f", LogicalType::Boolean, &json!(1)).is_err());
    assert!(from_json("f", LogicalType::Boolean, &json!("true")).is_err());
}

#[test]
fn json_columns_round_trip_as_structure_not_text() {
    let document = json!({"b": [1, 2], "a": "x"});
    let stored = from_json("doc", LogicalType::Json, &document).unwrap();
    assert!(matches!(stored, Value::Text(_)), "stored as text");
    assert_eq!(
        to_json(LogicalType::Json, &stored),
        document,
        "read back as structure"
    );
}

#[test]
fn timestamps_canonicalise_to_utc() {
    // The stored form is fixed width, with the fraction always present, so that
    // SQLite's lexicographic TEXT comparison agrees with chronological order.
    // `to_json` trims it back to PostgreSQL's rendering on the way out.
    let cases = [
        ("2026-12-28T17:24:09Z", "2026-12-28T17:24:09.000000+00:00"),
        ("2026-12-28 17:24:09", "2026-12-28T17:24:09.000000+00:00"),
        (
            "2026-12-28T17:24:09+00:00",
            "2026-12-28T17:24:09.000000+00:00",
        ),
        // Offsets are converted, not recorded.
        (
            "2026-12-28T12:24:09-05:00",
            "2026-12-28T17:24:09.000000+00:00",
        ),
        (
            "2026-12-28T22:54:09+05:30",
            "2026-12-28T17:24:09.000000+00:00",
        ),
        // Crossing midnight rolls the date.
        (
            "2026-12-28T23:30:00-01:00",
            "2026-12-29T00:30:00.000000+00:00",
        ),
        (
            "2026-01-01T00:30:00+01:00",
            "2025-12-31T23:30:00.000000+00:00",
        ),
        // Microsecond resolution, truncated rather than rounded.
        (
            "2026-12-28T17:24:09.123456Z",
            "2026-12-28T17:24:09.123456+00:00",
        ),
        (
            "2026-12-28T17:24:09.1234567Z",
            "2026-12-28T17:24:09.123456+00:00",
        ),
        ("2026-12-28T17:24:09.5Z", "2026-12-28T17:24:09.500000+00:00"),
    ];
    for (input, expected) in cases {
        assert_eq!(
            from_json("at", LogicalType::Timestamp, &json!(input)).unwrap(),
            Value::Text(expected.to_owned()),
            "`{input}`",
        );
    }
}

#[test]
fn timestamps_render_the_way_postgresql_renders_them() {
    let cases = [
        ("2026-12-28T17:24:09Z", "2026-12-28T17:24:09+00:00"),
        ("2026-12-28T17:24:09.5Z", "2026-12-28T17:24:09.5+00:00"),
        (
            "2026-12-28T17:24:09.123456Z",
            "2026-12-28T17:24:09.123456+00:00",
        ),
        ("2026-12-28T17:24:09.100Z", "2026-12-28T17:24:09.1+00:00"),
    ];
    for (input, expected) in cases {
        let stored = from_json("at", LogicalType::Timestamp, &json!(input)).unwrap();
        assert_eq!(
            to_json(LogicalType::Timestamp, &stored),
            json!(expected),
            "`{input}`"
        );
    }
}

#[test]
fn malformed_timestamps_are_rejected() {
    for input in [
        "not a time",
        "2026-13-01T00:00:00Z",
        "2026-12-32T00:00:00Z",
        "2026-02-30T00:00:00Z",
        "2026-12-28T25:00:00Z",
        "2026-12-28T00:61:00Z",
        "2026-12-28T00:00:00+99:00",
        "2026-12-28",
    ] {
        assert!(
            from_json("at", LogicalType::Timestamp, &json!(input)).is_err(),
            "`{input}` should be rejected",
        );
    }
}

#[test]
fn canonical_timestamps_sort_chronologically_as_text() {
    // This is the point of canonicalising: SQLite compares TEXT
    // lexicographically, so range filters are only correct if every stored
    // value has the same shape.
    let mut stored: Vec<String> = [
        "2026-01-02T00:00:00Z",
        "2025-12-31T23:59:59Z",
        "2026-01-01T12:00:00Z",
    ]
    .iter()
    .map(
        |input| match from_json("at", LogicalType::Timestamp, &json!(input)).unwrap() {
            Value::Text(text) => text,
            other => panic!("expected text, got {other:?}"),
        },
    )
    .collect();
    stored.sort();
    assert_eq!(
        stored,
        vec![
            "2025-12-31T23:59:59.000000+00:00",
            "2026-01-01T12:00:00.000000+00:00",
            "2026-01-02T00:00:00.000000+00:00",
        ],
    );
}

#[test]
fn dates_validate_month_length_and_leap_years() {
    assert!(
        from_json("d", LogicalType::Date, &json!("2024-02-29")).is_ok(),
        "2024 is a leap year"
    );
    assert!(from_json("d", LogicalType::Date, &json!("2025-02-29")).is_err());
    assert!(
        from_json("d", LogicalType::Date, &json!("2000-02-29")).is_ok(),
        "divisible by 400"
    );
    assert!(
        from_json("d", LogicalType::Date, &json!("1900-02-29")).is_err(),
        "divisible by 100"
    );
    assert!(from_json("d", LogicalType::Date, &json!("2026-04-31")).is_err());
}

#[test]
fn bytea_uses_the_postgresql_hex_form() {
    let stored = from_json("b", LogicalType::Bytea, &json!("\\xdeadbeef")).unwrap();
    assert_eq!(stored, Value::Blob(vec![0xde, 0xad, 0xbe, 0xef]));
    assert_eq!(to_json(LogicalType::Bytea, &stored), json!("\\xdeadbeef"));

    assert_eq!(
        to_json(LogicalType::Bytea, &Value::Blob(Vec::new())),
        json!("\\x"),
        "an empty blob renders as the bare prefix, as PostgreSQL does",
    );

    for bad in ["deadbeef", "\\xdeadbee", "\\xzz"] {
        assert!(
            from_json("b", LogicalType::Bytea, &json!(bad)).is_err(),
            "`{bad}`"
        );
    }
}

#[test]
fn integers_reject_lossy_and_wrong_shaped_input() {
    assert_eq!(
        from_json("n", LogicalType::Integer, &json!(42)).unwrap(),
        Value::Integer(42)
    );
    assert!(from_json("n", LogicalType::Integer, &json!(u64::MAX)).is_err());
    assert!(from_json("n", LogicalType::Integer, &json!(1.5)).is_err());
    assert!(from_json("n", LogicalType::Integer, &json!(true)).is_err());
    assert!(from_json("n", LogicalType::Integer, &json!("42")).is_err());
}

#[test]
fn text_columns_do_not_accept_other_json_types() {
    assert!(from_json("t", LogicalType::Text, &json!(42)).is_err());
    assert!(from_json("t", LogicalType::Text, &json!(true)).is_err());
    assert!(from_json("t", LogicalType::Text, &json!({"a": 1})).is_err());
}

#[test]
fn null_is_accepted_by_every_type() {
    for logical in [
        LogicalType::Text,
        LogicalType::Integer,
        LogicalType::Boolean,
        LogicalType::Uuid,
        LogicalType::Json,
        LogicalType::Timestamp,
        LogicalType::Date,
        LogicalType::Bytea,
    ] {
        assert_eq!(from_json("c", logical, &json!(null)).unwrap(), Value::Null);
        assert_eq!(to_json(logical, &Value::Null), json!(null));
    }
}
