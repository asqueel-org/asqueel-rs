//! The model of Python tests/test_composed_reads_backends.py.
use asqueel::prelude::*;
use genro_bag::Bag;
use serde_json::{json, Value};

/// SQLite uses the default schema. PostgreSQL uses `schema`.
pub fn model(implementation: &str, schema: Option<&str>) -> Result<Bag, String> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("composed", kw! { implementation: implementation })?;
    let mut package = match schema {
        Some(schema) => db.package("app", kw! { sqlschema: schema, sqlprefix: false })?,
        None => db.package("app", kw! { sqlprefix: false })?,
    };
    let mut region = package.table("region", kw! { pkey: "id" })?;
    region.column("id", kw! { dtype: "I" })?;
    region.column("name", kw! { dtype: "T" })?;
    let mut customer = package.table("customer", kw! { pkey: "id" })?;
    customer.column("id", kw! { dtype: "I" })?;
    customer
        .column("region_id", kw! { dtype: "I" })?
        .relation("app.region.id", kw! {})?;
    customer.column("name", kw! { dtype: "T" })?;
    for (name, expression) in [("n_invoices", "count(*)"), ("invoiced", "sum($total)")] {
        let select =
            json!({"table": "app.invoice", "columns": expression, "where": "$who=#THIS.id"});
        customer.formula_column(name, Value::Null, kw! { dtype: "L", select: select })?;
    }
    let mut supplier = package.table("supplier", kw! { pkey: "id" })?;
    supplier.column("id", kw! { dtype: "I" })?;
    supplier.column("name", kw! { dtype: "T" })?;
    let mut invoice = package.table("invoice", kw! { pkey: "id" })?;
    invoice.column("id", kw! { dtype: "I" })?;
    invoice
        .column("who", kw! { dtype: "I" })?
        .relation("app.customer.id", kw! {})?;
    invoice
        .column("vendor", kw! { dtype: "I" })?
        .relation("app.supplier.id", kw! {})?;
    invoice.column("total", kw! { dtype: "I" })?;
    let mut line = package.table("line", kw! { pkey: "id" })?;
    line.column("id", kw! { dtype: "I" })?;
    line.column("invoice_id", kw! { dtype: "I" })?
        .relation("app.invoice.id", kw! {})?;
    line.column("qty", kw! { dtype: "I" })?;
    model.finish()
}
