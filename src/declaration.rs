//! Declare a physical model as a native Genro Bag.
use genro_bag::genro_tytx::Value as TytxValue;
use genro_bag::{Bag, BagClass, BagNode, Value};
pub use serde_json::json;
use serde_json::{Map, Value as Json};
use std::sync::LazyLock;

static GRAMMAR: LazyLock<Json> = LazyLock::new(|| {
    serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/configuration-grammar.json"
    )))
    .expect("valid exported SqlDatabaseConfig grammar")
});
/// A TYTX registry with Bag and SqlSourceBag registered.
pub fn registry() -> genro_bag::genro_tytx::Registry {
    let mut registry = genro_bag::genro_tytx::Registry::default();
    genro_bag::register_bag(&mut registry).expect("a new registry has no X type");
    genro_bag::genro_tytx::register_subtype(
        &mut registry,
        "X",
        BagClass::subclass("SqlSourceBag", "X").cls(),
        None,
    )
    .expect("a new registry has no SqlSourceBag");
    registry
}

fn source_bag() -> Bag {
    Bag::with_class(BagClass::subclass("SqlSourceBag", "X"))
}

/// The JSON value of a JSON-native Bag value. A typed value has none.
pub(crate) fn scalar_json(value: &TytxValue) -> Option<Json> {
    Some(match value {
        TytxValue::Null => Json::Null,
        TytxValue::Bool(b) => Json::Bool(*b),
        TytxValue::Int(i) => Json::from(*i),
        TytxValue::Float(f) => Json::Number(serde_json::Number::from_f64(*f)?),
        TytxValue::Str(s) => Json::String(s.clone()),
        _ => return None,
    })
}

/// Declare one configuration recipe. Values can be Rust expressions.
/// The result is a SqlSourceBag on the TYTX wire. Construction can report a
/// grammar error, including when an attribute value is supplied at runtime.
#[macro_export]
macro_rules! asqueel {
    ($tag:ident $({ $($attrs:tt)* })? $([ $($children:tt)* ])?) => {{
        $crate::declaration::source(|root| {
            $crate::asqueel!(@node root, "", ""; $tag $({ $($attrs)* })? $([ $($children)* ])?)
        })
    }};
    (@node $bag:ident, $parent:expr, $table:expr; $tag:ident $({ $($key:ident : $val:expr),* $(,)? })?
        $([ $( $child:ident $({ $($attrs:tt)* })? $([ $($kids:tt)* ])? ),* $(,)? ])?) => {{
        $crate::declaration::append($bag, $parent, $table, stringify!($tag),
            &[ $( $( (stringify!($key), $crate::declaration::json!($val)) ),* )? ],
            |children, table_name| {
                let _ = (&children, table_name);
                $( $( $crate::asqueel!(@node children, stringify!($tag), table_name; $child $({ $($attrs)* })? $([ $($kids)* ])?)?; )* )?
                Ok(())
            })
    }};
}

#[doc(hidden)]
pub fn source(build: impl FnOnce(&mut Bag) -> Result<(), String>) -> Result<Bag, String> {
    let mut root = source_bag();
    build(&mut root)?;
    Ok(root)
}

fn allowed_field(tag: &str, key: &str) -> bool {
    match tag {
        "db" => matches!(key, "name" | "implementation"),
        "connection" => matches!(key, "name" | "database" | "implementation"),
        "package" => matches!(key, "name" | "sqlschema" | "sqlprefix"),
        "table" => matches!(
            key,
            "name"
                | "pkey"
                | "sqlname"
                | "sqlschema"
                | "order_by"
                | "pkey_columns"
                | "pkey_columns_joiner"
                | "draftField"
                | "logicalDeletionField"
        ),
        "column" => matches!(
            key,
            "name"
                | "dtype"
                | "size"
                | "notnull"
                | "unique"
                | "sqlname"
                | "readOnly"
                | "unmodifiable"
                | "default"
                | "sql_default"
                | "sql_pg_default"
                | "sql_sqlite_default"
                | "sql_value"
                | "sql_generatedExpression"
                | "sql_pg_generatedExpression"
                | "sql_sqlite_generatedExpression"
                | "onInserted"
                | "onInserting"
                | "onUpdating"
                | "onUpdated"
                | "onDeleting"
                | "onDeleted"
                | "group"
                | "trigger_table"
        ),
        "colgroup" => matches!(key, "name" | "name_long" | "name_short" | "comment"),
        "aliasColumn" => matches!(key, "name" | "relation_path" | "dtype" | "group" | "static"),
        "formulaColumn" => matches!(
            key,
            "name" | "sql_formula" | "select" | "dtype" | "group" | "static"
        ),
        "relation" => matches!(
            key,
            "related_column" | "foreign_key" | "one_one" | "relation_name" | "name"
        ),
        "index" => matches!(key, "name" | "columns" | "unique" | "method" | "where"),
        _ => false,
    }
}

