//! Compares ForgeDB's type rendering against PostgreSQL's own output.
//!
//! The fixture in `tests/fixtures/postgres_types.json` was captured from a real
//! PostgreSQL instance by `scripts/capture-postgres-fixtures.sh`, which records
//! the server version. Nothing here is hand-written reference data.
//!
//! Where ForgeDB deliberately differs, the difference is listed in
//! `KNOWN_DIFFERENCES` with a reason, and the test asserts that the difference
//! is exactly the one documented — so a deviation cannot appear unnoticed.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use forgedb_sql::{LogicalType, from_json, to_json};
use serde_json::{Value as JsonValue, json};

const FIXTURE: &str = include_str!("fixtures/postgres_types.json");

/// Cases where ForgeDB's *value* deliberately differs from PostgreSQL's.
///
/// Empty today: ForgeDB matches PostgreSQL on every captured case. The one
/// documented deviation is jsonb key *ordering*, which is not a difference in
/// value and so is covered by its own test below — JSON object comparison is
/// order-insensitive and would never surface it here.
fn known_difference(_kind: &str, _input: &str) -> Option<(&'static str, &'static str)> {
    None
}

#[derive(Debug)]
struct Case {
    kind: String,
    input: String,
    output: String,
}

fn cases() -> Vec<Case> {
    let fixture: JsonValue = serde_json::from_str(FIXTURE).expect("fixture parses");
    fixture["cases"]
        .as_array()
        .expect("cases is an array")
        .iter()
        .map(|case| Case {
            kind: case["kind"].as_str().expect("kind").to_owned(),
            input: case["input"].as_str().expect("input").to_owned(),
            output: case["output"].as_str().expect("output").to_owned(),
        })
        .collect()
}

/// What ForgeDB produces for a case, or `None` if the kind is not a round trip.
fn forgedb_output(case: &Case) -> Option<JsonValue> {
    let logical = match case.kind.as_str() {
        "uuid" => LogicalType::Uuid,
        "boolean" => LogicalType::Boolean,
        "timestamptz" => LogicalType::Timestamp,
        "date" => LogicalType::Date,
        "bytea" => LogicalType::Bytea,
        "bigint" => LogicalType::Integer,
        "json" | "jsonb" => LogicalType::Json,
        _ => return None,
    };

    // PostgreSQL's casts accept text for every type; ForgeDB's JSON input is
    // typed, so feed each case the way a client would send it.
    let input = match logical {
        LogicalType::Boolean => match case.input.as_str() {
            "true" | "t" | "1" => json!(true),
            "false" | "f" | "0" => json!(false),
            other => panic!("unexpected boolean fixture input {other}"),
        },
        LogicalType::Integer => json!(case.input.parse::<i64>().expect("integer fixture")),
        LogicalType::Json => serde_json::from_str(&case.input).expect("json fixture"),
        _ => json!(case.input),
    };

    let stored = from_json("c", logical, &input)
        .unwrap_or_else(|error| panic!("{} `{}` rejected: {error}", case.kind, case.input));
    Some(to_json(logical, &stored))
}

#[test]
fn forgedb_matches_postgresql_except_where_documented() {
    let fixture: JsonValue = serde_json::from_str(FIXTURE).expect("fixture parses");
    let version = fixture["postgres_version"]
        .as_str()
        .expect("version recorded");
    assert!(
        !version.is_empty(),
        "the fixture must record which PostgreSQL produced it"
    );

    let mut matched = 0;
    let mut documented = 0;

    for case in cases() {
        let Some(ours) = forgedb_output(&case) else {
            continue;
        };
        let theirs: JsonValue =
            serde_json::from_str(&case.output).expect("postgres output is json");

        if ours == theirs {
            assert!(
                known_difference(&case.kind, &case.input).is_none(),
                "{} `{}` is listed as a known difference but now matches; remove the entry",
                case.kind,
                case.input,
            );
            matched += 1;
            continue;
        }

        let Some((summary, _reason)) = known_difference(&case.kind, &case.input) else {
            panic!(
                "{} `{}`\n  postgres {version}: {theirs}\n  forgedb:           {ours}\n\
                 \nIf this difference is intended, add it to KNOWN_DIFFERENCES with a reason.",
                case.kind, case.input,
            );
        };
        documented += 1;
        eprintln!(
            "known difference — {} `{}`: {summary}",
            case.kind, case.input
        );
    }

    assert!(
        matched >= 20,
        "expected real coverage, only {matched} cases compared"
    );
    eprintln!(
        "matched {matched} cases against postgres {version}, {documented} documented differences"
    );
}

#[test]
fn uuid_canonicalisation_matches_postgresql_exactly() {
    for case in cases().iter().filter(|case| case.kind == "uuid") {
        let ours = forgedb_output(case).expect("uuid round trip");
        let theirs: JsonValue = serde_json::from_str(&case.output).expect("json");
        assert_eq!(ours, theirs, "uuid `{}`", case.input);
    }
}

