//! Unit tests for the query grammar and SQL generation.
//!
//! These run against a real schema, but no HTTP: the parser takes key/value
//! pairs, which is the whole point of keeping it out of `forgedb-rest`.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use forgedb_core::config::DatabaseConfig;
use forgedb_db::{Database, Migration, Schema, Value};
use forgedb_sql::{
    Access, Condition, Filter, MAX_DEPTH, Operator, Predicate, Query, QueryError, Selection,
    build_delete, build_insert, build_select, build_update, parse_query,
};

/// Every filter in a parsed condition, in the order the tree holds them.
///
/// Tests that supply only flat filters do not care about the tree's shape, and
/// should not be rewritten the next time it changes. Tests that *do* care
/// assert on `query.condition` directly.
fn flat(query: &Query) -> Vec<&Filter> {
    fn walk<'a>(condition: &'a Condition, out: &mut Vec<&'a Filter>) {
        match condition {
            Condition::Filter(filter) => out.push(filter),
            Condition::All(parts) | Condition::Any(parts) => {
                parts.iter().for_each(|part| walk(part, out));
            }
            Condition::Not(inner) => walk(inner, out),
        }
    }
    let mut out = Vec::new();
    if let Some(condition) = &query.condition {
        walk(condition, &mut out);
    }
    out
}

const SCHEMA: &str = "CREATE TABLE items (
    id       INTEGER PRIMARY KEY,
    name     TEXT NOT NULL,
    note     TEXT,
    quantity BIGINT NOT NULL DEFAULT 0,
    active   BOOLEAN NOT NULL DEFAULT 1,
    ref      UUID,
    made_at  TIMESTAMPTZ,
    ordered  BOOLEAN NOT NULL DEFAULT 0
)";

async fn schema() -> (Schema, tempfile::TempDir) {
    let dir = tempfile::tempdir().expect("temp dir");
    let config = DatabaseConfig {
        path: dir.path().join("g.db"),
        ..Default::default()
    };
    let db = Database::open(&config).await.expect("open");
    db.migrate(vec![Migration {
        version: 1,
        name: "items".into(),
        sql: SCHEMA.into(),
    }])
    .await
    .expect("migrate");
    let schema = db.schema().await.expect("schema");
    (schema, dir)
}

fn pairs(input: &[(&str, &str)]) -> Vec<(String, String)> {
    input
        .iter()
        .map(|(k, v)| ((*k).to_owned(), (*v).to_owned()))
        .collect()
}

macro_rules! with_items {
    (|$table:ident| $body:block) => {{
        let (schema, _dir) = schema().await;
        let $table = schema.table("items").expect("items exists");
        $body
    }};
}

#[tokio::test]
async fn parses_each_supported_operator() {
    with_items!(|table| {
        let query = parse_query(
            table,
            &pairs(&[
                ("id", "eq.1"),
                ("quantity", "gt.5"),
                ("quantity", "gte.5"),
                ("quantity", "lt.9"),
                ("quantity", "lte.9"),
                ("name", "neq.x"),
                ("name", "like.*sam*"),
                ("note", "ilike.*SAM*"),
                ("id", "in.(1,2,3)"),
                ("note", "is.null"),
            ]),
            1000,
        )
        .expect("all operators parse");

        assert_eq!(flat(&query).len(), 10);
        assert!(matches!(
            flat(&query)[0].operator,
            Operator::Eq(Value::Integer(1))
        ));
        assert!(matches!(&flat(&query)[6].operator, Operator::Like(p) if p == "%sam%"));
        assert!(matches!(&flat(&query)[8].operator, Operator::In(v) if v.len() == 3));
    });
}

#[tokio::test]
async fn rejects_unknown_operators_and_columns() {
    with_items!(|table| {
        let error = parse_query(table, &pairs(&[("id", "exotic.1")]), 1000).unwrap_err();
        assert!(
            matches!(error, QueryError::UnknownOperator { .. }),
            "got {error:?}"
        );

        let error = parse_query(table, &pairs(&[("nope", "eq.1")]), 1000).unwrap_err();
        assert!(
            matches!(error, QueryError::UnknownColumn { .. }),
            "got {error:?}"
        );

        // A filter with no operator at all.
        let error = parse_query(table, &pairs(&[("id", "1")]), 1000).unwrap_err();
        assert!(
            matches!(error, QueryError::MalformedFilter { .. }),
            "got {error:?}"
        );
    });
}

