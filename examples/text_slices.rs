//! Write the text slice trial for one backend as JSON. The runner executes the
//! setup statements and each query, then compares the ordered rows.
//!
//! `cargo run --example text_slices -- mysql my_schema`
#[path = "support/text_slices.rs"]
mod fixture;
use serde_json::json;

fn main() -> fixture::Res {
    let mut args = std::env::args().skip(1);
    let dialect = args.next().ok_or("expected a backend name")?;
    if !fixture::DIALECTS.contains(&dialect.as_str()) {
        return Err(format!("unknown backend {dialect}").into());
    }
    let schema = match (args.next(), dialect.as_str()) {
        (Some(schema), _) => schema,
        (None, "postgres") => "pg_temp".into(),
        (None, "mssql") => "dbo".into(),
        (None, "mysql") => return Err("MySQL requires a schema name".into()),
        (None, _) => "main".into(),
    };
    let mut queries = Vec::new();
    for case in fixture::cases(&dialect) {
        let query = case
            .compile(&dialect, &schema)
            .map_err(|e| format!("{}: {e}", case.name))?;
        // The runner needs no parameter binding.
        if !query.params.is_empty() {
            return Err(format!("{}: unexpected parameters", case.name).into());
        }
        queries.push(json!({"name":case.name,"sql":query.sql,"expected":case.expected}));
    }
    let trial = json!({
        "dialect":dialect,
        "setup":fixture::setup(&dialect, &schema),
        "cases":queries,
    });
    println!("{}", serde_json::to_string_pretty(&trial)?);
    Ok(())
}
