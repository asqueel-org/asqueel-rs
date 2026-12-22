use super::{attr, children, declared_members, json_data, members};
use genro_bag::{Bag, BagNode};

use serde_json::Value as Json;
use std::collections::{BTreeMap, BTreeSet};

fn check_members(
    table: &BagNode,
    path: &str,
    family: &str,
    names: &[String],
    errors: &mut Vec<String>,
) {
    let mut seen = BTreeSet::new();
    let mut repeated = BTreeSet::new();
    for name in names {
        if !seen.insert(name) {
            repeated.insert(name.as_str());
        }
    }
    if !repeated.is_empty() && family != "constraint" {
        errors.push(format!(
            "{path}: {family} repeats member(s): {}",
            repeated.into_iter().collect::<Vec<_>>().join(", ")
        ));
    }
    let kind = match family {
        "composite" => "composite member",
        "UNIQUE constraint" | "constraint" => "constraint column",
        "pkey" => "pkey column",
        _ => "index column",
    };
    for name in names {
        if !has_column(table, name) {
            errors.push(format!(
                "{path}: {kind} '{name}' is not a physical column of the table"
            ));
        }
    }
}

fn table_keys(table: &BagNode, path: &str, errors: &mut Vec<String>) {
    let composites = members(table, "composites");
    let primary = composites
        .iter()
        .find(|c| Some(c.label.as_str()) == attr(table, "pkey"))
        .map(|c| declared_members(c, "columns"))
        .unwrap_or_else(|| declared_members(table, "pkey"));
    check_members(table, path, "pkey", &primary, errors);
    for node in composites {
        check_members(
            table,
            &format!("{path}.composites.{}", node.label),
            "composite",
            &declared_members(node, "columns"),
            errors,
        );
    }
    for node in members(table, "constraints") {
        let p = format!("{path}.constraints.{}", node.label);
        let names = declared_members(node, "columns");
        let kind = attr(node, "constraint_type");
        if kind == Some("CHECK") && attr(node, "check_clause").is_none_or(str::is_empty) {
            errors.push(format!(
                "{p}: constraint '{}': CHECK requires a check_clause",
                node.label
            ));
        }
        if kind == Some("UNIQUE") && names.is_empty() {
            errors.push(format!(
                "{p}: constraint '{}': UNIQUE requires columns",
                node.label
            ));
        }
        check_members(
            table,
            &p,
            if kind == Some("UNIQUE") {
                "UNIQUE constraint"
            } else {
                "constraint"
            },
            &names,
            errors,
        );
    }
    for col in members(table, "columns") {
        if let Some(Json::Object(attrs)) = col.attrs.get("indexed").and_then(json_data) {
            let mut unknown: Vec<_> = attrs
                .keys()
                .map(String::as_str)
                .filter(|k| {
                    !matches!(*k, "unique" | "method" | "where" | "tablespace" | "sorting")
                        && !k.starts_with("with_")
                })
                .collect();
            unknown.sort_unstable();
            if !unknown.is_empty() {
                errors.push(format!(
                    "{path}.columns.{0}: column '{0}': unknown indexed option(s) {1}",
                    col.label,
                    unknown.join(", ")
                ));
            }
        }
    }
    for node in members(table, "indexes") {
        let p = format!("{path}.indexes.{}", node.label);
        let names = declared_members(node, "columns");
        if names.is_empty() {
            errors.push(format!("{p}: index requires 'columns'"));
        }
        match node.attrs.get("columns").and_then(json_data) {
            Some(Json::Object(map)) => {
                for (name, order) in map {
                    if !order.is_null() && order != "DESC" {
                        errors.push(format!(
                            "{p}: index order for '{name}' must be None or 'DESC'"
                        ));
                    }
                }
            }
            Some(Json::String(_)) => (),
            _ => errors.push(format!(
                "{p}: index columns must be a comma-joined string or a dict"
            )),
        }
        check_members(table, &p, "index", &names, errors);
    }
    // A UNIQUE constraint and a unique composite occupy the same namespace.
    // Index column order matters, but reversing the sort direction alone
    // does not change the structural key in the Python validator.
    let mut first = BTreeMap::new();
    for group in ["constraints", "composites", "indexes"] {
        for node in members(table, group) {
            let kind = match group {
                "constraints" if attr(node, "constraint_type") == Some("UNIQUE") => "UNIQUE",
                "composites"
                    if node
                        .attrs
                        .get("unique")
                        .and_then(json_data)
                        .as_ref()
                        .is_some_and(crate::policies::truthy) =>
                {
                    "UNIQUE"
                }
                "indexes" => "index",
                _ => continue,
            };
            let names = declared_members(node, "columns");
            if names.is_empty() {
                continue;
            }
            let p = format!("{path}.{group}.{}", node.label);
            let origin = first
                .entry((kind, names.clone()))
                .or_insert_with(|| p.clone());
            if origin != &p {
                errors.push(format!("{p}: duplicate {kind} structural key for columns {}; already declared at {origin}",names.join(", ")));
            }
        }
    }
}

pub(crate) fn validate_keys(source: &Bag) -> Result<(), String> {
    let db = source.get_node("db").ok_or("missing db root")?;
    let db_name = attr(db, "name").unwrap_or("db");
    let mut errors = vec![];
    for pkg in members(db, "packages") {
        for table in members(pkg, "tables") {
            table_keys(
                table,
                &format!("{db_name}.packages.{}.tables.{}", pkg.label, table.label),
                &mut errors,
            );
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("\n"))
    }
}

