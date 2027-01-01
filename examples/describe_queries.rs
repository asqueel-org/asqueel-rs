//! Replay captured public query calls. This runner receives no prompts or case identifiers.
use asqueel::{prelude::*, Kwargs, QueryArg, SqlQuery};
use serde_json::{json, Value};
use std::collections::BTreeMap;
type Failure = Box<dyn std::error::Error>;

fn attrs<V: From<Value>>(input: &Value) -> Result<Kwargs<V>, Failure> {
    const KEYS: &[&str] = &[
        "pkey",
        "relation_name",
        "dtype",
        "table",
        "condition",
        "var_owner",
        "select",
        "begin",
        "columns",
        "courts",
        "distinct",
        "dt",
        "finish",
        "first",
        "group_by",
        "having",
        "hi",
        "ids",
        "label",
        "last",
        "limit",
        "lo",
        "member",
        "order_by",
        "pattern",
        "since",
        "ts",
        "where",
    ];
    let mut args = Vec::new();
    for (name, value) in input.as_object().ok_or("expected attributes")? {
        let key = KEYS
            .iter()
            .copied()
            .find(|k| *k == name.as_str())
            .ok_or_else(|| format!("unknown option {name}"))?;
        args.push((key, V::from(value.clone())));
    }
    Ok(args)
}

fn replay<'a>(tables: &'a BTreeMap<String, Table>, q: &Value) -> Result<SqlQuery<'a>, Failure> {
    if let Some(op) = q["op"].as_str() {
        let left = replay(tables, &q["left"])?;
        let right = replay(tables, &q["right"])?;
        return Ok(match op {
            "union" => left.union(right)?,
            "union_all" => left.union_all(right)?,
            _ => return Err("unsupported set operation".into()),
        });
    }
    let source = &q["source"];
    if let Some(name) = q["cte"].as_str() {
        return Ok(replay(tables, source)?.cte(name, None)?);
    }
    let args = attrs::<QueryArg>(&q["options"])?;
    if let Some(name) = source["table"].as_str() {
        return Ok(tables.get(name).ok_or("unknown source")?.sql_query(args));
    }
    Ok(replay(tables, source)?.query(args))
}

fn main() -> Result<(), Failure> {
    let input: Value = serde_json::from_reader(std::io::stdin().lock())?;
    let defs = input["model"].as_object().ok_or("missing model")?;
    let mut model = ModelBuilder::new();
    let mut db = model.db("club", kw! {implementation:"postgres"})?;
    let mut pkg = db.package("cd", kw! {sqlschema:"cd",sqlprefix:false})?;
    for (name, def) in defs {
        let mut t = pkg.table(name, attrs(&def["attrs"])?)?;
        for field in def["fields"].as_array().ok_or("missing fields")? {
            let key = field["name"].as_str().ok_or("missing name")?;
            if let Some(path) = field["recursive"].as_str() {
                t.recursive_relation(key, kw! {relation:path})?;
            } else if let Some(v) = field.get("virtual") {
                t.virtual_relation(key, attrs(v)?)?;
            } else if let Some(f) = field.get("formula") {
                t.formula_column(key, f.clone(), attrs(&field["attrs"])?)?;
            } else {
                let mut col = t.column(key, attrs(&field["attrs"])?)?;
                if let Some(path) = field["target"].as_str() {
                    col.relation(path, attrs(&field["relation"])?)?;
                }
            }
        }
    }
    let src = model.finish()?;
    let environment = QueryEnvironment::default();
    let mut tables = BTreeMap::new();
    for name in defs.keys() {
        let path = format!("cd.{name}");
        let t = environment.table(&src, &path)?.into_raw_sql();
        tables.insert(path, t);
    }
    let mut results = Vec::new();
    for q in input["queries"].as_array().ok_or("missing queries")? {
        let result =
            replay(&tables, q).and_then(|query| query.describe("en").map_err(Failure::from));
        results.push(match result {
            Ok(d) => json!({"text":d.text,"complete":d.complete,"diagnostics":d.diagnostics}),
            Err(e) => json!({"error":e.to_string()}),
        });
    }
    println!("{}", serde_json::to_string(&results)?);
    Ok(())
}
