use super::AggregateColumn;
use crate::asql_grammar::{parts, Kind, Node};
use crate::casefold::casefold;
use crate::Error;
use regex::Regex;
use std::{collections::HashSet, sync::LazyLock};

const MAX_COLUMNS: usize = 1024;

// Python's pivot base is a nonempty word with a non-decimal first character.
// A quoted measure alias may contain spaces in a regular bundle, but it
// cannot be used to form the names of expanded pivot columns.
static BASE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^[\p{L}\p{Nl}\p{No}_][\p{L}\p{N}_]*$").unwrap());

static PART: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)^extract\s*\(\s*(year|month|day|hour|minute|second)\s+from\s+(.+?)\s*\)$")
        .unwrap()
});

fn invalid() -> Error {
    Error::Relation("Invalid pivot dimension, domain or measures".into())
}

#[derive(Clone)]
pub(super) struct Bucket {
    pub dimension: String,
    extract: Option<(String, String)>,
    value: String,
}

impl Bucket {
    pub fn condition(&self, dialect: crate::Dialect) -> String {
        let dim = match &self.extract {
            Some((part, field)) => date_part(part, field, dialect),
            None => self.dimension.clone(),
        };
        // SQL Server converts non-Unicode literals to the database code page
        // before comparing them with an nvarchar dimension.
        let prefix = if dialect == crate::Dialect::Mssql && self.value.starts_with('\'') {
            "N"
        } else {
            ""
        };
        format!("{dim} = {prefix}{}", self.value)
    }
}

fn integer(source: &str, node: &Node) -> Result<i64, Error> {
    if node.kind != Kind::Integer {
        return Err(invalid());
    }
    let value = node.text(source).parse().map_err(|_| invalid())?;
    node.interpreted();
    Ok(value)
}

fn domain(source: &str, domain: &Node) -> Result<Vec<String>, Error> {
    let [list] = domain.children.as_slice() else {
        return Err(invalid());
    };
    if domain.kind != Kind::Domain || list.kind != Kind::List {
        return Err(invalid());
    }
    let values = match list.children.as_slice() {
        [first, colon, last] if colon.text(source) == ":" => {
            let (a, b) = (integer(source, first)?, integer(source, last)?);
            if a >= b || b.saturating_sub(a) > MAX_COLUMNS as i64 {
                return Err(Error::Relation("Invalid or oversized pivot range".into()));
            }
            (a..b).map(|i| i.to_string()).collect()
        }
        [items] if matches!(items.kind, Kind::Integers | Kind::Labels) => {
            let mut result = Vec::new();
            for entry in parts(&items.children) {
                let [item] = entry else {
                    return Err(invalid());
                };
                let value = if items.kind == Kind::Integers {
                    integer(source, item)?.to_string()
                } else {
                    let text = item.text(source);
                    let quote = text
                        .chars()
                        .next()
                        .filter(|q| matches!(q, '\'' | '"'))
                        .ok_or_else(invalid)?;
                    let word = text[1..].strip_suffix(quote).ok_or_else(invalid)?;
                    if word.is_empty() || !word.chars().all(|c| c == '_' || c.is_alphanumeric()) {
                        return Err(Error::Relation(
                            "pivot values must be integers or quoted words".into(),
                        ));
                    }
                    format!("'{word}'")
                };
                result.push(value);
            }
            items.interpreted();
            result
        }
        _ => return Err(invalid()),
    };
    domain.interpreted();
    Ok(values)
}

