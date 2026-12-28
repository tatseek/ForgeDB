//! Conversion between JSON and the database's neutral value type.
//!
//! This is the *storage-class* mapping only: JSON string to TEXT, JSON number
//! to INTEGER or REAL, and so on. The richer PostgreSQL-facing mapping — UUID,
//! JSONB, timestamps — is a separate layer and a later milestone; nothing here
//! should be mistaken for it.

use forgedb_db::Value;
use serde_json::{Number, Value as JsonValue};

use crate::error::ApiError;

/// Converts a stored value into JSON.
///
/// Blobs have no natural JSON form. They are rendered as an object tagged with
/// their encoding rather than as a bare string, so a client can never mistake
/// an encoded blob for text that happened to look like base64.
pub fn to_json(value: &Value) -> JsonValue {
    match value {
        Value::Null => JsonValue::Null,
        Value::Integer(n) => JsonValue::Number(Number::from(*n)),
        Value::Real(f) => Number::from_f64(*f).map_or(JsonValue::Null, JsonValue::Number),
        Value::Text(text) => JsonValue::String(text.clone()),
        Value::Blob(bytes) => {
            let hex: String = bytes.iter().map(|byte| format!("{byte:02x}")).collect();
            serde_json::json!({ "encoding": "hex", "data": hex })
        }
    }
}

/// Converts a JSON value supplied by a client into a storable value.
///
/// Objects and arrays are rejected rather than silently serialised to text:
/// accepting them would imply JSON column support that does not exist yet, and
/// a client would have no way to tell the difference.
pub fn from_json(column: &str, value: &JsonValue) -> Result<Value, ApiError> {
    Ok(match value {
        JsonValue::Null => Value::Null,
        JsonValue::Bool(b) => Value::Integer(i64::from(*b)),
        JsonValue::String(text) => Value::Text(text.clone()),
        JsonValue::Number(number) => {
            // Order matters. `as_f64` succeeds for a u64 above i64::MAX by
            // converting it lossily, so the float branch must be reached only
            // for numbers that really are floats.
            if let Some(n) = number.as_i64() {
                Value::Integer(n)
            } else if number.is_f64() {
                #[allow(clippy::expect_used, reason = "is_f64 guarantees as_f64 succeeds")]
                Value::Real(number.as_f64().expect("is_f64 was just checked"))
            } else {
                return Err(ApiError::invalid_body(format!(
                    "field `{column}` is a number outside the supported 64-bit signed range"
                ))
                .with_hint("send it as a string if the exact value matters"));
            }
        }
        JsonValue::Array(_) | JsonValue::Object(_) => {
            return Err(ApiError::invalid_body(format!(
                "field `{column}` is a nested value, which is not supported yet"
            ))
            .into_hinted());
        }
    })
}

impl ApiError {
    fn into_hinted(self) -> Self {
        self.with_hint("send a string, number, boolean or null; JSON column support is planned")
    }
}

#[cfg(test)]
// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    #[test]
    fn scalars_round_trip() {
        assert_eq!(
            from_json("c", &serde_json::json!("hi")).unwrap(),
            Value::Text("hi".into())
        );
        assert_eq!(
            from_json("c", &serde_json::json!(7)).unwrap(),
            Value::Integer(7)
        );
        assert_eq!(
            from_json("c", &serde_json::json!(1.5)).unwrap(),
            Value::Real(1.5)
        );
        assert_eq!(
            from_json("c", &serde_json::json!(true)).unwrap(),
            Value::Integer(1)
        );
        assert_eq!(
            from_json("c", &serde_json::json!(null)).unwrap(),
            Value::Null
        );
    }

    #[test]
    fn nested_values_are_rejected_not_stringified() {
        assert!(from_json("c", &serde_json::json!({"a": 1})).is_err());
        assert!(from_json("c", &serde_json::json!([1, 2])).is_err());
    }

    #[test]
    fn oversized_numbers_are_rejected() {
        let huge = serde_json::json!(u64::MAX);
        assert!(from_json("c", &huge).is_err());
    }

    #[test]
    fn blobs_render_as_tagged_objects() {
        let rendered = to_json(&Value::Blob(vec![0xde, 0xad]));
        assert_eq!(
            rendered,
            serde_json::json!({"encoding": "hex", "data": "dead"})
        );
    }

    #[test]
    fn non_finite_reals_render_as_null() {
        // JSON has no NaN or infinity; emitting null is the only valid choice.
        assert_eq!(to_json(&Value::Real(f64::NAN)), JsonValue::Null);
        assert_eq!(to_json(&Value::Real(f64::INFINITY)), JsonValue::Null);
    }
}
