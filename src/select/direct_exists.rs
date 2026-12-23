//! Propagate a mandatory EXISTS into scalar result slots of this SELECT only.
use super::{many::Scalar, split_alias, BTreeMap, Error, FieldReferences};
use crate::asql_grammar::{Kind, Node};
use crate::Dialect;
use regex::Regex;
use std::sync::LazyLock;

/// Only a leading relation predicate, optionally negated, can establish a fact.
/// Check the lowered tail as well: model policies and embedded predicates can
/// introduce operators that were absent from the authored expression.
pub(super) fn required(text: &str, predicate: &Node) -> Option<bool> {
    let node = predicate.children.iter().find(|n| n.kind == Kind::Exists)?;
    let prefix = text.get(..node.span.start)?.trim();
    if prefix.is_empty() {
        Some(true)
    } else if prefix.eq_ignore_ascii_case("NOT") {
        Some(false)
    } else {
        None
    }
}

pub(super) fn positive(expr: &str) -> (&str, bool) {
    match expr.split_once(char::is_whitespace) {
        Some((word, rest)) if word.eq_ignore_ascii_case("NOT") => (rest.trim_start(), false),
        _ => (expr, true),
    }
}

/// Compare complete resolved operands, including correlation, virtual filters
/// and parameter names. Never compare the current values of two bindings.
pub(super) fn stable(operand: &str) -> bool {
    static SIMPLE: LazyLock<Regex> = LazyLock::new(|| {
        // Only generated SELECT 1 and simple column comparisons. In particular
        // reject calls, subselects, comments and quoted function names.
        Regex::new(r#"(?x)^EXISTS\s*\(\s*SELECT\s+1\s+(?:AS\s+"_1"\s+)?FROM\s+(?:"\w+"\.)?"\w+"\s+AS\s+"\w+"\s+WHERE\s+(?:\s|\(|\)|AND\b|OR\b|[=<>!]|"\w+"\."\w+"|:\w+|\d+)+\)$"#).unwrap()
    });
    // A qualified function such as "pg_catalog"."random"() can use the
    // same identifier tokens as a column. Never fold a call through it.
    static CALL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#""\s*\("#).unwrap());
    SIMPLE.is_match(operand) && !CALL.is_match(operand)
}

fn implied(filter: &str, operand: &str, required: bool) -> bool {
    static TAIL: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)^(?:AND\s+"\w+"\."\w+"\s*(?:=|<>|!=|<=?|>=?)\s*(?:\d+|:\w+)\s*)*$"#)
            .unwrap()
    });
    let filter = filter.trim();
    let filter = filter
        .strip_prefix('(')
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or(filter);
    let (test, sign) = positive(filter.trim());
    sign == required
        && test
            .strip_prefix(operand)
            .is_some_and(|tail| TAIL.is_match(tail.trim()))
        && stable(operand)
}

pub(super) fn literal(
    column: &str,
    filter: &str,
    required: bool,
    dialect: Dialect,
    calls: &BTreeMap<String, Scalar>,
    references: &FieldReferences,
) -> Result<Option<String>, Error> {
    let (expr, Some(alias)) = split_alias(column)? else {
        return Ok(None);
    };
    // The projected expression must itself be one lowered relation call.
    // SQL that merely starts with EXISTS may have a different truth table.
    let (slot, sign) = positive(expr);
    let Some(token) = slot.strip_prefix('$') else {
        return Ok(None);
    };
    if !calls.get(token).is_some_and(Scalar::is_exists) {
        return Ok(None);
    }
    let Some(operand) = references.resolved.get(token) else {
        return Ok(None);
    };
    let operand = operand.trim();
    if !operand.starts_with("EXISTS") || !implied(filter, operand, required) {
        return Ok(None);
    }
    let value = match dialect {
        Dialect::Postgres | Dialect::DuckDb => {
            if sign == required {
                "TRUE"
            } else {
                "FALSE"
            }
        }
        _ => {
            if sign == required {
                "1"
            } else {
                "0"
            }
        }
    };
    Ok(Some(format!("{value} AS {alias}")))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_a_mandatory_stable_operand_can_be_reused() {
        for (text, expected) in [
            ("@lines.exists($n>:min)", Some(true)),
            ("NOT @lines.exists($n>:min) AND $id>1", Some(false)),
            ("$id=1 OR @lines.exists()", None),
        ] {
            let ast = crate::asql_grammar::parse(text, "where").unwrap();
            assert_eq!(required(text, &ast), expected);
        }
        let e = r#"EXISTS ( SELECT 1 AS "_1" FROM "app"."line" AS "l" WHERE ("l"."cid"="c"."id" AND "l"."n">:min) )"#;
        assert!(implied(&format!("({e})"), e, true));
        assert!(implied(&format!(r#"(NOT {e} AND "c"."id">1)"#), e, false));
        assert!(!implied(&format!("({e} OR 1=1)"), e, true));
        assert!(!implied(e, &e.replace(":min", ":max"), true));
        let qualified = e.replace(":min", r#""pg_catalog"."random" ()"#);
        assert!(!implied(&qualified, &qualified, true));
        let volatile = e.replace(":min", "random()");
        assert!(!implied(&volatile, &volatile, true));
    }
}
