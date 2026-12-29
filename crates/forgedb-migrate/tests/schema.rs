//! Introspection, type mapping and DDL generation.
//!
//! None of this needs PostgreSQL: the whole point of the engine-neutral model
//! is that the reading half and the writing half can be tested apart. The tests
//! that need a live server are in `postgres.rs`.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use forgedb_core::config::DatabaseConfig;
use forgedb_db::{Database, Migration};
use forgedb_migrate::ddl;
use forgedb_migrate::introspect;
use forgedb_migrate::model::{SchemaModel, UnsupportedKind};
use forgedb_migrate::pgtype::{PostgresType, Widening};

/// Opens a temporary database with `sql` applied, and reads the model.
async fn model_of(sql: &str) -> (SchemaModel, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let config = DatabaseConfig {
        path: dir.path().join("m.db"),
        ..Default::default()
    };
    let database = Database::open(&config).await.unwrap();
    database
        .migrate(vec![Migration {
            version: 1,
            name: "fixture".into(),
            sql: sql.to_owned(),
        }])
        .await
        .unwrap();
    let model = introspect::read(&database).await.unwrap();
    database.close().await;
    (model, dir)
}

#[tokio::test]
async fn columns_keys_and_defaults_are_read() {
    let (model, _dir) = model_of(
        "CREATE TABLE people (
             id      INTEGER PRIMARY KEY,
             email   TEXT NOT NULL,
             active  BOOLEAN NOT NULL DEFAULT 1,
             score   DOUBLE PRECISION,
             joined  TIMESTAMPTZ DEFAULT CURRENT_TIMESTAMP,
             profile JSONB,
             avatar  BYTEA
         );",
    )
    .await;

    assert!(model.is_complete(), "{:?}", model.unsupported);
    let people = model.table("people").expect("people is read");

    assert_eq!(people.primary_key, vec!["id".to_owned()]);
    assert_eq!(
        people.rowid_alias.as_deref(),
        Some("id"),
        "INTEGER PRIMARY KEY is SQLite's self-assigning rowid alias and must become an identity",
    );

    assert_eq!(people.column("email").unwrap().target, PostgresType::Text);
    assert!(!people.column("email").unwrap().nullable);
    assert_eq!(
        people.column("score").unwrap().target,
        PostgresType::DoublePrecision
    );
    assert!(people.column("score").unwrap().nullable);
    assert_eq!(
        people.column("profile").unwrap().target,
        PostgresType::Jsonb
    );
    assert_eq!(people.column("avatar").unwrap().target, PostgresType::Bytea);

    assert_eq!(
        people.column("active").unwrap().default.as_deref(),
        Some("TRUE"),
        "SQLite writes 1 for a boolean default; PostgreSQL will not accept that",
    );
    assert_eq!(
        people.column("joined").unwrap().default.as_deref(),
        Some("CURRENT_TIMESTAMP"),
    );
}

#[tokio::test]
async fn json_and_jsonb_stay_apart() {
    // `LogicalType` folds them together, because validation does not care.
    // A migration must not: the two behave differently on the target.
    let (model, _dir) = model_of(
        "CREATE TABLE documents (loose JSON, binary_form JSONB, stamp TIMESTAMP, zoned TIMESTAMPTZ);",
    )
    .await;
    let documents = model.table("documents").unwrap();

    assert_eq!(
        documents.column("loose").unwrap().target,
        PostgresType::Json
    );
    assert_eq!(
        documents.column("binary_form").unwrap().target,
        PostgresType::Jsonb
    );
    assert_eq!(
        documents.column("stamp").unwrap().target,
        PostgresType::Timestamp
    );
    assert_eq!(
        documents.column("zoned").unwrap().target,
        PostgresType::TimestampTz
    );
}

#[tokio::test]
async fn widenings_are_recorded_rather_than_passing_silently() {
    let (model, _dir) =
        model_of("CREATE TABLE narrow (small INT, tiny SMALLINT, approx REAL, label VARCHAR(80));")
            .await;

    assert!(model.is_complete(), "{:?}", model.unsupported);
    let objects: Vec<&str> = model
        .notes
        .iter()
        .map(|note| note.object.as_str())
        .collect();
    for expected in [
        "narrow.small",
        "narrow.tiny",
        "narrow.approx",
        "narrow.label",
    ] {
        assert!(
            objects.contains(&expected),
            "no note for {expected}: {objects:?}"
        );
    }

    let narrow = model.table("narrow").unwrap();
    assert_eq!(narrow.column("small").unwrap().target, PostgresType::BigInt);
    assert_eq!(
        narrow.column("approx").unwrap().target,
        PostgresType::DoublePrecision
    );
    assert_eq!(narrow.column("label").unwrap().target, PostgresType::Text);
}