pub(super) fn expand<'a>(
    source: &str,
    spec: &Node,
    measures: Vec<AggregateColumn<'a>>,
) -> Result<Vec<AggregateColumn<'a>>, Error> {
    let [_, _, group] = spec.children.as_slice() else {
        return Err(invalid());
    };
    let [dimension, comma, values] = group.children.as_slice() else {
        return Err(invalid());
    };
    if group.kind != Kind::Group || dimension.kind != Kind::Dimension || comma.kind != Kind::Comma {
        return Err(invalid());
    }

    let extract = match dimension.children.as_slice() {
        [field] => {
            field.reference(source)?;
            None
        }
        [_, args] if args.kind == Kind::Group => {
            let [part, _, field] = args.children.as_slice() else {
                return Err(invalid());
            };
            if part.kind != Kind::Part {
                return Err(invalid());
            }
            let pair = (
                part.text(source).to_owned(),
                field.reference(source)?.text(source).to_owned(),
            );
            part.interpreted();
            Some(pair)
        }
        _ => return Err(invalid()),
    };
    dimension.interpreted();
    let values = domain(source, values)?;
    if measures.is_empty() {
        return Err(Error::Relation(
            "aggregate requires at least one aggregate".into(),
        ));
    }
    if values.len().saturating_mul(measures.len()) > MAX_COLUMNS {
        return Err(Error::Relation(format!(
            "pivot can expand to at most {MAX_COLUMNS} columns"
        )));
    }
    let mut labels = HashSet::new();
    let mut result = Vec::new();
    for value in values {
        if extract.is_some() && value.starts_with('\'') {
            return Err(Error::Relation(
                "EXTRACT pivot values must be integers".into(),
            ));
        }
        for m in &measures {
            let label = format!(
                "{}_{}",
                m.label,
                value.trim_matches('\'').replace('-', "minus_")
            );
            if m.mode.is_some() {
                return Err(Error::Relation("pivot requires scalar measures".into()));
            }
            if !BASE.is_match(&m.label) {
                return Err(Error::Relation(
                    "Use a simple AS alias for this pivot measure".into(),
                ));
            }
            if !labels.insert(casefold(&label)) {
                return Err(Error::Relation(format!("Duplicate pivot column: {label}")));
            }
            result.push(AggregateColumn {
                label,
                // AS names the base only. Each bucket needs its own generated
                // name for collision checks and UTF-8 length limits.
                generated: true,
                bucket: Some(Bucket {
                    dimension: dimension.text(source).to_owned(),
                    extract: extract.clone(),
                    value: value.clone(),
                }),
                ..m.clone()
            });
        }
    }
    spec.interpreted();
    Ok(result)
}

pub(in crate::select) fn date_part(part: &str, field: &str, dialect: crate::Dialect) -> String {
    match dialect {
        crate::Dialect::Mssql => format!("DATEPART({part}, {field})"),
        crate::Dialect::Sqlite => {
            let code = match part.to_ascii_lowercase().as_str() {
                "year" => "%Y",
                "month" => "%m",
                "day" => "%d",
                "hour" => "%H",
                "minute" => "%M",
                "second" => "%S",
                _ => unreachable!(),
            };
            format!("CAST(strftime('{code}', {field}) AS INTEGER)")
        }
        _ => format!("EXTRACT({part} FROM {field})"),
    }
}

/// Recognize a complete, static YEAR expression through same-row aliases.
pub(in crate::select) fn local_year<'a>(
    model: &'a crate::TableModel,
    mut name: &'a str,
) -> Option<&'a str> {
    fn unwrap(mut s: &str) -> &str {
        s = s.trim();
        while let Some(v) = s.strip_prefix('(').and_then(|v| v.strip_suffix(')')) {
            s = v.trim();
        }
        s
    }
    let mut seen = HashSet::new();
    let mut year = false;
    while seen.insert(name) {
        if model.columns.contains_key(name) {
            return (year && model.dtypes.get(name).is_some_and(|ty| ty == "D")).then_some(name);
        }
        let mut text = match model.formulas.get(name)? {
            crate::Formula::Alias(path) => unwrap(path),
            crate::Formula::Sql(Some(expr), attrs) if attrs.is_empty() => unwrap(expr),
            _ => return None,
        };
        if let Some(cap) = PART.captures(text) {
            if year || !cap[1].eq_ignore_ascii_case("YEAR") {
                return None;
            }
            year = true;
            text = unwrap(cap.get(2)?.as_str());
        }
        name = text.strip_prefix('$')?;
        if !crate::symbol(name) {
            return None;
        }
    }
    None
}
