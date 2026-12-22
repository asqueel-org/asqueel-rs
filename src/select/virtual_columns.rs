//! Translate computed column declarations into ordinary formula expressions.
use super::{FormulaAttrs, TableModel};
use crate::{Dialect, Error};

pub(super) fn composite(
    dialect: Dialect,
    owner: &TableModel,
    columns: &[String],
) -> Result<String, Error> {
    let op = if dialect == Dialect::Mssql { "+" } else { "||" };
    let mut chunks = Vec::new();
    for name in columns {
        let dtype = owner
            .dtypes
            .get(name)
            .ok_or_else(|| Error::UnknownColumn(format!("{}.{name}", owner.fullname)))?;
        // SQL Server 2022 uses + and gives numbers precedence over text.
        // CAST each component before concatenation, preserving NULL.
        let value = if dialect == Dialect::Mssql {
            format!("CAST(${name} AS nvarchar(max))")
        } else {
            format!("${name}")
        };
        chunks.push(match dtype.as_str() {
            "A" | "C" | "T" => format!(r#" '"' {op}  {value} {op} '"' "#),
            "L" | "F" | "R" | "B" => value,
            _ => format!(r#" '"' {op}  {value} {op} '::{dtype}"' "#),
        });
    }
    Ok(format!(
        "'[' {op} {} {op} ']' ",
        chunks.join(&format!(" {op}', '{op}"))
    ))
}

/// Python int(text, 10), followed by the one-based XPath offset.
fn xpath_index(raw: &str) -> Result<String, Error> {
    use regex::Regex;
    use std::sync::LazyLock;
    static INTEGER: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\A[+-]?\d(?:_?\d)*\z").unwrap());
    static DIGIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\d").unwrap());
    let text = raw.trim();
    if !INTEGER.is_match(text) {
        return Err(Error::Query(format!(
            "invalid literal for int() with base 10: {}",
            crate::representation::python_repr(&raw.into())
        )));
    }
    let mut normalized = String::new();
    for c in text.chars().filter(|&c| c != '_') {
        if c.is_ascii() {
            normalized.push(c);
            continue;
        }
        // Unicode Nd consists of consecutive runs of ten, including adjacent sets.
        let mut start = c as u32;
        while char::from_u32(start - 1)
            .is_some_and(|prev| DIGIT.is_match(prev.encode_utf8(&mut [0; 4])))
        {
            start -= 1;
        }
        normalized.push(char::from_digit((c as u32 - start) % 10, 10).unwrap());
    }
    let digits = normalized.trim_start_matches(['+', '-']).len();
    if digits > 4300 {
        return Err(Error::Query(format!("Exceeds the limit (4300 digits) for integer string conversion: value has {digits} digits; use sys.set_int_max_str_digits() to increase the limit")));
    }
    let ordinal = normalized
        .parse::<num_bigint::BigInt>()
        .expect("validated decimal")
        + 1u8;
    Ok(format!("*[{ordinal}]"))
}

pub(super) fn bag_item(
    dialect: Dialect,
    bag: &str,
    path: &str,
    dtype: &str,
) -> Result<(String, FormulaAttrs), Error> {
    if dialect != Dialect::Postgres {
        return Err(Error::UnsupportedFeature(
            match dialect {
                Dialect::Sqlite => "SQLite does not support legacy bagItemColumn XPath extraction",
                Dialect::Mssql => {
                    "SQL Server does not support legacy bagItemColumn XPath extraction"
                }
                Dialect::Mysql => "mysql: bagItemColumn XPath extraction is not available",
                Dialect::DuckDb => "DuckDB does not support bagItemColumn XPath extraction",
                Dialect::Postgres => unreachable!(),
            }
            .into(),
        ));
    }
    let mut items: Vec<_> = path.split('.').collect();
    let mut suffix = "text()".to_owned();
    if let Some(last) = items.last_mut() {
        if let Some((name, attribute)) = last.split_once('?') {
            if attribute.contains('?') {
                return Err(Error::Query(
                    "too many values to unpack (expected 2)".into(),
                ));
            }
            *last = name;
            suffix = format!("@{attribute}");
        }
    }
    let parts = items
        .into_iter()
        .map(|name| match name.strip_prefix('#') {
            Some(n) => xpath_index(n),
            None => Ok(name.to_owned()),
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut attrs = FormulaAttrs::new();
    attrs.insert(
        "var_calculated_path".into(),
        format!("/GenRoBag/{}/{suffix}", parts.join("/")).into(),
    );
    let expr = format!("CAST((xpath(:calculated_path, CAST({bag} AS XML)))[1] AS text)");
    let cast = match dtype {
        "N" => "numeric",
        "B" => "boolean",
        "D" => "date",
        "H" => "time without time zone",
        "HZ" => "time with time zone",
        "DH" => "timestamp without time zone",
        "DHZ" => "timestamp with time zone",
        "I" => "integer",
        "L" => "bigint",
        "R" | "F" => "real",
        _ => return Ok((expr, attrs)),
    };
    Ok((format!("CAST(({expr}) AS {cast})"), attrs))
}
