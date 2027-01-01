//! Read-only, ordered access to a validated SQL model, independent of a connection.
use super::{
    attr, children, column_dtype, physical_keys, references::validated_recipe, table_name,
    ModelBuilder,
};
use crate::{relations::Relations, Dialect, Error, Table};
use genro_bag::{Bag, BagNode};
use indexmap::IndexMap;
use std::{ops::Deref, sync::OnceLock};

type Id = usize;

struct Entry {
    parent: Option<Id>,
    slot: usize,
    table: Option<Id>,
    children: Vec<Id>,
}

#[derive(Default)]
struct TableIndex {
    node: Id,
    fields: IndexMap<String, Id>,
    columns: Vec<Id>,
    virtuals: Vec<Id>,
    composites: Vec<Id>,
    indexes: IndexMap<String, Id>,
    constraints: IndexMap<String, Id>,
    relations: Vec<Id>,
    owners: IndexMap<String, Vec<Id>>,
    virtual_relations: IndexMap<String, Id>,
}

#[derive(Default)]
struct Index {
    nodes: IndexMap<String, Entry>,
    packages: IndexMap<String, Id>,
    extensions: IndexMap<String, Id>,
    tables: IndexMap<String, TableIndex>,
    relations: Vec<Id>,
}

impl Index {
    // Store positions into one immutable Bag, never copies of subtrees.
    fn collect(&mut self, bag: &Bag, parent: Option<Id>, package: &str, table: Option<Id>) {
        for (slot, n) in bag.nodes().iter().enumerate() {
            let id = self.nodes.len();
            let path = parent.map_or_else(
                || n.label.clone(),
                |p| format!("{}.{}", self.nodes.get_index(p).unwrap().0, n.label),
            );
            let tag = n.node_tag.as_deref().unwrap_or_default();
            let package = if tag == "package" { &n.label } else { package };
            let table = if tag == "table" {
                let key = format!("{package}.{}", n.label);
                let (idx, _) = self.tables.insert_full(
                    key,
                    TableIndex {
                        node: id,
                        ..Default::default()
                    },
                );
                Some(idx)
            } else {
                table
            };
            self.nodes.insert(
                path,
                Entry {
                    parent,
                    slot,
                    table,
                    children: vec![],
                },
            );
            if let Some(p) = parent {
                self.nodes[p].children.push(id);
            }
            match tag {
                "package" => {
                    self.packages.insert(n.label.clone(), id);
                }
                "extension" => {
                    self.extensions.insert(n.label.clone(), id);
                }
                _ => {}
            }
            if let Some(t) = table {
                let idx = &mut self.tables[t];
                match tag {
                    "constraint" => {
                        idx.constraints.insert(n.label.clone(), id);
                    }
                    "index" => {
                        idx.indexes.insert(n.label.clone(), id);
                    }
                    "relation" => {
                        let p = self.nodes.get_index(parent.unwrap()).unwrap().0;
                        let owner = p.rsplit('.').next().unwrap();
                        self.relations.push(id);
                        idx.relations.push(id);
                        idx.owners.entry(owner.into()).or_default().push(id);
                    }
                    "virtualRelation" | "recursiveRelation" => {
                        if let Some(name) = attr(n, "name") {
                            idx.virtual_relations.insert(name.into(), id);
                        }
                    }
                    "column" | "compositeColumn" | "aliasColumn" | "formulaColumn"
                    | "subQueryColumn" | "computedColumn" | "bagItemColumn" => {
                        idx.fields.insert(n.label.clone(), id);
                        match tag {
                            "column" => idx.columns.push(id),
                            "compositeColumn" => idx.composites.push(id),
                            _ => idx.virtuals.push(id),
                        }
                    }
                    _ => {}
                }
            }
            if let Some(b) = n.value.as_bag() {
                self.collect(b, Some(id), package, table);
            }
        }
    }
}

/// A snapshot of one prepared model. All iterators follow source order.
/// No database connection, DDL, or application provider is required.
pub struct SqlModelCatalog {
    source: Bag,
    index: Index,
    dialect: Dialect,
    schema: &'static str,
    navigation: OnceLock<Relations>,
}

impl ModelBuilder {
    /// Consume the declaration and expose the model after expansion and validation.
    pub fn finish_catalog(self) -> Result<SqlModelCatalog, String> {
        let source = match validated_recipe(&self.0)? {
            std::borrow::Cow::Owned(b) => b,
            std::borrow::Cow::Borrowed(_) => self.0,
        };
        SqlModelCatalog::index(source)
    }
}

