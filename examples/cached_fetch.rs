//! Materialize and page the model used by the Python cached-fetch acceptance test.
use asqueel::prelude::*;
use postgres::{Client, NoTls};
use serde_json::json;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let schema = args.next().ok_or("expected fixture schema")?;
    let key = args.next().ok_or("expected owner:name")?;
    let mut builder = ModelBuilder::new();
    let mut db = builder.db("options", kw! { implementation: "postgres" })?;
    let mut pkg = db.package("app", kw! { sqlschema: schema, sqlprefix: false })?;
    let mut item = pkg.table("item", kw! { pkey: "id" })?;
    item.column("id", kw! { dtype: "L" })?;
    item.column("grp", kw! { dtype: "A" })?;
    item.column("value", kw! { dtype: "L" })?;
    let item = Table::from_source(&builder.finish()?, "app.item")?;
    let mut client = Client::connect(&std::env::var("ASQUEEL_PG_DSN")?, NoTls)?;
    match args.next().as_deref() {
        Some("create") => {
            let count = item.fetch(
                &mut client,
                kw! { columns: "$id, $grp", destinationName: key },
            )?;
            println!("{count}");
        }
        Some("page") => {
            let rows = item
                .cached(&key)?
                .fetch(&mut client, kw! { start: 499_990, count: 30 })?;
            let mut page = Vec::new();
            for row in rows {
                page.push(json!({
                    "id": row.try_get::<_, i64>("id")?,
                    "grp": row.try_get::<_, &str>("grp")?,
                    "_rowidx": row.try_get::<_, i64>("_rowidx")?,
                }));
            }
            println!("{}", json!(page));
        }
        _ => return Err("expected create or page".into()),
    }
    Ok(())
}
