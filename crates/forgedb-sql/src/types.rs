//! The PostgreSQL-facing type mapping.
//!
//! SQLite has five storage classes and does not enforce declared types. ForgeDB
//! therefore reads the *declared* type of each column and enforces the
//! corresponding semantics itself — validating on the way in, and rendering a
//! canonical form on the way out.
//!
//! The canonical forms are the ones PostgreSQL produces, so that a value written
//! through ForgeDB and the same value written through PostgreSQL read back
//! identically. `tests/fixtures/postgres_types.json` records PostgreSQL's actual
//! output for each case, captured by `scripts/capture-postgres-fixtures.sh`.
//!
//! An unrecognised declared type is an error, not a silent passthrough: a column
//! ForgeDB cannot reason about is a column whose migration behaviour it cannot
//! promise.

use forgedb_db::{Column, Value};
use serde_json::Value as JsonValue;

use crate::error::QueryError;

/// A PostgreSQL-facing type ForgeDB knows how to store, validate and render.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum LogicalType {
    /// `TEXT`, `VARCHAR`, `CHAR` — stored as TEXT.
    Text,
    /// `SMALLINT`, `INT`, `INTEGER`, `BIGINT`, `SERIAL`, `BIGSERIAL` — stored as INTEGER.
    Integer,
    /// `REAL`, `DOUBLE PRECISION`, `FLOAT` — stored as REAL.
    Double,
    /// `BOOLEAN`, `BOOL` — stored as INTEGER 0 or 1, rendered as JSON true/false.
    Boolean,
    /// `UUID` — stored as canonical lowercase TEXT.
    Uuid,
    /// `JSON`, `JSONB` — stored as TEXT, rendered as the parsed value.
    Json,
    /// `TIMESTAMP`, `TIMESTAMPTZ` — stored as fixed-width ISO-8601 UTC TEXT.
    Timestamp,
    /// `DATE` — stored as `YYYY-MM-DD` TEXT.
    Date,
    /// `BYTEA`, `BLOB` — stored as BLOB, rendered as PostgreSQL hex (`\xdeadbeef`).
    Bytea,
}

impl LogicalType {
    /// Reads the logical type a column declares.
    ///
    /// Matching ignores case and any length or precision qualifier, so
    /// `VARCHAR(255)` and `varchar` are both text.
    pub fn from_declared(declared: &str) -> Option<Self> {
        let base = declared
            .split('(')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();

        Some(match base.as_str() {
            "TEXT" | "VARCHAR" | "CHARACTER VARYING" | "CHAR" | "CHARACTER" | "CITEXT" | "NAME" => {
                Self::Text
            }
            "SMALLINT" | "INT2" | "INT" | "INT4" | "INTEGER" | "BIGINT" | "INT8" | "SERIAL"
            | "BIGSERIAL" | "SMALLSERIAL" => Self::Integer,
            "REAL" | "FLOAT4" | "FLOAT8" | "FLOAT" | "DOUBLE" | "DOUBLE PRECISION" => Self::Double,
            "BOOLEAN" | "BOOL" => Self::Boolean,
            "UUID" => Self::Uuid,
            "JSON" | "JSONB" => Self::Json,
            "TIMESTAMP"
            | "TIMESTAMPTZ"
            | "TIMESTAMP WITH TIME ZONE"
            | "TIMESTAMP WITHOUT TIME ZONE"
            | "DATETIME" => Self::Timestamp,
            "DATE" => Self::Date,
            "BYTEA" | "BLOB" => Self::Bytea,
            _ => return None,
        })
    }

    /// Resolves a column's logical type, or reports it as unsupported.
    pub fn of(column: &Column) -> Result<Self, QueryError> {
        Self::from_declared(column.declared_type()).ok_or_else(|| QueryError::UnsupportedType {
            column: column.name().to_owned(),
            declared: if column.declared_type().is_empty() {
                "(none)".to_owned()
            } else {
                column.declared_type().to_owned()
            },
        })
    }