#[tokio::test]
async fn filter_operands_are_validated_against_the_column_type() {
    with_items!(|table| {
        // A filter on a typed column with a nonsense operand is an error, not a
        // query that quietly matches nothing.
        let error = parse_query(table, &pairs(&[("ref", "eq.not-a-uuid")]), 1000).unwrap_err();
        assert!(
            matches!(error, QueryError::TypeMismatch { .. }),
            "got {error:?}"
        );

        let error = parse_query(table, &pairs(&[("quantity", "gt.abc")]), 1000).unwrap_err();
        assert!(
            matches!(error, QueryError::TypeMismatch { .. }),
            "got {error:?}"
        );

        // A valid UUID is canonicalised, so `eq` matches what was stored.
        let query = parse_query(
            table,
            &pairs(&[("ref", "eq.550E8400-E29B-41D4-A716-446655440000")]),
            1000,
        )
        .unwrap();
        assert!(
            matches!(&flat(&query)[0].operator, Operator::Eq(Value::Text(t))
                if t == "550e8400-e29b-41d4-a716-446655440000"),
        );
    });
}

#[tokio::test]
async fn like_patterns_translate_wildcards_and_escape_literals() {
    with_items!(|table| {
        let query = parse_query(table, &pairs(&[("name", "like.*sam*")]), 1000).unwrap();
        assert!(matches!(&flat(&query)[0].operator, Operator::Like(p) if p == "%sam%"));

        // A literal percent must not become a wildcard.
        let query = parse_query(table, &pairs(&[("name", "like.100%")]), 1000).unwrap();
        assert!(matches!(&flat(&query)[0].operator, Operator::Like(p) if p == "100\\%"));

        let query = parse_query(table, &pairs(&[("name", "like.a_b")]), 1000).unwrap();
        assert!(matches!(&flat(&query)[0].operator, Operator::Like(p) if p == "a\\_b"));
    });
}

#[tokio::test]
async fn in_lists_handle_quoting_and_reject_malformed_input() {
    with_items!(|table| {
        let query = parse_query(table, &pairs(&[("name", "in.(a,b,c)")]), 1000).unwrap();
        assert!(matches!(&flat(&query)[0].operator, Operator::In(v) if v.len() == 3));

        // A quoted element may contain a comma.
        let query = parse_query(table, &pairs(&[("name", "in.(\"a,b\",c)")]), 1000).unwrap();
        match &flat(&query)[0].operator {
            Operator::In(values) => {
                assert_eq!(values.len(), 2);
                assert_eq!(values[0], Value::Text("a,b".into()));
            }
            other => panic!("expected In, got {other:?}"),
        }

        for bad in ["in.a,b", "in.(a,b", "in.()", "in.(\"unclosed)"] {
            assert!(
                parse_query(table, &pairs(&[("name", bad)]), 1000).is_err(),
                "`{bad}` should be rejected",
            );
        }
    });
}

#[tokio::test]
async fn is_accepts_only_its_keywords() {
    with_items!(|table| {
        for good in ["is.null", "is.not.null", "is.true", "is.false"] {
            assert!(
                parse_query(table, &pairs(&[("note", good)]), 1000).is_ok(),
                "`{good}`"
            );
        }
        let error = parse_query(table, &pairs(&[("note", "is.maybe")]), 1000).unwrap_err();
        assert!(
            matches!(error, QueryError::InvalidIsOperand { .. }),
            "got {error:?}"
        );
    });
}

