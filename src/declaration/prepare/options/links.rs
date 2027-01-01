//! Cross-table contributions after local keys and columns have been resolved.
use super::*;
use crate::declaration::lookup_table;
use indexmap::IndexMap;
pub(super) type Contributions = IndexMap<String, Vec<BagNode>>;
pub(super) fn table<'a>(source: &'a Bag, key: &str) -> Result<&'a BagNode, Error> {
    lookup_table(source, key)
        .map(|(_, t)| t)
        .ok_or_else(|| Error::UnknownTable(key.into()))
}
fn path(key: &str) -> String {
    format!("db.packages.{}", key.replace('.', ".tables."))
}
pub(super) fn reference(
    owner: &BagNode,
    master: &BagNode,
    name: &str,
    key: &str,
    inverse: &str,
) -> Result<BagNode, Error> {
    let pk = attr(master, "pkey").unwrap_or_default();
    let p = node(master, pk)
        .ok_or_else(|| Error::InvalidModel(format!("{key}: missing physical primary key")))?;
    let size = p.attrs.get("size");
    let dtype = match attr(p, "dtype") {
        Some("serial") => "L",
        Some("serial4") => "I",
        Some(ty) => ty,
        None if size.is_some() && inverse != "ltx_documents" => "A",
        None => "T",
    };
    let mut c = generated(owner, name, dtype, "", None)?;
    if let Some(size) = size {
        c.attrs.insert("size".into(), size.clone());
    }
    relation(&mut c, &format!("{key}.{pk}"), inverse)?;
    Ok(c)
}
pub(super) fn branch<'a>(parent: &'a mut BagNode, name: &str, tag: &str) -> &'a mut BagNode {
    if parent.value.is_null() {
        parent.value = source_bag().into()
    }
    let bag = parent.value.as_bag_mut().unwrap();
    if bag.get_node(name).is_none() {
        let mut n = BagNode::new(name, source_bag());
        n.node_tag = Some(tag.into());
        if matches!(tag, "table" | "package" | "column" | "index" | "extension") {
            n.attrs.insert("name".into(), name.into());
        }
        bag.append_node(n);
    }
    bag.get_node_mut(name).unwrap()
}
pub(super) fn declare(source: &mut Bag, spec: &BagNode, dialect: Dialect) -> Result<String, Error> {
    if dialect != Dialect::Postgres {
        return Err(Error::UnsupportedFeature(
            "fullText requires PostgreSQL".into(),
        ));
    }
    let key = attr(spec, "table").unwrap_or("_asql_.document");
    let (pkg, name) = key
        .split_once('.')
        .filter(|(_, name)| !name.contains('.'))
        .ok_or_else(|| {
            Error::InvalidModel("fullTextCatalog.table requires package.table".into())
        })?;
    identifier(pkg)?;
    identifier(name)?;
    identifier(attr(spec, "language").unwrap_or("simple"))?;
    let packages = branch(source.get_node_mut("db").unwrap(), "packages", "packages");
    let new = !children(packages).iter().any(|n| n.label == pkg);
    let package = branch(packages, pkg, "package");
    if new {
        package.attrs.insert("sqlschema".into(), pkg.into());
        package.attrs.insert("sqlprefix".into(), false.into());
    }
    let tables = branch(package, "tables", "tables");
    if !children(tables).iter().any(|n| n.label == name) {
        let t = branch(tables, name, "table");
        t.attrs.insert("pkey".into(), "id".into());
        let id = branch(branch(t, "columns", "columns"), "id", "column");
        id.attrs.insert("dtype".into(), "serial".into());
    }
    Ok(key.into())
}
fn catalog(
    source: &mut Bag,
    key: &str,
    extra: &mut Contributions,
    language: &str,
) -> Result<(Json, Json), Error> {
    let mut fields = vec![];
    let mut parents = std::collections::BTreeSet::new();
    let mut annotations = vec![];
    let catalog = table(source, key)?;
    let cols = extra.entry(key.into()).or_default();
    for name in [
        "source_fkey",
        "source_column",
        "document_language",
        "document_text",
        "name",
        "document_type",
        "document",
        "document_hash",
        "preprocess",
        "extraction_error",
        "extraction_ts",
        "document_tsv",
    ] {
        let dtype = match name {
            "extraction_ts" => "DHZ",
            "document_tsv" => "TSV",
            _ => "T",
        };
        let mut col = generated(catalog, name, dtype, "", None)?;
        if dtype == "T" {
            defaults(
                &mut col,
                json!({"notnull":matches!(name,"source_fkey"|"source_column"|"document_language")}),
            );
        }
        if name == "document_tsv" {
            defaults(&mut col, json!({"indexed":{"method":"gin"}}));
        }
        cols.push(col);
    }
    let mut links = IndexMap::new();
    for package in packages(source) {
        for t in members(package, "tables") {
            for opt in members(t, "options").iter().filter(|o| {
                enabled(o)
                    && o.node_tag.as_deref() == Some("fullText")
                    && attr(o, "mode") == Some("document")
            }) {
                let owner = format!("{}.{}", package.label, t.label);
                if owner == key {
                    return Err(Error::InvalidModel("Expected local or document mode; document requires fullTextCatalog() on the database".into()));
                }
                let mut link = |target: &str| -> Result<String, Error> {
                    let target_table = table(source, target)?;
                    let pk = attr(target_table, "pkey")
                        .filter(|p| node(target_table, p).is_some())
                        .ok_or_else(|| {
                            Error::InvalidModel(format!(
                                "{target}: document mode needs a single physical primary key"
                            ))
                        })?;
                    let name = format!("{}_{pk}", target.replace('.', "_"));
                    identifier(&name)?;
                    if links
                        .insert(name.clone(), target.to_owned())
                        .is_some_and(|s| s != target)
                    {
                        return Err(Error::InvalidModel(format!(
                            "Conflicting document references: {name}"
                        )));
                    }
                    Ok(name)
                };
                let fk = link(&owner)?;
                let field = attr(opt, "field").unwrap();
                let lang = attr(opt, "language")
                    .filter(|s| !s.is_empty())
                    .unwrap_or(language);
                fields.push(json!([fk, field, lang]));
                let mut meta = json!({"fts_source":fk,"fts_language":lang});
                if let Some(parent) = attr(opt, "maintable_pkey").filter(|s| !s.is_empty()) {
                    let target = node(t, parent)
                        .and_then(|c| {
                            children(c)
                                .iter()
                                .find(|r| r.node_tag.as_deref() == Some("relation"))
                        })
                        .and_then(|r| attr(r, "related_column"))
                        .and_then(|s| s.rsplit_once('.'))
                        .ok_or_else(|| {
                            Error::InvalidModel(format!(
                                "{owner}.{parent}: maintable_pkey requires a direct relation"
                            ))
                        })?;
                    let parent_key = qualified(&owner, target.0);
                    if table(source, &parent_key)
                        .ok()
                        .and_then(|t| attr(t, "pkey"))
                        != Some(target.1)
                    {
                        return Err(Error::InvalidModel(
                            "maintable_pkey must refer to the parent primary key".into(),
                        ));
                    }
                    if parent_key == owner {
                        return Err(Error::InvalidModel(
                            "The document parent must be a different table".into(),
                        ));
                    }
                    let pk = link(&parent_key)?;
                    parents.insert(pk.clone());
                    meta["fts_parent"] = json!(pk);
                }
                annotations.push((format!("{}.columns.{field}", path(&owner)), meta));
            }
        }
    }
    let targets = json!(links.iter().collect::<Vec<_>>());
    for (name, target) in links {
        let mut col = reference(
            catalog,
            table(source, &target)?,
            &name,
            &target,
            "ltx_documents",
        )?;
        let mut attrs = json!({"onUpdate_sql":"cascade"});
        if parents.contains(&name) {
            attrs["deferred"] = json!(true);
        } else {
            attrs["onDelete_sql"] = json!("cascade");
        }
        rel_attrs(&mut col, attrs)?;
        cols.push(col);
    }
    for (at, meta) in annotations {
        require(source.get_node_mut(&at).unwrap(), meta)?;
    }
    Ok((Json::Array(fields), targets))
}
fn qualified(owner: &str, target: &str) -> String {
    if target.contains('.') {
        target.into()
    } else {
        format!("{}.{target}", owner.split('.').next().unwrap())
    }
}
pub(super) fn finish(
    source: &mut Bag,
    spec: Option<(&str, &BagNode)>,
    linked: Vec<(String, String)>,
    mut generated_counts: IndexMap<String, usize>,
) -> Result<(), Error> {
    let mut extra = Contributions::new();
    if let Some((key, spec)) = spec {
        let (fields, links) = catalog(
            source,
            key,
            &mut extra,
            attr(spec, "language").unwrap_or("simple"),
        )?;
        let t = source.get_node_mut(&path(key)).unwrap();
        let mut sources = indexmap::IndexSet::new();
        for field in fields.as_array().unwrap() {
            sources.insert(field[0].as_str().unwrap().to_owned());
        }
        let mut mapping = serde_json::Map::new();
        for pair in links.as_array().unwrap() {
            mapping.insert(pair[0].as_str().unwrap().into(), pair[1].clone());
        }
        t.attrs
            .insert("fts_links".into(), Json::Object(mapping).into());
        t.attrs.insert("fts_fields".into(), fields.into());
        t.attrs.insert("fts_targets".into(), links.into());
        t.attrs.insert(
            "fts_catalog".into(),
            attr(spec, "language").unwrap_or("simple").into(),
        );
        let virt = vec![
            generated(t, "document_rank", "R", "", Some(json!("#TSRANK")))?,
            generated(
                t,
                "document_snippet",
                "T",
                "",
                Some(json!("#TSHEADLINE($document_text)")),
            )?,
            generated(
                t,
                "text_preview",
                "T",
                "",
                Some(json!("SUBSTRING($document_text, 1, 200)")),
            )?,
        ];
        // fullTextCatalog contributes fields at position="last". Keep other
        // cross-table contributions in their own insertion order below.
        append_generated(t, "columns", extra.shift_remove(key).unwrap_or_default());
        append_generated(t, "virtual_columns", virt);
        for fk in sources {
            index(
                t,
                &format!("{fk},source_column,document_language"),
                json!({"unique":true,"where":format!("(source_fkey = '{fk}'::text)")}),
            )?;
        }
    }
    for (owner, target) in linked {
        let key = qualified(&owner, &target);
        defaults(
            source.get_node_mut(&path(&owner)).unwrap(),
            json!({"hierarchical_linked_to":key}),
        );
        let t = table(source, &owner)?;
        let master = table(source, &key)
            .map_err(|_| Error::InvalidModel(format!("{owner}: unknown related table '{key}'")))?;
        let pk = attr(master, "pkey")
            .filter(|p| node(master, p).is_some())
            .ok_or_else(|| {
                Error::InvalidModel(format!(
                    "{owner}: linked hierarchy master needs a physical primary key"
                ))
            })?;
        let mut fk = reference(
            t,
            master,
            &format!("{}_{pk}", master.label),
            &key,
            &format!("{}s", t.label),
        )?;
        if let Some(label) = attr(master, "name_long") {
            fk.attrs.insert("name_long".into(), label.into());
        }
        defaults(&mut fk, json!({"group":"_"}));
        rel_attrs(
            &mut fk,
            json!({"deferred":true,"onDelete":"cascade","onDuplicate":false}),
        )?;
        extra.entry(owner.clone()).or_default().push(fk);
        let mut root = generated(master, &format!("root_{}_id", t.label), "A", "", None)?;
        root.attrs.insert("size".into(), "22".into());
        root.attrs.insert(
            "name_long".into(),
            format!("{} root", attr(t, "name_long").unwrap_or("None")).into(),
        );
        relation(&mut root, &format!("{owner}.id"), "")?;
        defaults(
            &mut root,
            json!({"onInserting":"insertLinkedHierarchicalRoot","onUpdating":"updateLinkedHierarchicalRoot"}),
        );
        rel_attrs(
            &mut root,
            json!({"one_one":"*","onDuplicate":false,"onDelete_sql":"setnull","deferred":true}),
        )?;
        extra.entry(key).or_default().push(root);
    }
    catalogs::expand(source, &mut extra)?;
    for (key, mut cols) in extra {
        let t = source.get_node_mut(&path(&key)).unwrap();
        let count = generated_counts.shift_remove(&key).unwrap_or_default();
        let mut ordered = members(t, "columns")[..count].to_vec();
        ordered.append(&mut cols);
        prepend(t, "columns", ordered);
        if flag(t, "atc_link") {
            index(t, "maintable_id,file_id", json!({"unique":true}))?;
        }
    }
    Ok(())
}