    /// The name used in error messages.
    pub fn describe(self) -> &'static str {
        match self {
            Self::Text => "text",
            Self::Integer => "an integer",
            Self::Double => "a number",
            Self::Boolean => "a boolean",
            Self::Uuid => "a UUID",
            Self::Json => "JSON",
            Self::Timestamp => "an ISO-8601 timestamp",
            Self::Date => "a date (YYYY-MM-DD)",
            Self::Bytea => "binary data as a hex string (\\xdeadbeef)",
        }
    }
}

/// Converts a JSON value supplied by a client into a storable value.
///
/// Validation happens here rather than being left to the engine, because SQLite
/// enforces nothing: without this, a `UUID` column would happily store `"nope"`
/// and the PostgreSQL migration would fail much later, on a much larger dataset.
pub fn from_json(
    column: &str,
    logical: LogicalType,
    value: &JsonValue,
) -> Result<Value, QueryError> {
    let mismatch = |reason: &str| QueryError::TypeMismatch {
        column: column.to_owned(),
        expected: logical.describe().to_owned(),
        reason: reason.to_owned(),
    };

    if value.is_null() {
        return Ok(Value::Null);
    }

    Ok(match logical {
        LogicalType::Text => match value {
            JsonValue::String(text) => Value::Text(text.clone()),
            _ => return Err(mismatch("expected a JSON string")),
        },
        LogicalType::Integer => match value {
            JsonValue::Number(number) => number.as_i64().map(Value::Integer).ok_or_else(|| {
                mismatch("outside the signed 64-bit range, or not a whole number")
            })?,
            JsonValue::Bool(_) => return Err(mismatch("expected a number, not a boolean")),
            _ => return Err(mismatch("expected a JSON number")),
        },
        LogicalType::Double => match value {
            JsonValue::Number(number) => number
                .as_f64()
                .map(Value::Real)
                .ok_or_else(|| mismatch("not representable as a 64-bit float"))?,
            _ => return Err(mismatch("expected a JSON number")),
        },
        LogicalType::Boolean => match value {
            JsonValue::Bool(b) => Value::Integer(i64::from(*b)),
            _ => return Err(mismatch("expected true or false")),
        },
        LogicalType::Uuid => match value {
            JsonValue::String(text) => Value::Text(
                canonical_uuid(text)
                    .ok_or_else(|| mismatch("expected 8-4-4-4-12 hexadecimal digits"))?,
            ),
            _ => return Err(mismatch("expected a JSON string")),
        },
        LogicalType::Json => {
            // Stored as its compact serialisation. Round-tripping through
            // serde_json normalises whitespace the way PostgreSQL's jsonb does.
            Value::Text(value.to_string())
        }
        LogicalType::Timestamp => match value {
            JsonValue::String(text) => Value::Text(
                canonical_timestamp(text)
                    .ok_or_else(|| mismatch("expected YYYY-MM-DDTHH:MM:SS[.ffffff][Z|±HH:MM]"))?,
            ),
            _ => return Err(mismatch("expected a JSON string")),
        },
        LogicalType::Date => match value {
            JsonValue::String(text) => {
                Value::Text(canonical_date(text).ok_or_else(|| mismatch("expected YYYY-MM-DD"))?)
            }
            _ => return Err(mismatch("expected a JSON string")),
        },
        LogicalType::Bytea => {
            match value {
                JsonValue::String(text) => Value::Blob(decode_hex(text).ok_or_else(|| {
                    mismatch("expected a PostgreSQL hex string such as \\xdeadbeef")
                })?),
                _ => return Err(mismatch("expected a JSON string")),
            }
        }
    })
}

