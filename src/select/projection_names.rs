//! Python _projection_names: public result names, independent of compiler
//! tokens and SQL table aliases.
//!
//! choice_name needs the row choices of Python _row_choice; it comes with them.
use crate::casefold::casefold;
use crate::Error;
use regex::Regex;
use std::{collections::BTreeMap, collections::BTreeSet, sync::LazyLock};

/// Python REQUIRES_ALIAS: the caller defers the error until the complete
/// projection, including an outer AS, is known.
#[derive(Clone, Debug, PartialEq)]
pub(super) enum MeasureName {
    Name(String),
    RequiresAlias,
}

static SIMPLE_ARGUMENT: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:\$?[\w&&\D]\w*|(?:@\w+\.)+\w+)$").unwrap());
static WORD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^\w+$").unwrap());
static LITERAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"'(?:''|[^'])*'").unwrap());
static FIELDS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\$(\w+)|(@\w+(?:\.@?\w+)*)").unwrap());

pub(super) fn path_name(path: &str) -> String {
    path.replace(".@", "@")
        .replace('@', "_at_")
        .replace('.', "_")
}

/// Describe a measure without copying literal values or input parameters.
pub(super) fn value_name(expr: &str) -> String {
    if expr.is_empty() || expr == "*" {
        return String::new();
    }
    if WORD.is_match(expr) {
        return expr.to_owned();
    }
    let text = LITERAL.replace_all(expr, "");
    FIELDS
        .captures_iter(&text)
        .map(|m| match (m.get(1), m.get(2)) {
            (Some(field), _) => field.as_str().to_owned(),
            (None, Some(path)) => path_name(path.as_str()).trim_start_matches('_').to_owned(),
            (None, None) => unreachable!("one alternative always matches"),
        })
        .collect::<Vec<_>>()
        .join("_")
}

pub(super) fn measure_name(path: &str, expr: &str, operation: &str) -> MeasureName {
    let expr = expr.trim();
    let operation = operation.to_lowercase();
    if !matches!(operation.as_str(), "json" | "xml")
        && !matches!(expr, "" | "*")
        && (expr.eq_ignore_ascii_case("NULL") || !SIMPLE_ARGUMENT.is_match(expr))
    {
        return MeasureName::RequiresAlias;
    }
    let value = value_name(expr);
    let value = if value.is_empty() {
        value
    } else {
        format!("_{value}")
    };
    MeasureName::Name(format!("{}{value}_{operation}", path_name(path)))
}

/// Allocate suffixes in full-name order, reserving short and explicit names first.
pub(super) fn compact_names(
    names: &BTreeSet<String>,
    reserved: &BTreeSet<String>,
) -> Result<BTreeMap<String, String>, Error> {
    let mut used: BTreeSet<String> = reserved.clone();
    let mut result = BTreeMap::new();
    let mut counters: BTreeMap<String, usize> = BTreeMap::new();
    for name in names {
        // The first 60 bytes, without a partial UTF-8 character.
        let mut end = name.len().min(60);
        while !name.is_char_boundary(end) {
            end -= 1;
        }
        let prefix = &name[..end];
        let key = casefold(prefix);
        let first = counters.get(&key).copied().unwrap_or(0) + 1;
        let found = (first..256).find_map(|number| {
            let candidate = format!("{prefix}_{number:02x}");
            used.insert(casefold(&candidate))
                .then_some((number, candidate))
        });
        let Some((number, candidate)) = found else {
            return Err(Error::Query(format!(
                "No free suffix for '{prefix}'. Use an explicit AS alias"
            )));
        };
        result.insert(name.clone(), candidate);
        counters.insert(key, number);
    }
    Ok(result)
}

/// Only a complete deterministic sort expression can reuse a projected value.
/// Re-evaluating the same expression with DISTINCT can be rejected by SQL engines.
pub(super) fn projected_order(
    order: &str,
    projection: &[String],
    distinct: bool,
) -> Result<String, Error> {
    static SORT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:\s+(?:ASC|DESC))?(?:\s+NULLS\s+(?:FIRST|LAST))?$").unwrap()
    });
    static SIMPLE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r#"^(?:"\w+"\."\w+"|:\w+|\d+)$"#).unwrap());
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r#"(?i)"\w+"(?:\."\w+")?|:\w+|'(?:''|[^'])*'|\d+(?:\.\d+)?|(?:EXISTS|SELECT|AS|FROM|WHERE|CASE|WHEN|THEN|ELSE|END|AND|OR|NOT|IS|NULL|TRUE|FALSE|IN|LIKE|BETWEEN|COALESCE|NULLIF|ABS|ROUND|LOWER|UPPER|LENGTH|SUM|AVG|MIN|MAX|COUNT|DISTINCT)\b|[\s(),+*/%=<>!-]"#).unwrap()
    });
    let mut result = Vec::new();
    for term in super::split_sql(order, ",")? {
        let item = term.trim();
        let start = SORT.find(item).unwrap().start();
        let expr = &item[..start];
        // Preserve the authored sort on scalar subqueries. Only a single
        // predicate or a DISTINCT projection needs a positional reference.
        let upper = expr.to_ascii_uppercase();
        let selects = upper.matches("SELECT ").count();
        // SQL Server renders a nullable predicate twice to distinguish
        // false from unknown. Match the complete projected CASE expression.
        let boolean_case = selects == 2
            && upper.starts_with("CASE WHEN ")
            && upper.matches("EXISTS").count() == 2
            && upper.contains(" THEN 1 WHEN NOT (")
            && upper.ends_with(" THEN 0 END");
        if (distinct || selects == 0 || boolean_case || (selects == 1 && upper.contains("EXISTS")))
            && !SIMPLE.is_match(expr)
            && !expr.contains("--")
            && !expr.contains("/*")
            && TOKEN.replace_all(expr, "").is_empty()
        {
            if let Some(i) = projection
                .iter()
                .position(|p| p.rsplit_once(" AS ").map_or(p.as_str(), |v| v.0).trim() == expr)
            {
                result.push(format!("{}{}", i + 1, &item[start..]));
                continue;
            }
        }
        result.push(term.to_owned());
    }
    Ok(result.join(","))
}

pub(super) fn derived_order(
    order: &str,
    columns: &str,
    source: &crate::composition::Derived,
) -> Result<String, Error> {
    static SORT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\$(\w+)((?:\s+(?:ASC|DESC))?(?:\s+NULLS\s+(?:FIRST|LAST))?)$").unwrap()
    });
    let mut aliases = BTreeSet::new();
    for col in super::terms(columns)? {
        if let Some(alias) = super::split_alias(col)?.1 {
            aliases.insert(alias.trim_matches('"'));
        }
    }
    let mut out = vec![];
    for term in super::split_sql(order, ",")? {
        if let Some(cap) = SORT.captures(term.trim()) {
            if !source.exposes(&cap[1]) && aliases.contains(&cap[1]) {
                out.push(format!("{}{}", crate::ident(&cap[1])?, &cap[2]));
                continue;
            }
        }
        out.push(term.to_owned());
    }
    Ok(out.join(","))
}
