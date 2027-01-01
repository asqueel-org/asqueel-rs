//! PostgreSQL programs are schema objects, never executed by this renderer.
use super::*;
use sha2::{Digest, Sha256};

fn function(root: &mut Value, schema: &str, name: &str, body: &str) {
    let f = new_function_item(
        schema,
        name,
        json!({"return_type":"trigger","body":body})
            .as_object()
            .cloned(),
    );
    put(&mut root["schemas"][schema]["functions"], f);
}
pub(super) fn declare(root: &mut Value, tables: &mut Tables<'_>, foreign_keys: bool) -> Result<()> {
    let mut defs = Vec::new();
    for catalog in tables
        .values()
        .filter(|t| truth(&get(&t.table.node(), "fts_catalog")))
    {
        root["program_prefix"] = json!("_asql_fts_");
        let target = qualified(catalog);
        defs.push((
            catalog.table.key(),
            catalog.schema,
            true,
            include_str!("document_vector.sql").trim_end().to_owned(),
            format!("UPDATE {target} SET document_text=document_text WHERE document_tsv IS NULL;"),
        ));
        for t in tables.values() {
            let mut actions = vec![];
            let mut fills = vec![];
            for spec in members(t.table.node().node(), "options")
                .iter()
                .filter(|o| {
                    o.node_tag.as_deref() == Some("fullText")
                        && attr(o, "mode") == Some("document")
                        && o.attrs.get("enabled") != Some(&false.into())
                })
            {
                let (action, fill) = sync(t, catalog, spec)?;
                actions.push(action);
                fills.push(fill);
            }
            if !actions.is_empty() {
                defs.push((
                    t.table.key(),
                    catalog.schema,
                    false,
                    format!("BEGIN\n{}\nRETURN NULL;\nEND;", actions.join("\n")),
                    fills.join("\n"),
                ));
            }
        }
    }
    for (key, schema, before, body, fill) in defs {
        let t = tables.get_mut(key).unwrap();
        use std::fmt::Write;
        let mut name = String::from("_asql_fts_");
        for byte in &Sha256::digest(qualified(t).as_bytes())[..10] {
            write!(&mut name, "{byte:02x}").unwrap();
        }
        function(root, schema, &name, &body);
        let mut events = vec!["INSERT", "UPDATE"];
        if !before {
            events.push("DELETE");
        }
        let attrs = json!({"timing":if before{"BEFORE"}else{"AFTER"},"events":events,"function_schema":schema,"function_name":name});
        t.item["triggers"][&name] = new_trigger_item(
            t.schema,
            &t.name,
            &name,
            attrs.as_object().cloned(),
            Some(&fill),
        );
    }
    if !tables.values().any(|t| flag(&t.table.node(), "atc_link")) {
        return Ok(());
    }
    if !foreign_keys {
        return Err("attachments requires foreign keys".into());
    }
    root["program_prefix"] = json!(if truth(&root["program_prefix"]) {
        "_asql_"
    } else {
        "_asql_atc_"
    });
    for (kind, body, timing) in [
        (
            "references",
            include_str!("attachment_references.sql"),
            "AFTER",
        ),
        (
            "truncate",
            include_str!("attachment_truncate.sql"),
            "BEFORE",
        ),
        ("guard", include_str!("attachment_guard.sql"), "BEFORE"),
    ] {
        let name = format!("_asql_atc_{kind}");
        function(root, "_asql_", &name, body.trim_end());
        let (events, scope) = if kind == "truncate" {
            (vec!["TRUNCATE"], "STATEMENT")
        } else {
            (vec!["INSERT", "UPDATE", "DELETE"], "ROW")
        };
        let attrs = json!({"timing":timing,"events":events,"for_each":scope,"function_schema":"_asql_","function_name":name});
        for t in tables.values_mut() {
            let applies = if kind == "guard" {
                t.table.key() == "_asql_.attachment_file"
            } else {
                flag(&t.table.node(), "atc_link")
            };
            if applies {
                t.item["triggers"][&name] =
                    new_trigger_item(t.schema, &t.name, &name, attrs.as_object().cloned(), None);
            }
        }
    }
    Ok(())
}

fn quote(s: &str) -> String {
    format!("\"{}\"", s.replace('"', "\"\""))
}
fn literal(s: &str) -> String {
    format!("E'{}'", s.replace('\\', "\\\\").replace('\'', "''"))
}
fn qualified(t: &Physical<'_>) -> String {
    format!("{}.{}", quote(t.schema), quote(&t.name))
}
fn title(t: &Physical<'_>, spec: &BagNode, deps: &mut BTreeSet<String>) -> Result<String> {
    let Some(template) = attr(spec, "name").filter(|s| !s.is_empty()) else {
        return Ok("NULL".into());
    };
    let mut rest = template;
    let mut parts = vec![];
    while !rest.is_empty() {
        let n = rest.find(['{', '}']).unwrap_or(rest.len());
        let (prefix, tail) = rest.split_at(n);
        if tail.starts_with("{{") || tail.starts_with("}}") {
            parts.push(literal(&rest[..n + 1]));
            rest = &tail[2..];
            continue;
        }
        if !prefix.is_empty() {
            parts.push(literal(prefix));
        }
        if tail.is_empty() {
            break;
        }
        let (key, suffix) = tail
            .strip_prefix('{')
            .and_then(|s| s.split_once('}'))
            .ok_or("invalid fullText name template")?;
        if t.table
            .field(key)
            .is_none_or(|c| truth(&get(&c, "encrypted")))
        {
            return Err(format!("invalid fullText name field {key}"));
        }
        let col = quote(&t.column(key)?);
        deps.insert(col.clone());
        parts.push(format!("coalesce(src.{col}::text, '')"));
        rest = suffix;
    }
    Ok(parts.join(" || "))
}

