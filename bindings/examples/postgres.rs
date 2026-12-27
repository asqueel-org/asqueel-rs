//! Execute compiled queries through the native PostgreSQL session.
use asqueel::{raw::RawCompiler, FetchConnection, PostgresSession};
use serde_json::{json, Value};

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let input: Value = serde_json::from_reader(std::io::stdin().lock())?;
    let mut compiler = RawCompiler::new(input["source"].as_str().ok_or("missing source")?)?;
    let mut db = PostgresSession::connect(&std::env::var("PARITY_DSN")?)?;
    let mut results = Vec::new();
    for case in input["cases"].as_array().ok_or("missing cases")? {
        let mut q = compiler.query(case.clone())?;
        if input["optimize"] == true {
            let keys = asqueel_optimizer::Keys::from_model(&compiler)?;
            let plan = asqueel_optimizer::inspect_with_keys(&q.sql, &keys).ok_or("invalid SQL")?;
            q.sql = plan["after"]["sql"]
                .as_str()
                .ok_or("missing SQL")?
                .to_owned();
        }
        let rows = (&mut db).fetch_query(&q)?;
        let first = rows.first().ok_or("empty parity fixture")?;
        let names: Vec<_> = first.columns().iter().map(|c| c.name()).collect();
        let types: Vec<_> = first.columns().iter().map(|c| c.type_().name()).collect();
        let mut data = Vec::new();
        for row in &rows {
            let mut values = Vec::new();
            for (i, ty) in types.iter().enumerate() {
                values.push(match *ty {
                    "bool" => json!(row.try_get::<_, Option<bool>>(i)?),
                    "int4" => json!(row.try_get::<_, Option<i32>>(i)?),
                    "int8" => json!(row.try_get::<_, Option<i64>>(i)?),
                    "text" => json!(row.try_get::<_, Option<String>>(i)?),
                    other => return Err(format!("unexpected PG type {other}").into()),
                });
            }
            data.push(values);
        }
        results.push(json!({"sql": q.sql, "params": q.params, "names": names, "rows": data}));
    }
    db.rollback()?;
    serde_json::to_writer(std::io::stdout().lock(), &results)?;
    Ok(())
}
