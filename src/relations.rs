//! Model-level registration of the forward and inverse names of each foreign key.
use crate::{
    declaration::{attr, children, members, resolve_target},
    Error,
};
use genro_bag::BagNode;
use std::{collections::BTreeMap, sync::Arc};

#[derive(Clone)]
pub(crate) struct VirtualRelation {
    pub name: String,
    pub query: Option<serde_json::Value>,
    pub one_one: bool,
    pub table: Option<String>,
    pub relation: Option<String>,
    pub condition: Option<String>,
    pub ask: bool,
    /// A recursiveRelation: `relation` collects rows at each level.
    pub recursive: bool,
    /// The path from a collected row to the next record of the owner table.
    pub through: Option<String>,
    pub order: Option<String>,
    pub limit: Option<serde_json::Value>,
    pub offset: Option<serde_json::Value>,
    pub variables: Vec<(String, serde_json::Value)>,
}

impl VirtualRelation {
    pub fn from_node(node: &BagNode) -> Self {
        let text = |key| attr(node, key).filter(|s| !s.is_empty()).map(str::to_owned);
        Self {
            name: text("name").unwrap_or_default(),
            query: node
                .attrs
                .get("query")
                .and_then(crate::declaration::json_data),
            one_one: node
                .attrs
                .get("one_one")
                .and_then(crate::declaration::json_data)
                .as_ref()
                .is_some_and(crate::policies::truthy),
            table: text("table"),
            relation: text("relation"),
            condition: text("condition"),
            recursive: node.node_tag.as_deref() == Some("recursiveRelation"),
            through: text("through"),
            order: text("order_by"),
            limit: node
                .attrs
                .get("limit")
                .and_then(crate::declaration::json_data),
            offset: node
                .attrs
                .get("offset")
                .and_then(crate::declaration::json_data),
            ask: node
                .attrs
                .get("ask")
                .and_then(crate::declaration::json_data)
                .as_ref()
                .is_some_and(crate::policies::truthy),
            variables: node
                .attrs
                .iter()
                .filter(|(k, _)| k.starts_with("var_"))
                .filter_map(|(k, v)| Some((k.clone(), crate::declaration::json_data(v)?)))
                .collect(),
        }
    }
}

#[derive(Clone)]
pub(crate) struct Endpoint {
    pub table: String,
    pub column: String,
    pub components: Vec<String>,
}

impl Endpoint {
    pub fn keys(&self) -> &[String] {
        if self.components.is_empty() {
            std::slice::from_ref(&self.column)
        } else {
            &self.components
        }
    }
}

#[derive(Clone)]
struct Joiner {
    many: Endpoint,
    one: Endpoint,
    /// Python joiner['many_relation']: `pkg.table.column` of the many side.
    many_relation: String,
    /// Python joiner['virtual']: the many side is not a physical column.
    is_virtual: bool,
    /// Python _check_relation_store, for the forward and the inverse target.
    switches_store: [bool; 2],
    label: String,
    one_one: bool,
    condition: Option<String>,
    insensitive: bool,
    custom_condition: Option<&'static str>,
}

#[derive(Clone)]
enum Edge {
    Forward(Arc<Joiner>),
    Inverse(Arc<Joiner>),
}

pub(crate) struct Traversal<'a> {
    pub many_relation: &'a str,
    /// Python joiner['mode'] == 'O'.
    pub forward: bool,
    pub is_virtual: bool,
    pub switches_store: bool,
    pub label: &'a str,
    pub many: bool,
    pub condition: Option<&'a str>,
    pub insensitive: bool,
    pub custom_condition: Option<&'static str>,
    pub origin: &'a Endpoint,
    pub target: &'a Endpoint,
}

#[derive(Clone, Default)]
pub(crate) struct Relations(BTreeMap<String, BTreeMap<String, Result<Edge, String>>>);

