//! Imperative handles over the same SqlSourceBag used by the declarative macro.
use super::{attr, insert, json_data, members, source_bag, validate_references, GRAMMAR};
use genro_bag::{Bag, BagNode, Value};
use genro_toolbox::Kwargs;
use serde_json::Value as Json;
use std::ops::{Deref, DerefMut};

type Attributes = Kwargs<Json>;

#[derive(Clone)]
pub struct ModelBuilder(pub(super) Bag, pub(super) super::composition::Origins);
pub struct DbBuilder<'a>(&'a mut BagNode);
pub struct ConnectionBuilder<'a>(&'a mut BagNode);
pub struct PackageBuilder<'a>(&'a mut BagNode);
pub struct TableBuilder<'a>(ColumnDeclarations<'a>);
pub struct ColumnBuilder<'a>(&'a mut BagNode);

/// Common column operations on a table or a group belonging to it.
pub struct ColumnDeclarations<'a> {
    table: &'a mut BagNode,
    group: Option<Group>,
}

struct Group {
    name: String,
    defaults: Vec<(String, Json)>,
    count: usize,
}

impl Default for ModelBuilder {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelBuilder {
    pub fn new() -> Self {
        Self(source_bag(), Default::default())
    }

    pub fn db(&mut self, name: &str, mut options: Attributes) -> Result<DbBuilder<'_>, String> {
        options.push(("name", name.into()));
        insert(&mut self.0, "", "", "db", &options, |_, _| Ok(())).map(DbBuilder)
    }

    /// Validate references after all tables, including forward targets, have been declared.
    pub fn finish(self) -> Result<Bag, String> {
        validate_references(&self.0)?;
        Ok(self.0)
    }
}

fn add<'a>(
    owner: &'a mut BagNode,
    tag: &str,
    fields: &[(&str, Json)],
) -> Result<&'a mut BagNode, String> {
    let parent = owner.node_tag.as_deref().expect("builder node has a tag");
    if owner.value.is_null() {
        // Stage the first child: a rejected declaration must leave an empty node intact.
        let mut first = source_bag();
        let child = insert(&mut first, parent, &owner.label, tag, fields, |_, _| Ok(()))?;
        let label = child.label.clone();
        let collection = GRAMMAR["elements"][tag]["parent_tags"].as_str().unwrap();
        let path = if collection.split(',').any(|p| p.trim() == parent) {
            label
        } else {
            format!("{collection}.{label}")
        };
        owner.value = first.into();
        return Ok(owner
            .value
            .as_bag_mut()
            .unwrap()
            .get_node_mut(&path)
            .unwrap());
    }
    insert(
        owner.value.as_bag_mut().unwrap(),
        parent,
        &owner.label,
        tag,
        fields,
        |_, _| Ok(()),
    )
}

fn option(owner: &mut BagNode, name: &str, fields: Attributes) -> Result<(), String> {
    let level = owner.node_tag.as_deref().ok_or("Missing option owner")?;
    if super::validation::option_level(name) != Some(level) {
        return Err(format!("{name}: option is not available at this level"));
    }
    let apply = |bag: &mut Bag| {
        insert(bag, level, &owner.label, "options", &[], |opts, table| {
            super::append(opts, "options", table, name, &fields, |_, _| Ok(()))
        })
        .map(|_| ())
    };
    if let Some(bag) = owner.value.as_bag_mut() {
        apply(bag)
    } else {
        let mut bag = source_bag();
        apply(&mut bag)?;
        owner.value = bag.into();
        Ok(())
    }
}

impl ConnectionBuilder<'_> {
    pub fn driver(&mut self, fields: Attributes) -> Result<(), String> {
        option(self.0, "driver", fields)
    }
}

impl DbBuilder<'_> {
    pub fn connection(
        &mut self,
        name: &str,
        mut fields: Attributes,
    ) -> Result<ConnectionBuilder<'_>, String> {
        fields.push(("name", name.into()));
        add(self.0, "connection", &fields).map(ConnectionBuilder)
    }
    pub fn extension(&mut self, name: &str, mut fields: Attributes) -> Result<(), String> {
        fields.push(("name", name.into()));
        add(self.0, "extension", &fields).map(|_| ())
    }

    /// Declare an option in this owner's scope.
    pub fn option(&mut self, name: &str, fields: Attributes) -> Result<(), String> {
        option(self.0, name, fields)
    }

    pub fn package(
        &mut self,
        name: &str,
        mut options: Attributes,
    ) -> Result<PackageBuilder<'_>, String> {
        options.push(("name", name.into()));
        add(self.0, "package", &options).map(PackageBuilder)
    }
}

