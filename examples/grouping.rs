//! cargo run --example grouping -- sqlite
//!
//! Print the SQL of ROLLUP, CUBE and GROUPING SETS for one dialect:
//! sqlite, postgres, duckdb, mysql or mssql. The example opens no connection.
use asqueel::prelude::*;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dialect = std::env::args().nth(1).unwrap_or_else(|| "sqlite".into());
    let mut model = ModelBuilder::new();
    let mut db = model.db("sales", kw! { implementation: dialect.as_str() })?;
    let mut package = db.package("app", kw! { sqlprefix: false })?;
    let mut customer = package.table("customer", kw! { pkey: "id" })?;
    customer.column("id", kw! { dtype: "I" })?;
    customer.column("region", kw! { dtype: "T" })?;
    let mut invoice = package.table("invoice", kw! { pkey: "id" })?;
    invoice.column("id", kw! { dtype: "I" })?;
    invoice
        .column("customer", kw! { dtype: "I" })?
        .relation("app.customer.id", kw! {})?;
    let mut sale = package.table("sale", kw! { pkey: "id" })?;
    sale.column("id", kw! { dtype: "I" })?;
    sale.column("product", kw! { dtype: "T" })?;
    sale.column("amount", kw! { dtype: "I" })?;
    sale.column("invoice", kw! { dtype: "I" })?
        .relation("app.invoice.id", kw! {})?;
    let source = model.finish()?;

    let sale = QueryEnvironment::default().table(&source, "app.sale")?;
    let report = sale.sql_query(kw! {
        columns: "@invoice.@customer.region AS region, $product, SUM($amount) AS total, \
            GROUPING(@invoice.@customer.region) AS all_regions, \
            GROUPING($product) AS all_products",
        order_by: "GROUPING(@invoice.@customer.region), @invoice.@customer.region, \
            GROUPING($product), $product"
    });
    let dimensions = "@invoice.@customer.region, $product";
    for (title, query) in [
        ("ROLLUP", report.clone().rollup(dimensions)?),
        ("CUBE", report.clone().cube(dimensions)?),
        (
            "GROUPING SETS",
            report.grouping_sets(&[dimensions, "$product", ""])?,
        ),
    ] {
        println!("-- {title}\n{};\n", query.plan()?.sql);
    }
    Ok(())
}
