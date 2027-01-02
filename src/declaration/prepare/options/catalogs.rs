//! Option-owned tables and foreign keys used by SELECT resolution.
use super::{
    links::{branch, reference, table, Contributions},
    *,
};

fn internal(source: &mut Bag) -> Result<&mut BagNode, Error> {
    let pkgs = branch(source.get_node_mut("db").unwrap(), "packages", "packages");
    let new = !children(pkgs).iter().any(|p| p.label == "_asql_");
    let pkg = branch(pkgs, "_asql_", "package");
    if new {
        pkg.attrs.insert("sqlschema".into(), "_asql_".into());
        pkg.attrs.insert("sqlprefix".into(), false.into());
    }
    if attr(pkg, "sqlschema") != Some("_asql_") || pkg.attrs.get("sqlprefix") != Some(&false.into())
    {
        return Err(Error::InvalidModel(
            "expected the unprefixed _asql_ schema".into(),
        ));
    }
    Ok(branch(pkg, "tables", "tables"))
}

pub(super) fn catalog<'a>(
    source: &'a mut Bag,
    name: &str,
    pk: &str,
    fields: &[(&str, &str)],
) -> Result<&'a mut BagNode, Error> {
    let tables = internal(source)?;
    // Python contributes cachedFetch columns to an existing table, including
    // a prepared TYTX model. Numbering and attachments reserve their names.
    if !matches!(name, "_asql_cached_fetch" | "days")
        && children(tables).iter().any(|t| t.label == name)
    {
        return Err(Error::InvalidModel(format!("reserved table _asql_.{name}")));
    }
    let t = branch(tables, name, "table");
    t.attrs.insert("pkey".into(), pk.into());
    let cols = branch(t, "columns", "columns");
    for &(field, ty) in fields {
        branch(cols, field, "column")
            .attrs
            .insert("dtype".into(), ty.into());
    }
    Ok(t)
}

pub(super) fn cache(source: &mut Bag) -> Result<(), Error> {
    let cache = catalog(
        source,
        "_asql_cached_fetch",
        "id",
        &[
            ("id", "A"),
            ("owner", "A"),
            ("name", "A"),
            ("tablename", "A"),
            ("sqlschema", "A"),
            ("sqltable", "A"),
            ("rowcount", "L"),
            ("created", "DHZ"),
            ("user", "A"),
            ("sort_sqltable", "A"),
            ("sort_order_by", "T"),
            ("search_seed", "T"),
            ("projection", "T"),
        ],
    )?;
    defaults(
        branch(branch(cache, "columns", "columns"), "owner", "column"),
        json!({"indexed":true}),
    );
    Ok(())
}

