//! Validate static model Bags before resolving references or executing providers.
use super::{
    allowed_field, attr, attributes, composition::definition, json_data, members,
    validate_arguments, validation, GRAMMAR,
};
use genro_bag::{Bag, BagNode, Value};
use serde_json::Value as Json;
use std::collections::BTreeSet;

/// Validate the shape of an authored or imported recipe without expanding
/// options or resolving references. Forward references may cross packages.
pub fn validate_source(source: &Bag) -> Result<(), String> {
    if source.len() != 1 || source.get_node("db").and_then(|n| n.node_tag.as_deref()) != Some("db")
    {
        return Err("expected one db root per model contribution".into());
    }
    visit(source, "", "", "", &[])
}

fn visit(
    bag: &Bag,
    parent: &str,
    owner: &str,
    path: &str,
    types: &[BagNode],
) -> Result<(), String> {
    for n in bag.nodes() {
        let here = if path.is_empty() {
            n.label.clone()
        } else {
            format!("{path}.{}", n.label)
        };
        let tag = n
            .node_tag
            .as_deref()
            .ok_or_else(|| format!("{here}: untagged declaration"))?;
        check(n, tag, parent, owner, path, types).map_err(|e| format!("{here}: {e}"))?;
        if let Some(b) = n.value.as_bag() {
            let types = if tag == "package" {
                members(n, "options")
            } else {
                types
            };
            visit(b, tag, parent, &here, types)?;
        } else if !n.value.is_null() {
            return Err(format!("{here}: expected a collection or null"));
        }
    }
    Ok(())
}

// The Python runtime adds these after checking the declaration. They belong
// only to the indicated node types. Never relax the grammar for other keys.
fn generated(tag: &str, k: &str, v: &Value) -> bool {
    match (tag, k) {
        ("db", "_asql_live_conditions")
        | (
            "table",
            "hierarchical_linked_to" | "atc_attachmenttable" | "fts_catalog" | "group_zzz",
        )
        | (
            "column",
            "fts_language"
            | "fts_source"
            | "fts_parent"
            | "one_group"
            | "many_group"
            | "hierarchical_field_of",
        ) => v.as_str().is_some(),
        ("table", "atc_link") => matches!(json_data(v), Some(Json::Bool(_))),
        ("table", "fts_local" | "fts_links" | "embedding_fields") => matches!(v, Value::Object(_)),
        ("table", "fts_fields" | "fts_targets") => matches!(v, Value::List(_)),
        _ => false,
    }
}

fn metadata(n: &BagNode, tag: &str) -> Result<BTreeSet<String>, String> {
    let mut inherited = BTreeSet::new();
    let Some(value) = n.attrs.get("_meta") else {
        return Ok(inherited);
    };
    let Value::Object(meta) = value else {
        return Err("expected metadata mapping".into());
    };
    if meta.contains_key("option_resets") {
        return Err("unsupported option reset metadata".into());
    }
    if let Some(saved) = meta.get("disabled_fields") {
        let Value::Object(settings) = saved else {
            return Err("invalid disabled_fields".into());
        };
        for (field, v) in settings {
            if tag != "sysFields"
                || !allowed_field(tag, field)
                || !matches!(v, Value::Object(_))
                || n.attrs.get(field) != Some(&false.into())
            {
                return Err(format!("invalid disabled field {field}"));
            }
            validation::system_field(
                field,
                &json_data(v).ok_or("invalid disabled field settings")?,
            )?;
        }
    }
    if let Some(keys) = meta.get("inherited_attributes") {
        let Value::List(items) = keys else {
            return Err("invalid inherited_attributes".into());
        };
        for item in items {
            let k = item.as_str().ok_or("invalid inherited attribute")?;
            if definition(tag).is_none() || !n.attrs.contains_key(k) {
                return Err(format!("invalid inherited attribute {k}"));
            }
            // Only attributes that could have belonged to an earlier virtual
            // column may survive. A metadata entry is not a grammar exemption.
            if !allowed_field(tag, k) {
                let v = json_data(&n.attrs[k]).ok_or("invalid inherited value")?;
                let valid = [
                    "aliasColumn",
                    "formulaColumn",
                    "subQueryColumn",
                    "computedColumn",
                    "bagItemColumn",
                ]
                .iter()
                .any(|old| {
                    if super::composition::family(old, k) {
                        return if k.starts_with("var_") {
                            !v.is_array() && !v.is_object()
                        } else {
                            v.is_string() || v.is_object()
                        };
                    }
                    !definition(old).unwrap().contains(&k)
                        && GRAMMAR["elements"][*old]["attributes"]["parameters"]
                            .as_array()
                            .is_some_and(|params| {
                                params.iter().any(|p| {
                                    p["role"] == "attribute"
                                        && p["name"] == k
                                        && super::accepts(&p["annotation"], &v)
                                })
                            })
                });
                if !valid {
                    return Err(format!("invalid inherited attribute {k}"));
                }
                inherited.insert(k.to_owned());
            }
        }
    }
    Ok(inherited)
}

