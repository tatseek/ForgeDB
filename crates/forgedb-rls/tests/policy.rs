//! Policy parsing and resolution, with an emphasis on what must *not* happen.
//!
//! Every test here is about a decision that would be invisible if it were
//! wrong: a denial that silently became permission, or a predicate that quietly
//! matched more rows than it should.

// Test assertions signal failure by panicking; the workspace-wide bans on
// unwrap/expect/panic exist to protect request-handling paths, not tests.
#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use forgedb_rls::{Command, Identity, Policy, PolicySet, Role, resolve, resolve_check};
use forgedb_sql::{Access, Operator, Predicate};

fn policy(command: Command, using: &str) -> Policy {
    Policy {
        table: "notes".into(),
        name: format!("{}_policy", command.as_str()),
        command,
        using: Some(using.into()),
        check: None,
    }
}

fn enabled(policies: Vec<Policy>) -> PolicySet {
    PolicySet::new(["notes".to_owned()], policies)
}

#[test]
fn a_table_without_rls_is_unrestricted() {
    let policies = PolicySet::new(Vec::<String>::new(), Vec::new());
    let access = resolve(&policies, "notes", Command::Select, &Identity::anonymous());
    assert_eq!(
        access,
        Access::Unrestricted,
        "RLS off means PostgreSQL's behaviour"
    );
}

#[test]
fn rls_enabled_with_no_policy_denies() {
    let policies = enabled(Vec::new());
    for command in [
        Command::Select,
        Command::Insert,
        Command::Update,
        Command::Delete,
    ] {
        let access = resolve(&policies, "notes", command, &Identity::authenticated("u1"));
        assert_eq!(
            access,
            Access::Denied,
            "enabling RLS without a policy must lock the table for {command:?}",
        );
    }
}

#[test]
fn a_policy_for_one_command_does_not_cover_another() {
    let policies = enabled(vec![policy(Command::Select, "owner = auth.uid()")]);
    let identity = Identity::authenticated("u1");

    assert!(matches!(
        resolve(&policies, "notes", Command::Select, &identity),
        Access::Restricted(_)
    ));
    assert_eq!(
        resolve(&policies, "notes", Command::Delete, &identity),
        Access::Denied,
        "a select policy must not authorise a delete",
    );
}

#[test]
fn an_anonymous_caller_fails_a_policy_that_names_auth_uid() {
    let policies = enabled(vec![policy(Command::Select, "owner = auth.uid()")]);
    let access = resolve(&policies, "notes", Command::Select, &Identity::anonymous());
    assert_eq!(
        access,
        Access::Denied,
        "with no user id there is nothing the policy could match",
    );
}

#[test]
fn the_service_role_bypasses_every_policy() {
    let policies = enabled(vec![policy(Command::Select, "false")]);
    let identity = Identity::service_role();
    assert_eq!(identity.role, Role::ServiceRole);
    assert_eq!(
        resolve(&policies, "notes", Command::Select, &identity),
        Access::Unrestricted,
    );
}

#[test]
fn a_malformed_policy_denies_rather_than_being_ignored() {
    let policies = enabled(vec![policy(Command::Select, "owner == auth.uid()")]);
    let access = resolve(
        &policies,
        "notes",
        Command::Select,
        &Identity::authenticated("u1"),
    );
    assert_eq!(
        access,
        Access::Denied,
        "a policy ForgeDB cannot parse must not be treated as absent",
    );
}

#[test]
fn or_is_refused_so_it_cannot_be_read_as_and() {
    let policies = enabled(vec![policy(Command::Select, "owner = auth.uid() or true")]);
    assert_eq!(
        resolve(
            &policies,
            "notes",
            Command::Select,
            &Identity::authenticated("u1")
        ),
        Access::Denied,
        "`or` is outside the grammar; accepting it loosely would widen access",
    );
}

#[test]
fn several_policies_combine_permissively() {
    let policies = enabled(vec![
        policy(Command::Select, "owner = auth.uid()"),
        Policy {
            table: "notes".into(),
            name: "public".into(),
            command: Command::Select,
            using: Some("visibility = 'public'".into()),
            check: None,
        },
    ]);
    let access = resolve(
        &policies,
        "notes",
        Command::Select,
        &Identity::authenticated("u1"),
    );
    match access {
        Access::Restricted(Predicate::Any(parts)) => assert_eq!(parts.len(), 2),
        other => panic!("expected two alternatives, got {other:?}"),
    }
}

#[test]
fn a_true_policy_is_unrestricted_and_a_false_one_is_denied() {
    assert_eq!(
        resolve(
            &enabled(vec![policy(Command::Select, "true")]),
            "notes",
            Command::Select,
            &Identity::anonymous(),
        ),
        Access::Unrestricted,
    );
    assert_eq!(
        resolve(
            &enabled(vec![policy(Command::Select, "false")]),
            "notes",
            Command::Select,
            &Identity::anonymous(),
        ),
        Access::Denied,
    );
}