#[tokio::test]
async fn select_validates_columns_and_rejects_postgrest_extras() {
    with_items!(|table| {
        let query = parse_query(table, &pairs(&[("select", "id,name")]), 1000).unwrap();
        assert_eq!(
            query.selection,
            Selection::Columns(vec!["id".into(), "name".into()])
        );

        assert_eq!(
            parse_query(table, &pairs(&[("select", "*")]), 1000)
                .unwrap()
                .selection,
            Selection::All,
        );

        assert!(parse_query(table, &pairs(&[("select", "nope")]), 1000).is_err());
        // Renaming and embedding are PostgREST features ForgeDB does not have;
        // better to reject than to treat `alias:id` as a column name.
        assert!(parse_query(table, &pairs(&[("select", "alias:id")]), 1000).is_err());
        assert!(parse_query(table, &pairs(&[("select", "other(id)")]), 1000).is_err());
        assert!(parse_query(table, &pairs(&[("select", "")]), 1000).is_err());
    });
}

#[tokio::test]
async fn order_parses_direction_and_null_placement() {
    with_items!(|table| {
        let query = parse_query(
            table,
            &pairs(&[("order", "name.desc,id.asc.nullsfirst")]),
            1000,
        )
        .unwrap();
        assert_eq!(query.order.len(), 2);
        assert_eq!(query.order[0].column, "name");

        // Default is ascending, matching PostgREST.
        let query = parse_query(table, &pairs(&[("order", "name")]), 1000).unwrap();
        assert_eq!(query.order[0].direction, forgedb_sql::Direction::Asc);

        assert!(parse_query(table, &pairs(&[("order", "name.sideways")]), 1000).is_err());
        assert!(parse_query(table, &pairs(&[("order", "nope.asc")]), 1000).is_err());
    });
}

#[tokio::test]
async fn limit_and_offset_are_bounded() {
    with_items!(|table| {
        let query = parse_query(table, &pairs(&[("limit", "10"), ("offset", "20")]), 1000).unwrap();
        assert_eq!(query.limit, Some(10));
        assert_eq!(query.offset, Some(20));

        let error = parse_query(table, &pairs(&[("limit", "100000")]), 1000).unwrap_err();
        assert!(
            matches!(error, QueryError::LimitTooLarge { maximum: 1000 }),
            "got {error:?}"
        );

        for bad in ["-1", "abc", "1.5", ""] {
            assert!(
                parse_query(table, &pairs(&[("limit", bad)]), 1000).is_err(),
                "limit=`{bad}` should be rejected",
            );
        }
    });
}

#[tokio::test]
async fn generated_sql_binds_every_value() {
    with_items!(|table| {
        let query = parse_query(
            table,
            &pairs(&[("name", "eq.sam"), ("quantity", "gt.5"), ("id", "in.(1,2)")]),
            1000,
        )
        .unwrap();
        let statement = build_select(table, &query, 1000, &Access::Unrestricted).unwrap();

        assert!(
            !statement.sql.contains("sam"),
            "no caller value may appear in SQL text: {}",
            statement.sql,
        );
        assert_eq!(
            statement.params.len(),
            4,
            "name, quantity, and two in-list values"
        );
        assert!(statement.sql.contains("\"name\" = ?1"));
        assert!(statement.sql.contains("\"quantity\" > ?2"));
        assert!(statement.sql.contains("IN (?3, ?4)"));
        assert!(
            statement.sql.contains(" LIMIT 1000"),
            "a select is always bounded"
        );
    });
}

#[tokio::test]
async fn select_projects_named_columns_in_order() {
    with_items!(|table| {
        let query = parse_query(table, &pairs(&[("select", "name,id")]), 1000).unwrap();
        let statement = build_select(table, &query, 1000, &Access::Unrestricted).unwrap();
        assert!(
            statement
                .sql
                .starts_with("SELECT \"name\", \"id\" FROM \"items\"")
        );

        // Unqualified selects list columns rather than using `*`, so response
        // order is the schema's.
        let all = build_select(table, &Default::default(), 1000, &Access::Unrestricted).unwrap();
        assert!(
            all.sql.starts_with("SELECT \"id\", \"name\", \"note\""),
            "{}",
            all.sql
        );
    });
}

