use crate::{fetch::result_columns, CompiledQuery, FetchConnection, FetchError};
use bytes::BytesMut;
use indexmap::IndexMap;
use postgres::{
    types::{to_sql_checked, Format, IsNull, ToSql, Type},
    Client, GenericClient, Row, Statement, Transaction,
};
use serde_json::Value;
use std::error::Error;

// Send bound values in the protocol's text format; their SQL types travel separately.
#[derive(Debug)]
pub(crate) struct Scalar<'a>(pub(crate) &'a Value);

/// Supply the scalar types psycopg supplies at Parse time. An unconstrained
/// SELECT parameter otherwise defaults to text, including inside row_to_json.
pub(crate) fn prepare(
    client: &mut impl GenericClient,
    sql: &str,
    values: &[Scalar<'_>],
) -> Result<Statement, postgres::Error> {
    let types: Vec<_> = values
        .iter()
        .map(|v| match v.0 {
            Value::Bool(_) => Type::BOOL,
            Value::Number(n) if n.is_f64() => Type::FLOAT8,
            Value::Number(n) => match n.as_i64() {
                Some(i) if i16::try_from(i).is_ok() => Type::INT2,
                Some(i) if i32::try_from(i).is_ok() => Type::INT4,
                Some(_) => Type::INT8,
                None => Type::NUMERIC,
            },
            _ => Type::UNKNOWN,
        })
        .collect();
    client.prepare_typed(sql, &types)
}

impl ToSql for Scalar<'_> {
    fn to_sql(&self, _: &Type, out: &mut BytesMut) -> Result<IsNull, Box<dyn Error + Sync + Send>> {
        match self.0 {
            Value::Null => return Ok(IsNull::Yes),
            Value::String(s) if !s.contains('\0') => out.extend_from_slice(s.as_bytes()),
            Value::String(_) => return Err("PostgreSQL text cannot contain NUL".into()),
            Value::Number(n) => out.extend_from_slice(n.to_string().as_bytes()),
            Value::Bool(b) => out.extend_from_slice(if *b { b"true" } else { b"false" }),
            Value::Array(values) => {
                // PostgreSQL array input syntax, transmitted as one bound parameter.
                out.extend_from_slice(b"{");
                for (i, item) in values.iter().enumerate() {
                    if i > 0 {
                        out.extend_from_slice(b",")
                    }
                    match item {
                        Value::Null => out.extend_from_slice(b"NULL"),
                        Value::String(s) if !s.contains('\0') => {
                            out.extend_from_slice(b"\"");
                            for byte in s.bytes() {
                                if matches!(byte, b'\\' | b'"') {
                                    out.extend_from_slice(b"\\")
                                }
                                out.extend_from_slice(&[byte])
                            }
                            out.extend_from_slice(b"\"");
                        }
                        Value::Number(_) | Value::Bool(_) => {
                            out.extend_from_slice(item.to_string().as_bytes())
                        }
                        _ => return Err("Expected scalar PostgreSQL array elements".into()),
                    }
                }
                out.extend_from_slice(b"}")
            }
            _ => return Err("expected a scalar PostgreSQL parameter".into()),
        }
        Ok(IsNull::No)
    }

    fn accepts(_: &Type) -> bool {
        true
    }
    fn encode_format(&self, _: &Type) -> Format {
        Format::Text
    }
    to_sql_checked!();
}

pub(crate) fn bindings(query: &CompiledQuery) -> Result<(String, Vec<Scalar<'_>>), FetchError> {
    let mut sql = String::with_capacity(query.sql.len());
    let mut params = IndexMap::new();
    let mut pos = 0;
    for m in crate::sql_parameters::parameter_matches(&query.sql, crate::Dialect::Postgres, None) {
        let name = &query.sql[m.start + 1..m.end];
        let value = query
            .params
            .get(name)
            .ok_or_else(|| FetchError::Binding(format!("missing {name:?}")))?;
        let (index, _) = params.insert_full(name, Scalar(value));
        sql.push_str(&query.sql[pos..m.start]);
        sql.push('$');
        sql.push_str(&(index + 1).to_string());
        pos = m.end;
    }
    sql.push_str(&query.sql[pos..]);
    Ok((sql, params.into_values().collect()))
}

fn fetch(client: &mut impl GenericClient, query: &CompiledQuery) -> Result<Vec<Row>, FetchError> {
    let (sql, values) = bindings(query)?;
    let statement = prepare(client, &sql, &values)?;
    result_columns(statement.columns().iter().map(|col| col.name()))?;
    let params: Vec<_> = values.iter().map(|v| v as &(dyn ToSql + Sync)).collect();
    Ok(client.query(&statement, &params)?)
}

impl FetchConnection for &mut Client {
    type Row = Row;
    fn fetch_query(self, query: &CompiledQuery) -> Result<Vec<Row>, FetchError> {
        fetch(self, query)
    }
}

impl FetchConnection for &mut Transaction<'_> {
    type Row = Row;
    fn fetch_query(self, query: &CompiledQuery) -> Result<Vec<Row>, FetchError> {
        fetch(self, query)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    #[ignore = "run with tests/where_parity.py postgres"]
    fn python_native_bindings() -> Result<(), Box<dyn Error>> {
        let fixture: Value = serde_json::from_reader(std::fs::File::open(std::env::var(
            "ASQUEEL_RELATION_CASES",
        )?)?)?;
        for case in fixture["cases"].as_array().unwrap() {
            let Some(native_sql) = case["native_sql"].as_str() else {
                continue;
            };
            let query = CompiledQuery::new(
                case["sql"].as_str().unwrap().into(),
                serde_json::from_value(case["prepared_params"].clone())?,
            );
            let (sql, values) = bindings(&query)?;
            assert_eq!(sql, native_sql, "{}", case["name"]);
            let values: Vec<_> = values.iter().map(|scalar| scalar.0).collect();
            assert_eq!(json!(values), case["native_values"], "{}", case["name"]);
        }
        Ok(())
    }

    #[test]
    fn bind_in_sql_order_reusing_slots_and_skipping_quoted_text_and_comments() {
        let query = CompiledQuery::new(
            r#"SELECT :z::int, "id:a", ':z', $$:a$$, /* :z */ :a, :z -- :absent"#.into(),
            [("a".into(), json!("O'Neil")), ("z".into(), json!(1))].into(),
        );
        let (sql, values) = bindings(&query).unwrap();
        assert_eq!(
            sql,
            r#"SELECT $1::int, "id:a", ':z', $$:a$$, /* :z */ $2, $1 -- :absent"#
        );
        assert_eq!(values[0].0, &json!(1));
        assert_eq!(values[1].0, &json!("O'Neil"));
    }
}
