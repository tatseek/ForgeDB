//! Rendering a stored value for the target, and for comparison with it.
//!
//! Two renderings, for two different jobs.
//!
//! [`to_parameter`] produces text PostgreSQL will parse back into the same
//! value. It is what the transfer sends.
//!
//! [`to_comparison`] produces text chosen to be byte-identical to what
//! [`PostgresType::canonical_sql`] asks PostgreSQL to emit for the same value.
//! It is what the verification hashes. The two differ wherever printing a value
//! is ambiguous: a float is compared as IEEE-754 bits rather than as a decimal
//! string, because "does Rust print this float the way PostgreSQL does" is not
//! a question a data-integrity check should depend on.

use forgedb_db::Value;
use forgedb_sql::{encode_hex, render_timestamp};
use serde_json::Value as JsonValue;

use crate::pgtype::PostgresType;

/// Renders a value as text PostgreSQL will parse into the same value.
///
/// `None` is SQL NULL. A value whose storage class disagrees with the column's
/// declared type — which SQLite permits — is passed through as its own class
/// and left for PostgreSQL to refuse. That is deliberate: a second type checker
/// here could only disagree with the target, and the target is the authority.
pub fn to_parameter(target: PostgresType, value: &Value) -> Option<String> {
    Some(match (target, value) {
        (_, Value::Null) => return None,

        (PostgresType::Boolean, Value::Integer(n)) => {
            if *n == 0 {
                "false".to_owned()
            } else {
                "true".to_owned()
            }
        }

        (PostgresType::Bytea, Value::Blob(bytes)) => encode_hex(bytes),

        (PostgresType::DoublePrecision, Value::Real(number)) => render_float(*number),
        (PostgresType::DoublePrecision, Value::Integer(number)) => number.to_string(),

        (PostgresType::Timestamp | PostgresType::TimestampTz, Value::Text(text)) => {
            render_timestamp(text)
        }

        (_, Value::Integer(number)) => number.to_string(),
        (_, Value::Real(number)) => render_float(*number),
        (_, Value::Text(text)) => text.clone(),
        (_, Value::Blob(bytes)) => encode_hex(bytes),
    })
}

/// Renders a value for byte-exact comparison with PostgreSQL's own output.
///
/// Must stay in step with [`PostgresType::canonical_sql`]; the two are a pair,
/// and a change to either without the other turns verification into noise.
pub fn to_comparison(target: PostgresType, value: &Value) -> Option<String> {
    Some(match (target, value) {
        (_, Value::Null) => return None,

        // `encode(float8send(col), 'hex')` on the other side: the same 64 bits,
        // written the same way, with no decimal rendering in between.
        (PostgresType::DoublePrecision, Value::Real(number)) => {
            format!("{:016x}", number.to_bits())
        }
        (PostgresType::DoublePrecision, Value::Integer(number)) => {
            #[allow(clippy::cast_precision_loss, reason = "the target column is float8")]
            let as_float = *number as f64;
            format!("{:016x}", as_float.to_bits())
        }

        // `encode(col, 'hex')` has no `\x` prefix.
        (PostgresType::Bytea, Value::Blob(bytes)) => {
            encode_hex(bytes).trim_start_matches("\\x").to_owned()
        }

        (PostgresType::Boolean, Value::Integer(n)) => {
            if *n == 0 {
                "false".to_owned()
            } else {
                "true".to_owned()
            }
        }

        (PostgresType::Timestamp | PostgresType::TimestampTz, Value::Text(text)) => {
            render_timestamp(text)
        }

        (PostgresType::Json | PostgresType::Jsonb, Value::Text(text)) => canonical_json(text),

        (_, Value::Integer(number)) => number.to_string(),
        (_, Value::Real(number)) => render_float(*number),
        (_, Value::Text(text)) => text.clone(),
        (_, Value::Blob(bytes)) => encode_hex(bytes).trim_start_matches("\\x").to_owned(),
    })
}

/// Normalises what PostgreSQL returned for a column, before comparison.
///
/// Only JSON needs it. `jsonb` reorders keys and drops insignificant
/// whitespace on the way in — a documented difference, recorded in
/// `COMPATIBILITY.md`, not a failed transfer — so both sides are reduced to one
/// canonical spelling first.
pub fn normalise_target(target: PostgresType, text: &str) -> String {
    if target.needs_json_normalisation() {
        canonical_json(text)
    } else {
        text.to_owned()
    }
}

/// Re-serialises JSON with object keys in sorted order and no whitespace.
///
/// Text that is not valid JSON is returned untouched: the comparison then still
/// happens, byte for byte, which is the right outcome for a column holding
/// something other than what it claims.
pub fn canonical_json(text: &str) -> String {
    let Ok(parsed) = serde_json::from_str::<JsonValue>(text) else {
        return text.to_owned();
    };
    let mut rendered = String::new();
    write_canonical(&parsed, &mut rendered);
    rendered
}

fn write_canonical(value: &JsonValue, out: &mut String) {
    match value {
        JsonValue::Object(map) => {
            let mut keys: Vec<&String> = map.keys().collect();
            keys.sort();
            out.push('{');
            for (position, key) in keys.iter().enumerate() {
                if position > 0 {
                    out.push(',');
                }
                out.push_str(&JsonValue::String((*key).clone()).to_string());
                out.push(':');
                if let Some(child) = map.get(*key) {
                    write_canonical(child, out);
                }
            }
            out.push('}');
        }
        JsonValue::Array(items) => {
            out.push('[');
            for (position, item) in items.iter().enumerate() {
                if position > 0 {
                    out.push(',');
                }
                write_canonical(item, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

/// Renders a float as text PostgreSQL parses back to the same value.
///
/// Rust's `Display` already produces the shortest string that round-trips. The
/// three values that have no decimal spelling are named the way PostgreSQL
/// names them.
fn render_float(number: f64) -> String {
    if number.is_nan() {
        return "NaN".to_owned();
    }
    if number.is_infinite() {
        return if number.is_sign_negative() {
            "-Infinity".to_owned()
        } else {
            "Infinity".to_owned()
        };
    }
    number.to_string()
}
