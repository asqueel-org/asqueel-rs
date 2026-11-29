//! Model metadata and the root SELECT policy phase of Python _TreeContext.
use crate::{declaration::attr, Error, Table, TableModel};
use genro_bag::BagNode;
use serde_json::{Map, Value};

pub(crate) type Env = Map<String, Value>;

pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(v) => *v,
        Value::String(s) => !s.is_empty(),
        Value::Number(n) => n.as_f64() != Some(0.),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

#[derive(Default)]
pub(crate) struct Policies {
    pub partition: Option<(String, String)>,
    draft: Option<String>,
    deleted: Option<String>,
}

impl Policies {
    pub fn from_node(table: &BagNode) -> Self {
        let partition = table.attrs.keys().find_map(|key| {
            let field = key.strip_prefix("partition_")?;
            Some((field.into(), attr(table, key)?.into()))
        });
        Self {
            partition,
            draft: attr(table, "draftField").map(str::to_owned),
            deleted: attr(table, "logicalDeletionField").map(str::to_owned),
        }
    }
}

#[derive(Default)]
pub(crate) struct PolicyOptions {
    pub include_draft: bool,
    pub include_deleted: bool,
    pub mark_deleted: bool,
    pub ignore_partition: bool,
}

fn policy_name(raw: &str, label: &str) -> Result<String, Error> {
    if raw.contains('\0') {
        return Err(Error::InvalidModel(format!(
            "{label} must name a column or forward relation path"
        )));
    }
    if let Some(quoted) = raw.strip_prefix("$\"") {
        let quoted = quoted
            .strip_suffix('"')
            .filter(|s| !s.is_empty() && !s.replace("\"\"", "").contains('"'))
            .ok_or_else(|| Error::InvalidModel(format!("{label}: malformed quoted field")))?;
        Ok(quoted.replace("\"\"", "\""))
    } else {
        Ok(raw.strip_prefix('$').unwrap_or(raw).to_owned())
    }
}

impl Table {
    fn policy_field(
        &self,
        model: &TableModel,
        raw: &str,
        label: &str,
        boolean: bool,
    ) -> Result<String, Error> {
        let field = policy_name(raw, label)?;
        let mut table = model;
        let mut parts = field.split('.').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_some() {
                let edge = self
                    .relations
                    .lookup(&table.fullname, part.trim_start_matches('@'))?;
                table = self.relation_target(&edge.target.table)?;
            } else {
                if table.formulas.contains_key(part) {
                    return Err(Error::InvalidModel(format!(
                        "{}: policy field '{field}' must be a physical column",
                        model.fullname
                    )));
                }
                table.column(part)?;
                if boolean && table.dtypes.get(part).map(String::as_str) != Some("B") {
                    return Err(Error::InvalidModel(format!(
                        "{}: draft field must have boolean type",
                        model.fullname
                    )));
                }
            }
        }
        Ok(if field.starts_with('@') {
            field
        } else {
            format!("${field}")
        })
    }

    pub(crate) fn select_policies(
        &self,
        model: &TableModel,
        columns: &str,
        predicate: Option<&str>,
        opts: &PolicyOptions,
        snapshot: &Env,
        keys: &mut std::collections::BTreeSet<String>,
    ) -> Result<(String, String), Error> {
        let p = &model.policies;
        let mut columns = columns.to_string();
        let mut conditions = Vec::new();
        if let Some(sql) = predicate.filter(|s| !s.is_empty()) {
            conditions.push(sql.to_string());
        }
        if !opts.ignore_partition {
            if let Some((field, path)) = &p.partition {
                let current = format!("current_{path}");
                let allowed = format!("allowed_{path}");
                keys.extend([current.clone(), allowed.clone()]);
                if snapshot.get(&current).is_some_and(truthy) {
                    conditions.push(format!("${field} = :env_{current}"));
                } else if snapshot.get(&allowed).is_some_and(truthy) {
                    conditions.push(format!("${field} IS NULL OR ${field} IN :env_{allowed}"));
                }
            }
        }
        if let Some(raw) = p.deleted.as_ref().filter(|s| !s.is_empty()) {
            let field = self.policy_field(model, raw, "logicalDeletionField", false)?;
            if opts.mark_deleted {
                columns.push_str(&format!(",{field} AS \"_isdeleted\""));
            } else if !opts.include_deleted {
                conditions.push(format!("{field} IS NULL"));
            }
        }
        if !opts.include_draft {
            if let Some(raw) = p.draft.as_ref().filter(|s| !s.is_empty()) {
                conditions.push(format!(
                    "{} IS NOT TRUE",
                    self.policy_field(model, raw, "draftField", true)?
                ));
            }
        }
        Ok((
            columns,
            conditions
                .into_iter()
                .map(|s| format!("({s})"))
                .collect::<Vec<_>>()
                .join(" AND "),
        ))
    }
}