#[tokio::test]
async fn like_declares_an_escape_character() {
    with_items!(|table| {
        let query = parse_query(table, &pairs(&[("name", "like.100%")]), 1000).unwrap();
        let statement = build_select(table, &query, 1000, &Access::Unrestricted).unwrap();
        assert!(
            statement.sql.contains("ESCAPE"),
            "the escape character must be declared or the escaping is inert: {}",
            statement.sql,
        );
    });
}

#[tokio::test]
async fn mutations_without_a_filter_are_refused() {
    with_items!(|table| {
        let unfiltered = parse_query(table, &[], 1000).unwrap();

        let error = build_delete(table, &unfiltered, None, &Access::Unrestricted).unwrap_err();
        assert!(
            matches!(error, QueryError::UnfilteredMutation { verb: "DELETE" }),
            "got {error:?}"
        );

        let error = build_update(
            table,
            &[("name".into(), Value::Text("x".into()))],
            &unfiltered,
            None,
            &Access::Unrestricted,
        )
        .unwrap_err();
        assert!(
            matches!(error, QueryError::UnfilteredMutation { verb: "UPDATE" }),
            "got {error:?}"
        );

        // With a filter, both build.
        let filtered = parse_query(table, &pairs(&[("id", "eq.1")]), 1000).unwrap();
        assert!(build_delete(table, &filtered, None, &Access::Unrestricted).is_ok());
        assert!(
            build_update(
                table,
                &[("name".into(), Value::Text("x".into()))],
                &filtered,
                None,
                &Access::Unrestricted,
            )
            .is_ok(),
        );
    });
}

#[tokio::test]
async fn returning_is_appended_only_when_asked_for() {
    with_items!(|table| {
        let plain = build_insert(
            table,
            &["name".into()],
            vec![Value::Text("x".into())],
            None,
            &Access::Unrestricted,
        )
        .unwrap();
        assert!(!plain.sql.contains("RETURNING"));

        let selection = Selection::All;
        let with_rows = build_insert(
            table,
            &["name".into()],
            vec![Value::Text("x".into())],
            Some(&selection),
            &Access::Unrestricted,
        )
        .unwrap();
        assert!(
            with_rows.sql.contains("RETURNING \"id\", \"name\""),
            "{}",
            with_rows.sql
        );
    });
}

#[tokio::test]
async fn identifiers_with_quotes_are_doubled_in_generated_sql() {
    let dir = tempfile::tempdir().unwrap();
    let config = DatabaseConfig {
        path: dir.path().join("q.db"),
        ..Default::default()
    };
    let db = Database::open(&config).await.unwrap();
    db.migrate(vec![Migration {
        version: 1,
        name: "odd".into(),
        sql: "CREATE TABLE \"od\"\"d\"(\"we\"\"ird\" TEXT)".into(),
    }])
    .await
    .unwrap();

    let schema = db.schema().await.unwrap();
    let table = schema.table("od\"d").expect("awkward table name resolves");
    let query = parse_query(table, &pairs(&[("select", "we\"ird")]), 1000).unwrap();
    let statement = build_select(table, &query, 1000, &Access::Unrestricted).unwrap();

    assert!(statement.sql.contains("\"we\"\"ird\""), "{}", statement.sql);
    assert!(statement.sql.contains("\"od\"\"d\""), "{}", statement.sql);
}

// ---------------------------------------------------------------------------
// Boolean composition
// ---------------------------------------------------------------------------

/// A policy narrow enough that widening it would be obvious in the SQL.
fn only_ada() -> Access {
    Access::Restricted(Predicate::Filter(Filter {
        column: "name".to_owned(),
        operator: Operator::Eq(Value::Text("ada".to_owned())),
    }))
}

#[tokio::test]
async fn an_or_group_parses_into_a_disjunction() {
    with_items!(|table| {
        let query = parse_query(
            table,
            &pairs(&[("or", "(name.eq.ada,quantity.gte.5)")]),
            1000,
        )
        .expect("or group parses");

        match query.condition.as_ref().expect("a condition") {
            Condition::Any(parts) => {
                assert_eq!(parts.len(), 2);
                assert!(matches!(parts[0], Condition::Filter(_)));
            }
            other => panic!("expected Any, got {other:?}"),
        }
    });
}

