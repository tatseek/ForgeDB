//! Reading a SQLite database into the neutral model.
//!
//! Everything here comes from SQLite's own catalogue — the table-valued pragma
//! functions and `sqlite_master` — rather than from ForgeDB's idea of what it
//! wrote. A database ForgeDB did not create migrates on the same terms as one
//! it did, and a column added outside ForgeDB is seen.
//!
//! The pragma functions take their table name as a bound parameter, so no
//! identifier is ever concatenated into a query here.

use forgedb_db::{Database, Value};

use crate::error::Result;
use crate::model::{
    Action, Column, ForeignKey, Index, Note, SchemaModel, Table, Unsupported, UnsupportedKind,
};
use crate::pgtype::PostgresType;

/// Tables ForgeDB keeps for itself, which are not the operator's data.
const INTERNAL_PREFIX: &str = "_forgedb_";

/// Reads the whole database into the neutral model.
pub async fn read(database: &Database) -> Result<SchemaModel> {
    let mut model = SchemaModel::default();

    let objects = database
        .query(
            "SELECT type, name, tbl_name, sql FROM sqlite_master
             WHERE name NOT LIKE 'sqlite_%' ORDER BY type, name",
            Vec::new(),
        )
        .await?;

    let mut table_names = Vec::new();
    for row in objects.iter() {
        let kind = text(row.at(0)).unwrap_or_default();
        let name = text(row.at(1)).unwrap_or_default();
        let sql = text(row.at(3)).unwrap_or_default();

        if name.starts_with(INTERNAL_PREFIX) {
            // Accounts, sessions and policies are ForgeDB's own state, not the
            // operator's data, and their shape means nothing to whatever runs
            // on the target. Recorded so the report can say so out loud.
            if kind == "table" {
                model.excluded.push(name);
            }
            continue;
        }

        match kind.as_str() {
            "table" => {
                if is_virtual_table(&sql) {
                    model.unsupported.push(Unsupported {
                        kind: UnsupportedKind::VirtualTable,
                        object: name,
                        detail: "virtual tables are an engine feature with no PostgreSQL \
                                 equivalent; export the content you need as a plain table"
                            .to_owned(),
                    });
                    continue;
                }
                table_names.push((name, sql));
            }
            "view" => model.unsupported.push(Unsupported {
                kind: UnsupportedKind::View,
                object: name,
                detail: "a view is arbitrary SQL; translating it would mean rewriting a query \
                         ForgeDB never parsed. Recreate it on the target."
                    .to_owned(),
            }),
            "trigger" => model.unsupported.push(Unsupported {
                kind: UnsupportedKind::Trigger,
                object: name,
                detail: "a trigger body is arbitrary SQL in a dialect PostgreSQL does not \
                         share. Recreate it on the target."
                    .to_owned(),
            }),
            // Indexes are read per table, below.
            _ => {}
        }
    }

    for (name, sql) in table_names {
        let table = read_table(database, &name, &sql, &mut model).await?;
        model.tables.push(table);
    }

    model.tables.sort_by(|a, b| a.name.cmp(&b.name));
    Ok(model)
}