#[tokio::test]
async fn an_unmapped_column_type_is_unsupported_not_guessed() {
    let (model, _dir) = model_of("CREATE TABLE prices (amount NUMERIC(10,2), tag);").await;

    assert!(!model.is_complete());
    let kinds: Vec<UnsupportedKind> = model.unsupported.iter().map(|entry| entry.kind).collect();
    assert_eq!(
        kinds,
        vec![UnsupportedKind::ColumnType, UnsupportedKind::ColumnType]
    );

    let objects: Vec<&str> = model
        .unsupported
        .iter()
        .map(|entry| entry.object.as_str())
        .collect();
    assert!(objects.contains(&"prices.amount"), "{objects:?}");
    assert!(
        objects.contains(&"prices.tag"),
        "an undeclared type cannot be guessed: {objects:?}"
    );
}

#[tokio::test]
async fn views_triggers_and_check_constraints_are_reported() {
    let (model, _dir) = model_of(
        "CREATE TABLE audited (id INTEGER PRIMARY KEY, body TEXT, size INTEGER CHECK (size > 0));
         CREATE VIEW recent AS SELECT * FROM audited;
         CREATE TRIGGER touch AFTER INSERT ON audited BEGIN SELECT 1; END;",
    )
    .await;

    let kinds: Vec<UnsupportedKind> = model.unsupported.iter().map(|e| e.kind).collect();
    for expected in [
        UnsupportedKind::View,
        UnsupportedKind::Trigger,
        UnsupportedKind::CheckConstraint,
    ] {
        assert!(
            kinds.contains(&expected),
            "{expected:?} missing from {kinds:?}"
        );
    }

    // Each entry has to say what it would have had to guess, or the report is
    // a list of names and no help at all.
    for entry in &model.unsupported {
        assert!(
            entry.detail.len() > 30,
            "thin explanation for {}: {}",
            entry.object,
            entry.detail
        );
    }
}

#[tokio::test]
async fn a_column_named_check_is_not_mistaken_for_a_constraint() {
    // Keyword detection runs on SQL with every quoted literal and identifier
    // removed. Without that, this table would be reported as unmigratable.
    let (model, _dir) = model_of(
        "CREATE TABLE payments (id INTEGER PRIMARY KEY, \"check\" TEXT, note TEXT DEFAULT 'collate me');",
    )
    .await;

    assert!(
        model.is_complete(),
        "a column named `check` and a default mentioning `collate` are not those features: {:?}",
        model.unsupported,
    );
}

#[tokio::test]
async fn generated_columns_are_refused() {
    let (model, _dir) = model_of(
        "CREATE TABLE items (
             id    INTEGER PRIMARY KEY,
             price INTEGER NOT NULL,
             tax   INTEGER GENERATED ALWAYS AS (price / 5) STORED
         );",
    )
    .await;

    assert!(
        model
            .unsupported
            .iter()
            .any(|e| e.kind == UnsupportedKind::GeneratedColumn),
        "{:?}",
        model.unsupported,
    );
}

#[tokio::test]
async fn foreign_keys_indexes_and_unique_constraints_are_read() {
    let (model, _dir) = model_of(
        "CREATE TABLE authors (id UUID PRIMARY KEY, name TEXT NOT NULL UNIQUE);
         CREATE TABLE books (
             id     UUID PRIMARY KEY,
             author UUID NOT NULL REFERENCES authors(id) ON DELETE CASCADE,
             title  TEXT NOT NULL
         );
         CREATE INDEX books_by_title ON books (title);",
    )
    .await;

    let books = model.table("books").unwrap();
    assert_eq!(books.foreign_keys.len(), 1);
    let key = &books.foreign_keys[0];
    assert_eq!(key.columns, vec!["author".to_owned()]);
    assert_eq!(key.parent_table, "authors");
    assert_eq!(key.parent_columns, vec!["id".to_owned()]);
    assert_eq!(key.on_delete, forgedb_migrate::model::Action::Cascade);

    assert!(
        books
            .indexes
            .iter()
            .any(|index| index.name == "books_by_title" && !index.unique)
    );

    let authors = model.table("authors").unwrap();
    assert!(
        authors
            .indexes
            .iter()
            .any(|index| index.unique && index.from_constraint),
        "the UNIQUE constraint on name backs an index: {:?}",
        authors.indexes,
    );
}

