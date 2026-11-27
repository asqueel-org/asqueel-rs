//! Compile a physical-column SQLite SELECT using Asqueel's logical column vocabulary.
use serde::Serialize;
use serde_json::Value;
use std::collections::BTreeMap;
use thiserror::Error;

#[derive(Debug, Error, PartialEq)]
pub enum Error {
    #[error("unknown logical column {0:?}")]
    UnknownColumn(String),
    #[error("unsupported query expression {0:?}")]
    Expression(String),
    #[error("expected a SQLite scalar for parameter {0:?}")]
    Parameter(String),
    #[error("duplicate logical column {0:?}")]
    DuplicateColumn(String),
    #[error("invalid physical identifier")]
    Identifier,
}

#[derive(Debug, PartialEq, Serialize)]
pub struct CompiledQuery {
    pub sql: String,
    pub params: BTreeMap<String, Value>,
}

/// The physical schema and table name come from the application's model.
/// Column references in queries always use their logical names.
pub struct Table {
    schema: String,
    name: String,
    columns: BTreeMap<String, String>,
}

fn ident(text: &str) -> Result<String, Error> {
    if text.is_empty() || text.contains('\0') {
        return Err(Error::Identifier);
    }
    Ok(format!("\"{}\"", text.replace('"', "\"\"")))
}

fn symbol(name: &str) -> bool {
    let mut chars = name.bytes();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == b'_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == b'_')
}

impl Table {
    pub fn new(schema: &str, physical_name: &str, columns: &[(&str, &str)]) -> Result<Self, Error> {
        ident(schema)?;
        ident(physical_name)?;
        let mut mapping = BTreeMap::new();
        for &(logical, physical) in columns {
            if !symbol(logical) {
                return Err(Error::Expression(logical.into()));
            }
            ident(physical)?;
            if mapping.insert(logical.into(), physical.into()).is_some() {
                return Err(Error::DuplicateColumn(logical.into()));
            }
        }
        Ok(Self {
            schema: schema.into(),
            name: physical_name.into(),
            columns: mapping,
        })
    }
    fn field(&self, expr: &str) -> Result<(&str, String), Error> {
        let name = expr
            .strip_prefix('$')
            .filter(|s| symbol(s))
            .ok_or_else(|| Error::Expression(expr.into()))?;
        let (logical, physical) = self
            .columns
            .get_key_value(name)
            .ok_or_else(|| Error::UnknownColumn(name.into()))?;
        Ok((logical, format!("\"t0\".{}", ident(physical)?)))
    }

    /// Compile a list of physical columns, an optional equality filter and an optional ordering.
    /// The query language accepts `$column`, `$column = :parameter` and `$column [ASC|DESC]`.
    pub fn select(
        &self,
        columns: &str,
        filter: Option<(&str, Value)>,
        order_by: Option<&str>,
    ) -> Result<CompiledQuery, Error> {
        let projection = columns
            .split(',')
            .map(|expr| {
                let (name, field) = self.field(expr.trim())?;
                Ok(format!("{field} AS {}", ident(name)?))
            })
            .collect::<Result<Vec<_>, Error>>()?;
        let mut sql = format!(
            "SELECT {}\n FROM {}.{} AS \"t0\"",
            projection.join(",\n"),
            ident(&self.schema)?,
            ident(&self.name)?
        );
        let mut params = BTreeMap::new();
        if let Some((expr, value)) = filter {
            let (left, right) = expr
                .split_once('=')
                .ok_or_else(|| Error::Expression(expr.into()))?;
            let (_, field) = self.field(left.trim())?;
            let parameter = right
                .trim()
                .strip_prefix(':')
                .filter(|s| symbol(s))
                .ok_or_else(|| Error::Expression(expr.into()))?;
            if value.is_array() || value.is_object() || (value.is_u64() && !value.is_i64()) {
                return Err(Error::Parameter(parameter.into()));
            }
            sql.push_str(&format!("\nWHERE ({field} = :{parameter})"));
            params.insert(parameter.into(), value);
        }
        if let Some(order) = order_by {
            let terms = order
                .split(',')
                .map(|term| {
                    let mut parts = term.split_whitespace();
                    let (_, field) = self.field(parts.next().unwrap_or(""))?;
                    let direction = parts.next().map(str::to_ascii_uppercase);
                    if parts.next().is_some() {
                        return Err(Error::Expression(term.into()));
                    }
                    match direction.as_deref() {
                        None => Ok(field),
                        Some("ASC" | "DESC") => Ok(format!("{field} {}", direction.unwrap())),
                        _ => Err(Error::Expression(term.into())),
                    }
                })
                .collect::<Result<Vec<_>, _>>()?;
            sql.push_str(&format!("\nORDER BY {}", terms.join(", ")));
        }
        Ok(CompiledQuery { sql, params })
    }
}
