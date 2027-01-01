//! Prepare the model and its option-owned metadata before resolution.
use super::{attr, children, members, packages, source_bag};
use crate::{Dialect, Error};
use genro_bag::{Bag, BagNode, Value};
use std::borrow::Cow;
mod options;

pub(crate) fn prepare(source: &Bag, dialect: Dialect) -> Result<Cow<'_, Bag>, Error> {
    let mut result = Cow::Borrowed(source);
    resolve_types(&mut result)?;
    options::expand(&mut result, dialect)?;
    infer_foreign_keys(&mut result)?;
    Ok(result)
}

fn add(
    table: &BagNode,
    key: &str,
    name: &str,
    dtype: &str,
    label: &str,
    formula: Option<Value>,
    custom: Option<&Value>,
) -> Result<BagNode, Error> {
    let tag = if formula.is_some() {
        "formulaColumn"
    } else {
        "column"
    };
    let existing = ["columns", "virtual_columns", "composites"]
        .into_iter()
        .flat_map(|group| members(table, group))
        .find(|n| n.label == name);
    let mut node = BagNode::new(name, Value::default());
    node.node_tag = Some(tag.into());
    node.attrs.insert("name".into(), name.into());
    node.attrs
        .insert("name_long".into(), format!("!![en]{label}").into());
    if let Some(sql) = formula {
        node.attrs.insert("sql_formula".into(), sql);
    }
    if let Some(Value::Object(attrs)) = custom {
        for (k, v) in attrs {
            if k != "type" {
                node.attrs.insert(k.clone(), v.clone());
            }
        }
    }
    let conflict = |field: &str| {
        Error::InvalidModel(format!("{key}.{name}: conflicts with sysFields {field}"))
    };
    if let Some(old) = existing {
        if old.node_tag != node.node_tag {
            return Err(conflict("element kind"));
        }
        node.value = old.value.clone();
        node.attrs.extend(old.attrs.clone());
    }
    let mut required = vec![("dtype", Value::from(dtype))];
    if name == "id" {
        required.push(("size", "22".into()));
    }
    if name == "__syscode" {
        required.extend([
            ("size", ":20".into()),
            ("indexed", true.into()),
            ("unique", true.into()),
        ]);
    }
    for (field, v) in required {
        if existing
            .and_then(|n| n.attrs.get(field))
            .is_some_and(|prev| !prev.is_null() && prev != &v)
        {
            return Err(conflict(field));
        }
        node.attrs.insert(field.into(), v);
    }
    Ok(node)
}

// Search options append columns after declarations, whereas system fields
// precede declarations. Keep generated vector triplets together on re-expansion.
fn append_generated(table: &mut BagNode, group: &str, nodes: Vec<BagNode>) {
    if nodes.is_empty() {
        return;
    }
    let mut ordered: Vec<_> = members(table, group)
        .iter()
        .filter(|old| !nodes.iter().any(|new| new.label == old.label))
        .cloned()
        .collect();
    ordered.extend(nodes);
    prepend(table, group, ordered);
}

fn prepend(table: &mut BagNode, group: &str, nodes: Vec<BagNode>) {
    let mut ordered = source_bag();
    for node in nodes {
        ordered.append_node(node);
    }
    for old in members(table, group) {
        if ordered.get_node(&old.label).is_none() {
            ordered.append_node(old.clone());
        }
    }
    let mut section = BagNode::new(group, ordered);
    section.node_tag = Some(group.into());
    table
        .value
        .as_bag_mut()
        .expect("table with options")
        .append_node(section);
}

