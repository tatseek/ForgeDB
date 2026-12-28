//! The restricted policy expression language.
//!
//! Deliberately small. A policy is a conjunction of simple comparisons between
//! a column of the row and a literal or an `auth.*` value. There is no `or`, no
//! nesting, no subquery, no function call beyond `auth.uid()` and
//! `auth.role()`, and no arithmetic.
//!
//! ```text
//! expression := term ("and" term)*
//! term       := "true" | "false"
//!             | column "is" ["not"] "null"
//!             | column op operand
//!             | auth_call op operand
//! op         := "=" | "<>" | "!=" | ">" | ">=" | "<" | "<="
//! operand    := "auth.uid()" | "auth.role()" | string | number | "true" | "false"
//! ```
//!
//! The grammar is small on purpose: every accepted expression compiles to a
//! parameterised SQL fragment, so no part of a policy is ever concatenated into
//! a statement as text. Anything outside the grammar is a parse error, and a
//! policy that fails to parse denies the request.

use forgedb_db::Value;
use forgedb_sql::{Filter, IsOperand, Operator, Predicate};

use crate::identity::Identity;

/// Parses `expression` and resolves `auth.*` against `identity`.
///
/// The error is a human-readable reason, wrapped by the caller into a
/// [`PolicyError`](crate::PolicyError) that names the policy. Reasons describe
/// the policy text, which is written by the operator, not by the caller, so
/// they carry no request data.
pub fn parse(expression: &str, identity: &Identity) -> Result<Predicate, String> {
    let tokens = tokenize(expression)?;
    let mut parser = Parser {
        tokens: &tokens,
        position: 0,
    };
    let predicate = parser.expression(identity)?;
    parser.expect_end()?;
    Ok(predicate.simplify())
}