impl PackageBuilder<'_> {
    /// Declare an option in this owner's scope.
    pub fn option(&mut self, name: &str, fields: Attributes) -> Result<(), String> {
        option(self.0, name, fields)
    }

    /// Declare a package-local type under options, as in Python options().type().
    pub fn column_type(
        &mut self,
        name: &str,
        dtype: &str,
        mut options: Attributes,
    ) -> Result<(), String> {
        options.push(("name", name.into()));
        options.push(("dtype", dtype.into()));
        add(self.0, "type", &options).map(|_| ())
    }

    pub fn table(
        &mut self,
        name: &str,
        mut options: Attributes,
    ) -> Result<TableBuilder<'_>, String> {
        options.push(("name", name.into()));
        let table = add(self.0, "table", &options)?;
        Ok(TableBuilder(ColumnDeclarations { table, group: None }))
    }
}

impl<'a> Deref for TableBuilder<'a> {
    type Target = ColumnDeclarations<'a>;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl DerefMut for TableBuilder<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}

impl TableBuilder<'_> {
    /// Declare an option in this owner's scope.
    pub fn option(&mut self, name: &str, fields: Attributes) -> Result<(), String> {
        option(self.0.table, name, fields)
    }

    /// Declare the sysFields option. SELECT model preparation expands its fields.
    pub fn sys_fields(&mut self, options: Attributes) -> Result<(), String> {
        add(self.0.table, "sysFields", &options).map(|_| ())
    }

    pub fn colgroup(
        &mut self,
        name: &str,
        mut options: Attributes,
    ) -> Result<ColumnDeclarations<'_>, String> {
        options.push(("name", name.into()));
        let table = &mut *self.0.table;
        let node = add(table, "colgroup", &options)?;
        let defaults = node
            .attrs
            .iter()
            .filter_map(|(key, value)| {
                let key = key.strip_prefix("col_")?;
                Some((key.to_owned(), json_data(value)?))
            })
            .collect();
        let count = ["columns", "virtual_columns", "composites"]
            .into_iter()
            .flat_map(|collection| members(table, collection))
            .filter_map(|node| attr(node, "group"))
            .filter(|group| {
                group
                    .rsplit_once('.')
                    .is_some_and(|(prefix, _)| prefix == name)
            })
            .count();
        Ok(ColumnDeclarations {
            table,
            group: Some(Group {
                name: name.into(),
                defaults,
                count,
            }),
        })
    }

    pub fn virtual_relation(&mut self, name: &str, mut options: Attributes) -> Result<(), String> {
        options.push(("name", name.into()));
        add(self.0.table, "virtualRelation", &options).map(|_| ())
    }

    /// Declare the collection that one or more steps of a relation path reach.
    ///
    /// `relation` selects the rows of each level, from the direct ones.
    /// `through` goes from a collected row to the next record of this table.
    /// Omit it when `relation` already leads to this table. Each row occurs
    /// once for an owner. Read the collection with `exists`, `count` or `sum`,
    /// or use it as the base of a [`virtual_relation`](Self::virtual_relation).
    ///
    /// ```
    /// # use asqueel::{declaration::ModelBuilder, kw};
    /// # let mut model = ModelBuilder::new();
    /// # let mut db = model.db("staff", kw! {}).unwrap();
    /// # let mut app = db.package("app", kw! {}).unwrap();
    /// let mut employee = app.table("employee", kw! {pkey:"id"}).unwrap();
    /// employee.column("id", kw! {dtype:"I"}).unwrap();
    /// employee.column("manager_id", kw! {dtype:"I"}).unwrap()
    ///     .relation("employee.id", kw! {relation_name:"subordinates"}).unwrap();
    /// employee.recursive_relation("ancestors", kw! {relation:"@manager_id"}).unwrap();
    /// employee.recursive_relation("descendants", kw! {relation:"@subordinates"}).unwrap();
    /// model.finish().unwrap();
    /// ```
    pub fn recursive_relation(
        &mut self,
        name: &str,
        mut options: Attributes,
    ) -> Result<(), String> {
        options.push(("name", name.into()));
        add(self.0.table, "recursiveRelation", &options).map(|_| ())
    }

    pub fn constraint(
        &mut self,
        name: &str,
        kind: &str,
        mut fields: Attributes,
    ) -> Result<(), String> {
        fields.push(("name", name.into()));
        fields.push(("constraint_type", kind.into()));
        add(self.0.table, "constraint", &fields).map(|_| ())
    }

    pub fn index(
        &mut self,
        columns: impl Into<Json>,
        mut options: Attributes,
    ) -> Result<(), String> {
        options.push(("columns", columns.into()));
        add(self.0.table, "index", &options).map(|_| ())
    }
}

