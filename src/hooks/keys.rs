//! SqlTable.checkPkey / pkeyValue and WriteCompiler._insert_returning.
use super::{
    physical::WriteDriver,
    policy::{generated, sql_attribute_declared},
    Record, WriteError, WriteHooks,
};
use crate::{
    declaration::{attr, column_dtype, members},
    kw,
    policies::truthy,
    Session, Table,
};
use genro_bag::BagNode;
use serde_json::Value;

pub(super) fn insert_returning(column: &BagNode, data: &Record) -> bool {
    attr(column, "sql_value").is_some()
        || generated(column)
        || (data.get(&column.label).is_none_or(Value::is_null) && database_key(column))
}

fn database_key(column: &BagNode) -> bool {
    matches!(column_dtype(column), "serial" | "serial4")
        || sql_attribute_declared(column, "default")
}

pub(super) fn check_pkey<D: WriteDriver>(
    hooks: &mut WriteHooks<'_, Session<D>>,
    session: &mut Session<D>,
    fullname: &str,
    table: &BagNode,
    pkey: &str,
    record: &mut Record,
) -> Result<(), WriteError> {
    if record
        .get(pkey)
        .is_some_and(|v| !v.is_null() && v.as_str() != Some(""))
    {
        return Ok(());
    }
    let column = members(table, "columns")
        .iter()
        .find(|col| col.label == pkey)
        .ok_or_else(|| {
            WriteError::Model(format!(
                "{fullname}: missing physical primary key column {pkey}"
            ))
        })?;
    if database_key(column) {
        return Ok(());
    }
    let value = match hooks.key_generators.get_mut(fullname) {
        Some(generate) => generate(session, record)?,
        None => pkey_value(hooks, session, fullname, table, column, record)?,
    };
    if let Some(key) = value {
        record.insert(pkey.into(), key);
    }
    Ok(())
}

pub(super) fn pkey_value<D: WriteDriver>(
    hooks: &WriteHooks<'_, Session<D>>,
    session: &mut Session<D>,
    fullname: &str,
    table: &BagNode,
    column: &BagNode,
    record: &Record,
) -> Result<Option<Value>, WriteError> {
    let pkey = &column.label;
    let dtype = column_dtype(column);
    let size = attr(column, "size");
    let key = if matches!(dtype, "L" | "I" | "R") {
        let model = Table::from_source(hooks.source, fullname)?;
        model.update_env(hooks.current_env().clone());
        let query = model.query(kw! {columns:format!("max(${pkey}) AS last")})?;
        let row = session
            .execution()?
            .first_record(query.for_execution()?.as_ref())?;
        let last = row
            .as_ref()
            .and_then(|r| r.get("last"))
            .filter(|v| truthy(v));
        match last {
            None => Value::from(1),
            Some(v) if v.as_i64() == Some(i64::MAX) => Value::from(i64::MAX as u64 + 1),
            Some(v) if v.is_i64() => Value::from(v.as_i64().unwrap() + 1),
            Some(Value::Number(n)) => Value::from(n.as_f64().unwrap() + 1.0),
            Some(_) => {
                return Err(WriteError::Model(format!(
                    "{fullname}: expected numeric MAX({pkey})"
                )))
            }
        }
    } else if record.is_empty() {
        uuid()?
    } else if let Some(names) = attr(table, "pkey_columns").filter(|s| !s.is_empty()) {
        let joiner = attr(table, "pkey_columns_joiner")
            .filter(|s| !s.is_empty())
            .unwrap_or("_");
        names
            .split(',')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .filter_map(|k| record.get(k))
            .filter(|v| !v.is_null())
            .cloned()
            .map(crate::deferred::python_label)
            .collect::<Vec<_>>()
            .join(joiner)
            .into()
    } else if let Some(code) = record.get("__syscode").filter(|v| truthy(v)) {
        if let Some(width) = size.filter(|s| !s.is_empty() && !s.contains(':')) {
            let width = width
                .parse::<i64>()
                .map_err(|_| WriteError::Model(format!("invalid key size {width}")))?
                .max(0) as usize;
            let value = code
                .as_str()
                .ok_or_else(|| WriteError::Model("fixed-size __syscode must be text".into()))?;
            format!(
                "{value}{}",
                "_".repeat(width.saturating_sub(value.chars().count()))
            )
            .into()
        } else {
            code.clone()
        }
    } else if matches!(dtype, "T" | "A" | "C") && matches!(size, None | Some("22" | ":22")) {
        uuid()?
    } else {
        return Ok(None);
    };
    Ok(Some(key))
}

fn uuid() -> Result<Value, WriteError> {
    genro_toolbox::get_uuid()
        .map(Value::from)
        .map_err(|e| WriteError::Model(e.to_string()))
}