fn accepts(annotation: &Json, value: &Json) -> bool {
    match annotation["kind"].as_str() {
        Some("union") => annotation["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| accepts(t, value)),
        Some("type") => match annotation["name"].as_str() {
            Some("object" | "str") => value.is_string(),
            Some("bool") => value.is_boolean(),
            Some("dict") => value.is_object(),
            _ => false,
        },
        Some("literal") => annotation["values"].as_array().unwrap().contains(value),
        // The initial physical model supports the boolean variant of sqlprefix.
        _ => false,
    }
}

fn attributes(
    tag: &str,
    spec: &Json,
    fields: &[(&str, Json)],
) -> Result<Map<String, Json>, String> {
    let parameters = spec["attributes"]["parameters"].as_array().unwrap();
    let mut attrs = Map::new();
    for &(key, ref value) in fields {
        if tag == "table" && key.strip_prefix("partition_").is_some_and(crate::symbol) {
            if !value.is_string() {
                return Err(format!("{tag}.{key} requires a partition path"));
            }
            if attrs.insert(key.into(), value.clone()).is_some() {
                return Err(format!("Duplicate {tag}.{key}"));
            }
            continue;
        }
        let (owner, attribute, candidates) =
            if let Some(column_key) = key.strip_prefix("col_").filter(|_| tag == "colgroup") {
                if column_key == "name" {
                    return Err("Invalid colgroup.col_name".into());
                }
                (
                    "column",
                    column_key,
                    GRAMMAR["elements"]["column"]["attributes"]["parameters"]
                        .as_array()
                        .unwrap(),
                )
            } else {
                (tag, key, parameters)
            };
        let param = candidates
            .iter()
            .find(|p| p["name"] == attribute && p["role"] == "attribute")
            .ok_or_else(|| format!("Unknown {tag}.{key}"))?;
        // Python stores a list of index columns as a comma-joined string.
        let joined_columns;
        let value = match (tag, key, value.as_array()) {
            ("index", "columns", Some(items)) => {
                let names = items
                    .iter()
                    .map(Json::as_str)
                    .collect::<Option<Vec<_>>>()
                    .ok_or_else(|| format!("Unsupported index.columns value: {value}"))?;
                joined_columns = json!(names.join(","));
                &joined_columns
            }
            _ => value,
        };
        // Python's column.default takes any object. The Rust record carries JSON values.
        let column_default = owner == "column" && attribute == "default";
        if !allowed_field(owner, attribute)
            || !(column_default || accepts(&param["annotation"], value))
        {
            return Err(format!("Unsupported {tag}.{key} value: {value}"));
        }
        let value = match (tag, key, value.as_str()) {
            ("column", "unique", Some(s)) => json!(!matches!(
                s.to_lowercase().as_str(),
                "" | "n" | "no" | "f" | "false" | "0"
            )),
            _ => value.clone(),
        };
        if attrs.insert(key.into(), value).is_some() {
            return Err(format!("Duplicate {tag}.{key}"));
        }
    }
    for p in parameters.iter().filter(|p| {
        p["role"] == "attribute" && p["kind"] != "var_keyword" && p["has_default"] == false
    }) {
        let key = p["name"].as_str().unwrap();
        if !attrs.contains_key(key) {
            return Err(format!("Missing {tag}.{key}"));
        }
    }
    if !spec["_meta"].is_null() {
        attrs.insert("_meta".into(), spec["_meta"].clone());
    }
    Ok(attrs)
}

#[doc(hidden)]
pub fn append(
    bag: &mut Bag,
    parent: &str,
    table_name: &str,
    tag: &str,
    fields: &[(&str, Json)],
    build: impl FnOnce(&mut Bag, &str) -> Result<(), String>,
) -> Result<(), String> {
    insert(bag, parent, table_name, tag, fields, build).map(|_| ())
}

fn insert<'a>(
    bag: &'a mut Bag,
    parent: &str,
    table_name: &str,
    tag: &str,
    fields: &[(&str, Json)],
    build: impl FnOnce(&mut Bag, &str) -> Result<(), String>,
) -> Result<&'a mut BagNode, String> {
    if !matches!(
        tag,
        "db" | "connection"
            | "packages"
            | "package"
            | "tables"
            | "table"
            | "columns"
            | "column"
            | "virtual_columns"
            | "formulaColumn"
            | "aliasColumn"
            | "colgroup"
            | "relation"
            | "indexes"
            | "index"
    ) {
        return Err(format!("Unsupported declarative element {tag}"));
    }
    let spec = &GRAMMAR["elements"][tag];
    let expected = spec["parent_tags"].as_str().unwrap_or("");
    let mut attrs = attributes(tag, spec, fields)?;
    if tag == "formulaColumn" {
        let select = attrs.contains_key("select");
        let formula = attrs.get("sql_formula");
        if select && formula.is_some() {
            return Err("formulaColumn: sql_formula cannot be combined with select".into());
        }
        if !select
            && formula != Some(&Json::Bool(true))
            && formula
                .and_then(Json::as_str)
                .is_none_or(|formula| formula.trim().is_empty())
        {
            return Err(
                "formulaColumn requires sql_formula to be true or a nonempty string, or select"
                    .into(),
            );
        }
    }
    if tag == "relation" {
        attrs.entry("foreign_key").or_insert(json!(true));
    }
    if tag == "index" && !attrs.contains_key("name") {
        let columns = attrs.get("columns").and_then(Json::as_str).unwrap_or("");
        let suffix = column_names(columns).collect::<Vec<_>>().join("_");
        attrs.insert("name".into(), json!(format!("{table_name}_{suffix}_key")));
    }
    let name = attrs.get("name").and_then(Json::as_str);
    if (tag != "connection" || attrs.contains_key("database"))
        && name.is_some_and(|s| s.trim().is_empty() || s.contains(['.', '@', '$', '/', '\\']))
    {
        return Err(format!("Invalid {tag} name"));
    }
    let bag = match (parent, tag) {
        ("db", "package")
        | ("package", "table")
        | ("table", "column" | "formulaColumn" | "aliasColumn" | "index") => {
            // The shorthand methods select their canonical collection.
            if bag.get_node(expected).is_none() {
                let mut section = BagNode::new(expected, source_bag());
                section.node_tag = Some(expected.to_owned());
                bag.append_node(section);
            }
            let section = bag.get_node_mut(expected).unwrap();
            if section.value.is_null() {
                section.value = source_bag().into();
            }
            section.value.as_bag_mut().unwrap()
        }
        _ if expected.split(',').any(|p| p.trim() == parent) => bag,
        _ => return Err(format!("Cannot place {tag} under {parent:?}")),
    };
    let label = if tag == "connection" {
        match name {
            Some(n) if n != "main" && attrs.contains_key("database") => format!("connection_{n}"),
            _ => "connection".into(),
        }
    } else if tag == "colgroup" {
        format!("colgroup_{}", name.ok_or("Missing colgroup name")?)
    } else if tag == "relation" {
        format!("relation_{}", bag.len())
    } else {
        spec["node_label"]
            .as_str()
            .or(name)
            .ok_or_else(|| format!("Missing {tag} label"))?
            .into()
    };
    let mut children = source_bag();
    let singleton = matches!(
        tag,
        "packages" | "tables" | "columns" | "virtual_columns" | "indexes"
    );
    if let Some(previous) = bag.nodes().iter().find(|n| n.label == label) {
        if tag == "colgroup" {
            if attrs
                .iter()
                .all(|(k, v)| previous.attrs.get(k) == Some(&Value::from(v.clone())))
            {
                return Ok(bag.get_node_mut(&label).unwrap());
            }
            return Err(format!("Conflicting definition of {label}"));
        }
        if !singleton {
            return Err(format!("Repeated declaration of {tag} {label}"));
        }
        if let Some(existing) = previous.value.as_bag() {
            children = existing.clone();
        }
    }
    build(
        &mut children,
        if tag == "table" { &label } else { table_name },
    )?;
    let value = if children.is_empty() && tag != "colgroup" {
        Value::default()
    } else {
        children.into()
    };
    let mut node = BagNode::new(&label, value);
    node.node_tag = Some(tag.into());
    node.attrs = attrs.into_iter().map(|(k, v)| (k, v.into())).collect();
    bag.append_node(node);
    Ok(bag.get_node_mut(&label).expect("inserted node"))
}