/// The columns an expression refers to, for validation against the schema.
pub fn referenced_columns(predicate: &Predicate, into: &mut Vec<String>) {
    match predicate {
        Predicate::Always | Predicate::Never => {}
        Predicate::Filter(filter) => into.push(filter.column.clone()),
        Predicate::All(parts) | Predicate::Any(parts) => {
            for part in parts {
                referenced_columns(part, into);
            }
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Token {
    /// A bare word: a keyword or a column name.
    Word(String),
    /// A single-quoted string literal.
    Text(String),
    /// A numeric literal.
    Number(Value),
    /// A comparison operator, already normalised.
    Op(&'static str),
    /// `auth.uid()` or `auth.role()`.
    Call(&'static str),
}

fn tokenize(expression: &str) -> Result<Vec<Token>, String> {
    let chars: Vec<char> = expression.chars().collect();
    let mut tokens = Vec::new();
    let mut i = 0;

    while i < chars.len() {
        let c = chars[i];

        if c.is_whitespace() {
            i += 1;
            continue;
        }

        if c == '\'' {
            let mut text = String::new();
            i += 1;
            loop {
                let Some(&c) = chars.get(i) else {
                    return Err("unterminated string literal".into());
                };
                if c == '\'' {
                    // Two quotes in a row are one literal quote, as in SQL.
                    if chars.get(i + 1) == Some(&'\'') {
                        text.push('\'');
                        i += 2;
                        continue;
                    }
                    i += 1;
                    break;
                }
                text.push(c);
                i += 1;
            }
            tokens.push(Token::Text(text));
            continue;
        }

        if c.is_ascii_digit() || (c == '-' && chars.get(i + 1).is_some_and(char::is_ascii_digit)) {
            let start = i;
            i += 1;
            while chars
                .get(i)
                .is_some_and(|c| c.is_ascii_digit() || *c == '.')
            {
                i += 1;
            }
            let literal: String = chars[start..i].iter().collect();
            let value = if let Ok(n) = literal.parse::<i64>() {
                Value::Integer(n)
            } else if let Ok(n) = literal.parse::<f64>() {
                Value::Real(n)
            } else {
                return Err(format!("`{literal}` is not a number"));
            };
            tokens.push(Token::Number(value));
            continue;
        }

        if c.is_ascii_alphabetic() || c == '_' {
            let start = i;
            while chars
                .get(i)
                .is_some_and(|c| c.is_ascii_alphanumeric() || *c == '_' || *c == '.')
            {
                i += 1;
            }
            let word: String = chars[start..i].iter().collect();

            // A trailing `(` makes it a call. Only two calls exist.
            let mut after = i;
            while chars.get(after).is_some_and(|c| c.is_whitespace()) {
                after += 1;
            }
            if chars.get(after) == Some(&'(') {
                after += 1;
                while chars.get(after).is_some_and(|c| c.is_whitespace()) {
                    after += 1;
                }
                if chars.get(after) != Some(&')') {
                    return Err(format!("`{word}()` takes no arguments"));
                }
                i = after + 1;
                let call = match word.to_ascii_lowercase().as_str() {
                    "auth.uid" => "auth.uid",
                    "auth.role" => "auth.role",
                    other => return Err(format!("unknown function `{other}`")),
                };
                tokens.push(Token::Call(call));
                continue;
            }

            if word.contains('.') {
                return Err(format!("`{word}` is not a column of this table"));
            }
            tokens.push(Token::Word(word));
            continue;
        }

        let op = match (c, chars.get(i + 1)) {
            ('<', Some('>')) => Some(("<>", 2)),
            ('!', Some('=')) => Some(("<>", 2)),
            ('>', Some('=')) => Some((">=", 2)),
            ('<', Some('=')) => Some(("<=", 2)),
            ('=', _) => Some(("=", 1)),
            ('>', _) => Some((">", 1)),
            ('<', _) => Some(("<", 1)),
            _ => None,
        };
        match op {
            Some((text, width)) => {
                tokens.push(Token::Op(text));
                i += width;
            }
            None => return Err(format!("unexpected character `{c}`")),
        }
    }

    if tokens.is_empty() {
        return Err("expression is empty".into());
    }
    Ok(tokens)
}

struct Parser<'tokens> {
    tokens: &'tokens [Token],
    position: usize,
}

impl Parser<'_> {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.position)
    }

    fn next(&mut self) -> Option<&Token> {
        let token = self.tokens.get(self.position);
        if token.is_some() {
            self.position += 1;
        }
        token
    }

    /// Consumes `keyword` if it is next, case-insensitively.
    fn eat_keyword(&mut self, keyword: &str) -> bool {
        match self.peek() {
            Some(Token::Word(word)) if word.eq_ignore_ascii_case(keyword) => {
                self.position += 1;
                true
            }
            _ => false,
        }
    }

    fn expect_end(&self) -> Result<(), String> {
        match self.peek() {
            None => Ok(()),
            Some(token) => Err(format!(
                "unexpected {} after the end of the expression",
                describe(token)
            )),
        }
    }

    fn expression(&mut self, identity: &Identity) -> Result<Predicate, String> {
        let mut parts = vec![self.term(identity)?];
        while self.eat_keyword("and") {
            parts.push(self.term(identity)?);
        }
        if self.eat_keyword("or") {
            return Err("`or` is not supported; write one policy per alternative".into());
        }
        Ok(Predicate::All(parts))
    }

    fn term(&mut self, identity: &Identity) -> Result<Predicate, String> {
        // `auth.role() = 'authenticated'` and the like: both sides are known
        // here, so the term folds to a constant rather than reaching SQL.
        if matches!(self.peek(), Some(Token::Call(_))) {
            let left = self.operand(identity)?;
            let symbol = self.comparison("the auth value")?;
            let right = self.operand(identity)?;
            let (Some(left), Some(right)) = (left, right) else {
                // One side is `auth.uid()` with no authenticated user.
                return Ok(Predicate::Never);
            };
            let operator = operator_for(symbol, right)?;
            return Ok(if operator.matches(&left) {
                Predicate::Always
            } else {
                Predicate::Never
            });
        }

        let column = match self.next() {
            Some(Token::Word(word)) if word.eq_ignore_ascii_case("true") => {
                return Ok(Predicate::Always);
            }
            Some(Token::Word(word)) if word.eq_ignore_ascii_case("false") => {
                return Ok(Predicate::Never);
            }
            Some(Token::Word(word)) => word.clone(),
            Some(token) => {
                return Err(format!("expected a column name, found {}", describe(token)));
            }
            None => return Err("expected a column name, found the end of the expression".into()),
        };

        if self.eat_keyword("is") {
            let negated = self.eat_keyword("not");
            if !self.eat_keyword("null") {
                return Err(format!("expected `null` after `{column} is`"));
            }
            let operand = if negated {
                IsOperand::NotNull
            } else {
                IsOperand::Null
            };
            return Ok(Predicate::Filter(Filter {
                column,
                operator: Operator::Is(operand),
            }));
        }

        let symbol = self.comparison(&format!("`{column}`"))?;

        let Some(value) = self.operand(identity)? else {
            // `auth.uid()` with no authenticated user. The comparison could
            // only be against NULL, which is never true, so the term is
            // refused outright rather than sent to the database.
            return Ok(Predicate::Never);
        };

        Ok(Predicate::Filter(Filter {
            column,
            operator: operator_for(symbol, value)?,
        }))
    }

    /// Consumes a comparison operator, naming `subject` if there is none.
    fn comparison(&mut self, subject: &str) -> Result<&'static str, String> {
        match self.next() {
            Some(Token::Op(symbol)) => Ok(*symbol),
            Some(token) => Err(format!(
                "expected a comparison after {subject}, found {}",
                describe(token)
            )),
            None => Err(format!("expected a comparison after {subject}")),
        }
    }

    /// `Ok(None)` means the operand is an unauthenticated `auth.uid()`.
    fn operand(&mut self, identity: &Identity) -> Result<Option<Value>, String> {
        match self.next() {
            Some(Token::Call("auth.uid")) => match identity.user_id() {
                Some(id) => Ok(Some(Value::Text(id.to_owned()))),
                None => Ok(None),
            },
            Some(Token::Call("auth.role")) => {
                Ok(Some(Value::Text(identity.role.as_str().to_owned())))
            }
            Some(Token::Call(other)) => Err(format!("unknown function `{other}`")),
            Some(Token::Text(text)) => Ok(Some(Value::Text(text.clone()))),
            Some(Token::Number(value)) => Ok(Some(value.clone())),
            Some(Token::Word(word)) if word.eq_ignore_ascii_case("true") => {
                Ok(Some(Value::Integer(1)))
            }
            Some(Token::Word(word)) if word.eq_ignore_ascii_case("false") => {
                Ok(Some(Value::Integer(0)))
            }
            Some(Token::Word(word)) if word.eq_ignore_ascii_case("null") => {
                Err("compare with `is null` rather than `= null`".into())
            }
            // A bare word on the right would be a column-to-column comparison,
            // which the grammar does not allow: a policy must pin the row to
            // something outside it.
            Some(Token::Word(word)) => Err(format!(
                "expected a literal or `auth.uid()`, found `{word}`; quote it to compare with text"
            )),
            Some(token) => Err(format!("expected a value, found {}", describe(token))),
            None => Err("expected a value after the comparison".into()),
        }
    }
}

/// Pairs a comparison symbol with its operand.
fn operator_for(symbol: &str, value: Value) -> Result<Operator, String> {
    Ok(match symbol {
        "=" => Operator::Eq(value),
        "<>" => Operator::Neq(value),
        ">" => Operator::Gt(value),
        ">=" => Operator::Gte(value),
        "<" => Operator::Lt(value),
        "<=" => Operator::Lte(value),
        other => return Err(format!("unknown comparison `{other}`")),
    })
}

fn describe(token: &Token) -> String {
    match token {
        Token::Word(word) => format!("`{word}`"),
        Token::Text(_) => "a string literal".into(),
        Token::Number(_) => "a number".into(),
        Token::Op(symbol) => format!("`{symbol}`"),
        Token::Call(name) => format!("`{name}()`"),
    }
}