#[tokio::test]
async fn groups_nest_and_keep_their_shape() {
    with_items!(|table| {
        let query = parse_query(
            table,
            &pairs(&[("or", "(name.eq.ada,and(quantity.gte.5,active.is.true))")]),
            1000,
        )
        .expect("nested group parses");

        let Some(Condition::Any(parts)) = query.condition.as_ref() else {
            panic!("expected Any, got {:?}", query.condition);
        };
        assert_eq!(parts.len(), 2);
        let Condition::All(inner) = &parts[1] else {
            panic!("expected a nested All, got {:?}", parts[1]);
        };
        assert_eq!(inner.len(), 2);
    });
}

#[tokio::test]
async fn not_negates_a_filter_and_a_whole_group() {
    with_items!(|table| {
        let query = parse_query(table, &pairs(&[("id", "not.eq.1")]), 1000).expect("not.eq parses");
        let Some(Condition::Not(inner)) = query.condition.as_ref() else {
            panic!("expected Not, got {:?}", query.condition);
        };
        assert!(matches!(**inner, Condition::Filter(_)));

        let query = parse_query(table, &pairs(&[("not.or", "(id.eq.1,id.eq.2)")]), 1000)
            .expect("not.or parses");
        let Some(Condition::Not(inner)) = query.condition.as_ref() else {
            panic!("expected Not, got {:?}", query.condition);
        };
        assert!(matches!(**inner, Condition::Any(_)));
    });
}

#[tokio::test]
async fn is_not_null_keeps_its_own_not() {
    with_items!(|table| {
        // `is.not.null` is one operator, not a negated `is.null`: only a
        // *leading* `not.` negates.
        let query = parse_query(table, &pairs(&[("note", "is.not.null")]), 1000).unwrap();
        assert!(matches!(
            query.condition,
            Some(Condition::Filter(Filter {
                operator: Operator::Is(forgedb_sql::IsOperand::NotNull),
                ..
            }))
        ));

        let query = parse_query(table, &pairs(&[("note", "not.is.null")]), 1000).unwrap();
        assert!(matches!(query.condition, Some(Condition::Not(_))));
    });
}

#[tokio::test]
async fn several_parameters_still_combine_with_and() {
    with_items!(|table| {
        let query = parse_query(
            table,
            &pairs(&[("active", "is.true"), ("or", "(id.eq.1,id.eq.2)")]),
            1000,
        )
        .expect("a filter beside a group parses");

        let Some(Condition::All(parts)) = query.condition.as_ref() else {
            panic!("expected All, got {:?}", query.condition);
        };
        assert_eq!(parts.len(), 2);
        assert!(matches!(parts[0], Condition::Filter(_)));
        assert!(matches!(parts[1], Condition::Any(_)));
    });
}