fn system_columns(
    table: &mut BagNode,
    spec: &BagNode,
    key: &str,
    dialect: Dialect,
    columns: &mut Vec<BagNode>,
    virtuals: &mut Vec<BagNode>,
) -> Result<(), Error> {
    let group = options::group(table).to_owned();
    let label = attr(spec, "group_name").unwrap_or("System");
    if !label.is_empty() && !attr(spec, "group").unwrap_or("zzz").is_empty() {
        table
            .attrs
            .entry(format!("group_{group}"))
            .or_insert_with(|| label.into());
    }
    for (setting, name, dtype, label) in [
        ("id", "id", "A", "Id"),
        ("ins", "__ins_ts", "DHZ", "Insert date"),
        ("ldel", "__del_ts", "DHZ", "Logical delete date"),
        ("upd", "__mod_ts", "DHZ", "Update date"),
        ("user_ins", "__ins_user", "T", "User Insert"),
        ("user_upd", "__mod_user", "T", "User Modify"),
        ("draft", "__is_draft", "B", "Is Draft"),
        ("syscode", "__syscode", "A", "Internal code"),
    ] {
        let option = spec.attrs.get(setting);
        if option.map_or(matches!(setting, "draft" | "syscode"), |v| {
            v == &false.into()
        }) {
            continue;
        }
        let mut col = add(table, key, name, dtype, label, None, option)?;
        use serde_json::json;
        options::defaults(&mut col, json!({"group":group}));
        let attrs = match setting {
            "id" => json!({"readOnly":true}),
            "ins" => json!({"indexed":true,"onInserting":"setTSNow"}),
            "upd" => json!({"indexed":true,"onInserting":"setTSNow","onUpdating":"setTSNow"}),
            "user_ins" => json!({"onInserting":"setCurrentUser"}),
            "user_upd" => json!({"onInserting":"setCurrentUser","onUpdating":"setCurrentUser"}),
            "ldel" | "draft" => json!({"indexed":true}),
            _ => json!({}),
        };
        options::defaults(&mut col, attrs);
        columns.push(col);
        if let Some(field) = match setting {
            "id" => Some("pkey"),
            "ldel" => Some("logicalDeletionField"),
            "upd" => Some("lastTS"),
            "draft" => Some("draftField"),
            _ => None,
        } {
            table
                .attrs
                .entry(field.into())
                .or_insert_with(|| name.into());
        }
    }

    if let Some(pk) = attr(table, "pkey") {
        virtuals.push(add(
            table,
            key,
            "__record_pointer",
            "A",
            "Record pointer",
            Some(format!(" '{key}.' || ${pk} ").into()),
            None,
        )?);
    }
    for (name, label, sql) in [
        ("__protecting_reasons", "Protecting reasons", None),
        (
            "__is_protected_row",
            "Row Protected",
            Some("$__protecting_reasons!=''"),
        ),
        ("__invalid_reasons", "Invalid reasons", None),
        (
            "__is_invalid_row",
            "Invalid row",
            Some("$__invalid_reasons!=''"),
        ),
    ] {
        let mut node = add(
            table,
            key,
            name,
            "A",
            label,
            Some(sql.map_or_else(|| true.into(), Value::from)),
            None,
        )?;
        if sql.is_none() {
            let protecting = name == "__protecting_reasons";
            let prefix = if protecting {
                "__protected_by_"
            } else {
                "__invalid_by_"
            };
            let mut reasons = Vec::new();
            if let Some(field) = attr(table, "protectionColumn").filter(|_| protecting) {
                reasons.push(format!(
                    "CASE WHEN ${field} IS NOT NULL THEN '{}' ELSE NULL END",
                    field.replace('\'', "''")
                ));
            }
            for col in members(table, "virtual_columns") {
                if let Some(reason) = col.label.strip_prefix(prefix) {
                    reasons.push(format!(
                        "CASE WHEN ${} IS TRUE THEN '{}' ELSE NULL END",
                        col.label,
                        reason.replace('\'', "''")
                    ));
                }
            }
            let expression = if reasons.is_empty() {
                "NULL".into()
            } else if dialect == Dialect::Postgres {
                format!(
                    "array_to_string(ARRAY[{}]::text[], ',')",
                    reasons.join(", ")
                )
            } else {
                format!(
                    "substr({}, 2)",
                    reasons
                        .iter()
                        .map(|r| format!("COALESCE(',' || ({r}), '')"))
                        .collect::<Vec<_>>()
                        .join(" || ")
                )
            };
            node.attrs.insert("sql_formula".into(), expression.into());
        }
        virtuals.push(node);
    }

    for v in virtuals {
        v.attrs
            .entry("group".into())
            .or_insert_with(|| group.clone().into());
    }
    Ok(())
}
// Type declarations contribute defaults before sysFields and FK inference.
fn resolve_types(source: &mut Cow<'_, Bag>) -> Result<(), Error> {
    let mut updates = Vec::new();
    for pkg in packages(source) {
        for table in members(pkg, "tables") {
            for group in ["columns", "virtual_columns", "composites"] {
                for col in members(table, group) {
                    let Some(name) = attr(col, "dtype").filter(|s| !super::builtin_dtype(s)) else {
                        continue;
                    };
                    if name
                        .trim()
                        .rsplit('.')
                        .next()
                        .is_some_and(|s| s.trim_matches('"').eq_ignore_ascii_case("citext"))
                    {
                        return Err(Error::InvalidModel(format!(
                            "{}.{}.{}: citext is forbidden in primary keys and relation keys, including virtual relations. Use T for descriptive text",
                            pkg.label, table.label, col.label
                        )));
                    }
                    let ty = members(pkg, "options")
                        .iter()
                        .find(|ty| {
                            ty.node_tag.as_deref() == Some("type") && attr(ty, "name") == Some(name)
                        })
                        .ok_or_else(|| {
                            Error::InvalidModel(format!(
                                "{}.{}.{}: unknown dtype '{name}'",
                                pkg.label, table.label, col.label
                            ))
                        })?;
                    let path = format!(
                        "db.packages.{}.tables.{}.{group}.{}",
                        pkg.label, table.label, col.label
                    );
                    updates.push((path, ty.attrs.clone()));
                }
            }
        }
    }
    for (path, attrs) in updates {
        let col = source
            .to_mut()
            .get_node_mut(&path)
            .ok_or_else(|| Error::InvalidModel(path.clone()))?;
        for (k, v) in attrs {
            if k == "dtype" || k != "name" && !col.attrs.contains_key(&k) {
                col.attrs.insert(k, v);
            }
        }
    }
    Ok(())
}

