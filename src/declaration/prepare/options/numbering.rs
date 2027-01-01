//! Readable counter tables and declaration validation from numbering.py.
use super::{catalogs::catalog, links::branch, *};

pub(super) fn rules(t: &BagNode) -> impl Iterator<Item = &BagNode> {
    members(t, "options")
        .iter()
        .filter(|o| o.node_tag.as_deref() == Some("numbering") && enabled(o))
}
pub(super) fn declare(source: &mut Bag) -> Result<(), Error> {
    let header_fields = [
        ("codekey", "T"),
        ("pkg", "T"),
        ("tbl", "T"),
        ("fld", "T"),
        ("code", "T"),
    ];
    let block_fields = [
        ("id", "serial"),
        ("counter_codekey", "T"),
        ("period", "T"),
        ("occupied", "B"),
        ("block_start", "L"),
        ("block_end", "L"),
        ("order_first", "L"),
        ("order_last", "L"),
    ];
    if let Some(pkg) = packages(source).iter().find(|p| p.label == "_asql_") {
        if attr(pkg, "sqlschema") != Some("_asql_")
            || pkg.attrs.get("sqlprefix") != Some(&false.into())
        {
            return Err(Error::InvalidModel(
                "numbering requires the unprefixed _asql_ schema".into(),
            ));
        }
        let lookup = |name: &str| members(pkg, "tables").iter().find(|t| t.label == name);
        match (lookup("counter"), lookup("counter_block")) {
            (None, None) => (),
            // prepare_source expands both catalogs after materializing the
            // declaration defaults. Require both exact layouts and the
            // generated relation and unique index before reusing them.
            (Some(header), Some(block))
                if prepared_catalog(header, &header_fields)
                    && prepared_catalog(block, &block_fields)
                    && node(block, "counter_codekey").is_some_and(|fk| {
                        children(fk).iter().any(|r| {
                            attr(r, "related_column") == Some("_asql_.counter.codekey")
                                && attr(r, "relation_name") == Some("blocks")
                                && flag(r, "foreign_key")
                        })
                    })
                    && members(block, "indexes").iter().any(|i| {
                        attr(i, "columns") == Some("counter_codekey,period,block_start")
                            && flag(i, "unique")
                    }) =>
            {
                return Ok(())
            }
            _ => {
                return Err(Error::InvalidModel(
                    "numbering reserves _asql_.counter and _asql_.counter_block".into(),
                ))
            }
        }
    }
    let header = catalog(source, "counter", "codekey", &header_fields)?;
    for (name, _) in header_fields {
        require(
            branch(branch(header, "columns", "columns"), name, "column"),
            json!({"notnull":true}),
        )?;
    }
    let block = catalog(source, "counter_block", "id", &block_fields)?;
    let columns = branch(block, "columns", "columns");
    for field in [
        "counter_codekey",
        "period",
        "occupied",
        "block_start",
        "block_end",
    ] {
        require(branch(columns, field, "column"), json!({"notnull":true}))?;
    }
    let fk = branch(columns, "counter_codekey", "column");
    relation(fk, "_asql_.counter.codekey", "blocks")?;
    rel_attrs(fk, json!({"onDelete_sql":"cascade"}))?;
    index(
        block,
        "counter_codekey,period,block_start",
        json!({"unique":true}),
    )
}

fn prepared_catalog(table: &BagNode, fields: &[(&str, &str)]) -> bool {
    attr(table, "pkey") == Some(fields[0].0)
        && members(table, "columns").len() == fields.len()
        && fields.iter().all(|(name, dtype)| {
            node(table, name).and_then(|col| attr(col, "dtype")) == Some(*dtype)
        })
}

