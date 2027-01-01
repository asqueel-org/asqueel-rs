//! Attributes shared by option-generated declarations. Defaults preserve
//! explicit overrides. Required attributes must agree on repeated preparation.
use super::*;
use links::branch;
pub(crate) fn defaults(n: &mut BagNode, attrs: Json) {
    for (k, v) in attrs.as_object().expect("attribute map") {
        n.attrs.entry(k.clone()).or_insert_with(|| v.clone().into());
    }
}
pub(super) fn require(n: &mut BagNode, attrs: Json) -> Result<(), Error> {
    for (k, v) in attrs.as_object().expect("attribute map") {
        if n.attrs
            .get(k)
            .and_then(json_data)
            .is_some_and(|old| !old.is_null() && old != *v)
        {
            return Err(Error::InvalidModel(format!(
                "{}: conflicting option attribute {k}",
                n.label
            )));
        }
        n.attrs.insert(k.clone(), v.clone().into());
    }
    Ok(())
}
pub(crate) fn group(t: &BagNode) -> &str {
    option(t, "sysFields")
        .map(|s| attr(s, "group").unwrap_or("zzz"))
        .filter(|g| !g.is_empty())
        .unwrap_or("_")
}
pub(super) fn rel_attrs(c: &mut BagNode, attrs: Json) -> Result<(), Error> {
    let mut rs = children(c)
        .iter()
        .filter(|n| n.node_tag.as_deref() == Some("relation"));
    let label = rs
        .next()
        .ok_or_else(|| Error::InvalidModel(format!("{}: missing generated relation", c.label)))?
        .label
        .clone();
    if rs.next().is_some() {
        return Err(Error::InvalidModel(format!(
            "{}: multiple relations",
            c.label
        )));
    }
    let r = c.value.as_bag_mut().unwrap().get_node_mut(&label).unwrap();
    r.attrs.insert("foreign_key".into(), true.into());
    require(r, attrs)
}

pub(super) fn index(t: &mut BagNode, columns: &str, attrs: Json) -> Result<(), Error> {
    let name = format!("{}_{}_key", t.label, columns.replace(',', "_"));
    let indexes = branch(t, "indexes", "indexes");
    let idx = branch(indexes, &name, "index");
    require(idx, json!({"columns":columns}))?;
    require(idx, attrs)
}

// Only authored options have signature defaults at Python preparation time.
// Options introduced later (e.g. by attachments) retain their actual arguments.
pub(super) fn declaration_defaults(source: &mut Cow<'_, Bag>) {
    let mut paths = Vec::new();
    if let Some(db) = source.get_node("db") {
        let mut collect = |node: &BagNode, base: &str| {
            let mut add_defaults = |n: &BagNode, path: String| {
                let Some(tag) = n.node_tag.as_deref() else {
                    return;
                };
                let grammar = &crate::declaration::GRAMMAR["elements"][tag];
                if let Some(params) = grammar["attributes"]["parameters"].as_array() {
                    let mut fields = serde_json::Map::new();
                    for p in params {
                        let Some(name) = p["name"].as_str() else {
                            continue;
                        };
                        if !p["default"].is_null() && !n.attrs.contains_key(name) {
                            fields.insert(name.into(), p["default"].clone());
                        }
                    }
                    if !fields.is_empty() {
                        paths.push((path, Json::Object(fields)));
                    }
                }
            };
            for opt in members(node, "options") {
                add_defaults(opt, format!("{base}.options.{}", opt.label));
            }
        };
        collect(db, "db");
        for pkg in packages(source) {
            let base = format!("db.packages.{}", pkg.label);
            collect(pkg, &base);
            for t in members(pkg, "tables") {
                collect(t, &format!("{base}.tables.{}", t.label));
            }
        }
    }
    for (path, fields) in paths {
        if let Some(o) = source.to_mut().get_node_mut(&path) {
            defaults(o, fields);
        }
    }
}

// Resolve authored FK metadata before options add their own relations.
// Stage the patches so a forward target need not precede the referencing table.
pub(super) fn relation_defaults(source: &mut Cow<'_, Bag>) -> Result<(), Error> {
    use crate::declaration::{declared_members, references::inferred_deferral, resolve_target};
    let mut patches = vec![];
    let mut indexes = vec![];
    let pkgs = packages(source);
    for pkg in pkgs {
        for t in members(pkg, "tables") {
            for section in ["columns", "composites", "virtual_columns"] {
                for col in members(t, section) {
                    for rel in children(col)
                        .iter()
                        .filter(|n| n.node_tag.as_deref() == Some("relation"))
                    {
                        let target = attr(rel, "related_column").unwrap_or_default();
                        let Ok((rp, remote, key)) = resolve_target(pkgs, pkg, target) else {
                            continue;
                        };
                        let table_path = format!("db.packages.{}.tables.{}", pkg.label, t.label);
                        let local = format!("{table_path}.{section}.{}", col.label);
                        let mut meta = json!({});
                        if target.split('.').count() == 2
                            && !pkgs
                                .iter()
                                .any(|p| target.split('.').next() == Some(p.label.as_str()))
                        {
                            meta["related_column"] = json!(format!("{}.{target}", pkg.label));
                        }
                        if inferred_deferral(rel) {
                            meta["deferred"] = json!(true);
                        }
                        if let Some(g) = attr(col, "group").filter(|g| {
                            !g.is_empty() && *g != "_" && !rel.attrs.contains_key("one_group")
                        }) {
                            meta["one_group"] = json!(g);
                            patches.push((local.clone(), json!({"group":"_","one_group":g})));
                        }
                        if flag(rel, "foreign_key") {
                            if !rel.attrs.contains_key("indexed") {
                                meta["indexed"] = json!(true);
                            }
                        } else if section != "virtual_columns"
                            && rel.attrs.get("indexed") != Some(&false.into())
                        {
                            if section == "composites" && !flag(col, "unique") {
                                let fields = declared_members(col, "columns");
                                let mut found = false;
                                for idx in members(t, "indexes")
                                    .iter()
                                    .filter(|n| declared_members(n, "columns") == fields)
                                {
                                    if attr(idx, "where").is_some_and(|s| !s.is_empty())
                                        || !matches!(attr(idx, "method"), None | Some("btree"))
                                    {
                                        return Err(Error::InvalidModel(format!(
                                            "{}: partial/non-btree index cannot cover weak relation {fields:?}",
                                            t.label
                                        )));
                                    }
                                    found = true;
                                }
                                if !found {
                                    indexes.push((table_path, fields.join(",")));
                                }
                            } else if section == "columns" && !col.attrs.contains_key("indexed") {
                                patches.push((local.clone(), json!({"indexed":true})));
                            }
                            if key.node_tag.as_deref() == Some("column")
                                && !key.attrs.contains_key("indexed")
                            {
                                patches.push((
                                    format!(
                                        "db.packages.{}.tables.{}.columns.{}",
                                        rp.label, remote.label, key.label
                                    ),
                                    json!({"indexed":true}),
                                ));
                            }
                        }
                        if meta.as_object().is_some_and(|m| !m.is_empty()) {
                            patches.push((format!("{local}.{}", rel.label), meta));
                        }
                    }
                }
            }
        }
    }
    for (path, patch) in patches {
        if let Some(n) = source.to_mut().get_node_mut(&path) {
            for (k, v) in patch.as_object().unwrap() {
                n.attrs.insert(k.clone(), v.clone().into());
            }
        }
    }
    for (path, fields) in indexes {
        index(
            source.to_mut().get_node_mut(&path).unwrap(),
            &fields,
            json!({}),
        )?;
    }
    Ok(())
}
