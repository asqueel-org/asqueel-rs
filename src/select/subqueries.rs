//! Formula subqueries, in Python select_* then exists_* declaration order.
use super::{Active, SelectContext, TableModel};
use crate::asql_grammar::{Kind, Node};
use crate::Error;
use serde_json::{Map, Value};
use std::collections::HashSet;

// Bind only source nodes seen by Parol. SQL literals and the rendered
// output of another child must never be scanned for subquery names.
// NUL cannot occur in an authored expression or in SQL sent to a driver.
#[derive(Default)]
pub(super) struct FormulaSql {
    pub text: String,
    slots: Vec<(Kind, String)>,
}
impl FormulaSql {
    pub(super) fn defer(&mut self, node: &Node, source: &str) -> String {
        let prefix = if node.kind == Kind::Owner {
            "#THIS."
        } else {
            "#"
        };
        let name = node.text(source)[prefix.len()..].trim().to_owned();
        let marker = format!("\0formula{}\0", self.slots.len());
        self.slots.push((node.kind, name));
        marker
    }
    fn uses(&self, name: &str) -> bool {
        self.slots
            .iter()
            .any(|(kind, n)| *kind == Kind::NamedQuery && n == name)
    }
}

/// The same #THIS path can belong to distinct aliases in one predicate.
/// Offsets refer to the assembled Asqueel source, before SQL rendering.
pub(super) struct OwnerScope {
    pub span: std::ops::Range<usize>,
    pub table: String,
    pub alias: usize,
}

#[derive(Default)]
pub(super) struct SubqueryDefinition {
    pub pivot: bool,
    pub selected_order: Option<super::many::SelectedOrder>,
    /// An order that does not sort the result. Its fields must still resolve.
    pub inactive_order: Option<String>,
    pub projection: Option<super::many::RetainedProjection>,
    pub source_sql: Option<String>,
    pub legacy: Option<(String, String)>,
    pub mode: Option<super::many::RowMode>,
    pub table: String,
    pub columns: String,
    pub correlation: String,
    pub scopes: Vec<OwnerScope>,
    /// Consumer predicates read the declaration, even after slicing the source.
    pub declaration: Option<(String, usize)>,
    pub locals: indexmap::IndexMap<String, Value>,
    pub exists: bool,
    pub from_method: bool,
    pub order: Option<String>,
    pub group: Option<String>,
    pub having: Option<String>,
    pub cast: Option<String>,
    pub limit: Option<u64>,
    pub offset: Option<u64>,
    pub distinct: bool,
    pub bag_fields: bool,
    pub exclude_draft: bool,
    pub exclude_deleted: bool,
    pub mark_deleted: bool,
    pub partition: bool,
}

pub(super) struct Child {
    projection: Option<super::many::RetainedProjection>,
    legacy: Option<(String, String)>,
    mode: Option<super::many::RowMode>,
    name: String,
    source: Value,
    exists: bool,
}

fn validate_source(source: &Value, label: &str) -> Result<(), Error> {
    match source {
        Value::Object(map) => {
            for field in ["table", "where"] {
                if map
                    .get(field)
                    .and_then(Value::as_str)
                    .is_none_or(|s| s.trim().is_empty())
                {
                    return Err(Error::Relation(format!(
                        "{label}: subquery requires nonempty {field}"
                    )));
                }
            }
        }
        Value::String(s) if s.trim().is_empty() => {
            return Err(Error::Relation(format!(
                "{label}: subquery method reference must be nonempty"
            )))
        }
        Value::String(_) => (),
        _ => {
            return Err(Error::Relation(format!(
                "{label}: subquery must be a mapping"
            )))
        }
    }
    Ok(())
}