/// Renders a stored value as JSON, in the form PostgreSQL would produce.
pub fn to_json(logical: LogicalType, value: &Value) -> JsonValue {
    match (logical, value) {
        (_, Value::Null) => JsonValue::Null,

        (LogicalType::Boolean, Value::Integer(n)) => JsonValue::Bool(*n != 0),

        (LogicalType::Json, Value::Text(text)) => {
            // Stored JSON was validated on the way in. If it is somehow not
            // parseable, return it as a string rather than failing the request:
            // a read must not be the thing that discovers a bad write.
            serde_json::from_str(text).unwrap_or_else(|_| JsonValue::String(text.clone()))
        }

        (LogicalType::Bytea, Value::Blob(bytes)) => JsonValue::String(encode_hex(bytes)),

        // Stored fixed-width for ordering, rendered the way PostgreSQL renders
        // it: a zero fraction is omitted and trailing zeros are trimmed.
        (LogicalType::Timestamp, Value::Text(text)) => JsonValue::String(render_timestamp(text)),

        // The declared type and the stored class disagree, which SQLite permits.
        // Fall back to the storage class so a read still succeeds; validation on
        // write is what prevents this in data ForgeDB wrote.
        (_, Value::Integer(n)) => JsonValue::Number((*n).into()),
        (_, Value::Real(f)) => {
            serde_json::Number::from_f64(*f).map_or(JsonValue::Null, JsonValue::Number)
        }
        (_, Value::Text(text)) => JsonValue::String(text.clone()),
        (_, Value::Blob(bytes)) => JsonValue::String(encode_hex(bytes)),
    }
}

/// Converts a filter operand, which always arrives as a query-string fragment.
///
/// Comparison operands go through the same validation as written values, so
/// `?id=eq.not-a-uuid` is rejected rather than silently matching nothing.
pub fn from_text(column: &str, logical: LogicalType, text: &str) -> Result<Value, QueryError> {
    let mismatch = |reason: &str| QueryError::TypeMismatch {
        column: column.to_owned(),
        expected: logical.describe().to_owned(),
        reason: reason.to_owned(),
    };

    Ok(match logical {
        LogicalType::Text | LogicalType::Json => Value::Text(text.to_owned()),
        LogicalType::Integer => Value::Integer(
            text.parse()
                .map_err(|_| mismatch("expected a whole number"))?,
        ),
        LogicalType::Double => {
            Value::Real(text.parse().map_err(|_| mismatch("expected a number"))?)
        }
        LogicalType::Boolean => match text.to_ascii_lowercase().as_str() {
            "true" | "t" | "1" => Value::Integer(1),
            "false" | "f" | "0" => Value::Integer(0),
            _ => return Err(mismatch("expected true or false")),
        },
        LogicalType::Uuid => Value::Text(
            canonical_uuid(text)
                .ok_or_else(|| mismatch("expected 8-4-4-4-12 hexadecimal digits"))?,
        ),
        LogicalType::Timestamp => Value::Text(
            canonical_timestamp(text)
                .ok_or_else(|| mismatch("expected YYYY-MM-DDTHH:MM:SS[.ffffff][Z|±HH:MM]"))?,
        ),
        LogicalType::Date => {
            Value::Text(canonical_date(text).ok_or_else(|| mismatch("expected YYYY-MM-DD"))?)
        }
        LogicalType::Bytea => Value::Blob(
            decode_hex(text)
                .ok_or_else(|| mismatch("expected a PostgreSQL hex string such as \\xdeadbeef"))?,
        ),
    })
}

