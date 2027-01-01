//! Backend-specific ordering, paging and projected predicates.
use super::{split_alias, terms};
use crate::{Dialect, Error};
use regex::Regex;
use std::sync::LazyLock;

/// SQL Server predicates are not scalar sort keys. Keep the direction
/// outside the CASE, including when NULLS ordering is expanded later.
pub(super) fn predicate_order(sql: &str) -> Result<String, Error> {
    static SUFFIX: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:\s+(?:ASC|DESC))?(?:\s+NULLS\s+(?:FIRST|LAST))?$").unwrap()
    });
    terms(sql)?
        .into_iter()
        .map(|term| {
            let suffix = SUFFIX.find(term).unwrap().start();
            Ok(format!(
                "{}{}",
                project(term[..suffix].into())?,
                &term[suffix..]
            ))
        })
        .collect::<Result<Vec<_>, Error>>()
        .map(|items| items.join(", "))
}

pub(super) static SORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?is)^(.+?)(?:\s+(ASC|DESC))?(?:\s+NULLS\s+(FIRST|LAST))?$").unwrap()
});

/// ORDER BY can name a result by position or alias. Neither form can be
/// copied verbatim into a CASE expression or a window on the input rows.
pub(super) fn projected_key<'s>(
    expr: &str,
    fields: &[(&'s str, Option<&'s str>)],
) -> Result<Option<(&'s str, Option<&'s str>)>, Error> {
    let mut key = expr.trim();
    while let Some(inner) = key.strip_prefix('(').and_then(|k| k.strip_suffix(')')) {
        key = inner.trim();
    }
    if !key.is_empty() && key.bytes().all(|c| c.is_ascii_digit()) {
        return key
            .parse::<usize>()
            .ok()
            .and_then(|n| n.checked_sub(1))
            .and_then(|i| fields.get(i))
            .copied()
            .map(Some)
            .ok_or_else(|| Error::Query(format!("Invalid sort position {key}")));
    }
    Ok(fields
        .iter()
        .find(|(_, alias)| {
            alias.is_some_and(|a| {
                a.trim_matches('"')
                    .eq_ignore_ascii_case(key.trim_matches('"'))
            })
        })
        .or_else(|| {
            fields
                .iter()
                .find(|(value, _)| *value == expr || *value == key)
        })
        .copied())
}

/// A T-SQL DISTINCT SELECT cannot order by a generated CASE expression.
/// Sort its projected columns in an outer SELECT before paging.
pub(super) fn order(
    sql: String,
    dialect: Dialect,
    projection: &[String],
    distinct: bool,
) -> Result<(String, bool), Error> {
    let emulate = matches!(dialect, Dialect::Mysql | Dialect::Mssql)
        && sql.to_ascii_uppercase().contains("NULLS");
    let strict = distinct && matches!(dialect, Dialect::Mssql | Dialect::Postgres);
    if sql.is_empty() || !(emulate || strict) {
        return Ok((sql, false));
    }
    static FIELD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"^"(?:[^"]|"")+"\."(?:[^"]|"")+"$"#).unwrap());
    let fields = projection
        .iter()
        .map(|p| split_alias(p))
        .collect::<Result<Vec<_>, _>>()?;
    let items = terms(&sql)?;
    let wrap = strict
        && emulate
        && items
            .iter()
            .any(|term| SORT.captures(term).is_some_and(|m| m.get(3).is_some()));
    let mut output = Vec::new();
    for term in items {
        let Some(m) = SORT.captures(term) else {
            output.push(term.to_owned());
            continue;
        };
        let expr = m[1].trim();
        let nulls = m.get(3).filter(|_| emulate);
        if !strict && nulls.is_none() {
            output.push(term.to_owned());
            continue;
        }
        let projected = projected_key(expr, &fields)?;
        let missing = || {
            Error::UnsupportedFeature("ORDER BY expressions must be projected with DISTINCT".into())
        };
        if strict && projected.is_none() && FIELD.is_match(expr) {
            return Err(missing());
        }
        if !wrap && nulls.is_none() {
            output.push(term.to_owned());
            continue;
        }
        let key = if wrap {
            projected.and_then(|(_, name)| name).ok_or_else(missing)?
        } else {
            expr
        };
        if let Some(position) = nulls {
            let (null, other) = if position.as_str().eq_ignore_ascii_case("FIRST") {
                (0, 1)
            } else {
                (1, 0)
            };
            // Aliases and positions are only standalone sort keys. A CASE
            // inside the same SELECT must refer to the underlying expression.
            let operand = if wrap {
                key
            } else {
                projected.map_or(expr, |(value, _)| value)
            };
            output.push(format!(
                "CASE WHEN {operand} IS NULL THEN {null} ELSE {other} END"
            ));
        }
        output.push(match m.get(2) {
            Some(direction) => format!("{key} {}", direction.as_str()),
            None => key.to_owned(),
        });
    }
    if !emulate {
        return Ok((sql, false));
    }
    Ok((output.join(", "), wrap))
}

static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"'(?:''|[^'])*'|"(?:""|[^"])*"|\[(?:\]\]|[^\]])*\]|--[^\r\n]*|/\*[\s\S]*?\*/|[:@]\w+|\w+|<=>|->>?|#>>?|\S"#).unwrap()
});