impl SqlModelCatalog {
    /// Prepare a snapshot without changing the caller's recipe.
    pub fn new(source: &Bag) -> Result<Self, String> {
        Self::index(validated_recipe(source)?.into_owned())
    }
    fn index(mut source: Bag) -> Result<Self, String> {
        super::metadata::compact(&mut source);
        let (dialect, schema) = crate::source_dialect(&source).map_err(|e| e.to_string())?;
        let mut index = Index::default();
        index.collect(&source, None, "", None);
        Ok(Self {
            source,
            index,
            dialect,
            schema,
            navigation: OnceLock::new(),
        })
    }
    /// Compact snapshot. Read effective metadata with [CatalogNode::meta].
    /// Use [Self::expanded_source] for consumers of inline grammar defaults.
    pub fn source(&self) -> &Bag {
        &self.source
    }
    pub fn dialect(&self) -> Dialect {
        self.dialect
    }
    pub fn database(&self) -> CatalogNode<'_> {
        self.at(0)
    }
    pub fn db_name(&self) -> Option<&str> {
        attr(self.database().node(), "name")
    }
    fn at(&self, id: Id) -> CatalogNode<'_> {
        CatalogNode { catalog: self, id }
    }
    pub fn node(&self, path: &str) -> Option<CatalogNode<'_>> {
        self.index.nodes.get_index_of(path).map(|id| self.at(id))
    }
    pub fn nodes(&self) -> impl ExactSizeIterator<Item = CatalogNode<'_>> {
        (0..self.index.nodes.len()).map(|i| self.at(i))
    }
    pub fn packages(&self) -> impl ExactSizeIterator<Item = CatalogNode<'_>> {
        self.index.packages.values().map(|&id| self.at(id))
    }
    pub fn package(&self, name: &str) -> Option<CatalogNode<'_>> {
        self.index.packages.get(name).map(|&i| self.at(i))
    }
    pub fn extensions(&self) -> impl ExactSizeIterator<Item = CatalogNode<'_>> {
        self.index.extensions.values().map(|&id| self.at(id))
    }
    pub fn extension(&self, name: &str) -> Option<CatalogNode<'_>> {
        self.index.extensions.get(name).map(|&i| self.at(i))
    }
    pub fn tables(&self) -> impl ExactSizeIterator<Item = CatalogTable<'_>> {
        (0..self.index.tables.len()).map(|id| CatalogTable { catalog: self, id })
    }
    /// Look up a logical package.table name regardless of physical prefixes.
    pub fn table(&self, key: &str) -> Option<CatalogTable<'_>> {
        self.index
            .tables
            .get_index_of(key)
            .map(|id| CatalogTable { catalog: self, id })
    }
    pub fn relations(&self) -> impl ExactSizeIterator<Item = CatalogNode<'_>> {
        self.index.relations.iter().map(|&i| self.at(i))
    }
}

/// Immutable node with its location in the catalog.
#[derive(Clone, Copy)]
pub struct CatalogNode<'a> {
    catalog: &'a SqlModelCatalog,
    id: Id,
}
impl<'a> CatalogNode<'a> {
    pub fn path(self) -> &'a str {
        self.catalog.index.nodes.get_index(self.id).unwrap().0
    }
    pub fn parent(self) -> Option<Self> {
        self.catalog.index.nodes[self.id]
            .parent
            .map(|i| self.catalog.at(i))
    }
    pub fn children(self) -> impl ExactSizeIterator<Item = Self> + 'a {
        self.catalog.index.nodes[self.id]
            .children
            .iter()
            .map(move |&i| self.catalog.at(i))
    }
    pub fn table(self) -> Option<CatalogTable<'a>> {
        self.catalog.index.nodes[self.id]
            .table
            .map(|id| CatalogTable {
                catalog: self.catalog,
                id,
            })
    }
    pub fn node(self) -> &'a BagNode {
        let nodes = match self.parent() {
            None => self.catalog.source.nodes(),
            Some(p) => children(p.node()),
        };
        &nodes[self.catalog.index.nodes[self.id].slot]
    }
    /// Physical columns use the compiler's default dtype when omitted.
    pub fn dtype(self) -> Option<&'a str> {
        let n = self.node();
        if n.node_tag.as_deref() == Some("column") {
            Some(column_dtype(n))
        } else {
            attr(n, "dtype")
        }
    }
}
impl Deref for CatalogNode<'_> {
    type Target = BagNode;
    fn deref(&self) -> &BagNode {
        self.node()
    }
}

/// One step along a registered forward or inverse relation.
pub struct RelationStep<'a> {
    pub target: CatalogTable<'a>,
    pub origin_keys: &'a [String],
    pub target_keys: &'a [String],
    pub forward: bool,
    pub many: bool,
    pub switches_store: bool,
    pub condition: Option<&'a str>,
    pub insensitive: bool,
}

