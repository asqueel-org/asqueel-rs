//! Validation of JSON-native declaration arguments, before building the model.
use super::{Json, Map};
use std::collections::BTreeSet;

pub(crate) fn virtual_relation(attrs: &Map<String, Json>) -> Result<(), String> {
    let get = |key: &str| attrs.get(key).filter(|v| !v.is_null());
    let inherited = get("relation").is_some();
    if let Some(q) = get("query") {
        if get("table").is_some() {
            return Err("virtualRelation: specify table inside query, not alongside it".into());
        }
        let q = q.as_object().ok_or("Relation query requires a mapping")?;
        for (k, v) in q {
            if !matches!(
                k.as_str(),
                "columns" | "table" | "where" | "group_by" | "having"
            ) {
                return Err(format!("Unsupported relation query option: {k}"));
            }
            if v.as_str().is_none_or(|s| s.trim().is_empty()) {
                return Err(format!("Relation query requires nonempty {k}"));
            }
        }
        if !q.contains_key("columns") {
            return Err("Relation query requires columns".into());
        }
        if inherited && q.contains_key("table") {
            return Err("A relation query inherits its table from the relation".into());
        }
        if !(inherited || q.contains_key("table") && q.contains_key("where")) {
            return Err("A standalone relation query requires table and where".into());
        }
        if q.contains_key("having") && !q.contains_key("group_by") {
            return Err("Relation query having requires group_by".into());
        }
    }
    if let Some(n) = get("limit") {
        let n = n
            .as_u64()
            .filter(|n| *n > 0)
            .ok_or("virtualRelation: limit requires a positive integer")?;
        if n > 1 && get("one_one") == Some(&Json::Bool(true)) {
            return Err("virtualRelation: one_one is incompatible with limit > 1".into());
        }
    }
    if inherited && get("table").is_some() {
        return Err("virtualRelation: choose either relation or table".into());
    }
    if get("one_one").is_some_and(|v| !v.is_boolean()) {
        return Err("virtualRelation: one_one requires a boolean".into());
    }
    if get("order_by").is_some_and(|v| v.as_str().is_none_or(|s| s.trim().is_empty())) {
        return Err("virtualRelation: order_by requires a nonempty expression".into());
    }
    if get("table").is_some()
        && get("condition")
            .and_then(Json::as_str)
            .is_none_or(|s| s.trim().is_empty())
    {
        return Err("virtualRelation: table requires a nonempty condition".into());
    }
    Ok(())
}

pub(super) fn option_level(tag: &str) -> Option<&'static str> {
    match tag {
        "cachedFetch" | "fullTextCatalog" | "embeddingProfile" => Some("db"),
        "driver" => Some("connection"),
        "requires" | "type" => Some("package"),
        "sysFields" | "hierarchical" | "counter" | "relidx" | "df" | "fullUpd" | "sysrecords"
        | "release" | "retention" | "broadcast" | "archive" | "enabled_when" | "numbering"
        | "fullText" | "embedding" | "attachments" => Some("table"),
        _ => None,
    }
}

/// Configuration dictionaries override presentation settings, never physical
/// names, SQL expressions or system field types.
pub(super) fn system_field(field: &str, value: &Json) -> Result<(), String> {
    if !matches!(
        field,
        "id" | "ins" | "upd" | "user_ins" | "user_upd" | "ldel" | "draft" | "syscode"
    ) || value.is_boolean()
    {
        return Ok(());
    }
    if field == "syscode" {
        return Err("sysFields.syscode: expected bool".into());
    }
    let options = value
        .as_object()
        .ok_or_else(|| format!("sysFields.{field}: expected bool or dict"))?;
    let mut unknown: Vec<_> = options
        .keys()
        .filter(|k| {
            !(matches!(
                k.as_str(),
                "name_long" | "name_short" | "comment" | "group" | "indexed"
            ) || (field == "id" && *k == "type"))
        })
        .map(|k| format!("'{k}'"))
        .collect();
    if !unknown.is_empty() {
        unknown.sort();
        return Err(format!(
            "sysFields.{field}: unknown fields [{}]",
            unknown.join(", ")
        ));
    }
    if options.get("type").is_some_and(|v| v != "uuid") {
        return Err("sysFields.id.type must be uuid".into());
    }
    for (key, val) in options {
        if key == "indexed" {
            if !val.is_boolean() {
                return Err(format!("sysFields.{field}.{key}: expected bool"));
            }
        } else if !val.is_string() {
            return Err(format!("sysFields.{field}.{key}: expected str"));
        }
    }
    Ok(())
}