pub(super) fn declare(source: &mut Cow<'_, Bag>, dialect: Dialect) -> Result<(), Error> {
    let mut parents = vec![];
    for pkg in packages(source) {
        for t in members(pkg, "tables") {
            if option(t, "attachments").is_some() {
                parents.push((pkg.label.clone(), t.label.clone()));
            }
        }
    }
    if parents.is_empty() {
        return Ok(());
    }
    if dialect != Dialect::Postgres {
        return Err(Error::UnsupportedFeature(
            "attachments requires PostgreSQL".into(),
        ));
    }
    // A prepared Python model carries both sides of the generated link.
    // A table with the reserved name alone is not evidence of preparation.
    let mut expanded = true;
    for (pkg, name) in parents {
        let key = format!("{name}_atc");
        let parent = table(source, &format!("{pkg}.{name}"))?;
        expanded &= attr(parent, "atc_attachmenttable") == Some(format!("{pkg}.{key}").as_str());
        source
            .to_mut()
            .get_node_mut(&format!("db.packages.{pkg}.tables.{name}"))
            .unwrap()
            .attrs
            .insert("atc_attachmenttable".into(), format!("{pkg}.{key}").into());
        let tables = source
            .to_mut()
            .get_node_mut(&format!("db.packages.{pkg}.tables"))
            .unwrap();
        let child = branch(tables, &key, "table");
        expanded &= flag(child, "atc_link");
        child.attrs.insert("atc_link".into(), true.into());
        if attr(child, "pkey").is_some_and(|k| k != "id") {
            return Err(Error::InvalidModel(format!(
                "{pkg}.{key}: attachments requires primary key id"
            )));
        }
        if option(child, "attachments").is_some() {
            return Err(Error::InvalidModel(format!(
                "{pkg}.{key}: recursive attachments"
            )));
        }
        let opts = branch(child, "options", "options");
        let sys = branch(opts, "sysFields", "sysFields");
        if !enabled(sys) || sys.attrs.get("id") == Some(&false.into()) {
            return Err(Error::InvalidModel(format!(
                "{pkg}.{key}: attachments needs sysFields with id"
            )));
        }
        let new = !children(opts).iter().any(|o| o.label == "counter");
        let counter = branch(opts, "counter", "counter");
        if new {
            counter.attrs.insert("scope".into(), "maintable_id".into());
        }
        if !enabled(counter) || attr(counter, "scope") != Some("maintable_id") {
            return Err(Error::InvalidModel(format!(
                "{pkg}.{key}: expected a counter scoped to maintable_id"
            )));
        }
        if attr(counter, "field").unwrap_or("_row_count") != "_row_count" {
            return Err(Error::InvalidModel(format!(
                "{pkg}.{key}: attachments requires the _row_count counter"
            )));
        }
        child
            .attrs
            .entry("caption_field".into())
            .or_insert("description".into());
        child
            .attrs
            .entry("rowcaption".into())
            .or_insert("$description".into());
    }
    let fields = [
        ("filepath", "T"),
        ("external_url", "T"),
        ("filepath_original_name", "T"),
        ("filepath_hash", "T"),
        ("mimetype", "T"),
        ("text_content", "T"),
        ("size", "L"),
        ("info", "X"),
        ("is_foreign_document", "B"),
        ("ref_count", "L"),
        ("orphan_since", "DHZ"),
        ("deleting", "B"),
        ("last_attempt", "DHZ"),
    ];
    if let Some(pkg) = packages(source).iter().find(|p| p.label == "_asql_") {
        if attr(pkg, "sqlschema") != Some("_asql_")
            || pkg.attrs.get("sqlprefix") != Some(&false.into())
        {
            return Err(Error::InvalidModel(
                "attachments requires the unprefixed _asql_ schema".into(),
            ));
        }
        if let Some(files) = members(pkg, "tables")
            .iter()
            .find(|t| t.label == "attachment_file")
        {
            if expanded
                && attr(files, "pkey") == Some("id")
                && option(files, "sysFields")
                    .is_some_and(|sys| sys.attrs.get("ldel") == Some(&false.into()))
                && fields.iter().all(|(name, dtype)| {
                    node(files, name).and_then(|c| attr(c, "dtype")) == Some(*dtype)
                })
            {
                return Ok(());
            }
            return Err(Error::InvalidModel(
                "attachments reserves _asql_.attachment_file".into(),
            ));
        }
    }
    let files = catalog(source.to_mut(), "attachment_file", "id", &fields)?;
    let cols = files
        .value
        .as_bag_mut()
        .unwrap()
        .pop_node("columns")
        .unwrap();
    branch(
        branch(files, "options", "options"),
        "sysFields",
        "sysFields",
    )
    .attrs
    .insert("ldel".into(), false.into());
    files.value.as_bag_mut().unwrap().append_node(cols);
    let columns = branch(files, "columns", "columns");
    for (name, attrs) in [
        ("external_url", json!({"unmodifiable":true})),
        ("last_attempt", json!({"readOnly":true})),
        ("filepath", json!({"unique":true,"unmodifiable":true})),
        (
            "is_foreign_document",
            json!({"notnull":true,"unmodifiable":true,"sql_default":"true"}),
        ),
        (
            "ref_count",
            json!({"notnull":true,"readOnly":true,"sql_default":"0"}),
        ),
        ("orphan_since", json!({"readOnly":true,"indexed":true})),
        (
            "deleting",
            json!({"notnull":true,"readOnly":true,"sql_default":"false"}),
        ),
    ] {
        require(branch(columns, name, "column"), attrs)?;
    }
    Ok(())
}