fn check(
    n: &BagNode,
    tag: &str,
    parent: &str,
    owner: &str,
    path: &str,
    types: &[BagNode],
) -> Result<(), String> {
    let spec = &GRAMMAR["elements"][tag];
    if spec["attributes"]["parameters"].as_array().is_none()
        || (tag != "db"
            && !spec["parent_tags"]
                .as_str()
                .is_some_and(|p| p.split(',').any(|s| s.trim() == parent)))
        || (tag == "db" && !parent.is_empty())
    {
        return Err(format!("unexpected {tag} under {parent}"));
    }
    if parent == "options" && validation::option_level(tag) != Some(owner) {
        return Err(format!("{tag}: option is not available at this level"));
    }
    let inherited = metadata(n, tag)?;
    let mut fields = Vec::with_capacity(n.attrs.len());
    for (k, v) in &n.attrs {
        if k == "_meta" || inherited.contains(k) || generated(tag, k, v) {
            continue;
        }
        // A document without a parent carries an explicit null in Python.
        if tag == "column"
            && k == "fts_parent"
            && v.is_null()
            && attr(n, "fts_source").is_some()
            && attr(n, "fts_language").is_some()
        {
            continue;
        }
        // A prepared Python Bag replaces the package type name with its
        // physical dtype and copies its size. Only a matching local type can
        // supply this extra attribute. The declaration grammar stays strict.
        if tag == "bagItemColumn"
            && k == "size"
            && v.as_str().is_some_and(|s| !s.trim().is_empty())
            && attr(n, "dtype").is_some_and(super::builtin_dtype)
            && types.iter().any(|ty| {
                ty.node_tag.as_deref() == Some("type")
                    && attr(ty, "dtype") == attr(n, "dtype")
                    && ty.attrs.get("size") == Some(v)
            })
        {
            continue;
        }
        // Python expansion can leave an unset flag as an explicit null in
        // generated catalogs. Ordinary column declarations retain their types.
        if v.is_null()
            && matches!(
                (tag, k.as_str(), path),
                (
                    "column",
                    "indexed",
                    "db.packages._asql_.tables._asql_cached_fetch.columns"
                ) | (
                    "column",
                    "notnull",
                    "db.packages._asql_.tables.counter_block.columns"
                )
            )
        {
            continue;
        }
        if tag == "formulaColumn"
            && k == "sql_formula"
            && v.is_null()
            && (n.attrs.contains_key("select") || n.attrs.contains_key("exists"))
        {
            continue;
        }
        if tag == "column" && n.label == "atc_type" && k == "values" && v.as_str().is_some() {
            continue;
        }
        if (tag == "column" && k == "default")
            || (tag == "connection" && allowed_field(tag, k) && matches!(v, Value::Resolver(_)))
        {
            continue;
        }
        let value = json_data(v).ok_or_else(|| format!("invalid {tag}.{k} value"))?;
        if matches!(k.as_str(), "name" | "namespace")
            && tag != "connection"
            && !value.is_null()
            && value
                .as_str()
                .is_none_or(|s| s.trim().is_empty() || s.contains(['.', '@', '$', '/', '\\']))
        {
            return Err(format!("invalid {tag}.{k}"));
        }
        fields.push((k.as_str(), value));
    }
    let mut args = attributes(tag, spec, &fields).map_err(|e| {
        if tag == "connection" {
            "invalid connection attributes".to_owned()
        } else {
            e
        }
    })?;
    validate_arguments(tag, parent, &mut args)?;
    let name = attr(n, "name").unwrap_or("");
    let expected = match tag {
        "connection"
            if !name.is_empty()
                && name != "main"
                && (n.attrs.contains_key("dsn") || n.attrs.contains_key("database")) =>
        {
            format!("connection_{name}")
        }
        "connection" => "connection".into(),
        "virtualRelation" | "recursiveRelation" | "colgroup" | "type" | "embeddingProfile" => {
            format!("{tag}_{name}")
        }
        "numbering" | "fullText" | "embedding" => {
            format!("{tag}_{}", attr(n, "field").unwrap_or(""))
        }
        "relation" => n.label.clone(),
        _ => spec["node_label"].as_str().unwrap_or(name).to_owned(),
    };
    if expected != n.label || n.label.is_empty() || n.label.contains('.') {
        return Err(format!("invalid {tag} label, expected {expected}"));
    }
    if tag == "table" {
        let mut labels = BTreeSet::new();
        for section in ["columns", "virtual_columns", "composites"] {
            for col in members(n, section) {
                if !labels.insert(&col.label) {
                    return Err(format!("{}: conflicting element kinds", col.label));
                }
            }
        }
    }
    if tag == "connection"
        && n.attrs.get("dsn").is_some_and(|v| !v.is_null())
        && ["database", "host", "port", "user", "password"]
            .iter()
            .any(|k| n.attrs.contains_key(*k))
    {
        return Err("dsn and individual connection fields cannot be combined".into());
    }
    if tag == "db" {
        if let Some(b) = n.value.as_bag() {
            validation::driver_options(b, attr(n, "implementation").unwrap_or("sqlite"))?;
        }
    }
    Ok(())
}