/// Normalises a UUID to PostgreSQL's canonical lowercase 8-4-4-4-12 form.
///
/// PostgreSQL also accepts braced and unhyphenated input and normalises it on
/// storage; ForgeDB does the same so that the stored text is comparable.
fn canonical_uuid(input: &str) -> Option<String> {
    let trimmed = input.trim();
    let stripped = trimmed
        .strip_prefix('{')
        .and_then(|rest| rest.strip_suffix('}'))
        .unwrap_or(trimmed);

    let digits: String = stripped.chars().filter(|c| *c != '-').collect();
    if digits.len() != 32 || !digits.chars().all(|c| c.is_ascii_hexdigit()) {
        return None;
    }
    // Reject hyphens in the wrong places rather than accepting any arrangement.
    if stripped.contains('-') {
        let groups: Vec<&str> = stripped.split('-').collect();
        if groups.iter().map(|g| g.len()).collect::<Vec<_>>() != vec![8, 4, 4, 4, 12] {
            return None;
        }
    }

    let lower = digits.to_ascii_lowercase();
    Some(format!(
        "{}-{}-{}-{}-{}",
        &lower[0..8],
        &lower[8..12],
        &lower[12..16],
        &lower[16..20],
        &lower[20..32],
    ))
}

/// Validates `YYYY-MM-DD`, including month length and leap years.
fn canonical_date(input: &str) -> Option<String> {
    let trimmed = input.trim();
    let bytes = trimmed.as_bytes();
    if bytes.len() != 10 || bytes[4] != b'-' || bytes[7] != b'-' {
        return None;
    }
    let year: i32 = trimmed.get(0..4)?.parse().ok()?;
    let month: u32 = trimmed.get(5..7)?.parse().ok()?;
    let day: u32 = trimmed.get(8..10)?.parse().ok()?;
    if !(1..=12).contains(&month) || day < 1 || day > days_in_month(year, month)? {
        return None;
    }
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

fn days_in_month(year: i32, month: u32) -> Option<u32> {
    Some(match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        _ => return None,
    })
}

/// Normalises a timestamp to `YYYY-MM-DDTHH:MM:SS.ffffff+00:00`, converting
/// offsets to UTC.
///
/// The stored form is **fixed width**, with the fraction always present. That is
/// what makes `gt`/`lt` correct: SQLite compares TEXT lexicographically, and
/// ISO-8601 sorts chronologically only when every value has the same shape.
/// Without the padding, `...:09.5` would sort before `...:09`, because `.` is
/// below `+` in ASCII.
///
/// [`render_timestamp`] undoes the padding on the way out, so what a client
/// sees matches PostgreSQL byte for byte.
fn canonical_timestamp(input: &str) -> Option<String> {
    let trimmed = input.trim();
    let (date_part, rest) = trimmed.split_once(['T', ' '])?;
    let date = canonical_date(date_part)?;

    // Split the zone designator off the time.
    let (time_part, offset_minutes) = if let Some(stripped) = rest.strip_suffix('Z') {
        (stripped, 0i32)
    } else if let Some(index) = rest.rfind(['+', '-']) {
        let (time, zone) = rest.split_at(index);
        (time, parse_offset(zone)?)
    } else {
        // No zone: treated as UTC, matching `TIMESTAMP WITHOUT TIME ZONE`.
        (rest, 0i32)
    };

    let mut segments = time_part.split(':');
    let hour: u32 = segments.next()?.parse().ok()?;
    let minute: u32 = segments.next()?.parse().ok()?;
    let seconds_part = segments.next().unwrap_or("0");
    if segments.next().is_some() {
        return None;
    }

    let (second_text, fraction) = match seconds_part.split_once('.') {
        Some((whole, frac)) => (whole, Some(frac)),
        None => (seconds_part, None),
    };
    let second: u32 = second_text.parse().ok()?;
    // 60 permits a leap second, as PostgreSQL does on input.
    if hour > 23 || minute > 59 || second > 60 {
        return None;
    }

    // Microseconds, matching PostgreSQL's resolution. Truncated rather than
    // rounded, so a value never moves forward past a boundary a range filter
    // depends on.
    let micros = match fraction {
        Some(frac) if frac.is_empty() || !frac.chars().all(|c| c.is_ascii_digit()) => return None,
        Some(frac) => format!("{:0<6}", &frac[..frac.len().min(6)]),
        None => "000000".to_owned(),
    };

    let (date, hour, minute) = shift_to_utc(&date, hour, minute, offset_minutes)?;
    Some(format!(
        "{date}T{hour:02}:{minute:02}:{second:02}.{micros}+00:00"
    ))
}