fn column_names(columns: &str) -> impl Iterator<Item = &str> {
    columns.split(',').map(str::trim).filter(|s| !s.is_empty())
}

pub(crate) fn children(node: &BagNode) -> &[BagNode] {
    node.value.as_bag().map_or(&[], Bag::nodes)
}

fn child<'a>(node: &'a BagNode, label: &str) -> Option<&'a BagNode> {
    children(node).iter().find(|n| n.label == label)
}

pub(crate) fn members<'a>(node: &'a BagNode, collection: &str) -> &'a [BagNode] {
    child(node, collection).map_or(&[], children)
}

pub(crate) fn attr<'a>(node: &'a BagNode, key: &str) -> Option<&'a str> {
    node.attrs.get(key)?.as_str()
}

pub(crate) fn column_dtype(node: &BagNode) -> &str {
    attr(node, "dtype")
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| {
            if attr(node, "size").is_some_and(|s| !s.is_empty()) {
                "A"
            } else {
                "T"
            }
        })
}

pub(crate) fn table_name<'a>(
    package: &'a BagNode,
    table: &'a BagNode,
    default_schema: &'a str,
) -> (&'a str, String) {
    let schema = attr(table, "sqlschema")
        .filter(|s| !s.is_empty())
        .or_else(|| attr(package, "sqlschema"))
        .filter(|s| !s.is_empty())
        .unwrap_or(default_schema);
    let prefix = match package.attrs.get("sqlprefix") {
        Some(Value::Scalar(TytxValue::Bool(false))) => "",
        Some(Value::Scalar(TytxValue::Str(prefix))) => prefix,
        _ => &package.label,
    };
    let name = match attr(table, "sqlname").filter(|s| !s.is_empty()) {
        Some(name) => name.to_owned(),
        None if prefix.is_empty() => table.label.clone(),
        None => format!("{prefix}_{}", table.label),
    };
    (schema, name)
}