#[tokio::test]
async fn forgedbs_own_tables_are_excluded_and_said_so() {
    let (model, _dir) = model_of(
        "CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT);
         CREATE TABLE _forgedb_users (id TEXT PRIMARY KEY, email TEXT);",
    )
    .await;

    assert_eq!(model.tables.len(), 1, "only the operator's tables migrate");
    assert_eq!(model.tables[0].name, "notes");
    assert!(
        model.excluded.contains(&"_forgedb_users".to_owned()),
        "the accounts table is excluded and named: {:?}",
        model.excluded,
    );
    assert!(
        model.excluded.contains(&"_forgedb_migrations".to_owned()),
        "so is the migration ledger: {:?}",
        model.excluded,
    );
}

#[test]
fn ddl_quotes_identifiers_and_doubles_embedded_quotes() {
    assert_eq!(ddl::quote("plain"), "\"plain\"");
    assert_eq!(ddl::quote("od\"d"), "\"od\"\"d\"");
    assert_eq!(
        ddl::quote("select"),
        "\"select\"",
        "a reserved word survives quoting"
    );
}

#[tokio::test]
async fn generated_ddl_reads_the_way_the_source_did() {
    let (model, _dir) = model_of(
        "CREATE TABLE authors (id UUID PRIMARY KEY, name TEXT NOT NULL UNIQUE);
         CREATE TABLE books (
             id     INTEGER PRIMARY KEY,
             author UUID NOT NULL REFERENCES authors(id) ON DELETE CASCADE,
             title  TEXT NOT NULL,
             rating REAL
         );
         CREATE INDEX books_by_title ON books (title);",
    )
    .await;

    let books = model.table("books").unwrap();
    let create = ddl::create_table(books);

    // No explicit NOT NULL: SQLite does not mark an INTEGER PRIMARY KEY as
    // such, and on the target both IDENTITY and PRIMARY KEY imply it.
    assert!(
        create.contains("\"id\" BIGINT GENERATED BY DEFAULT AS IDENTITY"),
        "{create}"
    );
    assert!(create.contains("\"author\" UUID NOT NULL"), "{create}");
    assert!(create.contains("\"rating\" DOUBLE PRECISION"), "{create}");
    assert!(create.contains("PRIMARY KEY (\"id\")"), "{create}");
    assert!(
        !create.contains("REFERENCES"),
        "foreign keys are added after the data, not in CREATE TABLE: {create}",
    );

    let keys = ddl::add_foreign_keys(books);
    assert_eq!(keys.len(), 1);
    assert!(
        keys[0].contains("REFERENCES \"authors\" (\"id\")"),
        "{}",
        keys[0]
    );
    assert!(keys[0].contains("ON DELETE CASCADE"), "{}", keys[0]);

    let indexes = ddl::create_indexes(books);
    assert_eq!(indexes.len(), 1);
    assert!(
        indexes[0].starts_with("CREATE INDEX \"books_by_title\" ON \"books\""),
        "{indexes:?}"
    );

    let authors = model.table("authors").unwrap();
    assert!(
        ddl::create_table(authors).contains("UNIQUE (\"name\")"),
        "a UNIQUE constraint stays a constraint rather than becoming a bare index",
    );
    assert!(
        ddl::create_indexes(authors).is_empty(),
        "the constraint's own index must not also be created separately",
    );
}

#[tokio::test]
async fn an_identity_sequence_is_advanced_past_the_imported_rows() {
    let (model, _dir) =
        model_of("CREATE TABLE notes (id INTEGER PRIMARY KEY, body TEXT NOT NULL);").await;
    let statement = ddl::advance_identity(model.table("notes").unwrap())
        .expect("a rowid alias needs its sequence moved");

    assert!(statement.contains("setval"), "{statement}");
    assert!(statement.contains("MAX(\"id\")"), "{statement}");
    assert!(
        statement.contains(", false)"),
        "the next value must be MAX+1, not MAX+2: {statement}",
    );
}