pub(super) fn definitions(
    attrs: &Map<String, Value>,
    sql: &FormulaSql,
    label: &str,
) -> Result<Vec<Child>, Error> {
    let mut names = HashSet::new();
    let mut children = Vec::new();
    let direct = attrs
        .get("select")
        .map(|v| ("select", v))
        .or_else(|| attrs.get("exists").map(|v| ("exists", v)));
    for (prefix, exists) in [("select_", false), ("exists_", true)] {
        for (attr, value) in attrs {
            let Some(name) = attr.strip_prefix(prefix) else {
                continue;
            };
            if !names.insert(name) {
                return Err(Error::InvalidModel(format!(
                    "{label}: select_{name} and exists_{name} share the name {name}"
                )));
            }
            validate_source(value, &format!("{label}.{attr}"))?;
            children.push(Child {
                projection: None,
                legacy: None,
                mode: None,
                name: name.into(),
                source: value.clone(),
                exists,
            });
        }
    }
    if let Some((key, value)) = direct {
        if !children.is_empty() {
            return Err(Error::InvalidModel(format!(
                "{label}: named subqueries require sql_formula"
            )));
        }
        validate_source(value, &format!("{label}.{key}"))?;
        children.push(Child {
            projection: None,
            legacy: None,
            mode: None,
            name: "default".into(),
            source: value.clone(),
            exists: key == "exists",
        });
    } else {
        for child in &children {
            if !sql.uses(&child.name) {
                return Err(Error::InvalidModel(format!(
                    "{label}: unused named subquery '{}'",
                    child.name
                )));
            }
        }
    }
    Ok(children)
}

impl SubqueryDefinition {
    pub fn and_condition(&mut self, condition: &str) {
        for scope in &mut self.scopes {
            scope.span.start += 1;
            scope.span.end += 1;
        }

        self.correlation = format!("({}) AND ({condition})", self.correlation);
        if let Some((table, alias)) = &self.declaration {
            if condition.contains("#THIS.") {
                let end = self.correlation.len() - 1;
                self.scopes.push(OwnerScope {
                    span: end - condition.len()..end,
                    table: table.clone(),
                    alias: *alias,
                });
            }
        }
    }