fn infer_foreign_keys(source: &mut Cow<'_, Bag>) -> Result<(), Error> {
    let mut edges = Vec::new();
    let path = |p: &BagNode, t: &BagNode, c: &BagNode| {
        format!(
            "db.packages.{}.tables.{}.columns.{}",
            p.label, t.label, c.label
        )
    };
    for pkg in packages(source) {
        for table in members(pkg, "tables") {
            for col in members(table, "columns") {
                if attr(col, "dtype").is_some() {
                    continue;
                }
                for rel in children(col)
                    .iter()
                    .filter(|n| n.node_tag.as_deref() == Some("relation"))
                {
                    let Some(target) = attr(rel, "related_column") else {
                        continue;
                    };
                    // Validation reports unresolved references. Only physical scalar keys infer types.
                    if let Ok((p, t, c)) = super::resolve_target(packages(source), pkg, target) {
                        if c.node_tag.as_deref() == Some("column") {
                            edges.push((path(pkg, table, col), path(p, t, c)));
                        }
                    }
                }
            }
        }
    }
    for _ in 0..=edges.len() {
        let mut changed = false;
        for (local, remote) in &edges {
            if source
                .get_node(local)
                .and_then(|n| attr(n, "dtype"))
                .is_some()
            {
                continue;
            }
            let Some(target) = source.get_node(remote) else {
                continue;
            };
            let size = target.attrs.get("size").cloned();
            let Some(dtype) = attr(target, "dtype")
                .or_else(|| attr(target, "size").filter(|s| !s.is_empty()).map(|_| "A"))
            else {
                continue;
            };
            let dtype = match dtype {
                "serial" => "L",
                "serial4" => "I",
                other => other,
            }
            .to_owned();
            let owner = source
                .to_mut()
                .get_node_mut(local)
                .ok_or_else(|| Error::InvalidModel(local.clone()))?;
            owner.attrs.insert("dtype".into(), dtype.into());
            if let Some(size) = size {
                owner.attrs.entry("size".into()).or_insert(size);
            }
            changed = true;
        }
        if !changed {
            break;
        }
    }
    Ok(())
}