/// Renders a stored timestamp the way PostgreSQL renders `to_json(timestamptz)`.
///
/// PostgreSQL omits the fraction when it is zero and trims trailing zeros
/// otherwise, so `.500000` is written `.5`. Anything that does not match the
/// stored shape is passed through untouched rather than mangled.
pub fn render_timestamp(stored: &str) -> String {
    let Some((head, zone)) = stored.split_once('+') else {
        return stored.to_owned();
    };
    let Some((instant, fraction)) = head.split_once('.') else {
        return stored.to_owned();
    };
    if !fraction.chars().all(|c| c.is_ascii_digit()) {
        return stored.to_owned();
    }

    let trimmed = fraction.trim_end_matches('0');
    if trimmed.is_empty() {
        format!("{instant}+{zone}")
    } else {
        format!("{instant}.{trimmed}+{zone}")
    }
}

fn parse_offset(zone: &str) -> Option<i32> {
    let (sign, rest) = match zone.as_bytes().first()? {
        b'+' => (1, &zone[1..]),
        b'-' => (-1, &zone[1..]),
        _ => return None,
    };
    let (hours, minutes) = match rest.split_once(':') {
        Some((h, m)) => (h.parse::<i32>().ok()?, m.parse::<i32>().ok()?),
        None if rest.len() == 4 => (rest.get(0..2)?.parse().ok()?, rest.get(2..4)?.parse().ok()?),
        None => (rest.parse::<i32>().ok()?, 0),
    };
    if !(0..=23).contains(&hours) || !(0..=59).contains(&minutes) {
        return None;
    }
    Some(sign * (hours * 60 + minutes))
}

/// Applies a UTC offset, rolling the date when the shift crosses midnight.
fn shift_to_utc(
    date: &str,
    hour: u32,
    minute: u32,
    offset_minutes: i32,
) -> Option<(String, u32, u32)> {
    let total = i64::from(hour * 60 + minute) - i64::from(offset_minutes);
    let (day_shift, minutes_in_day) = (total.div_euclid(1440), total.rem_euclid(1440));

    let mut year: i32 = date.get(0..4)?.parse().ok()?;
    let mut month: u32 = date.get(5..7)?.parse().ok()?;
    let mut day: i64 = date.get(8..10)?.parse().ok()?;

    day += day_shift;
    while day < 1 {
        month = if month == 1 {
            year -= 1;
            12
        } else {
            month - 1
        };
        day += i64::from(days_in_month(year, month)?);
    }
    loop {
        let length = i64::from(days_in_month(year, month)?);
        if day <= length {
            break;
        }
        day -= length;
        month = if month == 12 {
            year += 1;
            1
        } else {
            month + 1
        };
    }

    #[allow(clippy::cast_possible_truncation, reason = "minutes_in_day is 0..1440")]
    let (hour, minute) = ((minutes_in_day / 60) as u32, (minutes_in_day % 60) as u32);
    Some((format!("{year:04}-{month:02}-{day:02}"), hour, minute))
}

/// Renders bytes as PostgreSQL's default `bytea_output = hex` form.
pub fn encode_hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2 + 2);
    out.push_str("\\x");
    for byte in bytes {
        out.push_str(&format!("{byte:02x}"));
    }
    out
}

/// Parses PostgreSQL's `\xdeadbeef` hex form.
fn decode_hex(text: &str) -> Option<Vec<u8>> {
    let digits = text
        .strip_prefix("\\x")
        .or_else(|| text.strip_prefix("\\X"))?;
    if digits.len() % 2 != 0 {
        return None;
    }
    (0..digits.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(digits.get(i..i + 2)?, 16).ok())
        .collect()
}