impl ColumnDeclarations<'_> {
    fn declare(
        &mut self,
        tag: &str,
        name: &str,
        mut options: Attributes,
    ) -> Result<&mut BagNode, String> {
        let (base, dtype) = super::column_name(tag, name)?;
        options.push(("name", name.into()));
        let mut fields: Vec<(&str, Json)> = options;
        let mut new_member = false;
        if let Some(group) = &self.group {
            let section = match tag {
                "column" => "columns",
                "compositeColumn" => "composites",
                _ => "virtual_columns",
            };
            let path = format!("{section}.{base}");
            let existing = self.table.value.as_bag().and_then(|b| b.get_node(&path));
            let previous = existing.and_then(|n| attr(n, "group"));
            if previous.is_some_and(|s| !s.starts_with(&format!("{}.", group.name))) {
                return Err(format!("Conflicting column group for {name}"));
            }
            for (key, value) in &group.defaults {
                if super::allowed_field(tag, key)
                    && !(key == "dtype" && dtype.is_some())
                    && !existing.is_some_and(|n| n.attrs.contains_key(key))
                    && !fields.iter().any(|(field, _)| field == key)
                {
                    fields.push((key, value.clone()));
                }
            }
            new_member = previous.is_none();
            let ordinal = previous
                .map(str::to_owned)
                .unwrap_or_else(|| format!("{}.{:03}", group.name, group.count + 1));
            if let Some((_, value)) = fields.iter().find(|(key, _)| *key == "group") {
                if value.as_str() != Some(&ordinal) {
                    return Err(format!("Conflicting column group for {name}"));
                }
            } else {
                fields.push(("group", ordinal.into()));
            }
        }
        let node = add(self.table, tag, &fields)?;
        if let Some(group) = &mut self.group {
            let meta = node
                .attrs
                .entry("_meta".into())
                .or_insert_with(|| Value::Object(Default::default()));
            if let Value::Object(meta) = meta {
                meta.insert("colgroup".into(), group.name.clone().into());
            }
            if new_member {
                group.count += 1;
            }
        }
        Ok(node)
    }

    pub fn composite_column(
        &mut self,
        name: &str,
        columns: &str,
        mut options: Attributes,
    ) -> Result<ColumnBuilder<'_>, String> {
        options.push(("columns", columns.into()));
        self.declare("compositeColumn", name, options)
            .map(ColumnBuilder)
    }

    pub fn column(&mut self, name: &str, options: Attributes) -> Result<ColumnBuilder<'_>, String> {
        self.declare("column", name, options).map(ColumnBuilder)
    }

    /// Declare a Python application column as model metadata.
    pub fn computed_column(&mut self, name: &str, options: Attributes) -> Result<(), String> {
        self.declare("computedColumn", name, options).map(|_| ())
    }

    /// Attach a relation to a declared virtual column, without a physical FK.
    pub fn virtual_column(&mut self, name: &str) -> Result<ColumnBuilder<'_>, String> {
        self.table
            .value
            .as_bag_mut()
            .and_then(|b| b.get_node_mut(&format!("virtual_columns.{name}")))
            .filter(|n| n.label == name)
            .map(ColumnBuilder)
            .ok_or_else(|| format!("Unknown virtual column {name}"))
    }

    pub fn formula_column(
        &mut self,
        name: &str,
        formula: impl Into<Json>,
        mut options: Attributes,
    ) -> Result<(), String> {
        // Null leaves sql_formula out, for a column declared with a select mapping.
        let formula = formula.into();
        if !formula.is_null() {
            options.push(("sql_formula", formula));
        }
        self.declare("formulaColumn", name, options).map(|_| ())
    }

    pub fn sub_query_column(
        &mut self,
        name: &str,
        query: impl Into<Json>,
        mut options: Attributes,
    ) -> Result<(), String> {
        options.push(("query", query.into()));
        self.declare("subQueryColumn", name, options).map(|_| ())
    }

    pub fn bag_item_column(
        &mut self,
        name: &str,
        bag: &str,
        path: &str,
        mut options: Attributes,
    ) -> Result<(), String> {
        options.push(("bagcolumn", bag.into()));
        options.push(("itempath", path.into()));
        self.declare("bagItemColumn", name, options).map(|_| ())
    }

    pub fn alias_column(
        &mut self,
        name: &str,
        path: &str,
        mut options: Attributes,
    ) -> Result<(), String> {
        options.push(("relation_path", path.into()));
        self.declare("aliasColumn", name, options).map(|_| ())
    }
}

impl ColumnBuilder<'_> {
    pub fn relation(&mut self, target: &str, mut options: Attributes) -> Result<(), String> {
        options.push(("related_column", target.into()));
        add(self.0, "relation", &options).map(|_| ())
    }
}