pub(super) fn expand(source: &Bag, extra: &mut Contributions) -> Result<(), Error> {
    for pkg in packages(source) {
        for t in members(pkg, "tables") {
            let owner = format!("{}.{}", pkg.label, t.label);
            if let Some(spec) = option(t, "attachments") {
                let key = format!("{owner}_atc");
                let child = table(source, &key)?;
                let Some(pk) = attr(t, "pkey").and_then(|pk| node(t, pk)) else {
                    return Err(Error::InvalidModel(format!(
                        "{owner}: attachments requires a single physical primary key"
                    )));
                };
                let required =
                    |field: &str, attribute: &str, expected: Value| -> Result<(), Error> {
                        if node(child, field)
                            .and_then(|col| col.attrs.get(attribute))
                            .is_some_and(|v| !v.is_null() && v != &expected)
                        {
                            return Err(Error::InvalidModel(format!(
                                "{key}.{field}: conflicts with option {attribute}"
                            )));
                        }
                        Ok(())
                    };
                required("maintable_id", "notnull", true.into())?;
                if let Some(size) = pk.attrs.get("size") {
                    required("maintable_id", "size", size.clone())?;
                }
                required("file_id", "size", "22".into())?;
                required("file_id", "notnull", true.into())?;
                required("file_id", "sqlname", "file_id".into())?;
                let cols = extra.entry(key.clone()).or_default();
                let mut master = reference(child, t, "maintable_id", &owner, "atc_attachments")?;
                master.attrs.insert("notnull".into(), true.into());
                rel_attrs(
                    &mut master,
                    json!({"onDuplicate":false,"onDelete_sql":"cascade","onUpdate_sql":"cascade","onDelete":"cascade","deferred":true}),
                )?;
                cols.push(master);
                let mut file = generated(child, "file_id", "A", "", None)?;
                file.attrs.insert("size".into(), "22".into());
                file.attrs.insert("notnull".into(), true.into());
                file.attrs.insert("sqlname".into(), "file_id".into());
                relation(
                    &mut file,
                    "_asql_.attachment_file.id",
                    &format!("{}_links", key.replace('.', "_")),
                )?;
                rel_attrs(
                    &mut file,
                    json!({"onDelete_sql":"restrict","onUpdate_sql":"restrict","deferred":false}),
                )?;
                cols.push(file);
                cols.push(generated(child, "description", "T", "", None)?);
                cols.push(generated(child, "info", "X", "", None)?);
                if let Some(types) = attr(spec, "types").filter(|s| !s.is_empty()) {
                    let mut ty = generated(child, "atc_type", "T", "", None)?;
                    ty.attrs.insert("values".into(), types.into());
                    cols.push(ty);
                }
                if flag(spec, "download") {
                    cols.push(generated(child, "atc_download", "B", "", None)?);
                }
            }
        }
    }
    for pkg in packages(source) {
        for t in members(pkg, "tables") {
            let Some(spec) = option(t, "relidx") else {
                continue;
            };
            let owner = format!("{}.{}", pkg.label, t.label);
            let name = attr(spec, "relation").unwrap_or("").trim_start_matches('@');
            let col = extra
                .get(&owner)
                .and_then(|list| list.iter().find(|c| c.label == name))
                .or_else(|| node(t, name));
            let relations: Vec<_> = col
                .into_iter()
                .flat_map(children)
                .filter(|n| n.node_tag.as_deref() == Some("relation"))
                .collect();
            let [rel] = relations.as_slice() else {
                return Err(Error::InvalidModel(format!(
                    "{owner}: relidx needs a column with one direct relation: {name}"
                )));
            };
            let (target, _) = attr(rel, "related_column")
                .and_then(|s| s.rsplit_once('.'))
                .ok_or_else(|| Error::InvalidModel(format!("{owner}: invalid relidx target")))?;
            let master = if target.contains('.') {
                target.to_owned()
            } else {
                format!("{}.{target}", pkg.label)
            };
            table(source, &master)?;
            let key = format!("{master}_xtd");
            let xtd = table(source, &key)?;
            extra.entry(owner.clone()).or_default().push(generated(
                t,
                attr(spec, "field").unwrap_or("_relidx"),
                "L",
                "Rel.Idx",
                None,
            )?);
            defaults(
                extra.get_mut(&owner).unwrap().last_mut().unwrap(),
                json!({"group":group(t),"onInserting":"setRelidx"}),
            );
            let mut count = generated(
                xtd,
                &format!("{}_relidx", owner.replace('.', "_")),
                "L",
                "",
                None,
            )?;
            count.attrs.insert(
                "name_long".into(),
                format!("{} relidx count", attr(t, "name_long").unwrap_or("None")).into(),
            );
            extra.entry(key).or_default().push(count);
        }
    }
    Ok(())
}
