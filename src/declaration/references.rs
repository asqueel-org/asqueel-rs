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
        if let Some(mode) = attr(col, "encrypted") {
            let at = format!("{path}.columns.{}", col.label);
            if !matches!(mode, "R" | "Q" | "X") {
                errors.push(format!("{at}: encrypted must be R, Q or X"));
            }
            if !matches!(super::column_dtype(col), "A" | "C" | "T" | "X") {
                errors.push(format!(
                    "{at}: encrypted columns require text or Bag storage"
                ));
            }
            if primary.contains(&col.label) {
                errors.push(format!("{at}: encrypted primary keys are unsupported"));
            }
            if table
                .attrs
                .contains_key(&format!("partition_{}", col.label))
            {
                errors.push(format!("{at}: encrypted partition columns are unsupported"));
            }
            if col.attrs.iter().any(|(key, value)| {
                !value.is_null()
                    && (key == "sql_value"
                        || key.starts_with("sql_")
                            && (key.ends_with("_default") || key.ends_with("_generatedExpression")))
            }) {
                errors.push(format!(
                    "{at}: encrypted columns cannot have database-generated values"
                ));
            }
        }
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
    validated_recipe(source).map(|_| ())
}

pub(super) fn validated_recipe(source: &Bag) -> Result<std::borrow::Cow<'_, Bag>, String> {
    super::validate_source(source)?;
    // Generated primary keys also participate in forward reference validation.
    let (dialect, schema) = crate::source_dialect(source).map_err(|e| e.to_string())?;
    let prepared = super::prepare(source, dialect).map_err(|e| e.to_string())?;
    let source = prepared.as_ref();
    validate_prepared(source)?;
    let packages = super::packages(source);
    // A recursive path needs both directions of all the relations.
    for pkg in packages {
        for table in members(pkg, "tables") {
            let recursive = |n: &BagNode| n.node_tag.as_deref() == Some("recursiveRelation");
            if children(table).iter().any(recursive) {
                crate::Table::from_prepared(
                    source,
                    &format!("{}.{}", pkg.label, table.label),
                    dialect,
                    schema,
                )
                .and_then(|model| model.check_recursive_relations())
                .map_err(|e| e.to_string())?;
            }
        }
    }
    Ok(prepared)
}

/// Compare the underlying fields, even when two composites have different names.
fn relation_fields(node: &BagNode) -> Vec<String> {
    if node.node_tag.as_deref() == Some("compositeColumn") {
        declared_members(node, "columns")
    } else {
        vec![node.label.clone()]
    }
}

pub(super) fn inferred_deferral(rel: &BagNode) -> bool {
    // SET NULL implies deferred unless the declaration explicitly overrides it.
    let derived = attr(rel, "onDelete")
        .is_some_and(|v| v.to_ascii_lowercase().starts_with("setnull"))
        || attr(rel, "onDelete_sql").is_some_and(|v| {
            matches!(
                v.to_ascii_lowercase().as_str(),
                "sn" | "setnull" | "set null"
            )
        });
    !rel.attrs.contains_key("deferred") && derived
}