/// A projected BIT is a scalar in T-SQL, including when its producer was
/// a predicate. Compare it only where an entire condition is required.
pub(super) fn conditions(
    sql: String,
    bits: &std::collections::HashSet<String>,
    predicate: bool,
) -> String {
    if bits.is_empty() {
        return sql;
    }
    let tokens: Vec<_> = TOKEN
        .find_iter(&sql)
        .filter(|m| !m.as_str().starts_with("--"))
        .filter(|m| !m.as_str().starts_with("/*"))
        .collect();
    let mut out = String::new();
    let mut start = 0;
    for (i, triple) in tokens.windows(3).enumerate() {
        if triple[1].as_str() != "." {
            continue;
        }
        let field = &sql[triple[0].start()..triple[2].end()];
        if !bits.contains(field) {
            continue;
        }
        let left = tokens[..i]
            .iter()
            .rev()
            .map(|m| m.as_str())
            .find(|t| *t != "(")
            .unwrap_or("")
            .to_ascii_uppercase();
        let right = tokens[i + 3..]
            .iter()
            .map(|m| m.as_str())
            .find(|t| *t != ")")
            .unwrap_or("")
            .to_ascii_uppercase();
        if (matches!(left.as_str(), "WHEN" | "NOT" | "OR" | "AND")
            || (left.is_empty() && (predicate || matches!(right.as_str(), "AND" | "OR"))))
            && matches!(right.as_str(), "" | "AND" | "OR" | "THEN" | "AS" | ",")
        {
            out.push_str(&sql[start..triple[0].start()]);
            out.push_str(&format!("({field} = 1)"));
            start = triple[2].end();
        }
    }
    out.push_str(&sql[start..]);
    out
}

fn expression_kind(sql: &str, dialect: Dialect) -> &'static str {
    fn is_pred(tokens: &[String], dialect: Dialect) -> bool {
        if tokens.len() == 1 && tokens[0] == "predicate" {
            return true;
        }
        if tokens
            .first()
            .is_some_and(|s| matches!(s.as_str(), "SELECT" | "WITH"))
        {
            return false;
        }
        // MySQL null-safe equality shares its spelling with pgvector distance.
        tokens.iter().any(|s| {
            (dialect == Dialect::Mysql && s == "<=>")
                || matches!(
                    s.as_str(),
                    "=" | "<"
                        | ">"
                        | "IS"
                        | "IN"
                        | "LIKE"
                        | "ILIKE"
                        | "BETWEEN"
                        | "EXISTS"
                        | "NOT"
                        | "AND"
                        | "OR"
                        | "CONTAINS"
                        | "FREETEXT"
                )
        })
    }
    let kind = |tokens: &[String]| {
        // EXISTS is two-valued even when its inner WHERE contains NULL.
        // Preserve this property through parentheses and unary NOT only.
        let mut operand = tokens;
        while let [first, rest @ ..] = operand {
            if first != "NOT" {
                break;
            }
            operand = rest;
        }
        if matches!(operand, [op, arg] if op == "EXISTS" && arg == "value")
            || matches!(operand, [arg] if arg == "exists")
        {
            return "exists";
        }
        if is_pred(tokens, dialect) {
            return "predicate";
        }
        if dialect == Dialect::Postgres
            && ((tokens.len() == 1 && tokens[0] == "distance")
                || (tokens.iter().any(|t| t == "<=>")
                    && !tokens.iter().any(|t| {
                        matches!(
                            t.as_str(),
                            "SELECT" | "WITH" | "+" | "-" | "*" | "/" | ":" | "AS"
                        )
                    })))
        {
            return "distance";
        }
        "value"
    };
    let mut groups = vec![Vec::<String>::new()];
    let mut cases = 0;
    for m in crate::sql_parameters::sql_tokens(&TOKEN, sql) {
        let s = m.as_str().to_ascii_uppercase();
        if s.starts_with("--") || s.starts_with("/*") {
            continue;
        }
        if s == "CASE" {
            cases += 1
        }
        if cases > 0 {
            if s == "END" {
                cases -= 1;
                if cases == 0 {
                    groups.last_mut().unwrap().push("value".into())
                }
            }
            continue;
        }
        match s.as_str() {
            "(" => groups.push(vec![]),
            ")" if groups.len() > 1 => {
                let b = kind(&groups.pop().unwrap());
                groups.last_mut().unwrap().push(b.into())
            }
            _ => groups.last_mut().unwrap().push(s),
        }
    }
    kind(&groups[0])
}

pub(super) fn expression_type(sql: &str, dialect: Dialect) -> Option<&'static str> {
    match expression_kind(sql, dialect) {
        "predicate" | "exists" => Some("B"),
        "distance" => Some("R"),
        _ => None,
    }
}

pub(super) fn project(column: String) -> Result<String, Error> {
    let (expr, name) = split_alias(&column)?;
    let alias = name.map(|n| format!(" AS {n}")).unwrap_or_default();
    Ok(match expression_kind(expr, Dialect::Mssql) {
        "exists" => format!("CASE WHEN {expr} THEN 1 ELSE 0 END{alias}"),
        "predicate" => format!("CASE WHEN {expr} THEN 1 WHEN NOT ({expr}) THEN 0 END{alias}"),
        _ => column,
    })
}
