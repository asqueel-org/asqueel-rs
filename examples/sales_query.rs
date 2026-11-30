//! Default: export the model and plan for the parity test. See docs/syntax-review.md.
use asqueel::prelude::*;
use asqueel::CompiledQuery;
use postgres::{Client, NoTls};
use rust_decimal::Decimal;
use serde_json::json;
use std::error::Error;

#[path = "support/sales.rs"]
mod sales;

fn invoices_for_customer(
    invoice: &Table,
    customer_id: Option<i32>,
) -> Result<asqueel::CompiledQuery, asqueel::Error> {
    let columns = "$id, $client, $amount";
    let order = "$amount DESC, $id ASC";
    match customer_id {
        Some(customer) => invoice.query(kw! {
            columns: columns, where: "$customer_id = :customer",
            sqlparams: kw! { customer: customer }, order_by: order,
        }),
        None => invoice.query(kw! { columns: columns, order_by: order }),
    }
}

fn print_native_fetch(query: &CompiledQuery) -> Result<(), Box<dyn Error>> {
    let mut client = Client::connect(&std::env::var("ASQUEEL_PG_DSN")?, NoTls)?;
    let mut tx = client.transaction()?;
    tx.batch_execute(include_str!("../tests/fixtures/sales-review.sql"))?;
    let mut result = Vec::new();
    for row in query.fetch(&mut tx)? {
        let id: i32 = row.try_get("id")?;
        let client: Option<&str> = row.try_get("client")?;
        let amount: Decimal = row.try_get("amount")?;
        result.push(json!({ "id": id, "client": client, "amount": amount.to_string() }));
    }
    tx.rollback()?;
    println!("{}", json!({"query": query, "rows": result}));
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let first = args.next();
    let mode = first.as_deref();
    let schema = match mode {
        Some("--demo-pg" | "--fetch-pg") => "pg_temp",
        Some("--sql") | None => "sales",
        Some(schema) => schema,
    };
    let customer_id = args.next().map(|arg| arg.parse()).transpose()?;
    if args.next().is_some() {
        return Err(
            "usage: sales_query [--sql | --demo-pg | --fetch-pg | schema] [customer_id]".into(),
        );
    }
    let source = sales::model("postgres", schema)?;
    let invoice = Table::from_source(&source, "sales.invoice")?;
    let customer_id = if mode == Some("--fetch-pg") {
        customer_id
    } else {
        customer_id.or(Some(1))
    };
    let query = invoices_for_customer(&invoice, customer_id)?;

    match mode {
        Some("--fetch-pg") => print_native_fetch(&query)?,
        Some("--sql") => println!("{};\n-- params: {}", query.sql, json!(query.params)),
        Some("--demo-pg") => {
            // This fixture uses one integer psql variable. Only emit a validated integer.
            let id = query
                .params
                .get("customer")
                .and_then(|v| v.as_i64())
                .ok_or("the demo expects an integer parameter named customer")?;
            println!("\\set ON_ERROR_STOP on\n\\set customer {id}\nBEGIN;");
            print!("{}", include_str!("../tests/fixtures/sales-review.sql"));
            println!("{};\nROLLBACK;", query.sql);
        }
        _ => println!(
            "{}",
            json!({"source": source.to_tytx(&asqueel::declaration::registry(), genro_bag::genro_tytx::Transport::Json, false)?.cast_str(), "query": query})
        ),
    }
    Ok(())
}