fn between_condition(spec: &str) -> Result<String, Error> {
    let parts: Vec<_> = spec.split(';').collect();
    let [value, low, high] = parts.as_slice() else {
        return Err(Error::Relation("between needs value;low;high".into()));
    };
    Ok(format!(
        "
                ({low} IS NULL AND {high} IS NOT NULL AND {value}<{high}) OR
                ({low} IS NOT NULL AND {high} IS NULL AND {value}>={low}) OR
                ({low} IS NOT NULL AND {high} IS NOT NULL AND
                    {value} >= {low} AND {value} < {high}) OR
                ({low} IS NULL AND {high} IS NULL)
            "
    ))
}

/// Model edits are directional. Do not change the Arc shared by the opposite
/// traversal. Apply them after alias inheritance, before caching this table.
type LiveCondition = (String, String, Option<(String, String)>);

impl Relations {
    pub(crate) fn apply_conditions(&mut self, encoded: &str) -> Result<(), Error> {
        let edits: Vec<LiveCondition> =
            serde_json::from_str(encoded).map_err(|e| Error::InvalidModel(e.to_string()))?;
        for (table, label, edit) in edits {
            let item = self
                .0
                .get_mut(&table)
                .and_then(|edges| edges.get_mut(&label))
                .ok_or_else(|| Error::Relation(format!("Unknown relation {table}.@{label}")))?;
            let edge = item.as_mut().map_err(|e| Error::Relation(e.clone()))?;
            let (j, many) = match edge {
                Edge::Forward(j) => (Arc::make_mut(j), false),
                Edge::Inverse(j) => {
                    let j = Arc::make_mut(j);
                    let many = !j.one_one;
                    (j, many)
                }
            };
            let Some((kind, value)) = edit else {
                j.condition = None;
                j.custom_condition = None;
                continue;
            };
            let key = match kind.as_str() {
                "join_on" => "join_on",
                "cnd" => "cnd",
                "between" => "between",
                _ => {
                    return Err(Error::Relation(format!(
                        "Invalid condition on {table}.@{label}"
                    )))
                }
            };
            j.custom_condition = Some(key);
            // Many operations reject custom conditions by name before
            // evaluating the expression, even for an invalid interval.
            j.condition = Some(if key == "between" && !many {
                between_condition(&value)?
            } else {
                value
            });
        }
        Ok(())
    }
}

impl Relations {
    pub fn build(packages: &[BagNode]) -> Result<Self, Error> {
        let mut relations = Self::default();
        for package in packages {
            for table in members(package, "tables") {
                for (key, column) in ["columns", "virtual_columns", "composites"]
                    .into_iter()
                    .flat_map(|key| members(table, key).iter().map(move |c| (key, c)))
                {
                    for node in children(column)
                        .iter()
                        .filter(|n| n.node_tag.as_deref() == Some("relation"))
                    {
                        let is_virtual = key != "columns";
                        relations.register(packages, package, table, column, node, is_virtual)?;
                    }
                }
            }
        }

        Ok(relations)
    }