pub(crate) fn packages(source: &Bag) -> &[BagNode] {
    source
        .get_node("db")
        .map_or(&[], |db| members(db, "packages"))
}

pub(crate) fn lookup_table<'a>(source: &'a Bag, name: &str) -> Option<(&'a BagNode, &'a BagNode)> {
    let (package_name, table_name) = name.split_once('.')?;
    let package = packages(source).iter().find(|p| p.label == package_name)?;
    let table = members(package, "tables")
        .iter()
        .find(|t| t.label == table_name)?;
    Some((package, table))
}

mod builder;
pub use builder::{
    ColumnBuilder, ColumnDeclarations, DbBuilder, ModelBuilder, PackageBuilder, TableBuilder,
};

mod references;
pub use references::validate_references;
pub(crate) use references::{resolve_target, validate_relation_names};

/// Apply SQL naming defaults from a native package's config_attributes method.
/// Explicit attributes in the recipe take precedence, as in Python package layouts.
#[derive(Default)]
pub struct PackageConfig {
    pub sqlschema: Option<String>,
    pub sqlprefix: Option<bool>,
}

impl PackageConfig {
    pub fn apply_to(&self, source: &mut Bag, package: &str) -> Result<(), String> {
        let pkg = source
            .get_node_mut(&format!("db.packages.{package}"))
            .filter(|n| n.label == package && n.node_tag.as_deref() == Some("package"))
            .ok_or_else(|| format!("Unknown package {package}"))?;
        if let Some(schema) = &self.sqlschema {
            pkg.attrs
                .entry("sqlschema".into())
                .or_insert_with(|| schema.clone().into());
        }
        if let Some(prefix) = self.sqlprefix {
            pkg.attrs
                .entry("sqlprefix".into())
                .or_insert_with(|| prefix.into());
        }
        Ok(())
    }
}
