//! Declare a physical model as a native Genro Bag.
use genro_bag::genro_tytx::Value as TytxValue;
use genro_bag::{Bag, BagClass, BagNode, Value};
pub use serde_json::json;
use serde_json::{Map, Value as Json};
use std::sync::LazyLock;

static GRAMMAR: LazyLock<Json> = LazyLock::new(|| {
    let mut grammar: Json = serde_json::from_str(include_str!(concat!(
        env!("OUT_DIR"),
        "/configuration-grammar.json"
    )))
    .expect("valid exported SqlDatabaseConfig grammar");
    // The export stays equal to Python. An element that Python adds later takes precedence.
    let extensions: Map<String, Json> =
        serde_json::from_str(include_str!("../grammar/rust-extensions.json"))
            .expect("valid Rust grammar extensions");
    let elements = grammar["elements"]
        .as_object_mut()
        .expect("grammar elements");
    for (tag, spec) in extensions {
        elements.entry(tag).or_insert(spec);
    }
    grammar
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
    genro_bag::genro_tytx::register_subtype(
        &mut registry,
        "X",
        BagClass::subclass("SourceBag", "X").cls(),
        None,
    )
    .expect("a new registry has no SourceBag");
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

pub(crate) fn json_data(value: &Value) -> Option<Json> {
    match value {
        Value::Scalar(s) => scalar_json(s),
        Value::Object(map) => map
            .iter()
            .map(|(k, v)| Some((k.clone(), json_data(v)?)))
            .collect::<Option<Map<_, _>>>()
            .map(Json::Object),
        Value::List(items) => items
            .iter()
            .map(json_data)
            .collect::<Option<Vec<_>>>()
            .map(Json::Array),
        _ => None,
    }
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

/// The literal exported for options.type is Python's DTYPE.
pub(crate) fn builtin_dtype(name: &str) -> bool {
    static TYPES: LazyLock<std::collections::HashSet<String>> = LazyLock::new(|| {
        let dtype = GRAMMAR["elements"]["type"]["attributes"]["parameters"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["name"] == "dtype")
            .unwrap();
        serde_json::from_value(dtype["annotation"]["values"].clone()).expect("DTYPE literals")
    });
    TYPES.contains(name)
}

pub(crate) mod validation;

fn allowed_field(tag: &str, key: &str) -> bool {
    GRAMMAR["elements"][tag]["attributes"]["parameters"]
        .as_array()
        .is_some_and(|params| {
            params
                .iter()
                .any(|p| p["role"] == "attribute" && p["name"] == key)
        })
}

fn accepts(annotation: &Json, value: &Json) -> bool {
    match annotation["kind"].as_str() {
        Some("union") => annotation["items"]
            .as_array()
            .unwrap()
            .iter()
            .any(|t| accepts(t, value)),
        Some("generic") => {
            let item = &annotation["arguments"][0];
            let homogeneous = match annotation["origin"]["name"].as_str() {
                Some("list") => true,
                Some("tuple") => annotation["arguments"][1]["kind"] == "ellipsis",
                _ => false,
            };
            homogeneous
                && value
                    .as_array()
                    .is_some_and(|a| a.iter().all(|v| accepts(item, v)))
        }
        Some("type") => match annotation["name"].as_str() {
            Some("object") => value.is_string(),
            Some("str") => value.is_string(),
            Some("float") => value.is_number(),
            Some("list" | "tuple") => value.is_array(),
            Some("NoneType") => value.is_null(),
            Some("bool") => value.is_boolean(),
            Some("int") => value.is_i64() || value.is_u64(),
            Some("dict") => value.is_object(),
            _ => false,
        },
        Some("custom") => match annotation["name"].as_str() {
            Some("positiveInt") => value.as_u64().is_some_and(|n| n > 0),
            Some("nonNegativeInt") => value.is_u64(),
            Some("nonNegativeNumber") => value.as_f64().is_some_and(|n| n >= 0.),
            Some("sqlPrefix") => value
                .as_str()
                .is_some_and(|s| !s.is_empty() && !s.ends_with('_')),
            _ => false,
        },
        Some("literal") => annotation["values"].as_array().unwrap().contains(value),

        _ => false,
    }
}

pub(crate) fn dynamic_attributes(values: Map<String, Json>) -> Result<Map<String, Json>, String> {
    let fields = values
        .iter()
        .map(|(key, value)| (key.as_str(), value.clone()))
        .collect::<Vec<_>>();
    attributes(
        "formulaColumn",
        &GRAMMAR["elements"]["formulaColumn"],
        &fields,
    )
}

fn column_name<'a>(tag: &str, name: &'a str) -> Result<(&'a str, Option<&'a str>), String> {
    if matches!(
        tag,
        "column"
            | "aliasColumn"
            | "formulaColumn"
            | "subQueryColumn"
            | "computedColumn"
            | "bagItemColumn"
    ) {
        if let Some((base, dtype)) = name.split_once("::") {
            if base.trim().is_empty() || dtype.trim().is_empty() || dtype.contains("::") {
                return Err(format!("{tag}: expected name::dtype"));
            }
            return Ok((base, Some(dtype)));
        }
    }
    Ok((name, None))
}

fn attributes(
    tag: &str,
    spec: &Json,
    fields: &[(&str, Json)],
) -> Result<Map<String, Json>, String> {
    let parameters = spec["attributes"]["parameters"].as_array().unwrap();
    let mut attrs = Map::new();
    for &(key, ref value) in fields {
        if key == "name" {
            if let Some(name) = value.as_str() {
                if let (base, Some(dtype)) = column_name(tag, name)? {
                    if attrs.insert("name".into(), json!(base)).is_some()
                        || attrs.insert("dtype".into(), json!(dtype)).is_some()
                    {
                        return Err(format!("Duplicate {tag}.name or dtype"));
                    }
                    continue;
                }
            }
        }
        if tag == "column" && key == "encrypted" && !value.is_null() {
            let mode = if value == &Json::Bool(true) {
                "R"
            } else {
                value
                    .as_str()
                    .filter(|s| matches!(*s, "R" | "Q" | "X"))
                    .ok_or_else(|| "encrypted must be R, Q or X".to_owned())?
            };
            if attrs.insert(key.into(), mode.into()).is_some() {
                return Err(format!("Duplicate {tag}.{key}"));
            }
            continue;
        }
        if tag == "formulaColumn"
            && ["select_", "exists_"]
                .iter()
                .any(|prefix| key.strip_prefix(prefix).is_some_and(crate::symbol))
        {
            if !value.is_object() && !value.is_string() {
                return Err(format!("{tag}.{key} requires a subquery"));
            }
            if attrs.insert(key.into(), value.clone()).is_some() {
                return Err(format!("Duplicate {tag}.{key}"));
            }
            continue;
        }
        if matches!(tag, "formulaColumn" | "virtualRelation" | "subQueryColumn")
            && key.strip_prefix("var_").is_some_and(crate::symbol)
        {
            if tag == "virtualRelation" && value.as_str().is_none_or(|s| s.trim().is_empty()) {
                return Err(format!("{tag}.{key} requires a parent expression"));
            }
            if value.is_object()
                || value
                    .as_array()
                    .is_some_and(|items| items.iter().any(|v| v.is_object() || v.is_array()))
            {
                return Err(format!(
                    "{tag}.{key} requires a scalar or a list of scalars"
                ));
            }
            if attrs.insert(key.into(), value.clone()).is_some() {
                return Err(format!("Duplicate {tag}.{key}"));
            }
            continue;
        }
        if tag == "column" && key.strip_prefix("validate_").is_some_and(crate::symbol) {
            if attrs.insert(key.into(), value.clone()).is_some() {
                return Err(format!("Duplicate {tag}.{key}"));
            }
            continue;
        }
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
        if owner == "sysFields" {
            validation::system_field(attribute, value)?;
        }
        // Python's column.default takes any object. The Rust record carries JSON values.
        let column_default = owner == "column" && attribute == "default";
        let ordered_index = owner == "index" && attribute == "columns" && value.is_object();
        if !(column_default || ordered_index || accepts(&param["annotation"], value)) {
            return Err(format!("Unsupported {tag}.{key} value: {value}"));
        }
        let value = match (tag, key, value.as_str()) {
            ("column", "unique" | "indexed", Some(s)) => json!(!matches!(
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
    Ok(attrs)
}

fn validate_arguments(
    tag: &str,
    parent: &str,
    attrs: &mut Map<String, Json>,
) -> Result<(), String> {
    if tag == "virtualRelation" {
        validation::virtual_relation(attrs)?;
    }
    if tag == "recursiveRelation" {
        validation::recursive_relation(attrs)?;
    }
    if tag == "requires" || validation::option_level(tag) == Some("table") {
        validation::option(tag, attrs)?;
    }
    if tag == "formulaColumn" {
        let select = attrs.contains_key("select") || attrs.contains_key("exists");
        if attrs.contains_key("select") && attrs.contains_key("exists") {
            return Err("formulaColumn: specify exactly one of sql_formula, select, exists".into());
        }
        if select
            && attrs
                .keys()
                .any(|k| k.starts_with("select_") || k.starts_with("exists_"))
        {
            return Err("formulaColumn: named subqueries require sql_formula".into());
        }
        let formula = attrs.get("sql_formula");
        if select && formula.is_some() {
            return Err(
                "formulaColumn: sql_formula cannot be combined with select or exists".into(),
            );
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
        let physical = matches!(parent, "column" | "compositeColumn");
        let filtered = attrs
            .get("cnd")
            .and_then(Json::as_str)
            .is_some_and(|s| !s.is_empty());
        let fk = attrs
            .entry("foreign_key")
            .or_insert(json!(physical && !filtered));
        if fk == &Json::Bool(true) && !physical {
            return Err("foreign_key is not allowed on virtual columns".into());
        }
        if fk == &Json::Bool(true) && filtered {
            return Err("a relation with cnd= has no foreign key".into());
        }
    }
    Ok(())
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
    if validation::option_level(tag).is_none()
        && !matches!(
            tag,
            "extensions"
                | "extension"
                | "constraints"
                | "constraint"
                | "computedColumn"
                | "db"
                | "connection"
                | "sysFields"
                | "options"
                | "type"
                | "packages"
                | "package"
                | "tables"
                | "table"
                | "columns"
                | "virtualRelation"
                | "recursiveRelation"
                | "composites"
                | "compositeColumn"
                | "column"
                | "virtual_columns"
                | "formulaColumn"
                | "bagItemColumn"
                | "subQueryColumn"
                | "aliasColumn"
                | "colgroup"
                | "relation"
                | "indexes"
                | "index"
        )
    {
        return Err(format!("Unsupported declarative element {tag}"));
    }
    let spec = &GRAMMAR["elements"][tag];
    let expected = spec["parent_tags"].as_str().unwrap_or("");
    let mut attrs = attributes(tag, spec, fields)?;
    validate_arguments(tag, parent, &mut attrs)?;
    if tag == "index" && !attrs.contains_key("name") {
        let suffix = split_members(attrs.get("columns")).join("_");
        attrs.insert("name".into(), json!(format!("{table_name}_{suffix}_key")));
    }
    let name = attrs.get("name").and_then(Json::as_str);
    let named_connection = tag == "connection"
        && (attrs.contains_key("database")
            || attrs.contains_key("dsn")
            || name.is_some_and(|n| {
                let label = if n == "main" {
                    "connection".to_owned()
                } else {
                    format!("connection_{n}")
                };
                bag.nodes().iter().any(|c| {
                    c.label == label
                        && (c.attrs.contains_key("database") || c.attrs.contains_key("dsn"))
                })
            }));
    if (tag != "connection" || named_connection)
        && name.is_some_and(|s| s.trim().is_empty() || s.contains(['.', '@', '$', '/', '\\']))
    {
        return Err(format!("Invalid {tag} name"));
    }
    let bag = match (parent, tag) {
        ("db", "package" | "extension")
        | ("package", "table" | "type")
        | ("table", "sysFields" | "constraint")
        | (
            "table",
            "column" | "compositeColumn" | "formulaColumn" | "aliasColumn" | "bagItemColumn"
            | "subQueryColumn" | "index" | "computedColumn",
        ) => {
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
            Some(n) if n != "main" && named_connection => format!("connection_{n}"),
            _ => "connection".into(),
        }
    } else if matches!(tag, "fullText" | "numbering" | "embedding") {
        let field = attrs
            .get("field")
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty() && !s.contains('.'))
            .ok_or("Invalid option identifier")?;
        format!("{tag}_{field}")
    } else if tag == "embeddingProfile" {
        format!("{tag}_{}", name.ok_or("Missing option name")?)
    } else if tag == "type" {
        format!("type_{}", name.ok_or("Missing type name")?)
    } else if matches!(tag, "virtualRelation" | "recursiveRelation") {
        format!("{tag}_{}", name.ok_or("Missing virtual relation name")?)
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
        "packages"
            | "options"
            | "tables"
            | "columns"
            | "virtual_columns"
            | "indexes"
            | "constraints"
            | "composites"
            | "extensions"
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
        if named_connection {
            for (key, value) in &previous.attrs {
                let value = json_data(value).ok_or("Unsupported connection value")?;
                if attrs.get(key).is_some_and(|v| v != &value) {
                    return Err(format!("Conflicting connection attribute {key}"));
                }
                attrs.insert(key.clone(), value);
            }
        } else if !singleton {
            if matches!(tag, "db" | "connection" | "extension") {
                return Err(format!("Repeated declaration of {tag} {label}"));
            }
            let mut incoming = BagNode::new(&label, Value::default());
            incoming.node_tag = Some(tag.into());
            incoming.attrs = attrs.into_iter().map(|(k, v)| (k, v.into())).collect();
            let mut staged = composition::reopen(previous, &incoming)?;
            let mut nested = match std::mem::take(&mut staged.value) {
                Value::Bag(children) => children,
                _ => source_bag(),
            };
            build(
                &mut nested,
                if tag == "table" { &label } else { table_name },
            )?;
            if !nested.is_empty() {
                staged.value = nested.into();
            }
            let target = bag.get_node_mut(&label).unwrap();
            *target = staged;
            return Ok(target);
        }
        if tag == "options" {
            if let Some(meta) = previous.attrs.get("_meta").and_then(json_data) {
                attrs.insert("_meta".into(), meta);
            }
        }
        if let Some(existing) = previous.value.as_bag() {
            children = existing.clone();
        }
    }
    build(
        &mut children,
        if tag == "table" { &label } else { table_name },
    )?;
    if tag == "connection"
        && attrs.get("dsn").is_some_and(|v| !v.is_null())
        && ["database", "host", "port", "user", "password"]
            .iter()
            .any(|k| attrs.contains_key(*k))
    {
        return Err("dsn and individual connection fields cannot be combined".into());
    }
    if tag == "db" {
        validation::driver_options(
            &children,
            attrs
                .get("implementation")
                .and_then(Json::as_str)
                .unwrap_or("sqlite"),
        )?;
    }
    if tag == "options" {
        finish_options(parent, &children)?;
    }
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

fn finish_options(owner: &str, children: &Bag) -> Result<(), String> {
    for opt in children.nodes() {
        let key = opt.node_tag.as_deref().unwrap_or_default();
        if validation::option_level(key) != Some(owner) {
            return Err(format!("{key}: option is not available at this level"));
        }
    }
    Ok(())
}

fn split_members(value: Option<&Json>) -> Vec<String> {
    match value {
        Some(Json::String(s)) => column_names(s).map(str::to_owned).collect(),
        Some(Json::Object(m)) => m.keys().cloned().collect(),
        Some(Json::Array(a)) => a
            .iter()
            .map(|x| x.as_str().unwrap_or("").trim().to_owned())
            .collect(),
        _ => vec![],
    }
}

pub(crate) fn physical_keys(table: &BagNode) -> Vec<String> {
    let Some(key) = attr(table, "pkey") else {
        return Vec::new();
    };
    members(table, "composites")
        .iter()
        .find(|c| c.label == key)
        .map(|c| declared_members(c, "columns"))
        .unwrap_or_else(|| declared_members(table, "pkey"))
}

pub(crate) fn declared_members(node: &BagNode, key: &str) -> Vec<String> {
    split_members(node.attrs.get(key).and_then(json_data).as_ref())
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
mod catalog;
mod metadata;
pub use catalog::{CatalogNode, CatalogTable, RelationStep, SqlModelCatalog};
pub use metadata::{expanded_recipe, metadata};
mod composition;
mod shape;
pub use builder::{
    ColumnBuilder, ColumnDeclarations, ConnectionBuilder, DbBuilder, ModelBuilder, PackageBuilder,
    TableBuilder,
};
pub use composition::compose_recipe;
pub use shape::validate_source;

mod prepare;
mod references;
pub(crate) use prepare::prepare;
pub use references::validate_references;
pub(crate) use references::{resolve_target, validate_prepared};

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

#[cfg(all(feature = "migration", not(target_arch = "wasm32")))]
mod migration;
