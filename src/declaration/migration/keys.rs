//! Map declarative relations to foreign keys and logical key metadata.
use super::*;
use regex::Regex;
use std::sync::LazyLock;

pub(super) fn foreign(owner: &BagNode, rel: &BagNode) -> bool {
    matches!(
        owner.node_tag.as_deref(),
        Some("column" | "compositeColumn")
    ) && rel.attrs.get("foreign_key").map_or_else(
        || attr(rel, "cnd").is_none_or(str::is_empty),
        |v| v == &true.into(),
    )
}

fn action(value: &str) -> Result<Option<&'static str>> {
    Ok(match value.to_ascii_lowercase().as_str() {
        "c" | "cascade" => Some("CASCADE"),
        "r" | "restrict" => Some("RESTRICT"),
        "sn" | "setnull" | "set null" => Some("SET NULL"),
        "sd" | "setdefault" | "set default" => Some("SET DEFAULT"),
        "n" | "no action" | "" => None,
        _ => return Err(format!("invalid FK action {value}")),
    })
}

pub(super) fn relations(
    catalog: &SqlModelCatalog,
    tables: &mut Tables<'_>,
    foreign_keys: bool,
) -> Result<()> {
    let mut paths = Paths::new();
    let mut logical = Vec::new();
    let mut targets = Vec::new();
    for rel in catalog.relations() {
        let owner = rel.parent().ok_or("relation without owner")?;
        let source = rel.table().ok_or("relation without table")?;
        let key = source.key();
        let package = source.node().parent().unwrap().parent().unwrap();
        let (pkg, table, field) = references::resolve_target(
            packages(catalog.source()),
            &package,
            attr(&rel, "related_column").unwrap_or(""),
        )?;
        let target = format!("{}.{}", pkg.label, table.label);
        let remote = &tables[target.as_str()];
        let fk = foreign(&owner, &rel);
        if catalog.dialect() == Dialect::Postgres {
            let aliases = paths.entry(key.to_string()).or_default();
            aliases.insert(owner.label.clone(), target.clone());
            if let Some(alias) = attr(&rel, "name") {
                aliases.insert(alias.into(), target.clone());
            }
            let inverse = attr(&rel, "relation_name")
                .map(str::to_string)
                .unwrap_or_else(|| format!("{}_{}", key.replace('.', "_"), owner.label));
            paths
                .entry(target.clone())
                .or_default()
                .insert(inverse, key.into());
            if !fk || !foreign_keys {
                logical.push((key.to_string(), owner.label.clone()));
                logical.push((target.clone(), field.label.clone()));
            }
            for clause in ["join_on", "cnd"].iter().filter_map(|k| attr(&rel, k)) {
                pairs(clause, |a, b| {
                    if a.starts_with('@') || b.starts_with('@') {
                        logical.push((key.into(), a.into()));
                        logical.push((key.into(), b.into()));
                    }
                });
            }
        }
        if !fk {
            continue;
        }
        let columns = tables[key].physical(std::slice::from_ref(&owner.label))?;
        let related = remote.physical(std::slice::from_ref(&field.label))?;
        if related != remote.pkey {
            targets.push((target.clone(), related.clone()));
        }
        if !foreign_keys {
            continue;
        }
        let mut attrs = json!({"related_schema":remote.schema,"related_table":remote.name,"related_columns":related,"constraint_type":"FOREIGN KEY"});
        for (src, out) in [("onDelete_sql", "on_delete"), ("onUpdate_sql", "on_update")] {
            let default = if out == "on_update" && catalog.dialect() != Dialect::DuckDb {
                "cascade"
            } else {
                ""
            };
            if let Some(a) = action(attr(&rel, src).filter(|s| !s.is_empty()).unwrap_or(default))? {
                attrs[out] = json!(a);
            }
        }
        for k in ["deferrable", "initially_deferred"] {
            if flag(&rel, k) || flag(&rel, "deferred") {
                attrs[k] = json!(true);
            }
        }
        let local = tables.get_mut(key).unwrap();
        let item = new_relation_item(
            local.schema,
            &local.name,
            json!(columns),
            attrs.as_object().cloned(),
            attr(&rel, "constraint_name"),
        );
        put(&mut local.item["relations"], item);
    }
    for (key, columns) in targets {
        let t = tables.get_mut(key.as_str()).unwrap();
        if !t.item["constraints"]
            .as_object()
            .unwrap()
            .values()
            .any(|c| {
                c["attributes"]["constraint_type"] == "UNIQUE"
                    && c["attributes"]["columns"] == json!(columns)
            })
        {
            t.implicit_index(&columns, None)?;
        }
    }
    if catalog.dialect() == Dialect::Postgres {
        for node in catalog.nodes().filter(|n| {
            matches!(
                n.node_tag.as_deref(),
                Some("virtualRelation" | "formulaColumn" | "subQueryColumn")
            )
        }) {
            let Some(owner) = node.table() else { continue };
            let mut query = get(&node, "query");
            if !truth(&query) {
                query = get(&node, "select");
            }
            let table = if truth(&query) {
                query["table"].as_str()
            } else {
                attr(&node, "table")
            };
            let Some(remote) = table.filter(|k| tables.contains_key(*k)) else {
                continue;
            };
            for clause in [
                attr(&node, "condition"),
                query["where"].as_str().or_else(|| attr(&node, "where")),
            ]
            .into_iter()
            .flatten()
            {
                pairs(clause, |a, b| {
                    let (a, b) = if b.starts_with(['$', '@']) {
                        (b, a)
                    } else {
                        (a, b)
                    };
                    if !a.starts_with(['$', '@']) || b.starts_with(['$', '@']) {
                        return;
                    }
                    let local = if b.starts_with('#') {
                        format!("${}", &b[6..])
                    } else {
                        attr(&node, &b[1..])
                            .map(str::to_owned)
                            .or_else(|| {
                                get(&node, "var_kwargs")[&b[5..]]
                                    .as_str()
                                    .map(str::to_owned)
                            })
                            .unwrap_or_default()
                    };
                    if FIELD.is_match(&local) {
                        logical.push((owner.key().into(), local));
                        logical.push((remote.into(), a.into()));
                    }
                });
            }
        }
        for (key, name) in logical {
            record(tables, &paths, key, name);
        }
    }
    Ok(())
}

