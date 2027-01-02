//! Model option expansion in the same order as model_expansion.py.
mod catalogs;
mod days;
mod links;
mod metadata;
mod numbering;
use super::*;
use crate::declaration::json_data;
use metadata::{declaration_defaults, index, rel_attrs, require};
pub(super) use metadata::{defaults, group};
use serde_json::{json, Value as Json};
use sha2::{Digest, Sha256};

fn identifier(name: &str) -> Result<(), Error> {
    if name.is_empty()
        || name.len() > 63
        || name
            .bytes()
            .enumerate()
            .any(|(i, b)| !(b == b'_' || b.is_ascii_lowercase() || i > 0 && b.is_ascii_digit()))
    {
        return Err(Error::InvalidModel(format!(
            "Invalid full-text identifier: '{name}'"
        )));
    }
    Ok(())
}
fn embedding_identifier(name: &str) -> Result<(), Error> {
    identifier(name)
        .map_err(|_| Error::InvalidModel(format!("Invalid embedding identifier: '{name}'")))
}
fn enabled(n: &BagNode) -> bool {
    n.attrs.get("enabled") != Some(&false.into())
}
fn option<'a>(t: &'a BagNode, key: &str) -> Option<&'a BagNode> {
    members(t, "options")
        .iter()
        .find(|n| n.label == key && enabled(n))
}
fn flag(n: &BagNode, k: &str) -> bool {
    n.attrs.get(k) == Some(&true.into())
}
fn node<'a>(t: &'a BagNode, field: &str) -> Option<&'a BagNode> {
    members(t, "columns").iter().find(|n| n.label == field)
}
fn generated(
    t: &BagNode,
    name: &str,
    dtype: &str,
    label: &str,
    formula: Option<Json>,
) -> Result<BagNode, Error> {
    let mut n = add(
        t,
        &t.label,
        name,
        dtype,
        label,
        formula.map(Into::into),
        None,
    )?;
    if label.is_empty() && node(t, name).and_then(|c| attr(c, "name_long")).is_none() {
        n.attrs.shift_remove("name_long");
    }
    Ok(n)
}
fn relation(col: &mut BagNode, target: &str, inverse: &str) -> Result<(), Error> {
    if let Some(old) = children(col)
        .iter()
        .find(|n| n.node_tag.as_deref() == Some("relation"))
    {
        if !inverse.is_empty() && attr(old, "relation_name").is_some_and(|v| v != inverse) {
            return Err(Error::InvalidModel(format!(
                "{}: conflicting relation relation_name",
                col.label
            )));
        }
        if attr(old, "related_column").is_some_and(|s| {
            s == target || target.strip_suffix(s).is_some_and(|p| p.ends_with('.'))
        }) {
            let label = old.label.clone();
            let rel = col
                .value
                .as_bag_mut()
                .unwrap()
                .get_node_mut(&label)
                .unwrap();
            rel.attrs.insert("related_column".into(), target.into());
            if !inverse.is_empty() {
                rel.attrs.insert("relation_name".into(), inverse.into());
            }
            return Ok(());
        }
        return Err(Error::InvalidModel(format!(
            "{}: conflicting generated relation",
            col.label
        )));
    }
    let mut rel = BagNode::new("relation_0", Value::default());
    rel.node_tag = Some("relation".into());
    rel.attrs.insert("related_column".into(), target.into());
    if !inverse.is_empty() {
        rel.attrs.insert("relation_name".into(), inverse.into());
    }
    if col.value.is_null() {
        col.value = source_bag().into();
    }
    col.value.as_bag_mut().unwrap().append_node(rel);
    Ok(())
}
fn hierarchy(
    t: &mut BagNode,
    key: &str,
    h: &BagNode,
    counter: Option<&BagNode>,
    cols: &mut Vec<BagNode>,
    virt: &mut Vec<BagNode>,
) -> Result<(), Error> {
    if h.attrs.get("depth").is_some_and(|v| !v.is_null()) {
        return Err(Error::UnsupportedFeature(format!(
            "{key}: hierarchical depth is not available in this release"
        )));
    }
    let id = cols
        .iter()
        .find(|c| c.label == "id")
        .or_else(|| node(t, "id"));
    if attr(t, "pkey") != Some("id") || id.and_then(|c| attr(c, "size")) != Some("22") {
        return Err(Error::InvalidModel(format!(
            "{key}: hierarchical requires id size 22 as primary key, as in legacy"
        )));
    }
    let grp = group(t).to_owned();
    if let Some(caption) = attr(h, "caption_field").filter(|c| !c.is_empty()) {
        defaults(t, json!({"caption_field":caption}));
    }
    let parent = attr(h, "parent").unwrap_or("parent_id");
    for (name, label, inverse) in [
        (parent, "Parent id", "_children"),
        ("root_id", "", "_grandchildren"),
    ] {
        if inverse == "_grandchildren" && !flag(h, "root_id") {
            continue;
        }
        let mut c = generated(t, name, "A", label, None)?;
        require(&mut c, json!({"size":"22"}))?;
        relation(&mut c, &format!("{key}.id"), inverse)?;
        if inverse == "_children" {
            defaults(
                &mut c,
                json!({"group":"*","onInserting":"hierarchical_before","onUpdating":"hierarchical_before","onUpdated":"hierarchical_after"}),
            );
            rel_attrs(
                &mut c,
                json!({"deferred":true,"onDelete":"cascade","one_name":"!![en]Parent","many_name":"!![en]Children","one_group":grp,"many_group":grp}),
            )?;
        } else {
            defaults(
                &mut c,
                json!({"group":"_","one_group":"*","sql_value":"substr(:hierarchical_pkey,1,22)"}),
            );
            rel_attrs(
                &mut c,
                json!({"deferred":true,"onDelete":"ignore","one_name":"!![en]Root","many_name":"!![en]Grandchildren","one_group":"*"}),
            )?;
        }
        cols.push(c);
    }
    let mut count = generated(t, "child_count", "L", "", Some(Json::Null))?;
    count.attrs.shift_remove("sql_formula");
    count.attrs.insert(
        "select".into(),
        json!({"table":key,"where":format!("${parent}=#THIS.id"),"columns":"COUNT(*)"}).into(),
    );
    defaults(&mut count, json!({"group":"*"}));
    virt.push(count);
    virt.push(generated(
        t,
        "hlevel",
        "A",
        "",
        Some(json!(
            "length($hierarchical_pkey)-length(replace($hierarchical_pkey,'/',''))+1"
        )),
    )?);
    defaults(virt.last_mut().unwrap(), json!({"group":"*"}));
    if flag(h, "virtual_roots") {
        cols.push(generated(t, "_virtual_node", "B", "H.Virtual node", None)?);
    }
    let items = match h.attrs.get("columns").and_then(json_data) {
        Some(Json::Array(a)) => a,
        Some(Json::String(s)) => s.split(',').map(|v| json!(v.trim())).collect(),
        _ => vec![],
    };
    let mut names = Vec::new();
    for item in &items {
        let name = item
            .as_str()
            .or_else(|| item["name"].as_str())
            .unwrap_or_default();
        if name == "pkey" {
            continue;
        }
        if node(t, name).is_none() && !cols.iter().any(|c| c.label == name) {
            return Err(Error::InvalidModel(format!(
                "{key}: unknown hierarchical field '{name}'"
            )));
        }
        names.push(name);
    }
    names.push("pkey");
    for name in &names {
        cols.push(generated(
            t,
            &format!("hierarchical_{name}"),
            "T",
            &format!("Hierarchical {name}"),
            None,
        )?);
        let col = cols.last_mut().unwrap();
        if *name == "pkey" {
            require(col, json!({"unique":true}))?;
            defaults(col, json!({"group":grp}));
        } else {
            let unique = items
                .iter()
                .any(|i| i["name"] == *name && i["unique"] == true);
            require(col, json!({"unique":unique}))?;
            defaults(col, json!({"hierarchical_field_of":name}));
        }
        let label = if *name == "pkey" {
            String::new()
        } else {
            format!("Parent Hierarchical {name}")
        };
        cols.push(generated(
            t,
            &format!("_parent_h_{name}"),
            "T",
            &label,
            None,
        )?);
        defaults(cols.last_mut().unwrap(), json!({"group":grp}));
    }
    let order = if let Some(spec) = counter {
        if spec
            .attrs
            .get("scope")
            .and_then(json_data)
            .as_ref()
            .is_some_and(crate::policies::truthy)
        {
            return Err(Error::InvalidModel(format!(
                "{key}: hierarchical counter cannot have a relative scope"
            )));
        }
        for n in ["_h_count", "_parent_h_count"] {
            cols.push(generated(t, n, "T", "", None)?);
            defaults(cols.last_mut().unwrap(), json!({"group":grp}));
        }
        let sql = if names.len() == 1 {
            "$_h_count".into()
        } else {
            format!(" COALESCE($_h_count,${}) ", names[0])
        };
        virt.push(generated(t, "_h_sortcol", "A", "", Some(json!(sql)))?);
        defaults(virt.last_mut().unwrap(), json!({"group":grp}));
        "$_h_sortcol".into()
    } else {
        format!("$hierarchical_{}", names[0])
    };
    t.attrs.entry("order_by".into()).or_insert(order.into());
    Ok(())
}