    fn register(
        &mut self,
        packages: &[BagNode],
        package: &BagNode,
        table: &BagNode,
        column: &BagNode,
        node: &BagNode,
        is_virtual: bool,
    ) -> Result<(), Error> {
        let owner = format!("{}.{}", package.label, table.label);
        let forward = attr(node, "name")
            .filter(|n| !n.is_empty())
            .unwrap_or(&column.label);
        let related = attr(node, "related_column").unwrap_or("");
        let (remote_pkg, remote, key) = match resolve_target(packages, package, related) {
            Ok(target) => target,
            // Preserve deferred diagnostics when a forward path has an unresolved target.
            Err(reason) => return self.insert(&owner, forward, Err(reason)),
        };
        let star = attr(node, "one_one") == Some("*");
        let inverse = match attr(node, "relation_name").filter(|n| !n.is_empty()) {
            Some(name) => name.to_owned(),
            None if star => table.label.clone(),
            None => format!("{}_{}_{}", package.label, table.label, column.label),
        };
        let target = format!("{}.{}", remote_pkg.label, remote.label);
        let components = |col: &BagNode| {
            attr(col, "columns")
                .into_iter()
                .flat_map(|names| names.split(','))
                .map(|n| n.trim().to_owned())
                .collect()
        };
        let condition = attr(node, "join_on")
            .filter(|s| !s.is_empty())
            .or_else(|| attr(node, "cnd").filter(|s| !s.is_empty()));
        let condition = if let Some(sql) = condition {
            Some(sql.to_owned())
        } else if let Some(spec) = attr(node, "between").filter(|s| !s.is_empty()) {
            Some(between_condition(spec)?)
        } else {
            None
        };
        // Python _check_relation_store: an explicit storefield=False keeps the
        // root store, including a nonlocal package default.
        let storefield = node.attrs.get("storefield");
        let switches_store = |target_package: &BagNode| match storefield {
            Some(value) if *value == false.into() => false,
            _ => {
                let store = attr(node, "storename").or_else(|| attr(target_package, "storename"));
                storefield
                    .and_then(crate::declaration::json_data)
                    .is_some_and(|value| crate::policies::truthy(&value))
                    || !matches!(store, None | Some("_main_db"))
            }
        };
        let joiner = Arc::new(Joiner {
            many_relation: format!("{owner}.{}", column.label),
            is_virtual,
            switches_store: [switches_store(remote_pkg), switches_store(package)],
            condition,
            insensitive: node.attrs.get("insensitive") == Some(&true.into()),
            many: Endpoint {
                table: owner.clone(),
                column: column.label.clone(),
                components: components(column),
            },
            one: Endpoint {
                table: target.clone(),
                column: key.label.clone(),
                components: components(key),
            },
            label: forward.to_owned(),
            custom_condition: ["join_on", "cnd", "between"]
                .into_iter()
                .find(|key| attr(node, key).is_some_and(|s| !s.is_empty())),
            one_one: star || node.attrs.get("one_one") == Some(&true.into()),
        });
        self.insert(&owner, forward, Ok(Edge::Forward(Arc::clone(&joiner))))?;
        self.insert(&target, &inverse, Ok(Edge::Inverse(joiner)))
    }

    fn insert(&mut self, table: &str, name: &str, edge: Result<Edge, String>) -> Result<(), Error> {
        let edges = self.0.entry(table.to_owned()).or_default();
        if edges.insert(name.to_owned(), edge).is_some() {
            return Err(Error::Relation(format!(
                "Duplicate relation: {table}.@{name}"
            )));
        }
        Ok(())
    }

    pub fn names(&self, table: &str) -> impl Iterator<Item = &str> {
        self.0
            .get(table)
            .into_iter()
            .flat_map(|m| m.keys().map(String::as_str))
    }
    pub fn contains(&self, table: &str, name: &str) -> bool {
        self.0
            .get(table)
            .is_some_and(|edges| edges.contains_key(name))
    }

    /// Python forward_edge: the forward relation whose many side is `table.column`.
    pub fn forward_edge(&self, table: &str, column: &str) -> Option<Traversal<'_>> {
        self.0.get(table)?.values().find_map(|edge| match edge {
            Ok(Edge::Forward(joiner)) if joiner.many.column == column => Some(Traversal {
                many_relation: &joiner.many_relation,
                forward: true,
                is_virtual: joiner.is_virtual,
                switches_store: joiner.switches_store[0],
                label: &joiner.label,
                many: false,
                custom_condition: joiner.custom_condition,
                condition: joiner.condition.as_deref(),
                insensitive: joiner.insensitive,
                origin: &joiner.many,
                target: &joiner.one,
            }),
            _ => None,
        })
    }

    pub fn lookup(&self, table: &str, name: &str) -> Result<Traversal<'_>, Error> {
        let edge = self
            .0
            .get(table)
            .and_then(|edges| edges.get(name))
            .ok_or_else(|| Error::Relation(format!("Relation @{name} not found")))?
            .as_ref()
            .map_err(|reason| Error::Relation(reason.clone()))?;
        let (joiner, origin, target, many, forward) = match edge {
            Edge::Forward(j) => (j, &j.many, &j.one, false, true),
            Edge::Inverse(j) => (j, &j.one, &j.many, !j.one_one, false),
        };
        Ok(Traversal {
            many_relation: &joiner.many_relation,
            forward,
            is_virtual: joiner.is_virtual,
            switches_store: joiner.switches_store[usize::from(!forward)],
            label: &joiner.label,
            many,
            custom_condition: joiner.custom_condition,
            condition: joiner.condition.as_deref(),
            insensitive: joiner.insensitive,
            origin,
            target,
        })
    }
}

