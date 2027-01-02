//! Project a prepared logical model into the physical Migration contract.
use super::{
    attr, declared_members, json_data, members, packages, references, table_name, CatalogTable,
    SqlModelCatalog,
};
use crate::Dialect;
use asqueel_migration::{structures::*, StructureValidator};
use genro_bag::BagNode;
use indexmap::IndexMap;
use serde_json::{json, Map, Value};
use std::collections::BTreeSet;

mod keys;
mod programs;

type Result<T> = std::result::Result<T, String>;
type Attrs = Map<String, Value>;
type Tables<'a> = IndexMap<&'a str, Physical<'a>>;

fn get(n: &BagNode, k: &str) -> Value {
    n.attrs.get(k).and_then(json_data).unwrap_or_default()
}
fn flag(n: &BagNode, k: &str) -> bool {
    n.attrs.get(k) == Some(&true.into())
}
fn truth(v: &Value) -> bool {
    asqueel_migration::python::python_bool(v)
}
fn put(map: &mut Value, item: Value) {
    let name = item["entity_name"]
        .as_str()
        .expect("migration entity name")
        .to_owned();
    map[name] = item;
}

impl SqlModelCatalog {
    /// Export a validated structure-1.0 document without opening a connection.
    /// Setting foreign_keys to false retains indexes and logical relation keys.
    pub fn migration_structure(&self, foreign_keys: bool) -> Result<Value> {
        let dialect = self.dialect();
        let mut structure = new_structure_root(json!(self.db_name()));
        let root = &mut structure["root"];
        let default = if dialect == Dialect::Sqlite {
            "main"
        } else {
            "public"
        };
        for pkg in self.packages() {
            let schema = attr(&pkg, "sqlschema")
                .filter(|s| !s.is_empty())
                .unwrap_or(default);
            root["schemas"][schema] = new_schema_item(schema);
        }
        let mut tables = Tables::new();
        for table in self.tables() {
            let node = table.node();
            let package = node.parent().unwrap().parent().unwrap().node();
            let (schema, name) = table_name(package, node.node(), default);
            if root["schemas"][schema].is_null() {
                root["schemas"][schema] = new_schema_item(schema);
            }
            let mut t = Physical {
                table,
                schema,
                name,
                pkey: vec![],
                item: Value::Null,
                keys: BTreeSet::new(),
            };
            t.item = new_table_item(schema, &t.name);
            t.render(dialect)?;
            tables.insert(table.key(), t);
        }
        keys::relations(self, &mut tables, foreign_keys)?;
        for ext in self.extensions() {
            put(
                &mut root["extensions"],
                new_extension_item(attr(&ext, "name").unwrap_or(&ext.label)),
            );
        }
        programs::declare(root, &mut tables, foreign_keys)?;
        for (_, mut t) in tables {
            if dialect == Dialect::Postgres && !t.keys.is_empty() {
                t.item["attributes"]["relation_keys"] = json!(t.keys);
            }
            root["schemas"][t.schema]["tables"][&t.name] = t.item;
        }
        if let Some(days) = members(self.database().node(), "options")
            .iter()
            .find(|n| n.label == "days")
        {
            root["days"] = json!({"start_year":get(days,"start_year").as_i64().unwrap_or(1900),"end_year":get(days,"end_year").as_i64().unwrap_or(2200)});
            if root["schemas"]["_asql_"]["tables"]
                .as_object()
                .is_some_and(|t| t.is_empty())
            {
                root["schemas"].as_object_mut().unwrap().remove("_asql_");
            }
        }
        StructureValidator::new(None)
            .validate(&structure)
            .map_err(|e| e.to_string())
    }
}

struct Physical<'a> {
    table: CatalogTable<'a>,
    schema: &'a str,
    name: String,
    pkey: Vec<String>,
    item: Value,
    keys: BTreeSet<String>,
}
fn column_name(n: &BagNode) -> &str {
    attr(n, "sqlname")
        .filter(|s| !s.is_empty())
        .unwrap_or(&n.label)
}