fn has_column(table: &BagNode, name: &str) -> bool {
    members(table, "columns").iter().any(|n| n.label == name)
}

pub(crate) fn resolve_target<'a>(
    packages: &'a [BagNode],
    owner: &BagNode,
    target: &str,
) -> Result<(&'a BagNode, &'a BagNode, &'a BagNode), String> {
    let parts: Vec<_> = target.split('.').map(str::trim).collect();
    let (pkg, table, column) = match parts.as_slice() {
        [pkg, table, column] => (*pkg, *table, Some(*column)),
        [pkg, table] if packages.iter().any(|p| p.label == *pkg) => (*pkg, *table, None),
        [table, column] => (owner.label.as_str(), *table, Some(*column)),
        _ => return Err(format!("invalid relation target '{target}'")),
    };
    let (remote_pkg, remote) = packages
        .iter()
        .find(|p| p.label == pkg)
        .and_then(|p| {
            members(p, "tables")
                .iter()
                .find(|t| t.label == table)
                .map(|t| (p, t))
        })
        .ok_or_else(|| format!("relation target table '{target}' does not exist"))?;
    let key = column
        .or_else(|| attr(remote, "pkey"))
        .ok_or_else(|| format!("relation target '{target}' declares no pkey"))?;
    let column = members(remote, "columns").iter().chain(members(remote,"composites")).find(|n| n.label == key)
        .ok_or_else(|| format!("relation target column '{target}': '{key}' is not a physical column of the target table"))?;
    Ok((remote_pkg, remote, column))
}

/// Check keys, constraints, physical relation targets and index members in a completed declaration.
/// Forward references are valid. Checking leaves the authored SqlSourceBag intact.
pub fn validate_references(source: &Bag) -> Result<(), String> {
    // Generated primary keys also participate in forward reference validation.
    let (dialect, _) = crate::source_dialect(source).map_err(|e| e.to_string())?;
    let prepared = super::prepare(source, dialect).map_err(|e| e.to_string())?;
    let source = prepared.as_ref();
    let db = source.get_node("db").ok_or("missing db root")?;
    let db_name = attr(db, "name").unwrap_or("db");
    let packages = members(db, "packages");
    let mut errors = Vec::new();
    for pkg in packages {
        for table in members(pkg, "tables") {
            let path = format!("{db_name}.packages.{}.tables.{}", pkg.label, table.label);
            table_keys(table, &path, &mut errors);
            for column in ["columns", "virtual_columns", "composites"]
                .into_iter()
                .flat_map(|key| members(table, key))
            {
                for relation in children(column)
                    .iter()
                    .filter(|n| n.node_tag.as_deref() == Some("relation"))
                {
                    let target = attr(relation, "related_column").unwrap_or("");
                    if let Err(reason) = resolve_target(packages, pkg, target) {
                        errors.push(format!(
                            "{path}.columns.{}.{}: {reason}",
                            column.label, relation.label
                        ));
                    }
                }
            }
        }
    }
    if errors.is_empty() {
        validate_relation_names(source)
    } else {
        Err(errors.join("\n"))
    }
}

/// Python validates repeated local keys before reporting duplicate explicit inverse names.
/// Generated inverse names are checked later, when the model registers both directions.
pub(crate) fn validate_relation_names(source: &Bag) -> Result<(), String> {
    use std::collections::{btree_map::Entry, BTreeMap};

    let db = source.get_node("db").ok_or("missing db root")?;
    let db_name = attr(db, "name").unwrap_or("db");
    let packages = members(db, "packages");
    let mut errors = Vec::new();
    let mut name_errors = Vec::new();
    let mut names = BTreeMap::new();
    for pkg in packages {
        for table in members(pkg, "tables") {
            for column in ["columns", "virtual_columns", "composites"]
                .into_iter()
                .flat_map(|key| members(table, key))
            {
                let mut first_local = None;
                for relation in children(column)
                    .iter()
                    .filter(|n| n.node_tag.as_deref() == Some("relation"))
                {
                    let path = format!(
                        "{db_name}.packages.{}.tables.{}.columns.{}.{}",
                        pkg.label, table.label, column.label, relation.label
                    );
                    if let Some(previous) = &first_local {
                        errors.push(format!("{path}: at most one relation may use local columns {}; already declared at {previous}", column.label));
                    } else {
                        first_local = Some(path.clone());
                    }
                    let Some(name) = attr(relation, "relation_name").filter(|s| !s.is_empty())
                    else {
                        continue;
                    };
                    let Ok((remote_pkg, remote, _)) = resolve_target(
                        packages,
                        pkg,
                        attr(relation, "related_column").unwrap_or(""),
                    ) else {
                        continue;
                    };
                    let target = format!("{}.{}", remote_pkg.label, remote.label);
                    match names.entry((target.clone(), name)) {
                        Entry::Vacant(entry) => {
                            entry.insert(path);
                        }
                        Entry::Occupied(entry) => name_errors.push(format!(
                            "{path}: relation_name '{name}' on '{target}' is already used by {}",
                            entry.get()
                        )),
                    }
                }
            }
        }
    }
    errors.extend(name_errors);
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!("invalid SQL model:\n  {}", errors.join("\n  ")))
    }
}
