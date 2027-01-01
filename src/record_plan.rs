//! SQLite and PostgreSQL physical record plans for hosts handling record lifecycle and codecs.
//! Column descriptors and value expressions come from the trusted model only.
use crate::{ident, Error};
use serde::Deserialize;
use serde_json::{json, Map, Value};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Field {
    name: String,
    physical: String,
    expression: Option<String>,
    returning: bool,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Partition {
    column: String,
    current: Option<Value>,
    allowed: Option<Vec<Value>>,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Write {
    operation: String,
    schema: String,
    table: String,
    fields: Vec<Field>,
    data: Map<String, Value>,
    keys: Vec<(String, Value)>,
    partition: Option<Partition>,
}

fn predicate(w: &mut Write, selected: Option<String>) -> Result<String, Error> {
    let key_clause = if let Some(clause) = selected {
        clause
    } else {
        if w.keys.is_empty() {
            return Err(Error::Query("A write requires a primary key".into()));
        }
        let mut parts = Vec::new();
        for (i, (field, value)) in w.keys.drain(..).enumerate() {
            let key = format!("__pkey__{i}");
            if w.data.contains_key(&key) {
                return Err(Error::Query(format!(
                    "record keys named as key parameters: {key}"
                )));
            }
            parts.push(format!("{}=:{key}", ident(&field)?));
            w.data.insert(key, value);
        }
        parts.join(" AND ")
    };
    let Some(policy) = w.partition.take() else {
        return Ok(key_clause);
    };
    let column = ident(&policy.column)?;
    let mut i = 0;
    while w.data.contains_key(&format!("__partition_{i}")) {
        i += 1;
    }
    let key = format!("__partition_{i}");
    let filter = if let Some(current) = policy.current {
        w.data.insert(key.clone(), current);
        format!("{column} = :{key}")
    } else if let Some(values) = policy.allowed.filter(|v| !v.is_empty()) {
        w.data.insert(key.clone(), Value::Array(values));
        format!("({column} IS NULL OR {column} IN :{key})")
    } else {
        "1=0".into()
    };
    Ok(format!("({key_clause}) AND ({filter})"))
}

pub(crate) fn compile(value: Value) -> Result<Value, Error> {
    compile_selected(value, None)
}
pub(crate) fn compile_selected(
    value: Value,
    selection: Option<(crate::SelectPlan, String)>,
) -> Result<Value, Error> {
    let mut w: Write = serde_json::from_value(value).map_err(|e| Error::Query(e.to_string()))?;
    let table = format!("{}.{}", ident(&w.schema)?, ident(&w.table)?);
    let insert = w.operation == "insert";
    let mut columns = Vec::new();
    let mut values = Vec::new();
    let mut returning = Vec::new();
    for field in &w.fields {
        if field.returning {
            returning.push(format!(
                "{} AS {}",
                ident(&field.physical)?,
                ident(&field.name)?
            ));
        }
    }
    for name in w.data.keys().cloned().collect::<Vec<_>>() {
        let Some(field) = w.fields.iter().find(|f| f.name == name) else {
            continue;
        };
        if insert && w.data[&name].is_null() && field.expression.is_none() {
            continue;
        }
        columns.push(ident(&field.physical)?);
        if let Some(expr) = field.expression.as_ref().filter(|e| !e.is_empty()) {
            values.push(format!("{expr}\n"));
        } else if crate::symbol(&name) {
            values.push(format!(":{name}"));
        } else {
            let mut key = format!("__write_{}", w.data.len());
            while w.data.contains_key(&key) {
                key.push('_');
            }
            w.data.insert(key.clone(), w.data[&name].clone());
            values.push(format!(":{key}"));
        }
    }
    let selected = if let Some((plan, predicate)) = selection {
        if insert || !w.keys.is_empty() {
            return Err(Error::Query("Expected a selection update or delete".into()));
        }
        let mut params: Map<String, Value> = plan.params.into_iter().collect();
        for v in &mut values {
            if let Some(key) = v.strip_prefix(':').filter(|x| crate::symbol(x)) {
                let Some(value) = w.data.get(key) else {
                    continue;
                };
                let mut name = format!("__set_{}", params.len());
                while params.contains_key(&name) {
                    name.push('_');
                }
                params.insert(name.clone(), value.clone());
                *v = format!(":{name}");
            }
        }
        w.data = params;
        returning = vec!["1 AS affected".into()];
        Some(predicate)
    } else {
        None
    };
    let count_rows = selected.is_some();
    let mut sql = match w.operation.as_str() {
        "insert" if columns.is_empty() => format!("INSERT INTO {table} DEFAULT VALUES"),
        "insert" => format!(
            "INSERT INTO {table}({}) VALUES ({})",
            columns.join(","),
            values.join(",")
        ),
        "update" if columns.is_empty() => {
            return Err(Error::Query("UPDATE requires at least one column".into()))
        }
        "update" => {
            let set = columns
                .iter()
                .zip(values)
                .map(|(c, v)| format!("{c}={v}"))
                .collect::<Vec<_>>()
                .join(",");
            format!(
                "UPDATE {table} SET {set} WHERE {}",
                predicate(&mut w, selected)?
            )
        }
        "delete" => format!("DELETE FROM {table} WHERE {}", predicate(&mut w, selected)?),
        _ => return Err(Error::Query("Unsupported record operation".into())),
    };
    if (count_rows || w.operation != "delete") && !returning.is_empty() {
        sql.push_str(" RETURNING ");
        sql.push_str(&returning.join(","));
    }
    Ok(json!({"compiler":"asqueel-rust-record/1","dialect":"sqlite","sql":sql,"params":w.data}))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn protected_update_and_delete() {
        let mut r = json!({"operation":"update","schema":"main","table":"order","fields":[{"name":"price","physical":"amount","returning":true}],"data":{"price":null},"keys":[["id",1],["year",2026]],"partition":{"column":"tenant","current":9}});
        let out = compile(r.clone()).unwrap();
        assert_eq!(
            out["sql"],
            r#"UPDATE "main"."order" SET "amount"=:price WHERE ("id"=:__pkey__0 AND "year"=:__pkey__1) AND ("tenant" = :__partition_0) RETURNING "amount" AS "price""#
        );
        assert_eq!(
            out["params"],
            json!({"price":null,"__pkey__0":1,"__pkey__1":2026,"__partition_0":9})
        );
        r["operation"] = json!("delete");
        r["keys"] = json!([]);
        assert!(compile(r).is_err());
    }
    #[test]
    fn insert_uses_bound_values_and_quotes_identifiers() {
        let out=compile(json!({"operation":"insert","schema":"main","table":"t","fields":[{"name":"label","physical":"a\"b","returning":false}],"data":{"label":"O'Reilly"},"keys":[]})).unwrap();
        assert_eq!(
            out["sql"],
            r#"INSERT INTO "main"."t"("a""b") VALUES (:label)"#
        );
        assert_eq!(out["params"]["label"], "O'Reilly");
    }
}