impl Physical<'_> {
    fn column(&self, key: &str) -> Result<String> {
        self.table
            .field(key)
            .filter(|n| n.node_tag.as_deref() == Some("column"))
            .map(|n| column_name(&n).to_owned())
            .ok_or_else(|| format!("{}: unknown physical field {key}", self.table.key()))
    }
    fn physical(&self, logical: &[String]) -> Result<Vec<String>> {
        let mut fields = Vec::new();
        for k in logical {
            if let Some(comp) = self
                .table
                .field(k)
                .filter(|n| n.node_tag.as_deref() == Some("compositeColumn"))
            {
                for member in declared_members(&comp, "columns") {
                    fields.push(self.column(&member)?);
                }
            } else {
                fields.push(self.column(k)?);
            }
        }
        Ok(fields)
    }
    fn render(&mut self, dialect: Dialect) -> Result<()> {
        let node = self.table.node();
        self.pkey = self.physical(&self.table.physical_keys())?;
        if !self.pkey.is_empty() {
            self.item["attributes"]["pkeys"] = json!(self.pkey.join(","));
        }
        if let Some(comment) = attr(&node, "comment").filter(|s| !s.is_empty()) {
            self.item["attributes"]["comment"] = json!(comment);
        }
        let mut remapped = false;
        for col in self.table.columns() {
            let name = column_name(&col);
            remapped |= name != col.label;
            let mut attrs = storage(&col, dialect);
            if self.pkey.iter().any(|k| k == name) {
                attrs.insert("notnull".into(), json!("_auto_"));
                if self.pkey.len() == 1 {
                    attrs.shift_remove("unique");
                }
            }
            self.item["columns"][name] =
                new_column_item(self.schema, &self.name, name, Some(attrs))
                    .map_err(|e| e.to_string())?;
        }
        for c in self.table.constraints() {
            let check = attr(&c, "constraint_type") == Some("CHECK");
            if check && remapped {
                return Err(format!("{}: CHECK with remapped columns", self.table.key()));
            }
            let columns = if check {
                Value::Null
            } else {
                json!(self.physical(&declared_members(&c, "columns"))?)
            };
            let item = new_constraint_item(
                self.schema,
                &self.name,
                columns,
                if check { "CHECK" } else { "UNIQUE" },
                attr(&c, "name"),
                get(&c, "check_clause"),
            )
            .map_err(|e| e.to_string())?;
            put(&mut self.item["constraints"], item);
        }
        for c in self.table.composites().filter(|n| flag(n, "unique")) {
            let item = new_constraint_item(
                self.schema,
                &self.name,
                json!(self.physical(&declared_members(&c, "columns"))?),
                "UNIQUE",
                None,
                Value::Null,
            )
            .map_err(|e| e.to_string())?;
            if self.item["constraints"][item["entity_name"].as_str().unwrap()].is_null() {
                put(&mut self.item["constraints"], item);
            }
        }
        for idx in self.table.indexes() {
            if remapped && truth(&get(&idx, "where")) {
                return Err(format!(
                    "{}: partial index with remapped columns",
                    self.table.key()
                ));
            }
            let logical = declared_members(&idx, "columns");
            let columns = self.physical(&logical)?;
            let raw = get(&idx, "columns");
            let mut attrs = Attrs::new();
            let mut ordered = Attrs::new();
            for (i, key) in columns.iter().enumerate() {
                let order = raw
                    .as_object()
                    .and_then(|o| logical.get(i).and_then(|l| o.get(l)))
                    .cloned()
                    .unwrap_or_default();
                ordered.insert(key.clone(), order);
            }
            attrs.insert("columns".into(), Value::Object(ordered));
            for key in [
                "unique",
                "method",
                "where",
                "tablespace",
                "with_options",
                "opclasses",
            ] {
                let mut v = get(&idx, key);
                if !truth(&v) {
                    continue;
                }
                if key == "opclasses" {
                    let mut mapped = Attrs::new();
                    for (field, op) in v.as_object().ok_or("invalid opclasses")? {
                        if !logical.contains(field) {
                            return Err("opclasses must refer to indexed columns".into());
                        }
                        mapped.insert(self.column(field)?, op.clone());
                    }
                    v = Value::Object(mapped);
                }
                attrs.insert(key.into(), v);
            }
            let default = format!("{}_{}_key", node.label, logical.join("_"));
            let name = attr(&idx, "name").filter(|s| *s != default);
            let item = new_index_item(self.schema, &self.name, &columns, Some(attrs), name)
                .map_err(|e| e.to_string())?;
            put(&mut self.item["indexes"], item);
        }
        let mut auto = IndexMap::new();
        for rel in self.table.relations() {
            let owner = rel.parent().unwrap();
            if keys::foreign(&owner, &rel) && rel.attrs.get("indexed") != Some(&false.into()) {
                auto.insert(self.physical(&[owner.label.clone()])?, None);
            }
        }
        for col in self.table.columns() {
            let name = column_name(&col).to_string();
            let spec = get(&col, "indexed");
            if !truth(&spec) || self.pkey.contains(&name) {
                continue;
            }
            if truth(&spec["unique"]) && !truth(&spec["where"]) {
                self.item["columns"][&name]["attributes"]["unique"] = json!(true);
                continue;
            }
            let mut attrs = Attrs::new();
            let mut options = Attrs::new();
            for (k, v) in spec.as_object().into_iter().flatten() {
                if let Some(param) = k.strip_prefix("with_") {
                    options.insert(param.into(), v.clone());
                } else if k != "sorting" && truth(v) {
                    attrs.insert(k.clone(), v.clone());
                }
            }
            if !options.is_empty() {
                attrs.insert("with_options".into(), Value::Object(options));
            }
            attrs.insert("columns".into(),json!({(name.clone()):spec["sorting"].as_str().and_then(|s|s.split(',').next()).filter(|s|!s.is_empty())}));
            auto.insert(vec![name], Some(attrs));
        }
        for (columns, attrs) in auto {
            if columns == self.pkey || (columns.len() == 1 && self.pkey.contains(&columns[0])) {
                continue;
            }
            self.implicit_index(&columns, attrs)?;
        }
        Ok(())
    }

    fn implicit_index(&mut self, columns: &[String], attrs: Option<Attrs>) -> Result<()> {
        if columns.len() == 1 && truth(&self.item["columns"][&columns[0]]["attributes"]["unique"]) {
            return Ok(());
        }
        let compare = attrs.is_some();
        let attrs = attrs.unwrap_or_else(|| {
            let fields: Attrs = columns.iter().map(|k| (k.clone(), Value::Null)).collect();
            Attrs::from_iter([("columns".into(), Value::Object(fields))])
        });
        let index = new_index_item(self.schema, &self.name, columns, Some(attrs), None)
            .map_err(|e| e.to_string())?;
        let key = index["entity_name"].as_str().unwrap();
        let existing = &self.item["indexes"][key];
        if existing.is_null() {
            put(&mut self.item["indexes"], index);
            return Ok(());
        }
        let a = &existing["attributes"];
        if compare {
            let without_name = |v: &Value| {
                let mut map = v.clone();
                map.as_object_mut().unwrap().shift_remove("index_name");
                map
            };
            if without_name(a) != without_name(&index["attributes"]) {
                return Err(format!(
                    "{}.{}: conflicting index on {columns:?}",
                    self.schema, self.name
                ));
            }
        }
        if truth(&a["where"]) || a["method"].as_str().is_some_and(|s| s != "btree") {
            return Err(format!(
                "{}.{}: partial/non-btree index does not cover required full index on {columns:?}",
                self.schema, self.name
            ));
        }
        Ok(())
    }
}