pub(super) fn expand(source: &mut Cow<'_, Bag>, dialect: Dialect) -> Result<(), Error> {
    declaration_defaults(source);
    metadata::relation_defaults(source)?;
    let Some(db) = source.get_node("db") else {
        return Ok(());
    };
    let dbopts = members(db, "options").to_vec();
    days::expand(
        source,
        dialect,
        dbopts.iter().find(|o| o.label == "days" && enabled(o)),
    )?;
    if dbopts.iter().any(|o| o.label == "cachedFetch") {
        catalogs::cache(source.to_mut())?;
    }
    let catalog = dbopts
        .iter()
        .find(|n| n.label == "fullTextCatalog" && enabled(n))
        .map(|spec| links::declare(source.to_mut(), spec, dialect).map(|key| (key, spec)))
        .transpose()?;
    for profile in dbopts
        .iter()
        .filter(|o| o.node_tag.as_deref() == Some("embeddingProfile"))
    {
        let kind = attr(profile, "name").unwrap_or_default();
        embedding_identifier(kind)?;
        let size = profile
            .attrs
            .get("dimensions")
            .and_then(json_data)
            .and_then(|v| v.as_u64())
            .unwrap_or_default();
        if attr(profile, "model").unwrap_or_default().trim().is_empty()
            || !(1..=16000).contains(&size)
        {
            return Err(Error::InvalidModel(format!(
                "{kind}: expected a model and dimensions from 1 to 16000"
            )));
        }
        if dialect != Dialect::Postgres {
            return Err(Error::UnsupportedFeature(
                "embedding requires PostgreSQL".into(),
            ));
        }
    }
    let numbering = dialect == Dialect::Postgres
        && packages(source)
            .iter()
            .flat_map(|p| members(p, "tables"))
            .any(|t| numbering::rules(t).next().is_some());
    if numbering {
        numbering::declare(source.to_mut())?;
    }
    catalogs::declare(source, dialect)?;
    let mut linked = vec![];
    let mut counts = indexmap::IndexMap::new();
    let mut jobs = vec![];
    for pkg in packages(source) {
        for t in members(pkg, "tables") {
            let opts = members(t, "options");
            // Imported TYTX bypasses the Rust declaration builder.
            for sys in opts.iter().filter(|o| o.label == "sysFields") {
                for (field, value) in &sys.attrs {
                    if let Some(value) = json_data(value) {
                        super::super::validation::system_field(field, &value)
                            .map_err(Error::InvalidModel)?;
                    }
                }
            }
            if opts.iter().any(|n| {
                enabled(n)
                    && matches!(
                        n.node_tag.as_deref(),
                        Some("sysFields" | "counter" | "hierarchical" | "fullText" | "embedding")
                    )
            }) {
                jobs.push((
                    format!("{}.{}", pkg.label, t.label),
                    format!("db.packages.{}.tables.{}", pkg.label, t.label),
                    t.clone(),
                ));
            }
        }
    }
    let mut vector = false;
    for (key, path, original) in jobs {
        let t = source.to_mut().get_node_mut(&path).unwrap();
        let mut cols = vec![];
        let mut virt = vec![];
        if let Some(spec) = option(&original, "sysFields") {
            system_columns(t, spec, &key, dialect, &mut cols, &mut virt)?;
        }
        let h = option(&original, "hierarchical");
        let counter = option(&original, "counter");
        if let Some(spec) = counter {
            let field = attr(spec, "field").unwrap_or("_row_count");
            cols.push(generated(t, field, "L", "Counter", None)?);
            defaults(cols.last_mut().unwrap(), json!({"group":group(t)}));
            if h.is_none() {
                defaults(
                    cols.last_mut().unwrap(),
                    json!({"onInserting":"setRowCounter"}),
                );
                t.attrs
                    .entry("order_by".into())
                    .or_insert(format!("${field}").into());
            }
        }
        let before_search = (cols.len(), virt.len());
        let indexes = search_fields(t, &key, &dbopts, dialect, &mut cols, &mut virt)?;
        let search_columns = cols.split_off(before_search.0);
        let search_formulas = virt.split_off(before_search.1);
        append_generated(t, "columns", search_columns);
        append_generated(t, "virtual_columns", search_formulas);
        vector |= t.attrs.contains_key("embedding_fields");
        for (columns, attrs) in indexes {
            index(t, &columns, attrs)?;
        }
        if let Some(h) = h {
            hierarchy(t, &key, h, counter, &mut cols, &mut virt)?;
            if let Some(target) = attr(h, "linked_to") {
                linked.push((key.clone(), target.to_owned()));
            }
        }
        if dialect == Dialect::Mssql {
            // Prepared models contain the Python-generated forms too. Only
            // translate the options' own defaults, preserving custom formulas.
            for col in &mut virt {
                let Some(sql) = attr(col, "sql_formula") else {
                    continue;
                };
                let replacement = match col.label.as_str() {
                    "__record_pointer"
                        if attr(t, "pkey")
                            .is_some_and(|pk| sql.trim() == format!("'{key}.' || ${pk}")) =>
                    {
                        let pk = attr(t, "pkey").unwrap();
                        format!(" N'{key}.' + CAST(${pk} AS nvarchar(max)) ")
                    }
                    "hlevel"
                        if sql
                            == "length($hierarchical_pkey)-length(replace($hierarchical_pkey,'/',''))+1" =>
                    {
                        "LEN($hierarchical_pkey+'#')-LEN(REPLACE($hierarchical_pkey,'/','')+'#')+1"
                            .into()
                    }
                    _ => continue,
                };
                col.attrs.insert("sql_formula".into(), replacement.into());
            }
        }
        if !cols.is_empty() {
            counts.insert(key, cols.len());
            prepend(t, "columns", cols);
        }
        if !virt.is_empty() {
            prepend(t, "virtual_columns", virt);
        }
    }
    if vector {
        let db = source.to_mut().get_node_mut("db").unwrap();
        links::branch(
            links::branch(db, "extensions", "extensions"),
            "vector",
            "extension",
        );
    }
    if numbering {
        for pkg in packages(source) {
            for t in members(pkg, "tables") {
                for spec in numbering::rules(t) {
                    numbering::validate(&pkg.label, t, spec)?;
                }
            }
        }
    }
    if catalog.is_some()
        || !linked.is_empty()
        || packages(source)
            .iter()
            .flat_map(|p| members(p, "tables"))
            .any(|t| option(t, "relidx").is_some() || option(t, "attachments").is_some())
    {
        links::finish(
            source.to_mut(),
            catalog.as_ref().map(|(key, spec)| (key.as_str(), *spec)),
            linked,
            counts,
        )?;
    }
    Ok(())
}
// Match embeddings._vector_index before exposing the generated read fields.
// Index DDL remains the migration layer's responsibility.
fn vector_index(opt: &BagNode, size: u64, vector: &str) -> Result<Option<Json>, Error> {
    let Some(indexed) = opt.attrs.get("indexed") else {
        return Ok(None);
    };
    let mut options = match json_data(indexed) {
        Some(Json::Bool(false)) => return Ok(None),
        Some(Json::Bool(true)) => serde_json::Map::new(),
        Some(Json::Object(map)) => map,
        _ => {
            return Err(Error::InvalidModel(
                "embedding indexed expects a boolean or a dictionary".into(),
            ));
        }
    };
    if size > 2000 {
        return Err(Error::InvalidModel(
            "pgvector indexes on vector support at most 2000 dimensions".into(),
        ));
    }
    let method = options.remove("method").unwrap_or_else(|| json!("hnsw"));
    let Some(method @ ("hnsw" | "ivfflat")) = method.as_str() else {
        return Err(Error::InvalidModel(
            "embedding index method must be hnsw or ivfflat".into(),
        ));
    };
    for (name, value) in &options {
        let (low, high) = match (method, name.as_str()) {
            ("hnsw", "with_m") => (2, 100),
            ("hnsw", "with_ef_construction") => (4, 1000),
            ("ivfflat", "with_lists") => (1, 32768),
            _ => {
                return Err(Error::InvalidModel(format!(
                    "Unsupported {method} embedding index option '{name}'"
                )));
            }
        };
        if !value.as_u64().is_some_and(|n| (low..=high).contains(&n)) {
            return Err(Error::InvalidModel(format!(
                "{name} must be an integer from {low} to {high}"
            )));
        }
    }
    let option = |name: &str, default| options.get(name).and_then(Json::as_u64).unwrap_or(default);
    if method == "hnsw" && option("with_ef_construction", 64) < 2 * option("with_m", 16) {
        return Err(Error::InvalidModel(
            "with_ef_construction must be at least twice with_m".into(),
        ));
    }
    let mut attrs = json!({"method":method,"opclasses":{(vector):"vector_cosine_ops"}});
    if !options.is_empty() {
        let storage: serde_json::Map<_, _> = options
            .into_iter()
            .map(|(key, value)| (key[5..].to_owned(), json!(value.to_string())))
            .collect();
        attrs["with_options"] = Json::Object(storage);
    }
    Ok(Some(attrs))
}

