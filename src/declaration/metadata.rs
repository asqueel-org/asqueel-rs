//! Resolve grammar defaults once per element kind, keeping instance metadata local.
use super::{CatalogNode, SqlModelCatalog, GRAMMAR};
use genro_bag::{Attrs, Bag, BagNode, Value};
use std::collections::BTreeMap;
use std::sync::LazyLock;

// The grammar is JSON. Convert each default once for the native typed Bag API.
// All catalog nodes of the same kind borrow the same values.
static DEFAULTS: LazyLock<BTreeMap<String, Attrs>> = LazyLock::new(|| {
    GRAMMAR["elements"]
        .as_object()
        .unwrap()
        .iter()
        .filter_map(|(k, spec)| {
            let map = spec.get("_meta")?.as_object()?;
            Some((
                k.clone(),
                map.iter()
                    .map(|(key, v)| (key.clone(), v.clone().into()))
                    .collect(),
            ))
        })
        .collect()
});

fn defaults(n: &BagNode) -> Option<&'static Attrs> {
    DEFAULTS.get(n.node_tag.as_deref()?)
}

pub(super) fn default_value(n: &BagNode, key: &str) -> Option<&'static Value> {
    defaults(n)?.get(key)
}

/// Resolve one property. An explicit setting on a node takes precedence.
pub fn metadata<'a>(n: &'a BagNode, key: &str) -> Option<&'a Value> {
    if let Some(Value::Object(m)) = n.attrs.get("_meta") {
        if let Some(v) = m.get(key) {
            return Some(v);
        }
    }
    default_value(n, key)
}

impl<'a> CatalogNode<'a> {
    pub fn meta(self, key: &str) -> Option<&'a Value> {
        metadata(self.node(), key)
    }
}

/// Expand a validated recipe for readers that do not resolve grammar metadata.
/// Keep the compact input intact, including per-instance overrides.
pub fn expanded_recipe(source: &Bag) -> Result<Bag, String> {
    super::validate_source(source)?;
    let mut result = source.clone();
    rewrite(&mut result, true);
    Ok(result)
}

impl SqlModelCatalog {
    /// Rebuild the expanded representation for clients reading _meta directly.
    pub fn expanded_source(&self) -> Bag {
        let mut b = self.source().clone();
        rewrite(&mut b, true);
        b
    }
}

pub(super) fn compact(b: &mut Bag) {
    rewrite(b, false)
}

fn rewrite(b: &mut Bag, expand: bool) {
    for i in 0..b.len() {
        let n = &b.nodes()[i];
        let nested = n.value.as_bag().is_some();
        let base = if expand || n.attrs.contains_key("_meta") {
            defaults(n)
        } else {
            None
        };
        if !nested && base.is_none() {
            continue;
        }
        let label = n.label.clone();
        let Some(n) = b.get_node_mut(&label) else {
            // A literal, non-path label can occur in untyped payloads.
            continue;
        };
        if let Some(base) = base {
            if expand {
                let m = n
                    .attrs
                    .entry("_meta".into())
                    .or_insert_with(|| Value::Object(Attrs::new()));
                if let Value::Object(m) = m {
                    for (key, value) in base {
                        m.entry(key.clone()).or_insert_with(|| value.clone());
                    }
                }
            } else if let Some(Value::Object(m)) = n.attrs.get_mut("_meta") {
                m.retain(|key, value| base.get(key) != Some(value));
                if m.is_empty() {
                    n.attrs.shift_remove("_meta");
                }
            }
        }
        if let Some(child) = n.value.as_bag_mut() {
            rewrite(child, expand);
        }
    }
}
