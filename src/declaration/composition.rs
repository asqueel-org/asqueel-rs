//! Ordered contributions to an authored SqlSourceBag. Do not prepare individual
//! layers: defaults, option-generated tables and forward references belong to
//! the final model.
use super::{allowed_field, attr, children, source_bag, ModelBuilder};
use genro_bag::{Attrs, Bag, BagNode, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Compose independent recipes in order, preserving the inputs. The last layer
/// wins for explicitly supplied attributes. Call [super::validate_references]
/// on the result when all packages are present.
pub fn compose_recipe(layers: &[&Bag]) -> Result<Bag, String> {
    let (first, rest) = layers.split_first().ok_or("expected at least one recipe")?;
    super::validate_source(first)?;
    let mut result = (*first).clone();
    super::metadata::compact(&mut result);
    let mut origins = Origins::default();
    for (i, layer) in rest.iter().enumerate() {
        super::validate_source(layer)?;
        Merge {
            name: &format!("layer[{}]", i + 1),
            origins: &mut origins,
        }
        .fold(&mut result, layer, "")?;
    }
    super::validate_source(&result)?;
    super::metadata::compact(&mut result);
    Ok(result)
}

pub(super) type Origins = BTreeMap<String, String>;

impl ModelBuilder {
    /// Apply a named package contribution atomically. Reusing the same name
    /// allows additions but not contradictory values from the same contributor.
    pub fn contribute(&mut self, name: &str, layer: &Bag) -> Result<(), String> {
        if name.trim().is_empty() {
            return Err("contribution name must be nonempty".into());
        }
        super::validate_source(layer)?;
        let mut next = self.0.clone();
        let mut origins = self.1.clone();
        Merge {
            name,
            origins: &mut origins,
        }
        .fold(&mut next, layer, "")?;
        super::validate_source(&next)?;
        super::metadata::compact(&mut next);
        self.0 = next;
        self.1 = origins;
        Ok(())
    }

    /// Take an unfinished declaration to contribute it to another model.
    /// Unlike [Self::finish], this does not resolve references.
    pub fn into_recipe(self) -> Bag {
        self.0
    }
}

pub(super) fn family(tag: &str, k: &str) -> bool {
    super::GRAMMAR["elements"][tag]["_meta"]["attribute_families"]
        .as_array()
        .is_some_and(|families| {
            families
                .iter()
                .filter_map(|f| f.as_str())
                .any(|prefix| k.strip_prefix(prefix).is_some_and(crate::symbol))
        })
}

pub(super) fn definition(tag: &str) -> Option<&'static [&'static str]> {
    Some(match tag {
        "aliasColumn" => &["relation_path"],
        "formulaColumn" => &["sql_formula", "select", "exists"],
        "subQueryColumn" => &["query"],
        "computedColumn" => &["method"],
        "bagItemColumn" => &["bagcolumn", "itempath"],
        _ => return None,
    })
}

fn connection_label(bag: &Bag, n: &BagNode) -> Result<String, String> {
    let endpoint = |c: &BagNode| c.attrs.contains_key("dsn") || c.attrs.contains_key("database");
    if n.node_tag.as_deref() == Some("connection") && !endpoint(n) {
        if let Some(name) = attr(n, "name").filter(|s| *s != "main") {
            let label = format!("connection_{name}");
            if bag.get_node(&label).is_some_and(endpoint) {
                return Ok(label);
            }
            if bag.get_node(&n.label).is_some_and(endpoint) {
                return Err(
                    "Ambiguous connection override: declare database or dsn explicitly".into(),
                );
            }
        }
    }
    Ok(n.label.clone())
}

fn meta(n: &BagNode) -> Attrs {
    match n.attrs.get("_meta") {
        Some(Value::Object(m)) => m.clone(),
        _ => Attrs::new(),
    }
}
fn strings(m: &Attrs, key: &str) -> BTreeSet<String> {
    match m.get(key) {
        Some(Value::List(list)) => list
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => BTreeSet::new(),
    }
}
fn store(m: &mut Attrs, key: &str, names: BTreeSet<String>) {
    if names.is_empty() {
        m.shift_remove(key);
    } else {
        m.insert(
            key.into(),
            Value::List(names.into_iter().map(Value::from).collect()),
        );
    }
}

/// Reuse the same conflict and virtual-column replacement rules for a
/// repeated declaration within one recipe. Only commit after building children.
pub(super) fn reopen(old: &BagNode, new: &BagNode) -> Result<BagNode, String> {
    let mut staged = old.clone();
    Merge {
        name: "main",
        origins: &mut Origins::default(),
    }
    .merge_node(&mut staged, new, &old.label)?;
    Ok(staged)
}