async fn read_table(
    database: &Database,
    name: &str,
    sql: &str,
    model: &mut SchemaModel,
) -> Result<Table> {
    let stripped = strip_literals(sql);

    if contains_keyword(&stripped, "CHECK") {
        model.unsupported.push(Unsupported {
            kind: UnsupportedKind::CheckConstraint,
            object: name.to_owned(),
            detail: "a CHECK expression is arbitrary SQL. ForgeDB will not guess at a \
                     translation that might accept rows the source refused."
                .to_owned(),
        });
    }
    if contains_keyword(&stripped, "COLLATE") {
        model.unsupported.push(Unsupported {
            kind: UnsupportedKind::Collation,
            object: name.to_owned(),
            detail: "a non-default collation changes ordering and uniqueness. PostgreSQL's \
                     collation names are not SQLite's, so the target would sort differently."
                .to_owned(),
        });
    }
    if contains_keyword(&stripped, "ROWID") && contains_keyword(&stripped, "WITHOUT") {
        model.notes.push(Note {
            object: name.to_owned(),
            detail: "declared WITHOUT ROWID, which is a SQLite storage choice with no \
                     PostgreSQL equivalent. No column, constraint or row is affected."
                .to_owned(),
        });
    }

    let columns_rows = database
        .query(
            "SELECT name, type, \"notnull\", dflt_value, pk, hidden
             FROM pragma_table_xinfo(?1) ORDER BY cid",
            vec![Value::Text(name.to_owned())],
        )
        .await?;

    let mut columns = Vec::new();
    let mut keyed: Vec<(i64, String)> = Vec::new();

    for row in columns_rows.iter() {
        let column_name = text(row.at(0)).unwrap_or_default();
        let declared = text(row.at(1)).unwrap_or_default();
        let not_null = integer(row.at(2)).unwrap_or(0) != 0;
        let default = text(row.at(3));
        let pk_position = integer(row.at(4)).unwrap_or(0);
        let hidden = integer(row.at(5)).unwrap_or(0);
        let qualified = format!("{name}.{column_name}");

        // `hidden` is 2 for a VIRTUAL generated column and 3 for a STORED one.
        if hidden == 2 || hidden == 3 {
            model.unsupported.push(Unsupported {
                kind: UnsupportedKind::GeneratedColumn,
                object: qualified,
                detail: "the generating expression is arbitrary SQL; a wrong translation \
                         would produce different values, silently."
                    .to_owned(),
            });
            continue;
        }

        let Some(mapping) = PostgresType::map(&declared) else {
            model.unsupported.push(Unsupported {
                kind: UnsupportedKind::ColumnType,
                object: qualified,
                detail: if declared.trim().is_empty() {
                    "no declared type; ForgeDB cannot tell what the target column should be"
                        .to_owned()
                } else {
                    format!("`{declared}` has no mapping ForgeDB is willing to guess at")
                },
            });
            continue;
        };

        if let Some(widening) = mapping.widening {
            model
                .notes
                .push(Note::widening(qualified.clone(), widening));
        }

        let translated = match default.as_deref() {
            None => None,
            Some(literal) => match translate_default(mapping.target, literal) {
                Some(value) => Some(value),
                None => {
                    model.unsupported.push(Unsupported {
                        kind: UnsupportedKind::DefaultExpression,
                        object: qualified.clone(),
                        detail: format!(
                            "the default `{literal}` is an expression ForgeDB cannot translate; \
                             set it on the target by hand"
                        ),
                    });
                    None
                }
            },
        };

        if pk_position > 0 {
            keyed.push((pk_position, column_name.clone()));
        }

        columns.push(Column {
            name: column_name,
            declared_type: declared,
            target: mapping.target,
            nullable: !not_null,
            default: translated,
        });
    }

    keyed.sort_by_key(|(position, _)| *position);
    let primary_key: Vec<String> = keyed.into_iter().map(|(_, name)| name).collect();

    // SQLite's `INTEGER PRIMARY KEY` — exactly that spelling, exactly one
    // column — is an alias for the rowid and assigns itself. Anything else,
    // including `BIGINT PRIMARY KEY`, is an ordinary column.
    let rowid_alias = primary_key
        .first()
        .filter(|_| primary_key.len() == 1)
        .filter(|key| {
            columns
                .iter()
                .find(|column| &&column.name == key)
                .is_some_and(|column| column.declared_type.trim().eq_ignore_ascii_case("INTEGER"))
        })
        .cloned();

    if rowid_alias.is_some() && contains_keyword(&stripped, "AUTOINCREMENT") {
        model.notes.push(Note {
            object: name.to_owned(),
            detail: "AUTOINCREMENT becomes an identity column. Both are monotonic and neither \
                     reuses a value while the table exists, but the generated numbers will \
                     not match the source's."
                .to_owned(),
        });
    }

    let foreign_keys = read_foreign_keys(database, name).await?;
    let indexes = read_indexes(database, name, model).await?;

    Ok(Table {
        name: name.to_owned(),
        columns,
        primary_key,
        rowid_alias,
        foreign_keys,
        indexes,
    })
}

