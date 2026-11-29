use super::{attr, children, column_names, members};
use genro_bag::{Bag, BagNode};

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
    let column = members(remote, "columns").iter().find(|n| n.label == key)
        .ok_or_else(|| format!("relation target column '{target}': '{key}' is not a physical column of the target table"))?;
    Ok((remote_pkg, remote, column))
}

/// Check physical relation targets and index members in a completed declaration.
/// Forward references are valid. Checking leaves the authored SqlSourceBag intact.
pub fn validate_references(source: &Bag) -> Result<(), String> {
    let db = source.get_node("db").ok_or("missing db root")?;
    let db_name = attr(db, "name").unwrap_or("db");
    let packages = members(db, "packages");
    let mut errors = Vec::new();
    for pkg in packages {
        for table in members(pkg, "tables") {
            let path = format!("{db_name}.packages.{}.tables.{}", pkg.label, table.label);
            for index in members(table, "indexes") {
                let mut names = column_names(attr(index, "columns").unwrap_or("")).peekable();
                if names.peek().is_none() {
                    errors.push(format!(
                        "{path}.indexes.{}: index requires 'columns'",
                        index.label
                    ));
                }
                for name in names {
                    if !has_column(table, name) {
                        errors.push(format!("{path}.indexes.{}: index column '{name}' is not a physical column of the table", index.label));
                    }
                }
            }
            for column in members(table, "columns") {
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
            for column in members(table, "columns") {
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
