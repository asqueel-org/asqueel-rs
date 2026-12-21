//! PostgreSQL consumer that builds the search predicates of Gramlot dbSelect.
use asqueel::prelude::*;
use postgres::{Client, NoTls, Row};
use serde_json::json;
use std::error::Error;

const COLUMNS: &str = "$id, $account_name, $suburb, @state.name";
const ORDER: &str = "$account_name, $id";

fn customers(schema: &str) -> Result<Table, Box<dyn Error>> {
    let mut builder = ModelBuilder::new();
    let mut db = builder.db("selector", kw! { implementation: "postgres" })?;
    let mut app = db.package("app", kw! { sqlschema: schema })?;
    let mut state = app.table("state", kw! { sqlname: "invc_state", pkey: "code" })?;
    state.column("code", kw! { dtype: "T", sqlname: "state_code" })?;
    state.column("name", kw! { dtype: "T", sqlname: "state_label" })?;
    let mut customer = app.table("customer", kw! { sqlname: "invc_customer", pkey: "id" })?;
    customer.column("id", kw! { dtype: "I", sqlname: "customer_id" })?;
    customer.column(
        "account_name",
        kw! { dtype: "T", sqlname: "account_caption" },
    )?;
    customer.column("suburb", kw! { dtype: "T", sqlname: "locality" })?;
    customer
        .column("state", kw! { dtype: "T", sqlname: "state_ref" })?
        .relation("app.state.code", kw! {})?;
    Ok(Table::from_source(&builder.finish()?, "app.customer")?)
}

fn search(
    table: &Table,
    db: &mut Client,
    text: &str,
    ignore_case: bool,
    limit: i64,
) -> Result<Vec<Row>, Box<dyn Error>> {
    if limit < 1 {
        return Err("dbSelect needs a positive limit".into());
    }
    // Same predicates as Gramlot AsqueelSelect in Python: the consumer builds the WHERE.
    let needle = if ignore_case {
        "LOWER(:selector_query)"
    } else {
        ":selector_query"
    };
    let expressions: Vec<String> = ["account_name"]
        .iter()
        .map(|field| format!("COALESCE(CAST(${field} AS TEXT),'')"))
        .map(|expr| {
            if ignore_case {
                format!("LOWER({expr})")
            } else {
                expr
            }
        })
        .collect();
    let prefix = expressions
        .iter()
        .map(|expr| format!("SUBSTR({expr},1,LENGTH({needle})) = {needle}"))
        .collect::<Vec<_>>()
        .join(" OR ");
    let contains = expressions
        .iter()
        .map(|expr| format!("REPLACE({expr},{needle},'') <> {expr}"))
        .collect::<Vec<_>>()
        .join(" OR ");
    let mut fetch = |search: Option<&str>| -> Result<Vec<Row>, Box<dyn Error>> {
        let conditions: Vec<String> = search.iter().map(|item| format!("({item})")).collect();
        let predicate = (!conditions.is_empty()).then(|| conditions.join(" AND "));
        Ok(table
            .query(kw! {
                columns: COLUMNS, where: serde_json::Value::from(predicate),
                order_by: ORDER, limit: limit, sqlparams: kw! { selector_query: text },
            })?
            .fetch(&mut *db)?)
    };
    if text.is_empty() {
        return fetch(None);
    }
    let rows = fetch(Some(&prefix))?;
    if !rows.is_empty() {
        return Ok(rows);
    }
    fetch(Some(&contains))
}

fn main() -> Result<(), Box<dyn Error>> {
    let args: Vec<_> = std::env::args().skip(1).collect();
    let schema = args.first().ok_or("expected schema")?;
    let table = customers(schema)?;
    let mut db = Client::connect(&std::env::var("ASQUEEL_PG_DSN")?, NoTls)?;
    let rows = match &args[1..] {
        [mode, id] if mode == "lookup" => table.query(kw! {
            columns: COLUMNS, where: "$id = :id", sqlparams: kw! { id: id.parse::<i32>()? }, limit: 1
        })?.fetch(&mut db)?,
        [mode, text, ignore, limit] if mode == "search" =>
            search(&table, &mut db, text, ignore.parse()?, limit.parse()?)?,
        _ => return Err("expected lookup ID or search TEXT IGNORE_CASE LIMIT".into()),
    };
    let mut result = Vec::new();
    for row in rows {
        result.push(json!({
            "id": row.try_get::<_, i32>("id")?,
            "account_name": row.try_get::<_, String>("account_name")?,
            "suburb": row.try_get::<_, Option<String>>("suburb")?,
            "_at_state_name": row.try_get::<_, Option<String>>("_at_state_name")?,
        }));
    }
    println!("{}", json!(result));
    Ok(())
}