    fn parse(value: Value, exists: bool, from_method: bool) -> Result<Self, Error> {
        let Value::Object(mut map) = value else {
            return Err(Error::InvalidModel("subquery must be a mapping".into()));
        };
        for (old, new) in [
            ("excludeDraft", "exclude_draft"),
            ("excludeLogicalDeleted", "exclude_logical_deleted"),
            ("ignorePartition", "ignore_partition"),
        ] {
            if let Some(v) = map.remove(old) {
                if map.insert(new.into(), v).is_some() {
                    return Err(Error::Query(format!(
                        "Conflicting subquery options: {old}, {new}"
                    )));
                }
            }
        }
        // Consume legacy options before checking unknown keys in lexical order.
        for (key, expected) in [
            ("subtable", Value::from("*")),
            ("addPkeyColumn", false.into()),
            ("ignoreTableOrderBy", true.into()),
        ] {
            if let Some(given) = map.remove(key) {
                if given != expected {
                    return Err(Error::UnsupportedFeature(format!(
                        "subquery option {key}={} is not available in this release",
                        crate::representation::python_repr(&given)
                    )));
                }
            }
        }
        if let Some(key) = map
            .keys()
            .filter(|k| {
                !matches!(
                    k.as_str(),
                    "table"
                        | "where"
                        | "columns"
                        | "sqlparams"
                        | "cast"
                        | "order_by"
                        | "limit"
                        | "offset"
                        | "distinct"
                        | "group_by"
                        | "having"
                        | "bagFields"
                        | "exclude_draft"
                        | "exclude_logical_deleted"
                        | "ignore_partition"
                )
            })
            .min()
        {
            return Err(Error::UnsupportedFeature(format!(
                "subquery option {} is not available in this release",
                crate::representation::python_repr(&key.clone().into())
            )));
        }
        if exists && map.contains_key("cast") {
            return Err(Error::UnsupportedFeature(
                "Cast applies to scalar subqueries, not EXISTS".into(),
            ));
        }
        let mut text = |key: &str| match map.remove(key) {
            None | Some(Value::Null) => Ok(None),
            Some(Value::String(s)) => Ok(Some(s)),
            _ => Err(Error::Query(format!(
                "subquery requires a string for {key}"
            ))),
        };
        let table = text("table")?
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| Error::InvalidModel("subquery requires nonempty table".into()))?;
        let correlation = text("where")?
            .filter(|s| !s.trim().is_empty())
            .ok_or_else(|| Error::InvalidModel("subquery requires nonempty where".into()))?;
        let order = text("order_by")?;
        let group = text("group_by")?;
        let having = text("having")?;
        let cast = text("cast")?;
        let columns = match map.remove("columns") {
            None => {
                if exists {
                    "1".into()
                } else {
                    "*".into()
                }
            }
            Some(Value::String(s)) => s,
            Some(Value::Array(v)) => v
                .iter()
                .map(Value::as_str)
                .collect::<Option<Vec<_>>>()
                .ok_or_else(|| Error::Query("expected column names".into()))?
                .join(","),
            _ => {
                return Err(Error::InvalidModel(
                    "subquery columns must be text or a list".into(),
                ))
            }
        };
        let locals = match map.remove("sqlparams") {
            None | Some(Value::Null) => indexmap::IndexMap::new(),
            Some(Value::Object(m)) => m.into_iter().collect(),
            _ => return Err(Error::InvalidModel("sqlparams must be a mapping".into())),
        };
        let mut number = |key: &str| match map.remove(key) {
            None | Some(Value::Null) => Ok(None),
            Some(v) => v
                .as_u64()
                .map(Some)
                .ok_or_else(|| Error::Query(format!("{key} must be a nonnegative integer"))),
        };
        let limit = number("limit")?;
        let offset = number("offset")?;
        let mark_deleted =
            map.get("exclude_logical_deleted").and_then(Value::as_str) == Some("mark");
        if mark_deleted {
            map.remove("exclude_logical_deleted");
        }
        let mut boolean = |key: &str, default: bool| match map.remove(key) {
            None => Ok(default),
            Some(Value::Bool(v)) => Ok(v),
            _ => Err(Error::Query(match key {
                "exclude_draft" | "ignore_partition" => crate::query::INVALID_POLICY_FLAG.into(),
                "exclude_logical_deleted" => crate::query::INVALID_DELETION_POLICY.into(),
                _ => format!("{key} must be a boolean"),
            })),
        };
        let bag_fields = boolean("bagFields", false)?;
        let distinct = boolean("distinct", false)?;
        let exclude_draft = boolean("exclude_draft", false)?;
        let exclude_deleted = boolean("exclude_logical_deleted", false)?;
        let partition = !boolean("ignore_partition", true)?;
        Ok(Self {
            pivot: false,
            source_sql: None,
            selected_order: None,
            inactive_order: None,
            projection: None,
            legacy: None,
            mode: None,
            table,
            columns,
            correlation,
            scopes: Vec::new(),
            declaration: None,
            locals,
            exists,
            from_method,
            order,
            group,
            having,
            cast,
            limit,
            offset,
            distinct,
            bag_fields,
            exclude_draft,
            exclude_deleted,
            mark_deleted,
            partition,
        })
    }
}

