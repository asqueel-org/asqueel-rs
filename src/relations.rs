//! Model-level registration of the forward and inverse names of each foreign key.
use crate::{
    declaration::{attr, children, members, resolve_target},
    Error,
};
use genro_bag::BagNode;
use std::{collections::BTreeMap, sync::Arc};

pub(crate) struct Endpoint {
    pub table: String,
    pub column: String,
}

struct Joiner {
    many: Endpoint,
    one: Endpoint,
    step: String,
    one_one: bool,
    custom_condition: Option<&'static str>,
}

enum Edge {
    Forward(Arc<Joiner>),
    Inverse(Arc<Joiner>),
}

pub(crate) struct Traversal<'a> {
    pub step: &'a str,
    pub many: bool,
    pub custom_condition: Option<&'static str>,
    pub origin: &'a Endpoint,
    pub target: &'a Endpoint,
}

#[derive(Default)]
pub(crate) struct Relations(BTreeMap<String, BTreeMap<String, Result<Edge, String>>>);

impl Relations {
    pub fn build(packages: &[BagNode]) -> Result<Self, Error> {
        let mut relations = Self::default();
        for package in packages {
            for table in members(package, "tables") {
                for column in members(table, "columns") {
                    for node in children(column)
                        .iter()
                        .filter(|n| n.node_tag.as_deref() == Some("relation"))
                    {
                        relations.register(packages, package, table, column, node)?;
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
        let joiner = Arc::new(Joiner {
            many: Endpoint {
                table: owner.clone(),
                column: column.label.clone(),
            },
            one: Endpoint {
                table: target.clone(),
                column: key.label.clone(),
            },
            step: format!("{}.{}", table.label, column.label),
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

    pub fn contains(&self, table: &str, name: &str) -> bool {
        self.0
            .get(table)
            .is_some_and(|edges| edges.contains_key(name))
    }

    /// Python forward_edge: the forward relation whose many side is `table.column`.
    pub fn forward_edge(&self, table: &str, column: &str) -> Option<Traversal<'_>> {
        self.0.get(table)?.values().find_map(|edge| match edge {
            Ok(Edge::Forward(joiner)) if joiner.many.column == column => Some(Traversal {
                step: &joiner.step,
                many: false,
                custom_condition: joiner.custom_condition,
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
        let (joiner, origin, target, many) = match edge {
            Edge::Forward(j) => (j, &j.many, &j.one, false),
            Edge::Inverse(j) => (j, &j.one, &j.many, !j.one_one),
        };
        Ok(Traversal {
            step: &joiner.step,
            many,
            custom_condition: joiner.custom_condition,
            origin,
            target,
        })
    }
}
