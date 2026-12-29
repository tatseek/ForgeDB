//! How values are rendered for transfer and for comparison.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use forgedb_db::Value;
use forgedb_migrate::pgtype::PostgresType;
use forgedb_migrate::value::{canonical_json, normalise_target, to_comparison, to_parameter};

#[test]
fn null_is_null_in_both_renderings() {
    for target in [
        PostgresType::Text,
        PostgresType::BigInt,
        PostgresType::Jsonb,
    ] {
        assert_eq!(to_parameter(target, &Value::Null), None);
        assert_eq!(to_comparison(target, &Value::Null), None);
    }
}

#[test]
fn booleans_become_words_rather_than_digits() {
    assert_eq!(
        to_parameter(PostgresType::Boolean, &Value::Integer(1)).as_deref(),
        Some("true")
    );
    assert_eq!(
        to_parameter(PostgresType::Boolean, &Value::Integer(0)).as_deref(),
        Some("false")
    );
    // SQLite stores 0 and 1; anything else is still truthy, as it is in SQLite.
    assert_eq!(
        to_parameter(PostgresType::Boolean, &Value::Integer(7)).as_deref(),
        Some("true")
    );
}

#[test]
fn bytes_are_hex_with_a_prefix_to_send_and_without_one_to_compare() {
    let value = Value::Blob(vec![0xde, 0xad, 0xbe, 0xef]);
    assert_eq!(
        to_parameter(PostgresType::Bytea, &value).as_deref(),
        Some("\\xdeadbeef"),
        "bytea_in wants the \\x form",
    );
    assert_eq!(
        to_comparison(PostgresType::Bytea, &value).as_deref(),
        Some("deadbeef"),
        "encode(col,'hex') produces no prefix",
    );
}

#[test]
fn floats_are_compared_as_bits_not_as_decimal_strings() {
    // The whole reason for a separate comparison rendering. Two engines
    // printing the same double can disagree in the last digit or on the
    // exponent form; the bits cannot disagree.
    let value = Value::Real(0.1 + 0.2);
    let comparison = to_comparison(PostgresType::DoublePrecision, &value).unwrap();
    assert_eq!(comparison, format!("{:016x}", (0.1_f64 + 0.2).to_bits()));
    assert_eq!(comparison.len(), 16);

    assert_eq!(
        to_comparison(PostgresType::DoublePrecision, &Value::Real(1.0)).as_deref(),
        Some("3ff0000000000000"),
    );
    assert_eq!(
        to_comparison(PostgresType::DoublePrecision, &Value::Real(-0.0)).as_deref(),
        Some("8000000000000000"),
        "negative zero is a different bit pattern and must not be lost",
    );
}

#[test]
fn non_finite_floats_are_named_the_way_postgresql_names_them() {
    assert_eq!(
        to_parameter(PostgresType::DoublePrecision, &Value::Real(f64::INFINITY)).as_deref(),
        Some("Infinity"),
    );
    assert_eq!(
        to_parameter(
            PostgresType::DoublePrecision,
            &Value::Real(f64::NEG_INFINITY)
        )
        .as_deref(),
        Some("-Infinity"),
    );
    assert_eq!(
        to_parameter(PostgresType::DoublePrecision, &Value::Real(f64::NAN)).as_deref(),
        Some("NaN"),
    );
}

#[test]
fn a_float_round_trips_through_its_text_form() {
    // What `to_parameter` emits must parse back to the same bits, or the
    // transfer loses precision that the comparison would then catch.
    for value in [
        0.1,
        1.0 / 3.0,
        f64::MAX,
        f64::MIN_POSITIVE,
        1e300,
        -2.5e-17,
        12345.6789,
    ] {
        let text = to_parameter(PostgresType::DoublePrecision, &Value::Real(value)).unwrap();
        let parsed: f64 = text
            .parse()
            .unwrap_or_else(|_| panic!("`{text}` should parse"));
        assert_eq!(
            parsed.to_bits(),
            value.to_bits(),
            "{value} rendered as `{text}`"
        );
    }
}

#[test]
fn timestamps_render_the_way_postgresql_prints_them() {
    let stored = Value::Text("2026-12-28T17:24:09.500000+00:00".to_owned());
    assert_eq!(
        to_parameter(PostgresType::TimestampTz, &stored).as_deref(),
        Some("2026-12-28T17:24:09.5+00:00"),
        "trailing zeros in the fraction are trimmed, as PostgreSQL trims them",
    );
    assert_eq!(
        to_comparison(PostgresType::TimestampTz, &stored),
        to_parameter(PostgresType::TimestampTz, &stored),
    );

    let whole = Value::Text("2026-12-28T17:24:09.000000+00:00".to_owned());
    assert_eq!(
        to_parameter(PostgresType::Timestamp, &whole).as_deref(),
        Some("2026-12-28T17:24:09+00:00"),
        "a zero fraction is omitted entirely",
    );
}

#[test]
fn json_is_compared_after_both_sides_are_canonicalised() {
    // `jsonb` reorders keys and drops whitespace on the way in. That is a
    // documented difference, not a failed transfer, so both sides are reduced
    // to one spelling before being compared.
    let written = Value::Text(r#"{"b": [1, 2], "a": "x"}"#.to_owned());
    let source = to_comparison(PostgresType::Jsonb, &written).unwrap();
    let returned = normalise_target(PostgresType::Jsonb, r#"{"a": "x", "b": [1, 2]}"#);

    assert_eq!(source, returned);
    assert_eq!(source, r#"{"a":"x","b":[1,2]}"#);
}

#[test]
fn canonicalising_json_sorts_keys_at_every_depth_and_leaves_arrays_alone() {
    assert_eq!(
        canonical_json(r#"{"z":{"y":1,"x":2},"a":[{"d":1,"c":2}]}"#),
        r#"{"a":[{"c":2,"d":1}],"z":{"x":2,"y":1}}"#,
    );
    assert_eq!(
        canonical_json("[3,1,2]"),
        "[3,1,2]",
        "array order is data and must not be touched",
    );
    assert_eq!(canonical_json("null"), "null");
    assert_eq!(
        canonical_json("not json at all"),
        "not json at all",
        "unparseable text is compared byte for byte rather than being discarded",
    );
}

#[test]
fn text_is_not_normalised_and_cannot_be_confused_with_json() {
    let text = r#"{"b":1,"a":2}"#;
    assert_eq!(
        normalise_target(PostgresType::Text, text),
        text,
        "a text column holding JSON-shaped text is still text",
    );
}

#[test]
fn an_empty_string_and_a_null_do_not_render_alike() {
    assert_eq!(
        to_comparison(PostgresType::Text, &Value::Text(String::new())).as_deref(),
        Some("")
    );
    assert_eq!(to_comparison(PostgresType::Text, &Value::Null), None);
}
