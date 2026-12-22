//! cargo run --example invoice_query -- [--customer-name|--double-amount|--quad-amount|--adjusted-amount MULTIPLIER] invoices.sqlite [customer-name]
use asqueel::prelude::*;
use rusqlite::{Connection, OpenFlags};

#[path = "support/fetch.rs"]
mod fetch;
#[path = "support/sales.rs"]
mod sales;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = std::env::args().skip(1).peekable();
    let query_option = args.next_if(|arg| {
        matches!(
            arg.as_str(),
            "--customer-name" | "--double-amount" | "--quad-amount" | "--adjusted-amount"
        )
    });
    let multiplier = if query_option.as_deref() == Some("--adjusted-amount") {
        Some(
            args.next()
                .ok_or("expected amount multiplier")?
                .parse::<i64>()?,
        )
    } else {
        None
    };
    let database = args.next().ok_or("expected SQLite database path")?;
    let source = sales::model("sqlite", "main")?;
    let invoices = Table::from_source(&source, "sales.invoice")?;
    let invoices = if std::env::var("ASQUEEL_RAW_SQL").as_deref() == Ok("1") {
        invoices.into_raw_sql()
    } else {
        invoices
    };
    if let Some(multiplier) = multiplier {
        invoices.update_env([("multiplier", multiplier.into())]);
    }
    let (columns, order) = match query_option.as_deref() {
        Some("--customer-name") => ("$id, $customer_name", "$customer_name ASC, $id DESC"),
        Some("--adjusted-amount") => (
            "$id, @customer_id.name AS customer, $adjusted_amount",
            "$adjusted_amount DESC, $id ASC",
        ),
        Some("--quad-amount") => (
            "$id, @customer_id.name AS customer, $quad_amount",
            "$quad_amount DESC, $id ASC",
        ),
        Some("--double-amount") => (
            "$id, @customer_id.name AS customer, $double_amount",
            "$double_amount DESC, $id ASC",
        ),
        _ => (
            "$id, @customer_id.name AS customer",
            "@customer_id.name ASC, $id DESC",
        ),
    };
    let query = match args.next() {
        Some(who) => invoices.query(kw! {
            columns: columns, where: "@customer_id.name = :who",
            sqlparams: kw! { who: who }, order_by: order,
        }),
        None => invoices.query(kw! { columns: columns, order_by: order }),
    }?;
    let connection = Connection::open_with_flags(database, OpenFlags::SQLITE_OPEN_READ_ONLY)?;
    fetch::print(&query, &connection)?;
    Ok(())
}