type Paths = IndexMap<String, IndexMap<String, String>>;
fn record(tables: &mut Tables<'_>, paths: &Paths, mut key: String, mut name: String) {
    let mut seen = BTreeSet::new();
    while seen.insert((key.clone(), name.clone())) {
        let mut parts = name.split('.').peekable();
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                let Some(t) = tables.get_mut(key.as_str()) else {
                    return;
                };
                let Some(node) = t.table.field(part.trim_start_matches('$')) else {
                    return;
                };
                if node.node_tag.as_deref() == Some("aliasColumn") {
                    name = attr(&node, "relation_path").unwrap_or("").into();
                    break;
                }
                if let Ok(columns) = t.physical(std::slice::from_ref(&node.label)) {
                    for col in columns {
                        if !t.pkey.contains(&col) {
                            t.keys.insert(col);
                        }
                    }
                }
                return;
            }
            let Some(next) = paths
                .get(&key)
                .and_then(|p| p.get(part.trim_start_matches('@')))
            else {
                return;
            };
            key = next.clone();
        }
    }
}

// Same restricted equality grammar as Python key_types. No SQL evaluation.
static FIELD: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(?:\$\w+|(?:@\w+\.)+\w+)$").unwrap());
fn pairs(clause: &str, mut visit: impl FnMut(&str, &str)) {
    static SKIP: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?s)'(?:''|[^'])*'|--[^\n]*|/\*.*?\*/").unwrap());
    static PAIR: LazyLock<Regex> = LazyLock::new(|| {
        let operand = r"(?:\$\w+|(?:@\w+\.)+\w+|#THIS\.\w+|:var_\w+)";
        Regex::new(&format!(r"(?i)({operand})\s*=\s*({operand})\b")).unwrap()
    });
    for m in PAIR.captures_iter(&SKIP.replace_all(clause, " ")) {
        visit(&m[1], &m[2]);
    }
}