pub(super) fn validate(pkg: &str, t: &BagNode, spec: &BagNode) -> Result<(), Error> {
    let field = attr(spec, "field").unwrap_or_default();
    let owner = format!("{pkg}.{}", t.label);
    let invalid = |why: &str| Error::InvalidModel(why.into());
    let physical = || {
        Error::InvalidModel(format!(
            "{owner}.{field}: numbering requires a physical unencrypted text column"
        ))
    };
    let col = node(t, field).ok_or_else(physical)?;
    if !matches!(attr(col, "dtype"), None | Some("A" | "T" | "C"))
        || [
            "encrypted",
            "sql_generatedExpression",
            "sql_pg_generatedExpression",
        ]
        .iter()
        .any(|k| flag(col, k) || attr(col, k).is_some_and(|s| !s.is_empty()))
    {
        return Err(physical());
    }
    let mut rule = match spec.attrs.get("parameters").and_then(json_data) {
        Some(Json::Object(params)) => params,
        Some(v) if !v.is_null() => return Err(invalid("requires a parameter map")),
        _ => Default::default(),
    };
    for (name, value) in &spec.attrs {
        if matches!(name.as_str(), "field" | "enabled" | "parameters" | "_meta") || value.is_null()
        {
            continue;
        }
        let v = json_data(value).ok_or_else(|| invalid(name))?;
        if rule.get(name).is_some_and(|prev| prev != &v) {
            return Err(invalid(&format!("Conflicting numbering parameter: {name}")));
        }
        rule.insert(name.clone(), v);
    }
    let method = rule
        .get("method")
        .and_then(Json::as_str)
        .unwrap_or_default();
    if method.is_empty() {
        validate_format(&rule)?;
    } else if method != format!("counter_{field}") {
        return Err(invalid(&format!(
            "Expected numbering method counter_{field}"
        )));
    }
    for key in ["date_field", "order_field", "code_field"] {
        if let Some(name) = rule
            .get(key)
            .and_then(Json::as_str)
            .filter(|s| !s.is_empty())
        {
            let c = node(t, name).ok_or_else(|| invalid(&format!("{owner}: unknown {key}")))?;
            if key != "code_field" && !matches!(attr(c, "dtype"), Some("D" | "DH" | "DHZ")) {
                return Err(invalid(&format!(
                    "{owner}: {key} requires a date or timestamp"
                )));
            }
        }
    }
    Ok(())
}

fn validate_format(rule: &serde_json::Map<String, Json>) -> Result<(), Error> {
    let invalid = |why: &str| Error::InvalidModel(why.into());
    let string = |key: &str| rule.get(key).and_then(Json::as_str).unwrap_or_default();
    let flags = [
        "recycle",
        "date_tolerant",
        "assignIfDraft",
        "releaseOnDraft",
        "showOnLoad",
    ];
    let mut unknown: Vec<_> = rule
        .keys()
        .filter(|k| {
            !flags.contains(&k.as_str())
                && !matches!(
                    k.as_str(),
                    "date_field"
                        | "order_field"
                        | "code_field"
                        | "format"
                        | "code"
                        | "period"
                        | "starting_value"
                )
        })
        .collect();
    if !unknown.is_empty() {
        unknown.sort();
        let names = unknown
            .iter()
            .map(|name| format!("'{name}'"))
            .collect::<Vec<_>>()
            .join(", ");
        return Err(invalid(&format!(
            "Unsupported numbering parameters: [{names}]"
        )));
    }
    for key in ["date_field", "order_field", "code_field"] {
        if rule.contains_key(key) && string(key).trim().is_empty() {
            return Err(invalid(&format!("Invalid numbering {key}")));
        }
    }
    if rule.contains_key("code") && rule.contains_key("code_field") {
        return Err(invalid("Use code or code_field"));
    }
    for flag in flags {
        if rule.get(flag).is_some_and(|v| !v.is_boolean()) {
            return Err(invalid(&format!("{flag} must be boolean")));
        }
    }
    let width_error = || invalid("Expected a final $N sequence and a valid starting_value");
    let fmt = string("format");
    let prefix = fmt.trim_end_matches('N');
    let width = fmt.len() - prefix.len();
    let start = rule
        .get("starting_value")
        .map_or(Some(0), Json::as_i64)
        .filter(|n| *n >= 0)
        .ok_or_else(width_error)?;
    if start.to_string().len() > width {
        return Err(width_error());
    }
    let prefix = prefix.strip_suffix('$').ok_or_else(width_error)?;
    let mut parts = std::collections::BTreeSet::new();
    for s in prefix.split('$').skip(1) {
        let tok = ["YYYY", "YY", "MM", "DD", "K"]
            .into_iter()
            .find(|tok| s.starts_with(tok))
            .ok_or_else(|| invalid("Unknown numbering token"))?;
        if tok != "K" && !parts.insert(&tok[..2]) {
            return Err(invalid("Invalid numbering period"));
        }
    }
    let period = ["YY", "MM", "DD"]
        .into_iter()
        .filter(|k| parts.contains(k))
        .collect::<String>();
    if !matches!(period.as_str(), "" | "YY" | "YYMM" | "YYMMDD") {
        return Err(invalid("Invalid numbering period"));
    }
    if !string("period").is_empty() && string("period").replace("YYYY", "YY") != period {
        return Err(invalid("period conflicts with format"));
    }
    if !period.is_empty() && string("date_field").is_empty() {
        return Err(invalid("A periodic format requires date_field"));
    }
    if rule.get("recycle") == Some(&Json::Bool(true))
        && string("order_field").is_empty()
        && (rule.get("date_tolerant") == Some(&Json::Bool(true)) || string("date_field").is_empty())
    {
        return Err(invalid(
            "recycle requires an order_field or an ordered date_field",
        ));
    }
    Ok(())
}