async fn read_foreign_keys(database: &Database, table: &str) -> Result<Vec<ForeignKey>> {
    let rows = database
        .query(
            "SELECT id, seq, \"table\", \"from\", \"to\", on_update, on_delete
             FROM pragma_foreign_key_list(?1) ORDER BY id, seq",
            vec![Value::Text(table.to_owned())],
        )
        .await?;

    let mut keys: Vec<(i64, ForeignKey)> = Vec::new();
    for row in rows.iter() {
        let id = integer(row.at(0)).unwrap_or(0);
        let parent_table = text(row.at(2)).unwrap_or_default();
        let from = text(row.at(3)).unwrap_or_default();
        // `to` is NULL when the reference is to the parent's primary key.
        let to = text(row.at(4));
        let on_update = Action::parse(&text(row.at(5)).unwrap_or_default());
        let on_delete = Action::parse(&text(row.at(6)).unwrap_or_default());

        match keys.iter_mut().find(|(existing, _)| *existing == id) {
            Some((_, key)) => {
                key.columns.push(from);
                if let Some(to) = to {
                    key.parent_columns.push(to);
                }
            }
            None => keys.push((
                id,
                ForeignKey {
                    columns: vec![from],
                    parent_table,
                    parent_columns: to.into_iter().collect(),
                    on_delete,
                    on_update,
                },
            )),
        }
    }

    Ok(keys.into_iter().map(|(_, key)| key).collect())
}

async fn read_indexes(
    database: &Database,
    table: &str,
    model: &mut SchemaModel,
) -> Result<Vec<Index>> {
    let listed = database
        .query(
            "SELECT name, \"unique\", origin, partial FROM pragma_index_list(?1) ORDER BY seq",
            vec![Value::Text(table.to_owned())],
        )
        .await?;

    let mut indexes = Vec::new();
    for row in listed.iter() {
        let name = text(row.at(0)).unwrap_or_default();
        let unique = integer(row.at(1)).unwrap_or(0) != 0;
        let origin = text(row.at(2)).unwrap_or_default();
        let partial = integer(row.at(3)).unwrap_or(0) != 0;

        // `pk` indexes back the primary key, which is emitted as a constraint.
        if origin == "pk" {
            continue;
        }
        if partial {
            model.unsupported.push(Unsupported {
                kind: UnsupportedKind::PartialIndex,
                object: name,
                detail: "the WHERE clause is arbitrary SQL; a partial index that admits \
                         different rows would enforce different uniqueness"
                    .to_owned(),
            });
            continue;
        }

        let parts = database
            .query(
                "SELECT cid, name, \"desc\", coll, key FROM pragma_index_xinfo(?1) ORDER BY seqno",
                vec![Value::Text(name.clone())],
            )
            .await?;

        let mut columns = Vec::new();
        let mut expression = false;
        let mut collated = None;
        let mut descending = false;

        for part in parts.iter() {
            if integer(part.at(4)).unwrap_or(0) == 0 {
                // Not a key column: the trailing rowid or an included column.
                continue;
            }
            // A cid below zero means the rowid (-1) or an expression (-2).
            if integer(part.at(0)).unwrap_or(0) < 0 {
                expression = true;
                break;
            }
            let collation = text(part.at(3)).unwrap_or_default();
            if !collation.eq_ignore_ascii_case("BINARY") {
                collated = Some(collation);
            }
            if integer(part.at(2)).unwrap_or(0) != 0 {
                descending = true;
            }
            columns.push(text(part.at(1)).unwrap_or_default());
        }

        if expression {
            model.unsupported.push(Unsupported {
                kind: UnsupportedKind::ExpressionIndex,
                object: name,
                detail: "the indexed expression is arbitrary SQL".to_owned(),
            });
            continue;
        }
        if let Some(collation) = collated {
            model.unsupported.push(Unsupported {
                kind: UnsupportedKind::Collation,
                object: name,
                detail: format!(
                    "indexed with COLLATE {collation}, which changes ordering and, for a \
                     unique index, which rows collide"
                ),
            });
            continue;
        }
        if descending {
            model.notes.push(Note {
                object: name.clone(),
                detail: "a descending index is created ascending; PostgreSQL scans an index \
                         backwards just as readily, and uniqueness is unaffected"
                    .to_owned(),
            });
        }

        indexes.push(Index {
            name,
            columns,
            unique,
            from_constraint: origin == "u",
        });
    }

    Ok(indexes)
}