fn check_actions(owner: &BagNode, rel: &BagNode, path: &str, errors: &mut Vec<String>) {
    let flag = |name: &str| rel.attrs.get(name) == Some(&true.into());
    let physical = matches!(
        owner.node_tag.as_deref(),
        Some("column" | "compositeColumn")
    );
    let filtered = attr(rel, "cnd").is_some_and(|s| !s.is_empty());
    let fk = if rel.attrs.contains_key("foreign_key") {
        flag("foreign_key")
    } else {
        physical && !filtered
    };
    if fk && (!physical || filtered) {
        errors.push(format!(
            "{path}: foreign_key is not allowed on virtual or conditional relations"
        ));
    }
    for action in ["onDelete", "onUpdate"] {
        if let Some(v) = attr(rel, action) {
            if !matches!(
                v.split(':')
                    .next()
                    .unwrap_or_default()
                    .to_ascii_lowercase()
                    .as_str(),
                "raise" | "cascade" | "setnull" | "ignore"
            ) {
                errors.push(format!("{path}: invalid {action} '{v}'"));
            }
        }
        if let Some(v) = attr(rel, &format!("{action}_sql")) {
            if !matches!(
                v.to_ascii_lowercase().as_str(),
                "c" | "cascade"
                    | "r"
                    | "restrict"
                    | "n"
                    | "no action"
                    | "sn"
                    | "setnull"
                    | "set null"
                    | "sd"
                    | "setdefault"
                    | "set default"
            ) {
                errors.push(format!("{path}: invalid {action}_sql '{v}'"));
            }
        }
    }
    if !fk {
        let options: Vec<_> = [
            "onDelete_sql",
            "onUpdate_sql",
            "deferrable",
            "initially_deferred",
        ]
        .into_iter()
        .filter(|k| flag(k) || attr(rel, k).is_some_and(|v| !v.is_empty()))
        .collect();
        if !options.is_empty() {
            errors.push(format!(
                "{path}: foreign_key=False cannot declare physical option(s): {}",
                options.join(", ")
            ));
        }
    }
    let deferred = flag("deferred") || inferred_deferral(rel);
    if flag("initially_deferred") && !(flag("deferrable") || deferred) {
        errors.push(format!(
            "{path}: initially_deferred requires deferrable=True or deferred=True"
        ));
    }
}

/// Validate the completed model once, including declarations imported via TYTX.
pub(crate) fn validate_prepared(source: &Bag) -> Result<(), String> {
    use std::collections::btree_map::Entry;
    let db = source.get_node("db").ok_or("missing db root")?;
    let db_name = attr(db, "name").unwrap_or("db");
    let packages = members(db, "packages");
    let mut errors = Vec::new();
    let mut names = BTreeMap::new();
    for pkg in packages {
        for table in members(pkg, "tables") {
            let base = format!("{db_name}.packages.{}.tables.{}", pkg.label, table.label);
            table_keys(table, &base, &mut errors);
            let mut locals = BTreeMap::new();
            for section in ["columns", "virtual_columns", "composites"] {
                for col in members(table, section) {
                    for rel in children(col)
                        .iter()
                        .filter(|n| n.node_tag.as_deref() == Some("relation"))
                    {
                        let path = format!("{base}.{section}.{}.{}", col.label, rel.label);
                        check_actions(col, rel, &path, &mut errors);
                        let fields = relation_fields(col);
                        let count = fields.len();
                        match locals.entry(fields){
                            Entry::Vacant(e)=>{e.insert(path.clone());},
                            Entry::Occupied(e)=>errors.push(format!("{path}: at most one relation may use local columns {}; already declared at {}",e.key().join(", "),e.get())),
                        }
                        let (rp, remote, target) = match resolve_target(
                            packages,
                            pkg,
                            attr(rel, "related_column").unwrap_or(""),
                        ) {
                            Ok(resolved) => resolved,
                            Err(reason) => {
                                errors.push(format!("{path}: {reason}"));
                                continue;
                            }
                        };
                        let n = relation_fields(target).len();
                        if count != n {
                            errors.push(format!("{path}: composite relation column counts differ: {count} local vs {n} target"));
                        }
                        if let Some(name) = attr(rel, "relation_name").filter(|s| !s.is_empty()) {
                            let dest = format!("{}.{}", rp.label, remote.label);
                            match names.entry((dest.clone(),name)){
                                Entry::Vacant(e)=>{e.insert(path);},
                                Entry::Occupied(e)=>errors.push(format!("{path}: relation_name '{name}' on '{dest}' is already used by {}",e.get())),
                            }
                        }
                    }
                }
            }
        }
    }
    if errors.is_empty() {
        Ok(())
    } else {
        Err(format!("invalid SQL model:\n  {}", errors.join("\n  ")))
    }
}
