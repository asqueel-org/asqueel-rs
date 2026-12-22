//! Imperative handles over the same SqlSourceBag used by the declarative macro.
use super::{attr, insert, members, scalar_json, source_bag, validate_references, GRAMMAR};
use genro_bag::{Bag, BagNode, Value};
use genro_toolbox::Kwargs;
use serde_json::Value as Json;
use std::ops::{Deref, DerefMut};

type Attributes = Kwargs<Json>;

pub struct ModelBuilder(Bag);
pub struct DbBuilder<'a>(&'a mut BagNode);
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
        Self(source_bag())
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
    if name != "reset" && super::validation::option_level(name) != Some(level) {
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

impl DbBuilder<'_> {
    /// Declare an option in this owner's scope.
    pub fn option(&mut self, name: &str, fields: Attributes) -> Result<(), String> {
        option(self.0, name, fields)
    }

    /// Remove every declaration of an option before applying defaults.
    pub fn reset_option(&mut self, name: &str) -> Result<(), String> {
        self.option("reset", vec![("name", name.into())])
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

    /// Remove every declaration of an option before applying defaults.
    pub fn reset_option(&mut self, name: &str) -> Result<(), String> {
        self.option("reset", vec![("name", name.into())])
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

    /// Remove every declaration of an option before applying defaults.
    pub fn reset_option(&mut self, name: &str) -> Result<(), String> {
        self.option("reset", vec![("name", name.into())])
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
                match value {
                    Value::Scalar(v) => Some((key.to_owned(), scalar_json(v)?)),
                    _ => None,
                }
            })
            .collect();
        let count = ["columns", "virtual_columns"]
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

    pub fn index(&mut self, columns: &str, mut options: Attributes) -> Result<(), String> {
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
        if let Some(group) = &self.group {
            let section = if tag == "column" {
                "columns"
            } else {
                "virtual_columns"
            };
            let path = format!("{section}.{name}");
            let existing = self.table.value.as_bag().and_then(|b| b.get_node(&path));
            if let Some(old) = existing {
                if old.node_tag.as_deref() != Some(tag)
                    || attr(old, "group")
                        .and_then(|s| s.rsplit_once('.'))
                        .map(|(g, _)| g)
                        != Some(&group.name)
                    || options
                        .iter()
                        .any(|(key, v)| old.attrs.get(*key) != Some(&Value::from(v.clone())))
                {
                    return Err(format!("Conflicting column group for {name}"));
                }
                return Ok(self
                    .table
                    .value
                    .as_bag_mut()
                    .unwrap()
                    .get_node_mut(&path)
                    .unwrap());
            }
        }
        options.push(("name", name.into()));
        let mut fields: Vec<(&str, Json)> = options;
        if let Some(group) = &self.group {
            for (key, value) in &group.defaults {
                if super::allowed_field(tag, key) && !fields.iter().any(|(field, _)| field == key) {
                    fields.push((key, value.clone()));
                }
            }
            let ordinal = format!("{}.{:03}", group.name, group.count + 1);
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
            group.count += 1;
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