/// Translates a SQLite default into a PostgreSQL one.
///
/// Returns `None` for anything that is not plainly a literal. A default that
/// cannot be translated is reported, not approximated: a wrong default is
/// invisible until the first insert that relies on it.
pub fn translate_default(target: PostgresType, literal: &str) -> Option<String> {
    let trimmed = literal.trim();
    let upper = trimmed.to_ascii_uppercase();

    if upper == "NULL" {
        return Some("NULL".to_owned());
    }
    // Both engines spell these the same and mean the same thing.
    if matches!(
        upper.as_str(),
        "CURRENT_TIMESTAMP" | "CURRENT_DATE" | "CURRENT_TIME"
    ) {
        return Some(upper);
    }

    // A quoted string literal. SQLite and PostgreSQL agree on `''` escaping.
    if trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2 {
        return Some(trimmed.to_owned());
    }

    // A blob literal, X'deadbeef'.
    if (upper.starts_with("X'")) && trimmed.ends_with('\'') {
        let digits = &trimmed[2..trimmed.len() - 1];
        if digits.chars().all(|c| c.is_ascii_hexdigit()) {
            return Some(format!("'\\x{}'::bytea", digits.to_ascii_lowercase()));
        }
        return None;
    }

    // A number. On a boolean column SQLite writes 0 or 1, which PostgreSQL
    // will not accept as a boolean literal.
    let numeric = trimmed.parse::<f64>().is_ok();
    if numeric {
        if target == PostgresType::Boolean {
            return match trimmed {
                "0" => Some("FALSE".to_owned()),
                "1" => Some("TRUE".to_owned()),
                _ => None,
            };
        }
        return Some(trimmed.to_owned());
    }

    if matches!(upper.as_str(), "TRUE" | "FALSE") && target == PostgresType::Boolean {
        return Some(upper);
    }

    None
}

/// Whether a `CREATE TABLE` statement declares a virtual table.
fn is_virtual_table(sql: &str) -> bool {
    strip_literals(sql)
        .to_ascii_uppercase()
        .contains("CREATE VIRTUAL TABLE")
}

/// Removes comments and every quoted literal or identifier from SQL text.
///
/// Keyword detection has to happen on what is left: a column honestly named
/// `"check"`, or a default of `'collate me'`, must not be mistaken for the
/// feature of the same name.
pub fn strip_literals(sql: &str) -> String {
    let chars: Vec<char> = sql.chars().collect();
    let mut out = String::with_capacity(sql.len());
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];
        let closing = match c {
            '\'' => Some('\''),
            '"' => Some('"'),
            '`' => Some('`'),
            '[' => Some(']'),
            _ => None,
        };

        if let Some(closing) = closing {
            i += 1;
            while i < chars.len() {
                if chars[i] == closing {
                    // A doubled quote is an escaped one and stays inside.
                    if closing != ']' && chars.get(i + 1) == Some(&closing) {
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                i += 1;
            }
            // Replaced by a space so that it cannot join two keywords.
            out.push(' ');
            continue;
        }

        if c == '-' && chars.get(i + 1) == Some(&'-') {
            while i < chars.len() && chars[i] != '\n' {
                i += 1;
            }
            out.push(' ');
            continue;
        }
        if c == '/' && chars.get(i + 1) == Some(&'*') {
            i += 2;
            while i < chars.len() && !(chars[i] == '*' && chars.get(i + 1) == Some(&'/')) {
                i += 1;
            }
            i = (i + 2).min(chars.len());
            out.push(' ');
            continue;
        }

        out.push(c);
        i += 1;
    }

    out
}

/// Whether `text` contains `keyword` as a whole word, ignoring case.
pub fn contains_keyword(text: &str, keyword: &str) -> bool {
    let haystack = text.to_ascii_uppercase();
    let needle = keyword.to_ascii_uppercase();
    let is_word = |c: char| c.is_ascii_alphanumeric() || c == '_';

    let mut from = 0;
    while let Some(found) = haystack[from..].find(&needle) {
        let start = from + found;
        let end = start + needle.len();
        let before_ok = start == 0 || !haystack[..start].chars().next_back().is_some_and(is_word);
        let after_ok = haystack[end..].chars().next().is_none_or(|c| !is_word(c));
        if before_ok && after_ok {
            return true;
        }
        from = start + 1;
    }
    false
}

fn text(value: Option<&Value>) -> Option<String> {
    match value {
        Some(Value::Text(text)) => Some(text.clone()),
        _ => None,
    }
}

fn integer(value: Option<&Value>) -> Option<i64> {
    match value {
        Some(Value::Integer(number)) => Some(*number),
        _ => None,
    }
}