impl Relations {
    // _inherit_alias_relations runs after registration of all explicit edges.
    // Infer only the target. An alias has its own inverse and no FK actions.
    pub fn inherit_aliases(
        &mut self,
        packages: &[BagNode],
        models: &mut crate::Table,
    ) -> Result<(), Error> {
        let mut aliases = indexmap::IndexMap::new();
        for package in packages {
            for table in members(package, "tables") {
                for column in members(table, "virtual_columns") {
                    if column.node_tag.as_deref() == Some("aliasColumn") {
                        aliases.insert(
                            format!("{}.{}.{}", package.label, table.label, column.label),
                            (package, table, column),
                        );
                    }
                }
            }
        }
        let mut visited = std::collections::HashSet::new();
        for key in aliases.keys() {
            self.inherit(key, packages, &aliases, &mut visited, models)?;
        }
        Ok(())
    }

    fn inherit(
        &mut self,
        key: &str,
        packages: &[BagNode],
        aliases: &indexmap::IndexMap<String, (&BagNode, &BagNode, &BagNode)>,
        visited: &mut std::collections::HashSet<String>,
        models: &mut crate::Table,
    ) -> Result<(), Error> {
        let Some(&(package, table, column)) = aliases.get(key) else {
            return Ok(());
        };
        // Both active and completed entries use the forward edge already known.
        if !visited.insert(key.to_owned()) {
            return Ok(());
        }
        let owner = format!("{}.{}", package.label, table.label);
        let mut current = owner.clone();
        let Some(path) = attr(column, "relation_path") else {
            return Ok(());
        };
        let mut parts = path.trim_start_matches('$').split('.');
        let field = parts.next_back().unwrap();
        for part in parts {
            let Some(name) = part.strip_prefix('@') else {
                return Ok(());
            };
            if !self.contains(&current, name) {
                self.inherit(
                    &format!("{current}.{name}"),
                    packages,
                    aliases,
                    visited,
                    models,
                )?;
            }
            let Ok(edge) = self.lookup(&current, name) else {
                return Ok(());
            };
            current = edge.target.table.clone();
        }
        self.inherit(
            &format!("{current}.{field}"),
            packages,
            aliases,
            visited,
            models,
        )?;
        let explicit = self.forward_edge(&owner, &column.label).is_some();
        if (explicit || self.forward_edge(&current, field).is_some())
            && attr(column, "dtype").is_none_or(str::is_empty)
        {
            let dtype = models.relation_target(&current).ok().and_then(|target| {
                target
                    .dtypes
                    .get(field)
                    .or_else(|| target.virtual_dtypes.get(field))
                    .map(|dtype| (dtype.clone(), target.undeclared.contains(field)))
            });
            let origin = if owner == models.model.fullname {
                Some(&mut models.model)
            } else {
                models
                    .related
                    .get_mut(&owner)
                    .and_then(|result| result.as_mut().ok())
            };
            if let (Some(model), Some((dtype, undeclared))) = (origin, dtype) {
                model.virtual_dtypes.insert(column.label.clone(), dtype);
                if undeclared {
                    model.undeclared.insert(column.label.clone());
                }
            }
        }
        if explicit {
            return Ok(());
        }
        if let Some(edge) = self.forward_edge(&current, field) {
            let mut relation = BagNode::new("relation", false);
            relation.attrs.insert(
                "related_column".into(),
                format!("{}.{}", edge.target.table, edge.target.column).into(),
            );
            // An aliasColumn is virtual, as in Python _register_relation.
            self.register(packages, package, table, column, &relation, true)?;
        }
        Ok(())
    }
}