struct Merge<'a> {
    name: &'a str,
    origins: &'a mut Origins,
}
impl Merge<'_> {
    fn forget(&mut self, path: &str) {
        let prefix = format!("{path}.");
        self.origins
            .retain(|p, _| p != path && !p.starts_with(&prefix));
    }
    fn assign(
        &mut self,
        attrs: &mut Attrs,
        key: &str,
        value: &Value,
        path: &str,
        replace: bool,
    ) -> Result<(), String> {
        let id = format!("{path}.{key}");
        let owner = self
            .origins
            .get(&id)
            .or_else(|| self.origins.get(path))
            .map_or("main", String::as_str);
        if !replace && owner == self.name && attrs.get(key).is_some_and(|old| old != value) {
            return Err(format!(
                "{id}: conflicting value in contribution '{}'",
                self.name
            ));
        }
        if matches!(attrs.get(key), Some(Value::Object(_))) {
            self.forget(&id);
        }
        self.origins.insert(id, self.name.into());
        attrs.insert(key.into(), value.clone());
        Ok(())
    }
    fn fold(&mut self, target: &mut Bag, incoming: &Bag, base: &str) -> Result<(), String> {
        for new in incoming.nodes() {
            let label = connection_label(target, new)?;
            let path = if base.is_empty() {
                label.clone()
            } else {
                format!("{base}.{label}")
            };
            let Some(old) = target.get_node_mut(&label) else {
                self.record(new, &path);
                target.append_node(new.clone());
                continue;
            };
            self.merge_node(old, new, &path)?;
        }
        Ok(())
    }
    fn record(&mut self, n: &BagNode, path: &str) {
        for k in n.attrs.keys().filter(|k| *k != "_meta") {
            self.origins.insert(format!("{path}.{k}"), self.name.into());
        }
        for child in children(n) {
            self.record(child, &format!("{path}.{}", child.label));
        }
    }
    fn merge_node(&mut self, old: &mut BagNode, new: &BagNode, path: &str) -> Result<(), String> {
        let tag = new.node_tag.as_deref().ok_or("untagged contribution")?;
        let prev = old.node_tag.as_deref().ok_or("untagged model node")?;
        let replace = prev != tag;
        let mut m = meta(old);
        let incoming = meta(new);
        // Merge per-node properties, excluding the composition state handled below.
        for (key, value) in &incoming {
            if !matches!(key.as_str(), "inherited_attributes" | "disabled_fields")
                && super::metadata::default_value(new, key) != Some(value)
            {
                m.insert(key.clone(), value.clone());
            }
        }
        let mut inherited = strings(&m, "inherited_attributes");
        inherited.extend(strings(&incoming, "inherited_attributes"));
        if replace {
            let (Some(before), Some(after)) = (definition(prev), definition(tag)) else {
                return Err(format!(
                    "{path}: conflicting element kinds {prev} and {tag}"
                ));
            };
            for &k in before {
                if !after.contains(&k) && !new.attrs.contains_key(k) {
                    old.attrs.shift_remove(k);
                    self.forget(&format!("{path}.{k}"));
                }
            }
            inherited.extend(
                old.attrs
                    .keys()
                    .filter(|k| allowed_field(prev, k) || family(prev, k))
                    .cloned(),
            );
            inherited.retain(|k| old.attrs.contains_key(k) && !allowed_field(tag, k));
        }
        store(&mut m, "inherited_attributes", inherited);
        let mut disabled = match m.shift_remove("disabled_fields") {
            Some(Value::Object(map)) => map,
            _ => Attrs::new(),
        };
        for (k, v) in &new.attrs {
            if k == "_meta" {
                continue;
            }
            if replace
                && k == "group"
                && incoming
                    .get("colgroup")
                    .and_then(Value::as_str)
                    .is_some_and(|g| {
                        attr(old, "group").is_some_and(|s| s.starts_with(&format!("{g}.")))
                    })
            {
                continue;
            }
            let sys = tag == "sysFields"
                && matches!(
                    k.as_str(),
                    "id" | "ins" | "upd" | "user_ins" | "user_upd" | "ldel" | "draft" | "syscode"
                );
            if sys {
                if v == &false.into() {
                    if let Some(previous @ Value::Object(_)) = old.attrs.get(k) {
                        disabled.insert(k.clone(), previous.clone());
                    }
                } else if old.attrs.get(k) == Some(&false.into())
                    && (v == &true.into() || matches!(v, Value::Object(_)))
                {
                    if let Some(Value::Object(mut saved)) = disabled.shift_remove(k) {
                        if let Value::Object(add) = v {
                            saved.extend(add.clone());
                        }
                        self.assign(&mut old.attrs, k, &Value::Object(saved), path, replace)?;
                        continue;
                    }
                }
            }
            if sys || k.as_str() == "parameters" {
                if let (Some(Value::Object(dst)), Value::Object(src)) = (old.attrs.get_mut(k), v) {
                    for (field, val) in src {
                        self.assign(dst, field, val, &format!("{path}.{k}"), replace)?;
                    }
                    continue;
                }
            }
            self.assign(&mut old.attrs, k, v, path, replace)?;
        }
        if !disabled.is_empty() {
            m.insert("disabled_fields".into(), Value::Object(disabled));
        }
        if !m.is_empty() {
            old.attrs.insert("_meta".into(), Value::Object(m));
        } else {
            old.attrs.shift_remove("_meta");
        }
        old.node_tag = new.node_tag.clone();
        if let Some(child) = new.value.as_bag() {
            if old.value.is_null() {
                old.value = source_bag().into();
            }
            let target = old
                .value
                .as_bag_mut()
                .ok_or_else(|| format!("{path}: cannot replace a scalar"))?;
            self.fold(target, child, path)?;
        }
        Ok(())
    }
}