/// Table metadata, including generated fields and physical constraints.
#[derive(Clone, Copy)]
pub struct CatalogTable<'a> {
    catalog: &'a SqlModelCatalog,
    id: Id,
}
impl<'a> CatalogTable<'a> {
    fn index(self) -> &'a TableIndex {
        &self.catalog.index.tables[self.id]
    }
    pub fn key(self) -> &'a str {
        self.catalog.index.tables.get_index(self.id).unwrap().0
    }
    pub fn node(self) -> CatalogNode<'a> {
        self.catalog.at(self.index().node)
    }
    pub fn sql_name(self) -> (&'a str, String) {
        let table = self.node();
        let package = table.parent().unwrap().parent().unwrap();
        table_name(package.node(), table.node(), self.catalog.schema)
    }
    pub fn primary_key(self) -> Option<&'a str> {
        attr(self.node().node(), "pkey")
    }
    pub fn physical_keys(self) -> Vec<String> {
        physical_keys(self.node().node())
    }
    fn entries(self, ids: &'a [Id]) -> impl ExactSizeIterator<Item = CatalogNode<'a>> + 'a {
        ids.iter().map(move |&i| self.catalog.at(i))
    }
    fn named(
        self,
        ids: &'a IndexMap<String, Id>,
    ) -> impl ExactSizeIterator<Item = CatalogNode<'a>> + 'a {
        ids.values().map(move |&i| self.catalog.at(i))
    }
    pub fn fields(self) -> impl ExactSizeIterator<Item = CatalogNode<'a>> + 'a {
        self.named(&self.index().fields)
    }
    pub fn field(self, name: &str) -> Option<CatalogNode<'a>> {
        self.index().fields.get(name).map(|&i| self.catalog.at(i))
    }
    pub fn columns(self) -> impl ExactSizeIterator<Item = CatalogNode<'a>> + 'a {
        self.entries(&self.index().columns)
    }
    pub fn virtual_columns(self) -> impl ExactSizeIterator<Item = CatalogNode<'a>> + 'a {
        self.entries(&self.index().virtuals)
    }
    pub fn composites(self) -> impl ExactSizeIterator<Item = CatalogNode<'a>> + 'a {
        self.entries(&self.index().composites)
    }
    pub fn indexes(self) -> impl ExactSizeIterator<Item = CatalogNode<'a>> + 'a {
        self.named(&self.index().indexes)
    }
    pub fn index_named(self, name: &str) -> Option<CatalogNode<'a>> {
        self.index().indexes.get(name).map(|&i| self.catalog.at(i))
    }
    pub fn constraints(self) -> impl ExactSizeIterator<Item = CatalogNode<'a>> + 'a {
        self.named(&self.index().constraints)
    }
    pub fn constraint(self, name: &str) -> Option<CatalogNode<'a>> {
        self.index()
            .constraints
            .get(name)
            .map(|&i| self.catalog.at(i))
    }
    pub fn relations(self) -> impl ExactSizeIterator<Item = CatalogNode<'a>> + 'a {
        self.entries(&self.index().relations)
    }
    pub fn relations_for(self, field: &str) -> impl ExactSizeIterator<Item = CatalogNode<'a>> + 'a {
        self.entries(self.index().owners.get(field).map_or(&[], Vec::as_slice))
    }
    pub fn virtual_relations(self) -> impl ExactSizeIterator<Item = CatalogNode<'a>> + 'a {
        self.named(&self.index().virtual_relations)
    }
    pub fn virtual_relation(self, name: &str) -> Option<CatalogNode<'a>> {
        self.index()
            .virtual_relations
            .get(name)
            .map(|&i| self.catalog.at(i))
    }
    /// Open a compiler table without expanding or validating the source again.
    pub fn query_table(self) -> Result<Table, Error> {
        Table::from_prepared(
            self.catalog.source(),
            self.key(),
            self.catalog.dialect,
            self.catalog.schema,
        )
    }
    /// Follow a key or inverse name, with an optional leading @.
    /// Virtual collection declarations are available via Self::virtual_relations.
    pub fn follow(self, name: &str) -> Result<RelationStep<'a>, Error> {
        let cache = &self.catalog.navigation;
        if cache.get().is_none() {
            let _ = cache.set(self.query_table()?.relations);
        }
        let nav = cache.get().expect("registered relation graph");
        let edge = nav.lookup(self.key(), name.strip_prefix('@').unwrap_or(name))?;
        let target = self
            .catalog
            .table(&edge.target.table)
            .ok_or_else(|| Error::UnknownTable(edge.target.table.clone()))?;
        Ok(RelationStep {
            target,
            origin_keys: edge.origin.keys(),
            target_keys: edge.target.keys(),
            forward: edge.forward,
            many: edge.many,
            switches_store: edge.switches_store,
            condition: edge.condition,
            insensitive: edge.insensitive,
        })
    }
}