pub(super) fn option(tag: &str, parent: &str, attrs: &Map<String, Json>) -> Result<(), String> {
    if tag == "requires" {
        let valid = |v: &Json| {
            v.as_str()
                .is_some_and(|s| !s.is_empty() && !s.contains(['.', '@', '$', '/', '\\']))
        };
        if !matches!(attrs.get("packages"), Some(v) if valid(v) || v.as_array().is_some_and(|a| a.iter().all(valid)))
        {
            return Err("requires: expected package names".into());
        }
    }
    let required: &[&str] = match tag {
        "relidx" => &["relation"],
        "sysrecords" => &["records"],
        "release" => &["handlers"],
        "retention" => &["field", "days"],
        "enabled_when" => &["preference"],
        "df" if parent == "column" => &["source"],
        _ => &[],
    };
    if attrs.get("enabled") != Some(&Json::Bool(false)) {
        for k in required {
            if attrs
                .get(*k)
                .is_none_or(|v| v.is_null() || v == "" || v.as_array().is_some_and(Vec::is_empty))
            {
                return Err(format!("{tag}.{k}: required when enabled"));
            }
        }
    }
    if tag == "df"
        && attrs
            .get(if parent == "column" {
                "templates"
            } else {
                "source"
            })
            .is_some_and(|v| !v.is_null())
    {
        return Err("Invalid df scope".into());
    }
    for key in [
        "linked_to",
        "preference",
        "field",
        "parent",
        "relation",
        "source",
        "caption_field",
        "masterfield",
    ] {
        if attrs
            .get(key)
            .filter(|v| !v.is_null())
            .is_some_and(|v| v.as_str().is_none_or(|s| s.trim().is_empty()))
        {
            return Err(format!("{tag}.{key}: expected a nonempty string"));
        }
    }
    for key in ["scope", "columns"] {
        let Some(v) = attrs.get(key).filter(|v| !v.is_null()) else {
            continue;
        };
        let bad = || format!("Invalid {tag}.{key}");
        let mut seen = BTreeSet::new();
        let names = if let Some(s) = v.as_str() {
            s.split(',').collect::<Vec<_>>()
        } else {
            v.as_array()
                .ok_or_else(bad)?
                .iter()
                .map(|v| {
                    if tag == "hierarchical" && v.is_object() {
                        if v.as_object()
                            .unwrap()
                            .keys()
                            .any(|k| k != "name" && k != "unique")
                            || v.get("unique").is_some_and(|u| !u.is_boolean())
                        {
                            return Err(bad());
                        }
                        v["name"].as_str().ok_or_else(bad)
                    } else {
                        v.as_str().ok_or_else(bad)
                    }
                })
                .collect::<Result<Vec<_>, _>>()?
        };
        for s in names {
            if s.trim().is_empty() || !seen.insert(s.trim()) {
                return Err(bad());
            }
        }
    }
    for k in ["records", "handlers"] {
        if let Some(map) = attrs.get(k).and_then(Json::as_object) {
            for (key, value) in map {
                if key.trim().is_empty()
                    || (k == "handlers" && !key.chars().all(|c| c.is_ascii_digit()))
                    || (!(k == "records" && value.is_object())
                        && value.as_str().is_none_or(|s| s.trim().is_empty()))
                {
                    return Err(format!("Invalid {tag}.{k} entry"));
                }
            }
        }
    }
    Ok(())
}

/// Resolve driver ownership after the database and connection attributes
/// are both available. No connection is opened while building the model.
pub(super) fn driver_options(children: &super::Bag, implementation: &str) -> Result<(), String> {
    for connection in children
        .nodes()
        .iter()
        .filter(|n| n.node_tag.as_deref() == Some("connection"))
    {
        let Some(driver) = connection
            .value
            .as_bag()
            .and_then(|b| b.get_node("options.driver"))
        else {
            continue;
        };
        if connection
            .attrs
            .get("options")
            .is_some_and(|v| !v.is_null())
        {
            return Err("Use driver() or legacy connection options, not both".into());
        }
        let dialect = super::attr(connection, "implementation")
            .filter(|v| !v.is_empty())
            .unwrap_or(implementation)
            .split(':')
            .next()
            .unwrap_or_default();
        for key in driver.attrs.keys() {
            let allowed = match key.as_str() {
                "_meta" => true,
                "timeout" | "cached_statements" | "foreignKeys" => dialect == "sqlite",
                "connect_timeout" | "application_name" | "sslmode" | "sslrootcert" | "options" => {
                    dialect != "sqlite"
                }
                _ => false,
            };
            if !allowed {
                return Err(format!("driver: unsupported {dialect} option {key}"));
            }
        }
    }
    Ok(())
}