fn storage(col: &BagNode, dialect: Dialect) -> Attrs {
    let mut attrs = Attrs::new();
    for k in [
        "dtype",
        "sql_type",
        "notnull",
        "sqldefault",
        "size",
        "unique",
        "extra_sql",
        "generated_expression",
        "comment",
    ] {
        if let Some(v) = col.attrs.get(k).and_then(json_data) {
            attrs.insert(k.into(), v);
        }
    }
    let engine = match dialect {
        Dialect::Postgres => "pg",
        Dialect::Sqlite => "sqlite",
        Dialect::DuckDb => "duckdb",
        Dialect::Mysql => "mysql",
        Dialect::Mssql => "mssql",
    };
    for (key, out) in [
        ("default", "sqldefault"),
        ("extra", "extra_sql"),
        ("generatedExpression", "generated_expression"),
    ] {
        if let Some(v) = col
            .attrs
            .get(&format!("sql_{engine}_{key}"))
            .or_else(|| col.attrs.get(&format!("sql_{key}")))
            .and_then(json_data)
            .filter(|v| !v.is_null())
        {
            attrs.insert(out.into(), v);
        }
    }
    let size = attr(col, "size").filter(|s| !s.is_empty());
    let mut dtype = attr(col, "dtype")
        .filter(|s| !s.is_empty())
        .unwrap_or(if size.is_some() { "A" } else { "T" });
    if matches!(dtype, "X" | "Z" | "P") {
        dtype = "T";
    }
    if let Some(s) = size {
        if let Some(max) = s.split(':').nth(1) {
            attrs.insert("size".into(), json!(format!("0:{max}")));
            dtype = "A";
        } else if !s.contains(',') {
            if matches!(dtype, "A" | "T") {
                dtype = "C";
            } else if dtype == "N" {
                attrs.insert("size".into(), json!(format!("{s},0")));
            }
        }
    } else if matches!(dtype, "A" | "C") {
        dtype = "T";
    }
    attrs.insert("dtype".into(), json!(dtype));
    attrs
}