fn sync(t: &Physical<'_>, catalog: &Physical<'_>, spec: &BagNode) -> Result<(String, String)> {
    let field = attr(spec, "field").ok_or("missing document field")?;
    let col = t.table.field(field).ok_or("unknown document field")?;
    let fk = attr(&col, "fts_source").ok_or("missing document reference")?;
    let parent = attr(&col, "fts_parent").filter(|s| !s.is_empty());
    let source = qualified(t);
    let dest = qualified(catalog);
    let pk = quote(t.pkey.first().ok_or("missing document key")?);
    let column = quote(&t.column(field)?);
    let text = format!("src.{column}::text");
    let lang = literal(attr(&col, "fts_language").ok_or("missing document language")?);
    let preprocess = truth(&get(spec, "preprocess"));
    let processor = if preprocess {
        literal(attr(spec, "preprocess").unwrap_or("ocr"))
    } else {
        "NULL".into()
    };
    let mut deps = BTreeSet::from([pk.clone(), column.clone()]);
    let title = title(t, spec, &mut deps)?;
    let kind = literal(
        attr(spec, "document_type")
            .filter(|v| !v.is_empty())
            .unwrap_or(t.table.key()),
    );
    let mut names = vec![
        fk,
        "source_fkey",
        "source_column",
        "document_language",
        "document_type",
        "name",
        "document",
        "document_text",
        "document_hash",
        "preprocess",
    ];
    let mut values = vec![
        format!("src.{pk}"),
        literal(fk),
        literal(field),
        lang.clone(),
        kind,
        title,
        if preprocess {
            text.clone()
        } else {
            "NULL".into()
        },
        if preprocess {
            "NULL".into()
        } else {
            text.clone()
        },
        format!("md5({text})"),
        processor,
    ];
    if let Some(parent) = parent {
        names.push(parent);
        let reference =
            quote(&t.column(attr(spec, "maintable_pkey").ok_or("missing parent key")?)?);
        values.push(format!("src.{reference}"));
        deps.insert(reference);
    }
    let changed="d.document_hash IS DISTINCT FROM excluded.document_hash OR d.preprocess IS DISTINCT FROM excluded.preprocess";
    let mut updates = names[4..]
        .iter()
        .filter(|n| **n != "document_text")
        .map(|n| format!("{n}=excluded.{n}"))
        .collect::<Vec<_>>();
    updates.push(if preprocess {
        format!("document_text=CASE WHEN {changed} THEN NULL ELSE d.document_text END")
    } else {
        "document_text=excluded.document_text".into()
    });
    for name in ["extraction_ts", "extraction_error"] {
        updates.push(format!(
            "{name}=CASE WHEN {changed} THEN NULL ELSE d.{name} END"
        ));
    }
    let insert = format!(
        "INSERT INTO {dest} AS d ({}) SELECT {}",
        names.join(", "),
        values.join(", ")
    );
    let conflict=format!("ON CONFLICT ({fk}, source_column, document_language) WHERE source_fkey={} DO UPDATE SET {};",literal(fk),updates.join(", "));
    let condition = format!(
        "source_fkey={} AND source_column={}",
        literal(fk),
        literal(field)
    );
    let unchanged = deps
        .iter()
        .map(|c| format!("NEW.{c} IS NOT DISTINCT FROM OLD.{c}"))
        .collect::<Vec<_>>()
        .join(" AND ");
    let action = format!(
        "IF TG_OP = 'DELETE' THEN
  DELETE FROM {dest} WHERE {condition} AND {fk}=OLD.{pk};
ELSIF TG_OP = 'UPDATE' AND {unchanged} THEN
  NULL;
ELSIF NEW.{column} IS NULL THEN
  DELETE FROM {dest} WHERE {condition} AND {fk}=NEW.{pk};
ELSE
  {insert} FROM (SELECT NEW.*) AS src {conflict}
END IF;"
    );
    let mut reset = vec![format!("document_language={lang}")];
    let mut stale = vec![format!("document_language IS DISTINCT FROM {lang}")];
    for link in declared_members(&catalog.table.node(), "fts_links") {
        if link != fk && parent != Some(link.as_str()) {
            reset.push(format!("{link}=NULL"));
            stale.push(format!("{link} IS NOT NULL"));
        }
    }
    let fill = format!(
        "DELETE FROM {dest} AS d USING {source} AS src
WHERE d.source_fkey={} AND d.source_column={}
  AND d.{fk}=src.{pk} AND {text} IS NULL;
UPDATE {dest} SET {}
WHERE {condition} AND ({});
{insert} FROM {source} AS src WHERE {text} IS NOT NULL {conflict}",
        literal(fk),
        literal(field),
        reset.join(", "),
        stale.join(" OR ")
    );
    Ok((action, fill))
}