#[test]
fn timestamp_rendering_matches_postgresql_exactly() {
    let compared = cases()
        .iter()
        .filter(|case| case.kind == "timestamptz")
        .map(|case| {
            let ours = forgedb_output(case).expect("timestamp round trip");
            let theirs: JsonValue = serde_json::from_str(&case.output).expect("json");
            assert_eq!(
                ours, theirs,
                "timestamptz `{}`: ForgeDB must render exactly as PostgreSQL does",
                case.input,
            );
        })
        .count();
    assert_eq!(compared, 8, "all timestamp cases should be compared");
}

#[test]
fn bytea_rendering_matches_postgresql_exactly() {
    for case in cases().iter().filter(|case| case.kind == "bytea") {
        let ours = forgedb_output(case).expect("bytea round trip");
        let theirs: JsonValue = serde_json::from_str(&case.output).expect("json");
        assert_eq!(ours, theirs, "bytea `{}`", case.input);
    }
}

/// ForgeDB preserves the key order the client sent, which is what PostgreSQL's
/// `json` type does. PostgreSQL's `jsonb` reorders keys by length and then
/// bytes; ForgeDB does not reproduce that, because it would mean rewriting a
/// document the client supplied for no semantic gain.
///
/// Comparing parsed values cannot show this — JSON object equality ignores order
/// — so the comparison here is on the serialised form.
#[test]
fn jsonb_key_ordering_is_the_one_documented_deviation() {
    let all = cases();
    let jsonb: Vec<&Case> = all.iter().filter(|case| case.kind == "jsonb").collect();
    assert!(!jsonb.is_empty(), "the fixture must carry jsonb cases");

    for case in jsonb {
        let document: JsonValue = serde_json::from_str(&case.input).expect("fixture input");
        let stored = from_json("doc", LogicalType::Json, &document).unwrap();
        let ours = to_json(LogicalType::Json, &stored);

        // Semantically identical ...
        let theirs: JsonValue = serde_json::from_str(&case.output).expect("postgres output");
        assert_eq!(ours, theirs, "jsonb `{}` must agree in value", case.input);

        // ... but ForgeDB keeps the client's order.
        let our_keys: Vec<&String> = ours.as_object().expect("object").keys().collect();
        let their_keys: Vec<&String> = theirs.as_object().expect("object").keys().collect();
        let sent_keys: Vec<&String> = document.as_object().expect("object").keys().collect();

        assert_eq!(
            our_keys, sent_keys,
            "ForgeDB preserves the order the client sent"
        );
        assert_ne!(
            our_keys, their_keys,
            "this fixture case is here because PostgreSQL reorders it; if it no longer \
             does, move the case or drop this test",
        );
    }
}

/// PostgreSQL's non-binary `json` type preserves key order, and ForgeDB agrees
/// with it exactly.
#[test]
fn json_key_ordering_matches_postgresqls_json_type() {
    for case in cases().iter().filter(|case| case.kind == "json") {
        let document: JsonValue = serde_json::from_str(&case.input).expect("fixture input");
        let stored = from_json("doc", LogicalType::Json, &document).unwrap();
        let ours = to_json(LogicalType::Json, &stored);
        let theirs: JsonValue = serde_json::from_str(&case.output).expect("postgres output");

        assert_eq!(
            ours.as_object().expect("object").keys().collect::<Vec<_>>(),
            theirs
                .as_object()
                .expect("object")
                .keys()
                .collect::<Vec<_>>(),
            "json `{}`",
            case.input,
        );
    }
}

/// The stored form is fixed width so that SQLite's lexicographic TEXT
/// comparison agrees with chronological order. This is the property that the
/// PostgreSQL-matching render form must not break.
#[test]
fn stored_timestamps_are_fixed_width_and_sort_chronologically() {
    let inputs = [
        "2026-12-28T17:24:09.5Z",
        "2026-12-28T17:24:09Z",
        "2026-12-28T17:24:09.123456Z",
        "2025-12-31T23:59:59.999999Z",
    ];

    let mut stored: Vec<String> = inputs
        .iter()
        .map(
            |input| match from_json("at", LogicalType::Timestamp, &json!(input)).unwrap() {
                forgedb_db::Value::Text(text) => text,
                other => panic!("expected text, got {other:?}"),
            },
        )
        .collect();

    let width = stored[0].len();
    assert!(
        stored.iter().all(|value| value.len() == width),
        "stored form must be fixed width"
    );

    stored.sort();
    assert_eq!(
        stored,
        vec![
            "2025-12-31T23:59:59.999999+00:00",
            "2026-12-28T17:24:09.000000+00:00",
            "2026-12-28T17:24:09.123456+00:00",
            "2026-12-28T17:24:09.500000+00:00",
        ],
        "a bare second must sort before a fractional one in the same second",
    );
}
