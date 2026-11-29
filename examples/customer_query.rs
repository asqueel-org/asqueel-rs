//! cargo run --example customer_query -- customers.sqlite ada
use asqueel::prelude::*;
use rusqlite::{Connection, OpenFlags};

#[path = "support/customer.rs"]
mod customer;
#[path = "support/fetch.rs"]
mod fetch;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1);
    let database = args
        .next()
        .ok_or("expected SQLite database path and creator")?;
    let creator = args.next().ok_or("expected creator")?;
    let source = customer::source(&database)?;
    let table = Table::from_source(&source, "sales.customer")?;
    let query = table.query(kw! {
        columns: "$id, $name", where: "$created_by = :creator",
        sqlparams: kw! {creator: creator}, order_by: "$name ASC, $id DESC",
    })?;
    let connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    fetch::print(&query, &connection)?;
    Ok(())
}