#[tokio::test]
async fn a_text_primary_key_is_not_an_identity_column() {
    let (model, _dir) = model_of("CREATE TABLE things (id UUID PRIMARY KEY, label TEXT);").await;
    let things = model.table("things").unwrap();

    assert_eq!(things.rowid_alias, None);
    assert!(ddl::advance_identity(things).is_none());
    assert!(!ddl::create_table(things).contains("IDENTITY"));
}

#[tokio::test]
async fn a_composite_primary_key_is_not_an_identity_column() {
    let (model, _dir) = model_of(
        "CREATE TABLE memberships (
             team   INTEGER NOT NULL,
             person INTEGER NOT NULL,
             PRIMARY KEY (team, person)
         );",
    )
    .await;
    let memberships = model.table("memberships").unwrap();

    assert_eq!(
        memberships.primary_key,
        vec!["team".to_owned(), "person".to_owned()]
    );
    assert_eq!(
        memberships.rowid_alias, None,
        "only a lone INTEGER PRIMARY KEY is a rowid alias"
    );
    assert!(
        ddl::create_table(memberships).contains("PRIMARY KEY (\"team\", \"person\")"),
        "key order matters and must be preserved",
    );
}

#[test]
fn type_mapping_covers_the_declared_spellings_and_refuses_the_rest() {
    for (declared, expected) in [
        ("TEXT", PostgresType::Text),
        ("varchar", PostgresType::Text),
        ("CHARACTER VARYING(40)", PostgresType::Text),
        ("BIGINT", PostgresType::BigInt),
        ("integer", PostgresType::BigInt),
        ("DOUBLE PRECISION", PostgresType::DoublePrecision),
        ("real", PostgresType::DoublePrecision),
        ("BOOLEAN", PostgresType::Boolean),
        ("uuid", PostgresType::Uuid),
        ("JSON", PostgresType::Json),
        ("jsonb", PostgresType::Jsonb),
        ("TIMESTAMPTZ", PostgresType::TimestampTz),
        ("TIMESTAMP", PostgresType::Timestamp),
        ("DATE", PostgresType::Date),
        ("BLOB", PostgresType::Bytea),
    ] {
        let mapping =
            PostgresType::map(declared).unwrap_or_else(|| panic!("`{declared}` should map"));
        assert_eq!(mapping.target, expected, "{declared}");
    }

    for declared in [
        "NUMERIC",
        "DECIMAL(10,2)",
        "MONEY",
        "INET",
        "TEXT[]",
        "",
        "nonsense",
    ] {
        assert!(
            PostgresType::map(declared).is_none(),
            "`{declared}` must not map"
        );
    }

    assert_eq!(
        PostgresType::map("VARCHAR(80)").unwrap().widening,
        Some(Widening::LengthDropped)
    );
    assert_eq!(
        PostgresType::map("VARCHAR").unwrap().widening,
        None,
        "no limit, nothing lost"
    );
    assert_eq!(
        PostgresType::map("INT").unwrap().widening,
        Some(Widening::IntegerWidened)
    );
    assert_eq!(PostgresType::map("BIGINT").unwrap().widening, None);
    assert_eq!(
        PostgresType::map("REAL").unwrap().widening,
        Some(Widening::FloatWidened)
    );
}

#[test]
fn literal_stripping_leaves_only_syntax() {
    let stripped = introspect::strip_literals(
        "CREATE TABLE t ( \"check\" TEXT DEFAULT 'has CHECK inside' ) -- CHECK in a comment",
    );
    assert!(!stripped.to_uppercase().contains("CHECK"), "{stripped}");
    assert!(stripped.contains("CREATE TABLE"), "{stripped}");

    assert!(introspect::contains_keyword("a CHECK (x)", "CHECK"));
    assert!(
        !introspect::contains_keyword("CHECKSUM", "CHECK"),
        "whole words only"
    );
    assert!(!introspect::contains_keyword("RECHECK", "CHECK"));
}

#[tokio::test]
async fn a_partial_index_is_refused_rather_than_created_in_full() {
    // A partial index admits a subset of rows. Created over all of them it
    // would enforce uniqueness the source never enforced, and the first
    // conflicting row would be rejected by a constraint the operator did not
    // write.
    let (model, _dir) = model_of(
        "CREATE TABLE tasks (id INTEGER PRIMARY KEY, owner TEXT, done BOOLEAN NOT NULL DEFAULT 0);
         CREATE UNIQUE INDEX one_open_task ON tasks (owner) WHERE done = 0;",
    )
    .await;

    let entry = model
        .unsupported
        .iter()
        .find(|e| e.kind == UnsupportedKind::PartialIndex)
        .unwrap_or_else(|| panic!("{:?}", model.unsupported));
    assert_eq!(entry.object, "one_open_task");

    let table = model.table("tasks").unwrap();
    assert!(
        table
            .indexes
            .iter()
            .all(|index| index.name != "one_open_task"),
        "the index must not be carried across in another form",
    );
}