fn search_fields(
    t: &mut BagNode,
    key: &str,
    db: &[BagNode],
    dialect: Dialect,
    cols: &mut Vec<BagNode>,
    virt: &mut Vec<BagNode>,
) -> Result<Vec<(String, Json)>, Error> {
    let opts = members(t, "options");
    let language = db
        .iter()
        .find(|o| o.label == "fullTextCatalog")
        .and_then(|o| attr(o, "language"))
        .unwrap_or("simple");
    let mut local = serde_json::Map::new();
    let mut profiles = serde_json::Map::new();
    let mut indexes = vec![];
    for opt in opts
        .iter()
        .filter(|o| o.node_tag.as_deref() == Some("fullText") && enabled(o))
    {
        if dialect != Dialect::Postgres {
            return Err(Error::UnsupportedFeature(
                "fullText requires PostgreSQL".into(),
            ));
        }
        let field = attr(opt, "field").unwrap_or_default();
        identifier(field)?;
        identifier(
            attr(opt, "language")
                .filter(|s| !s.is_empty())
                .unwrap_or(language),
        )?;
        if !valid_source(t, field, false) {
            return Err(Error::InvalidModel(format!(
                "{key}.{field}: fullText requires an unencrypted physical text field"
            )));
        }
        if attr(opt, "mode").unwrap_or("local") != "local" {
            if attr(opt, "mode") != Some("document")
                || !db.iter().any(|o| o.label == "fullTextCatalog")
            {
                return Err(Error::InvalidModel("Expected local or document mode; document requires fullTextCatalog() on the database".into()));
            }
            continue;
        }
        if ["maintable_pkey", "document_type", "name", "preprocess"]
            .iter()
            .any(|k| {
                opt.attrs
                    .get(*k)
                    .and_then(json_data)
                    .as_ref()
                    .is_some_and(crate::policies::truthy)
            })
        {
            return Err(Error::InvalidModel(
                "Document options require mode=\"document\"".into(),
            ));
        }
        let lang = attr(opt, "language")
            .filter(|s| !s.is_empty())
            .unwrap_or(language);
        let source = node(t, field).unwrap();
        let physical = attr(source, "sqlname").unwrap_or(field);
        identifier(physical)?;
        let mut reference = format!("\"{physical}\"");
        if attr(source, "dtype").is_some_and(|ty| ty != "T")
            || attr(source, "size").is_some_and(|s| !s.is_empty())
        {
            reference = format!("({reference})::text");
        }
        identifier(&format!("{field}_tsv"))?;
        local.insert(field.into(), lang.into());
        let mut tsv = generated(t, &format!("{field}_tsv"), "TSV", "", None)?;
        require(
            &mut tsv,
            json!({"sql_generatedExpression":format!("to_tsvector('{lang}'::regconfig, {reference})")}),
        )?;
        defaults(&mut tsv, json!({"indexed":{"method":"gin"}}));
        cols.push(tsv);
        virt.push(generated(
            t,
            &format!("{field}_rank"),
            "R",
            "",
            Some(json!("#TSRANK")),
        )?);
        virt.push(generated(
            t,
            &format!("{field}_snippet"),
            "T",
            "",
            Some(json!(format!("#TSHEADLINE(${field})"))),
        )?);
    }
    for opt in opts
        .iter()
        .filter(|o| o.node_tag.as_deref() == Some("embedding"))
    {
        if dialect != Dialect::Postgres {
            return Err(Error::UnsupportedFeature(
                "embedding requires PostgreSQL".into(),
            ));
        }
        let field = attr(opt, "field").unwrap_or_default();
        embedding_identifier(field)?;
        let kind = attr(opt, "emb_type").unwrap_or("text");
        let profile = db
            .iter()
            .find(|o| {
                o.node_tag.as_deref() == Some("embeddingProfile") && attr(o, "name") == Some(kind)
            })
            .ok_or_else(|| {
                Error::InvalidModel(format!("{key}.{field}: missing embeddingProfile '{kind}'"))
            })?;
        let model = attr(profile, "model").unwrap_or_default();
        let size = profile
            .attrs
            .get("dimensions")
            .and_then(json_data)
            .and_then(|v| v.as_u64())
            .unwrap_or_default();
        if !valid_source(t, field, true) {
            return Err(Error::InvalidModel(format!(
                "{key}.{field}: embedding requires an unencrypted physical text field"
            )));
        }
        if !attr(t, "pkey")
            .is_some_and(|pk| node(t, pk).is_some() || cols.iter().any(|c| c.label == pk))
        {
            return Err(Error::InvalidModel(format!(
                "{key}: embedding requires a single physical primary key"
            )));
        }
        embedding_identifier(attr(t, "pkey").unwrap())?;
        let physical = node(t, field)
            .and_then(|n| attr(n, "sqlname"))
            .unwrap_or(field);
        embedding_identifier(physical)?;
        embedding_identifier(&format!("{field}_emb_stale"))?;

        let version = attr(profile, "version").unwrap_or_default();
        let encoded = [kind, model, version]
            .map(|s| serde_json::to_string(s).unwrap())
            .join(", ");
        let mut data = String::new();
        for c in format!("[{encoded}, {size}]").chars() {
            if c.is_ascii() && c != '\x7f' {
                data.push(c);
            } else {
                for unit in c.encode_utf16(&mut [0; 2]) {
                    data.push_str(&format!("\\u{unit:04x}"));
                }
            }
        }
        let signature = Sha256::digest(data)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect::<String>();
        let vector = format!("{field}_emb");
        profiles.insert(field.into(),json!({"emb_type":kind,"model":model,"dimensions":size,"version":version,"signature":signature}));
        if let Some(attrs) = vector_index(opt, size, &vector)? {
            indexes.push((vector.clone(), attrs));
        }
        let mut hash = generated(t, &format!("{field}_hash"), "T", "", None)?;
        require(
            &mut hash,
            json!({"sql_generatedExpression":format!("md5(\"{physical}\"::text)")}),
        )?;
        cols.push(hash);
        let mut col = generated(t, &vector, "VEC", "", None)?;
        require(&mut col, json!({"size":size.to_string()}))?;
        cols.push(col);
        cols.push(generated(t, &format!("{vector}_hash"), "T", "", None)?);
        let sql = format!(
            "(${field} IS NOT NULL AND ${field} <> '' AND (${vector} IS NULL OR ${vector}_hash IS DISTINCT FROM ('{signature}' || ${field}_hash)))"
        );
        virt.push(generated(
            t,
            &format!("{vector}_stale"),
            "B",
            "",
            Some(json!(sql)),
        )?);
    }
    if !profiles.is_empty() {
        t.attrs
            .insert("embedding_fields".into(), Json::Object(profiles).into());
    }
    if !local.is_empty() {
        t.attrs
            .insert("fts_local".into(), Json::Object(local).into());
    }
    Ok(indexes)
}
fn valid_source(t: &BagNode, name: &str, embedding: bool) -> bool {
    node(t, name).is_some_and(|col| {
        attr(col, "encrypted").is_none()
            && matches!(attr(col, "dtype"), None | Some("A" | "T" | "C"))
            && (!embedding
                || attr(col, "sql_generatedExpression").is_none()
                    && attr(col, "sql_pg_generatedExpression").is_none())
    })
}

#[cfg(test)]
mod tests;
