//! Partition guards and locked pre-write snapshots used by Python WriteMixin.
use super::{physical::physical_column, Record, WriteError};
use crate::{
    declaration::{column_dtype, members},
    policies::{truthy, Policies},
};
use genro_bag::BagNode;
use serde_json::Value;

pub(super) struct Partition<'a> {
    field: String,
    current: &'a Value,
    allowed: &'a Value,
    padded: bool,
}

// JSON integers, floats and booleans share Python's numeric equality. Keep the
// integer comparison exact even for keys beyond the precision of an f64.
fn equal_scalar(a: &Value, b: &Value) -> bool {
    fn integer(v: &Value) -> Option<i128> {
        v.as_i64()
            .map(i128::from)
            .or_else(|| v.as_u64().map(i128::from))
            .or_else(|| v.as_bool().map(i128::from))
    }
    fn equals_float(i: i128, v: &Value) -> bool {
        v.as_f64()
            .is_some_and(|n| n.fract() == 0.0 && n as i128 == i)
    }
    match (integer(a), integer(b)) {
        (Some(i), Some(j)) => i == j,
        (Some(i), None) => equals_float(i, b),
        (None, Some(j)) => equals_float(j, a),
        (None, None) => a == b,
    }
}

impl<'a> Partition<'a> {
    pub fn active(
        table: &BagNode,
        env: &'a Record,
        ignore: bool,
    ) -> Result<Option<Self>, WriteError> {
        if ignore {
            return Ok(None);
        }
        let Some((field, path)) = Policies::from_node(table).partition else {
            return Ok(None);
        };
        let current = env.get(&format!("current_{path}")).unwrap_or(&Value::Null);
        let allowed = env.get(&format!("allowed_{path}")).unwrap_or(&Value::Null);
        if current.is_null() && allowed.is_null() {
            return Ok(None);
        }
        let col=members(table,"columns").iter().find(|c| c.label==field).ok_or_else(||
            WriteError::Model("A write partition must use a physical column; use ignore_partition=True explicitly".into()))?;
        Ok(Some(Self {
            field,
            current,
            allowed,
            padded: matches!(column_dtype(col), "A" | "C"),
        }))
    }

    pub fn guard(&self, table: &str, record: &mut Record, insert: bool) -> Result<(), WriteError> {
        let Some(value) = record.get(&self.field) else {
            if !insert {
                return Ok(());
            }
            if self.current.is_null() {
                return Err(WriteError::Model(format!(
                    "{table}: insert requires partition value {}",
                    self.field
                )));
            }
            record.insert(self.field.clone(), self.current.clone());
            return Ok(());
        };
        let equal = |other: &Value| {
            if self.padded {
                match (value.as_str(), other.as_str()) {
                    (Some(a), Some(b)) => a.trim_end() == b.trim_end(),
                    _ => equal_scalar(value, other),
                }
            } else {
                equal_scalar(value, other)
            }
        };
        let valid = if !self.current.is_null() {
            equal(self.current)
        } else {
            truthy(self.allowed)
                && (value.is_null()
                    || match self.allowed {
                        Value::Array(vs) => vs.iter().any(equal),
                        Value::String(s) => s.chars().any(|v| equal(&Value::String(v.to_string()))),
                        Value::Object(m) => m.keys().any(|k| equal(&Value::String(k.clone()))),
                        _ => {
                            return Err(WriteError::Model(format!(
                                "{table}: allowed partition values must be iterable"
                            )))
                        }
                    })
        };
        if !valid {
            return Err(WriteError::Model(format!(
                "{table}.{}: value is outside the active partition",
                self.field
            )));
        }
        Ok(())
    }

    pub fn where_clause(
        &self,
        table: &BagNode,
        base: &str,
        params: &mut Record,
    ) -> Result<String, WriteError> {
        let field = physical_column(table, &self.field)?;
        let mut index = 0;
        while params.contains_key(&format!("__partition_{index}")) {
            index += 1;
        }
        let key = format!("__partition_{index}");
        let predicate = if !self.current.is_null() {
            params.insert(key.clone(), self.current.clone());
            format!("{field} = :{key}")
        } else if truthy(self.allowed) {
            params.insert(key.clone(), self.allowed.clone());
            format!("({field} IS NULL OR {field} IN :{key})")
        } else {
            "1=0".to_owned()
        };
        Ok(format!("({base}) AND ({predicate})"))
    }
}

pub(super) fn generated(col: &BagNode) -> bool {
    sql_attribute_declared(col, "generatedExpression")
}

pub(super) fn sql_attribute_declared(col: &BagNode, name: &str) -> bool {
    ["", "pg_", "sqlite_"].iter().any(|prefix| {
        col.attrs
            .get(&format!("sql_{prefix}{name}"))
            .is_some_and(|v| !v.is_null())
    })
}

pub(super) fn protected(col: &BagNode) -> bool {
    col.attrs.get("readOnly") == Some(&true.into())
        || col.attrs.get("unmodifiable") == Some(&true.into())
        || generated(col)
}

pub(super) fn check_changes(
    table: &BagNode,
    name: &str,
    record: &Record,
    old: Option<&Record>,
) -> Result<(), WriteError> {
    for col in members(table, "columns") {
        let Some(value) = record.get(&col.label) else {
            continue;
        };
        let field = &col.label;
        if let Some(old) = old {
            let previous = old.get(field).unwrap_or(&Value::Null);
            let equal = match (column_dtype(col), value.as_str(), previous.as_str()) {
                ("A", Some(a), Some(b)) => a.trim_end() == b.trim_end(),
                _ => equal_scalar(value, previous),
            };
            if protected(col) && !equal {
                return Err(WriteError::Model(format!("{name}.{field} is unmodifiable")));
            }
        } else if col.attrs.get("readOnly") == Some(&true.into())
            && !(field == "id"
                && crate::declaration::attr(table, "pkey") == Some("id")
                && crate::declaration::members(table, "options")
                    .iter()
                    .any(|o| {
                        o.label == "sysFields"
                            && o.attrs.get("enabled") != Some(&false.into())
                            && o.attrs.get("id") != Some(&false.into())
                    }))
        {
            return Err(WriteError::Model(format!("{name}.{field} is read-only")));
        }
    }
    Ok(())
}
