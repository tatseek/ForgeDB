//! The PostgreSQL type each column becomes.
//!
//! [`LogicalType`] is what ForgeDB enforces on write; it deliberately collapses
//! distinctions that do not matter to validation — `JSON` and `JSONB` are one
//! logical type, and so are `TIMESTAMP` and `TIMESTAMPTZ`. A migration cannot
//! collapse them: the target column has to be the type the schema declared, or
//! the migration has quietly changed the schema.
//!
//! So this enum sits alongside `LogicalType` rather than replacing it. It is
//! derived from the *declared* type text, which SQLite stores verbatim.

use forgedb_sql::LogicalType;

/// A PostgreSQL column type ForgeDB can produce.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum PostgresType {
    /// `TEXT`
    Text,
    /// `BIGINT`
    BigInt,
    /// `DOUBLE PRECISION`
    DoublePrecision,
    /// `BOOLEAN`
    Boolean,
    /// `UUID`
    Uuid,
    /// `JSON` — key order preserved as written.
    Json,
    /// `JSONB` — normalised and reordered by PostgreSQL.
    Jsonb,
    /// `TIMESTAMP` (without time zone)
    Timestamp,
    /// `TIMESTAMPTZ`
    TimestampTz,
    /// `DATE`
    Date,
    /// `BYTEA`
    Bytea,
}

/// Something the migration does to a column that is worth saying out loud.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Widening {
    /// A length or precision qualifier was dropped, e.g. `VARCHAR(80)` → `TEXT`.
    LengthDropped,
    /// A narrower integer became `BIGINT`.
    IntegerWidened,
    /// A narrower float became `DOUBLE PRECISION`.
    FloatWidened,
}

impl Widening {
    /// A sentence for the migration report.
    pub fn describe(self) -> &'static str {
        match self {
            Widening::LengthDropped => {
                "the length limit is dropped; SQLite never enforced it, so enforcing it now \
                 could reject rows the source accepted"
            }
            Widening::IntegerWidened => {
                "widened to BIGINT; SQLite stores every integer as 64-bit, so a narrower \
                 target could reject values the source holds"
            }
            Widening::FloatWidened => {
                "widened to DOUBLE PRECISION; SQLite stores every float as 64-bit, so a \
                 narrower target would lose precision"
            }
        }
    }
}

/// How a declared type maps, and what the mapping costs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Mapping {
    /// The PostgreSQL type to emit.
    pub target: PostgresType,
    /// What the mapping gave up, if anything.
    pub widening: Option<Widening>,
}

impl PostgresType {
    /// Maps a declared type, as SQLite stored its text.
    ///
    /// Returns `None` for anything ForgeDB does not understand. The caller
    /// reports it as an unsupported object rather than guessing: a guess here
    /// is a silent schema change.
    pub fn map(declared: &str) -> Option<Mapping> {
        let trimmed = declared.trim();
        let qualified = trimmed.contains('(');
        let base = trimmed
            .split('(')
            .next()
            .unwrap_or("")
            .trim()
            .to_ascii_uppercase();

        let (target, widening) = match base.as_str() {
            "TEXT" | "CITEXT" | "NAME" => (Self::Text, None),
            "VARCHAR" | "CHARACTER VARYING" | "CHAR" | "CHARACTER" => {
                (Self::Text, qualified.then_some(Widening::LengthDropped))
            }
            "BIGINT" | "INT8" | "BIGSERIAL" => (Self::BigInt, None),
            "SMALLINT" | "INT2" | "INT" | "INT4" | "INTEGER" | "SERIAL" | "SMALLSERIAL" => {
                (Self::BigInt, Some(Widening::IntegerWidened))
            }
            "DOUBLE PRECISION" | "FLOAT8" | "DOUBLE" => (Self::DoublePrecision, None),
            "REAL" | "FLOAT4" | "FLOAT" => (Self::DoublePrecision, Some(Widening::FloatWidened)),
            "BOOLEAN" | "BOOL" => (Self::Boolean, None),
            "UUID" => (Self::Uuid, None),
            "JSON" => (Self::Json, None),
            "JSONB" => (Self::Jsonb, None),
            "TIMESTAMPTZ" | "TIMESTAMP WITH TIME ZONE" => (Self::TimestampTz, None),
            "TIMESTAMP" | "TIMESTAMP WITHOUT TIME ZONE" | "DATETIME" => (Self::Timestamp, None),
            "DATE" => (Self::Date, None),
            "BYTEA" | "BLOB" => (Self::Bytea, None),
            _ => return None,
        };

        Some(Mapping { target, widening })
    }

    /// The type name to write into `CREATE TABLE`.
    pub fn as_sql(self) -> &'static str {
        match self {
            Self::Text => "TEXT",
            Self::BigInt => "BIGINT",
            Self::DoublePrecision => "DOUBLE PRECISION",
            Self::Boolean => "BOOLEAN",
            Self::Uuid => "UUID",
            Self::Json => "JSON",
            Self::Jsonb => "JSONB",
            Self::Timestamp => "TIMESTAMP",
            Self::TimestampTz => "TIMESTAMPTZ",
            Self::Date => "DATE",
            Self::Bytea => "BYTEA",
        }
    }

    /// The logical type ForgeDB validates this column against.
    pub fn logical(self) -> LogicalType {
        match self {
            Self::Text => LogicalType::Text,
            Self::BigInt => LogicalType::Integer,
            Self::DoublePrecision => LogicalType::Double,
            Self::Boolean => LogicalType::Boolean,
            Self::Uuid => LogicalType::Uuid,
            Self::Json | Self::Jsonb => LogicalType::Json,
            Self::Timestamp | Self::TimestampTz => LogicalType::Timestamp,
            Self::Date => LogicalType::Date,
            Self::Bytea => LogicalType::Bytea,
        }
    }

    /// An expression that renders this column to a canonical text form.
    ///
    /// Used for the row-by-row comparison that proves the transfer was
    /// faithful. Each form is chosen so that PostgreSQL's output and ForgeDB's
    /// own rendering of the same value are *byte-identical*, with no reliance
    /// on either side's default formatting:
    ///
    /// - floats go through `float8send`, so the comparison is over IEEE-754
    ///   bits rather than two implementations' idea of how to print a number;
    /// - `bytea` is hex-encoded for the same reason;
    /// - timestamps use `to_json`, the rendering already pinned against a real
    ///   PostgreSQL server by the Chunk C parity fixtures.
    ///
    /// `column` must already be quoted by the caller.
    pub fn canonical_sql(self, column: &str) -> String {
        match self {
            Self::Text => column.to_owned(),
            Self::BigInt | Self::Date | Self::Uuid | Self::Boolean => format!("{column}::text"),
            Self::DoublePrecision => format!("encode(float8send({column}), 'hex')"),
            Self::Bytea => format!("encode({column}, 'hex')"),
            Self::Json | Self::Jsonb => format!("{column}::text"),
            Self::Timestamp | Self::TimestampTz => format!("to_json({column}) #>> '{{}}'"),
        }
    }

    /// Whether two renderings of this type need normalising before comparison.
    ///
    /// Only JSON does: `jsonb` reorders and reformats on the way in, which is a
    /// documented difference rather than a transfer failure, so both sides are
    /// reduced to a canonical form first.
    pub fn needs_json_normalisation(self) -> bool {
        matches!(self, Self::Json | Self::Jsonb)
    }
}