#[test]
fn a_policy_compiles_to_a_bound_comparison_not_text() {
    let policies = enabled(vec![policy(Command::Select, "owner = auth.uid()")]);
    let access = resolve(
        &policies,
        "notes",
        Command::Select,
        &Identity::authenticated("u1"),
    );
    match access {
        Access::Restricted(Predicate::Filter(filter)) => {
            assert_eq!(filter.column, "owner");
            assert!(matches!(filter.operator, Operator::Eq(_)));
        }
        other => panic!("expected one comparison, got {other:?}"),
    }
}

#[test]
fn auth_role_resolves_to_the_callers_role() {
    let policies = enabled(vec![policy(Command::Select, "kind = auth.role()")]);
    for (identity, expected) in [
        (Identity::anonymous(), "anon"),
        (Identity::authenticated("u1"), "authenticated"),
    ] {
        match resolve(&policies, "notes", Command::Select, &identity) {
            Access::Restricted(Predicate::Filter(filter)) => {
                assert_eq!(
                    filter.operator,
                    Operator::Eq(forgedb_db::Value::Text(expected.to_owned())),
                );
            }
            other => panic!("expected a comparison, got {other:?}"),
        }
    }
}

#[test]
fn an_insert_is_gated_by_its_check_not_by_a_using_filter() {
    let policies = enabled(vec![Policy {
        table: "notes".into(),
        name: "own_rows".into(),
        command: Command::Insert,
        using: None,
        check: Some("owner = auth.uid()".into()),
    }]);
    let identity = Identity::authenticated("u1");

    assert_eq!(
        resolve(&policies, "notes", Command::Insert, &identity),
        Access::Unrestricted,
        "an insert has no existing rows to filter",
    );
    assert!(
        matches!(
            resolve_check(&policies, "notes", Command::Insert, &identity),
            Access::Restricted(_)
        ),
        "the resulting row must still be checked",
    );
}

#[test]
fn a_check_defaults_to_the_using_expression() {
    let policies = enabled(vec![policy(Command::Update, "owner = auth.uid()")]);
    let identity = Identity::authenticated("u1");
    assert!(
        matches!(
            resolve_check(&policies, "notes", Command::Update, &identity),
            Access::Restricted(_)
        ),
        "as in PostgreSQL, WITH CHECK falls back to USING",
    );
}

#[test]
fn a_delete_has_nothing_to_check() {
    let policies = enabled(vec![policy(Command::Delete, "owner = auth.uid()")]);
    assert_eq!(
        resolve_check(
            &policies,
            "notes",
            Command::Delete,
            &Identity::authenticated("u1")
        ),
        Access::Unrestricted,
        "a delete leaves no row behind to check",
    );
}

#[test]
fn an_unparseable_operand_is_refused_rather_than_guessed() {
    for expression in [
        "owner = other_column",
        "owner = null",
        "owner",
        "owner =",
        "owner = 'unterminated",
        "owner = secret.value()",
        "1 = 1",
        "",
    ] {
        let policies = enabled(vec![policy(Command::Select, expression)]);
        assert_eq!(
            resolve(
                &policies,
                "notes",
                Command::Select,
                &Identity::authenticated("u1")
            ),
            Access::Denied,
            "`{expression}` must be refused",
        );
    }
}

#[test]
fn a_quote_in_a_literal_cannot_end_the_expression_early() {
    // The literal is `it's fine`, written with SQL's doubled quote. If the
    // tokenizer ended the string at the inner quote, the rest would be parsed
    // as syntax — which is the shape of an injection.
    let policies = enabled(vec![policy(Command::Select, "note = 'it''s fine'")]);
    match resolve(&policies, "notes", Command::Select, &Identity::anonymous()) {
        Access::Restricted(Predicate::Filter(filter)) => {
            assert_eq!(
                filter.operator,
                Operator::Eq(forgedb_db::Value::Text("it's fine".to_owned())),
            );
        }
        other => panic!("expected the whole literal, got {other:?}"),
    }
}

#[test]
fn a_conjunction_keeps_every_term() {
    let policies = enabled(vec![policy(
        Command::Select,
        "owner = auth.uid() and archived = false",
    )]);
    match resolve(
        &policies,
        "notes",
        Command::Select,
        &Identity::authenticated("u1"),
    ) {
        Access::Restricted(Predicate::All(parts)) => assert_eq!(parts.len(), 2),
        other => panic!("expected two terms, got {other:?}"),
    }
}

#[test]
fn is_null_is_available_and_is_not_an_equality() {
    let policies = enabled(vec![policy(Command::Select, "deleted_at is null")]);
    match resolve(&policies, "notes", Command::Select, &Identity::anonymous()) {
        Access::Restricted(Predicate::Filter(filter)) => {
            assert_eq!(filter.operator, Operator::Is(forgedb_sql::IsOperand::Null),);
        }
        other => panic!("expected an is-null test, got {other:?}"),
    }
}
