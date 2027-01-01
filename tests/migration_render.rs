#![cfg(all(feature = "migration", not(target_arch = "wasm32")))]
use asqueel::{
    declaration::{registry, ModelBuilder, SqlModelCatalog},
    kw,
};
use genro_bag::{
    genro_tytx::{Encoded, Transport},
    Bag,
};
use serde_json::Value;
use std::{
    collections::BTreeMap,
    fs::File,
    io::{BufRead, BufReader, Write},
};

#[test]
fn physical_snapshot_is_repeatable() -> Result<(), String> {
    for d in ["postgres", "mysql", "sqlite", "duckdb", "mssql"] {
        let mut m = ModelBuilder::new();
        let mut db = m.db("shop", kw! {implementation:d})?;
        let mut pkg = db.package("app", kw! {sqlprefix:false,sqlschema:"main"})?;
        pkg.table("clients", kw! {pkey:"id"})?
            .column("id::I", kw! {})?;
        let mut t = pkg.table("orders", kw! {pkey:"id"})?;
        t.column("id::I", kw! {})?;
        t.column("client::I", kw! {})?
            .relation("app.clients.id", kw! {foreign_key:true})?;
        let cat = m.finish_catalog()?;
        let full = cat.migration_structure(true)?;
        let bare = cat.migration_structure(false)?;
        let ptr = "/root/schemas/main/tables/orders";
        let a = full.pointer(ptr).unwrap();
        let b = bare.pointer(ptr).unwrap();
        assert_eq!(a["indexes"], b["indexes"]);
        assert!(!a["indexes"].as_object().unwrap().is_empty());
        assert_eq!(
            a["relations"].as_object().unwrap().len(),
            b["relations"].as_object().unwrap().len() + 1
        );
        assert_eq!(full, cat.migration_structure(true)?);
    }
    Ok(())
}

fn difference(path: &str, a: &Value, b: &Value) -> Option<String> {
    match (a, b) {
        (Value::Object(l), Value::Object(r)) => {
            for (k, v) in l {
                let Some(w) = r.get(k) else {
                    return Some(format!("{path}/{k} missing"));
                };
                if let Some(diff) = difference(&format!("{path}/{k}"), v, w) {
                    return Some(diff);
                }
            }
            if let Some(k) = r.keys().find(|k| !l.contains_key(*k)) {
                return Some(format!("{path}/{k} extra"));
            }
            if path.ends_with("/columns") && !l.keys().eq(r.keys()) {
                return Some(format!(
                    "{path} column order {:?} != {:?}",
                    l.keys().collect::<Vec<_>>(),
                    r.keys().collect::<Vec<_>>()
                ));
            }
            None
        }
        (Value::Array(l), Value::Array(r)) if l.len() == r.len() => l
            .iter()
            .zip(r)
            .enumerate()
            .find_map(|(i, (v, w))| difference(&format!("{path}/{i}"), v, w)),
        _ if a == b => None,
        _ => {
            let (x, y) = (a.to_string(), b.to_string());
            let i = x.chars().zip(y.chars()).take_while(|(a, b)| a == b).count();
            let sample = |s: &str| {
                s.chars()
                    .skip(i.saturating_sub(30))
                    .take(130)
                    .collect::<String>()
            };
            Some(format!(
                "{path} at {i} Python {} Rust {}",
                sample(&x),
                sample(&y)
            ))
        }
    }
}

#[test]
#[ignore = "requires render-audit/reference.py"]
fn python_physical_contracts() {
    let mut log = File::create("result/differences.log").unwrap();
    let mut failures = BTreeMap::new();
    let mut totals = BTreeMap::new();
    let mut rejected = 0;
    for (i, line) in BufReader::new(File::open("structures.jsonl").unwrap())
        .lines()
        .enumerate()
    {
        let row: Value = serde_json::from_str(&line.unwrap()).unwrap();
        let fk = row["foreign_keys"].as_bool().unwrap();
        let case = row["case"].as_str().unwrap();
        let dialect = row["dialect"].as_str().unwrap();
        for kind in ["raw", "prepared"] {
            *totals.entry(dialect.to_string()).or_insert(0usize) += 1;
            let wire = row[kind].as_str().unwrap();
            let source =
                Bag::from_tytx(&registry(), &Encoded::from(wire), Transport::Json, true).unwrap();
            let diff = match SqlModelCatalog::new(&source) {
                Err(e) => Some(format!("prepare: {e}")),
                Ok(cat) => match cat.migration_structure(fk) {
                    Ok(v) => difference("", &row["expected"], &v),
                    Err(e) => {
                        let reason = match case {
                            "remapped_check" => "CHECK with remapped columns",
                            "incomplete_index" => "does not cover",
                            _ => "attachments requires foreign keys",
                        };
                        if row["error"].is_string() && e.contains(reason) {
                            rejected += 1;
                            None
                        } else {
                            Some(format!("render: {e}"))
                        }
                    }
                },
            };
            if let Some(msg) = diff {
                let key = format!("{dialect} {case} {kind} fk={fk}");
                let count = failures.entry(key.clone()).or_insert(0usize);
                *count += 1;
                if *count <= 2 {
                    writeln!(log, "{} {key}: {msg}", i + 1).unwrap();
                }
            }
        }
    }
    println!("Totals {totals:?}, expected rejections matched {rejected}");
    assert_eq!(totals.len(), 5);
    // 448 fixed checks plus five option flags, five engines, FK on/off, raw/prepared.
    let option_contracts = (1 << 5) * 5 * 2 * 2;
    assert_eq!(totals.values().sum::<usize>(), 448 + option_contracts);
    assert!(failures.is_empty(), "{failures:?}");
    assert_eq!(rejected, 44);
}