/// The test this whole feature exists to be safe for.
///
/// `AND` binds tighter than `OR`. If the caller's disjunction were emitted
/// without parentheses, `a OR b AND policy` would parse as `a OR (b AND
/// policy)` and every row matching `a` would be returned regardless of the
/// policy. The parentheses are the only thing preventing that.
#[tokio::test]
async fn a_group_is_parenthesised_so_a_policy_cannot_be_escaped() {
    with_items!(|table| {
        let query = parse_query(table, &pairs(&[("or", "(id.eq.1,id.eq.2)")]), 1000).unwrap();
        let statement = build_select(table, &query, 100, &only_ada()).expect("statement builds");

        assert!(
            statement
                .sql
                .contains(r#"WHERE ("id" = ?1 OR "id" = ?2) AND "name" = ?3"#),
            "the caller's OR must be bracketed before the policy is ANDed on: {}",
            statement.sql,
        );

        // The same for a negated group, and for a mutation, where a bypass
        // would not merely leak rows but change them.
        let query = parse_query(table, &pairs(&[("not.or", "(id.eq.1,id.eq.2)")]), 1000).unwrap();
        let statement = build_delete(table, &query, None, &only_ada()).expect("delete builds");
        assert!(
            statement
                .sql
                .contains(r#"WHERE NOT (("id" = ?1 OR "id" = ?2)) AND "name" = ?3"#),
            "{}",
            statement.sql,
        );
    });
}

#[tokio::test]
async fn every_operand_in_a_group_is_still_bound() {
    with_items!(|table| {
        let query = parse_query(
            table,
            &pairs(&[("or", "(name.eq.'; DROP TABLE items; --,id.in.(1,2))")]),
            1000,
        )
        .expect("a hostile-looking operand is data, not syntax");
        let statement = build_select(table, &query, 100, &Access::Unrestricted).unwrap();

        assert!(!statement.sql.contains("DROP"), "{}", statement.sql);
        assert_eq!(statement.params.len(), 3);
        assert_eq!(
            statement.params[0],
            Value::Text("'; DROP TABLE items; --".to_owned())
        );
    });
}

#[tokio::test]
async fn nesting_deeper_than_the_cap_is_refused() {
    with_items!(|table| {
        let nest = |levels: usize| {
            let mut inner = String::from("id.eq.1");
            for _ in 0..levels {
                inner = format!("and({inner})");
            }
            format!("({inner})")
        };

        // The top-level group is level one, so `MAX_DEPTH - 1` wrappers fit.
        let deepest = nest(MAX_DEPTH - 1);
        assert!(parse_query(table, &pairs(&[("or", &deepest)]), 1000).is_ok());

        let too_deep = nest(MAX_DEPTH);
        let error = parse_query(table, &pairs(&[("or", &too_deep)]), 1000)
            .expect_err("one level past the cap must be refused");
        assert!(
            matches!(error, QueryError::FilterTooDeep { maximum } if maximum == MAX_DEPTH),
            "got {error:?}",
        );
    });
}

#[tokio::test]
async fn malformed_groups_are_refused() {
    with_items!(|table| {
        for bad in [
            "id.eq.1",            // not parenthesised at all
            "()",                 // empty
            "(   )",              // empty but for spaces
            "(id.eq.1",           // unclosed
            "(id.eq.1,)",         // trailing separator
            "(id.eq.1,,id.eq.2)", // empty member
            "(noSuchColumn.eq.1)",
            "(id.eq.1,and(id.eq.2)", // unbalanced nesting
        ] {
            assert!(
                parse_query(table, &pairs(&[("or", bad)]), 1000).is_err(),
                "`or={bad}` should be rejected",
            );
        }
    });
}

#[tokio::test]
async fn a_quoted_comma_does_not_split_a_group() {
    with_items!(|table| {
        let query = parse_query(
            table,
            &pairs(&[("or", "(name.in.(\"a,b\",c),id.eq.1)")]),
            1000,
        )
        .expect("a quoted comma stays inside its list");

        let Some(Condition::Any(parts)) = query.condition.as_ref() else {
            panic!("expected Any, got {:?}", query.condition);
        };
        assert_eq!(
            parts.len(),
            2,
            "the quoted comma must not have split a term"
        );
        let Condition::Filter(Filter {
            operator: Operator::In(values),
            ..
        }) = &parts[0]
        else {
            panic!("expected an In filter, got {:?}", parts[0]);
        };
        assert_eq!(values.len(), 2);
        assert_eq!(values[0], Value::Text("a,b".to_owned()));
    });
}

#[tokio::test]
async fn a_column_named_like_a_keyword_is_still_a_column() {
    with_items!(|table| {
        // `ordered` begins with `or`. It is a group only when a `(` follows.
        let query = parse_query(table, &pairs(&[("ordered", "is.true")]), 1000)
            .expect("a top-level filter on `ordered`");
        assert!(matches!(query.condition, Some(Condition::Filter(_))));

        let query = parse_query(table, &pairs(&[("or", "(ordered.is.true,id.eq.1)")]), 1000)
            .expect("`ordered` inside a group");
        let Some(Condition::Any(parts)) = query.condition.as_ref() else {
            panic!("expected Any, got {:?}", query.condition);
        };
        assert!(matches!(
            &parts[0],
            Condition::Filter(Filter { column, .. }) if column == "ordered",
        ));
    });
}