#[tokio::test]
async fn an_expression_index_is_refused() {
    let (model, _dir) = model_of(
        "CREATE TABLE people (id INTEGER PRIMARY KEY, email TEXT NOT NULL);
         CREATE UNIQUE INDEX people_by_email ON people (lower(email));",
    )
    .await;

    let entry = model
        .unsupported
        .iter()
        .find(|e| e.kind == UnsupportedKind::ExpressionIndex)
        .unwrap_or_else(|| panic!("{:?}", model.unsupported));
    assert_eq!(entry.object, "people_by_email");
}

#[tokio::test]
async fn a_collated_index_is_refused_because_it_decides_which_rows_collide() {
    let (model, _dir) = model_of(
        "CREATE TABLE people (id INTEGER PRIMARY KEY, email TEXT NOT NULL);
         CREATE UNIQUE INDEX people_by_email ON people (email COLLATE NOCASE);",
    )
    .await;

    let entry = model
        .unsupported
        .iter()
        .find(|e| e.kind == UnsupportedKind::Collation)
        .unwrap_or_else(|| panic!("{:?}", model.unsupported));
    assert_eq!(entry.object, "people_by_email");
}

#[tokio::test]
async fn a_descending_index_is_created_ascending_and_the_difference_is_noted() {
    // Not a refusal: PostgreSQL scans an index backwards just as readily, and
    // uniqueness is unaffected. But it is a difference, so it is reported.
    let (model, _dir) = model_of(
        "CREATE TABLE posts (id INTEGER PRIMARY KEY, created TIMESTAMPTZ);
         CREATE INDEX posts_recent ON posts (created DESC);",
    )
    .await;

    assert!(model.is_complete(), "{:?}", model.unsupported);
    assert!(
        model.notes.iter().any(|note| note.object == "posts_recent"),
        "{:?}",
        model.notes,
    );
    let table = model.table("posts").unwrap();
    assert!(
        table
            .indexes
            .iter()
            .any(|index| index.name == "posts_recent")
    );
}

#[tokio::test]
async fn the_defaults_both_engines_spell_alike_survive_and_the_rest_are_refused() {
    // CURRENT_TIMESTAMP means the same thing in both engines, so it crosses.
    let (model, _dir) = model_of(
        "CREATE TABLE a (id INTEGER PRIMARY KEY, at TIMESTAMPTZ DEFAULT CURRENT_TIMESTAMP);",
    )
    .await;
    assert!(model.is_complete(), "{:?}", model.unsupported);
    let column = model.table("a").unwrap().column("at").unwrap();
    assert_eq!(column.default.as_deref(), Some("CURRENT_TIMESTAMP"));

    // An expression default does not. Translating it would mean translating
    // SQLite's function library, and getting it nearly right is worse than
    // refusing.
    let (model, _dir) =
        model_of("CREATE TABLE b (id INTEGER PRIMARY KEY, n INTEGER DEFAULT (abs(-3)));").await;
    let entry = model
        .unsupported
        .iter()
        .find(|e| e.kind == UnsupportedKind::DefaultExpression)
        .unwrap_or_else(|| panic!("{:?}", model.unsupported));
    assert!(entry.object.contains('n'), "{}", entry.object);
}

#[tokio::test]
async fn a_boolean_default_is_translated_out_of_sqlites_spelling() {
    // SQLite stores 0 and 1; PostgreSQL will not accept either as a boolean.
    let (model, _dir) = model_of(
        "CREATE TABLE flags (id INTEGER PRIMARY KEY,
                             on_  BOOLEAN NOT NULL DEFAULT 1,
                             off_ BOOLEAN NOT NULL DEFAULT 0);",
    )
    .await;

    let table = model.table("flags").unwrap();
    assert_eq!(
        table.column("on_").unwrap().default.as_deref(),
        Some("TRUE")
    );
    assert_eq!(
        table.column("off_").unwrap().default.as_deref(),
        Some("FALSE")
    );
    assert!(ddl::create_table(table).contains("DEFAULT TRUE"));
}
