//! Write the window matrix as JSON for a runner with five native engines.
//! Run `cargo run --example window_matrix > window_matrix.json`.
//! See docs/window-functions.md for the format.
use asqueel::prelude::*;
use serde_json::{json, Value};

#[path = "../tests/support/window_matrix.rs"]
mod window_matrix;
use window_matrix::{
    cases, fixture, probe, schema, table, unsupported, Test, DIALECTS, INVALID, REJECTIONS,
};

fn entry(name: &str, input: &str, result: Result<asqueel::CompiledQuery, asqueel::Error>) -> Value {
    match result {
        Ok(q) => json!({"case":name,"input":input,"sql":q.sql,"params":q.params}),
        Err(error) => json!({"case":name,"input":input,"error":error.to_string()}),
    }
}

fn dialect_cases(dialect: &str) -> Test<Vec<Value>> {
    let t = table(dialect, schema(dialect))?;
    let mut report = Vec::new();
    for case in cases() {
        let mut item = entry(case.name, &case.columns, case.compile(&t));
        if let Some(message) = case.rejection(dialect) {
            item["expect"] = json!("rejected");
            item["message"] = json!(message);
            item["probe"] = json!(case.probe());
        } else {
            item["expect"] = json!("rows");
            item["rows"] = json!(case.expected);
        }
        report.push(item);
    }
    for (_, expression, feature) in REJECTIONS.iter().filter(|r| r.0 == dialect) {
        let columns = format!("$id,{expression} AS metric");
        let mut item = entry(feature, &columns, t.query(kw! {columns:columns.as_str()}));
        item["expect"] = json!("rejected");
        item["message"] = json!(unsupported(dialect, feature));
        item["probe"] = json!(probe(&columns));
        report.push(item);
    }
    for (name, expression, message) in INVALID {
        let columns = format!("$id,{expression} AS metric");
        let mut item = entry(name, &columns, t.query(kw! {columns:columns.as_str()}));
        item["expect"] = json!("invalid");
        item["message"] = json!(format!("query: {message}"));
        item["probe"] = json!(probe(&columns));
        report.push(item);
    }
    Ok(report)
}

fn main() -> Test {
    let mut dialects = json!({});
    for dialect in DIALECTS {
        dialects[dialect] = json!({
            "setup": fixture("CREATE TABLE"),
            "cases": dialect_cases(dialect)?,
        });
    }
    println!("{}", serde_json::to_string_pretty(&dialects)?);
    Ok(())
}