impl<'a> SelectContext<'a> {
    pub(super) fn expand_children(
        &mut self,
        sql: FormulaSql,
        children: Vec<Child>,
        owner: &'a TableModel,
        alias: usize,
        active: &Active<'a>,
        bindings: &super::SqlBindings,
    ) -> Result<(String, Vec<Option<String>>), Error> {
        let mut rendered = std::collections::HashMap::new();
        for child in children {
            let from_method = child.source.is_string();
            let value = if let Some(name) = child.source.as_str() {
                let method = format!("subquery_{name}");
                // Method dispatch belongs to the SELECT root, whereas #THIS
                // resolves on the row owning the formula.
                let root = &self.root.fullname;
                // Snapshot hosts can supply distinct mappings for repeated occurrences.
                // Keep the original reusable mapping contract for ordinary Rust clients.
                let method = if self
                    .table
                    .methods
                    .as_ref()
                    .and_then(|all| all.get(root))
                    .is_some_and(|m| m.contains_key("@per_call"))
                {
                    format!("{method}#{}", bindings.next_host_call(root, &method))
                } else {
                    method
                };
                let mapping = self.table.application_value(
                    root,
                    &method,
                    Error::UnsupportedFeature(format!("{root}: missing table method {method}()")),
                )?;
                if !mapping.is_object() {
                    return Err(Error::Query(format!(
                        "{method} must return a subquery mapping"
                    )));
                }
                validate_source(mapping, &format!("{root}.{method}"))?;
                mapping.clone()
            } else {
                child.source
            };
            let mut definition = SubqueryDefinition::parse(value, child.exists, from_method)?;
            definition.mode = child.mode;
            definition.projection = child.projection;
            definition.legacy = child.legacy;
            // Validate authored SQL here. The other caller passes a correlation
            // assembled from already checked virtual relations and bound formulas.
            bindings.check_sql(&[Some(&definition.correlation)])?;
            let sub = self.subquery(owner, alias, &definition, bindings, active, None)?;
            rendered.insert(child.name, (sub, self.value_type.take()));
        }
        let mut text = sql.text;
        let mut dtypes = Vec::new();
        for (index, (kind, name)) in sql.slots.into_iter().enumerate() {
            let (value, dtype) = match kind {
                Kind::NamedQuery => rendered
                    .get(&name)
                    .ok_or_else(|| {
                        Error::UnsupportedFeature(format!(
                            "macro #{name} is not available in this release"
                        ))
                    })?
                    .clone(),
                Kind::Owner => {
                    let sql = self.resolve_from(&name, owner, alias, active.clone())?;
                    (sql, self.value_type.take())
                }
                _ => unreachable!("only names and owners are deferred"),
            };
            dtypes.push(dtype);
            text = text.replace(&format!("\0formula{index}\0"), &value);
        }
        if text.contains("\0formula") {
            return Err(Error::Expression("NUL in formula".into()));
        }
        Ok((text, dtypes))
    }
}

pub(super) fn column(
    dialect: crate::Dialect,
    attrs: &Map<String, Value>,
    owner: &str,
    name: &str,
) -> Result<Child, Error> {
    let label = format!("{owner}.{name}");
    let text = |key| match attrs.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(value)) => Ok(Some(value.as_str())),
        _ => Err(Error::InvalidModel(format!(
            "{label}: subQueryColumn {key} must be a string"
        ))),
    };
    let mode = text("mode")?;
    let aggr = text("aggr")?;
    if mode.is_some() && aggr.is_some() {
        return Err(Error::Relation(format!(
            "{label}: subQueryColumn takes aggr and mode, not both"
        )));
    }
    let mut source = attrs.get("query").cloned().unwrap_or_default();
    let legacy = match mode {
        Some("xml") if source.is_string() => {
            return Err(Error::UnsupportedFeature(format!(
                "{label}: legacy XML subQueryColumn requires a query mapping"
            )))
        }
        Some(m @ ("json" | "xml")) => Some((
            m.into(),
            format!("{}_{}_{m}", owner.replace('.', "_"), name),
        )),
        Some(m) => {
            return Err(Error::Relation(format!(
                "{label}: subQueryColumn mode '{m}' is not valid; use aggr"
            )))
        }
        None => None,
    };
    validate_source(&source, &label)?;
    let (mode, projection) = if let Some(spec) = aggr {
        let (columns, mode, projection) = super::many::column_aggregate(dialect, &label, spec)?;
        let query = source
            .as_object_mut()
            .ok_or_else(|| Error::Relation(format!("{label}: subquery must be a mapping")))?;
        query.insert("columns".into(), columns.into());
        (mode, Some(projection))
    } else {
        (None, None)
    };
    Ok(Child {
        projection,
        legacy,
        mode,
        name: "default".into(),
        source,
        exists: false,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reject_non_text_subquery_options() {
        for key in ["aggr", "mode"] {
            for value in [
                serde_json::json!(false),
                serde_json::json!(12),
                serde_json::json!([]),
                serde_json::json!({}),
            ] {
                let mut attrs = Map::new();
                attrs.insert(key.into(), value);
                assert!(matches!(
                    column(crate::Dialect::Postgres, &attrs, "app.item", "bad"),
                    Err(Error::InvalidModel(_))
                ));
            }
        }
    }
}
