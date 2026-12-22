use asqueel::prelude::*;
use genro_bag::Bag;

pub fn model(implementation: &str, schema: &str) -> Result<Bag, String> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("billing", kw! { implementation: implementation })?;
    let mut sales = db.package("sales", kw! { sqlschema: schema, sqlprefix: false })?;

    let mut customer = sales.table("customer", kw! { pkey: "id" })?;
    customer.column("id", kw! { dtype: "I", sqlname: "customer_key" })?;
    customer.column("name", kw! { dtype: "T", sqlname: "full_name" })?;
    let mut cc = customer.colgroup("address", kw! { name_long: "Indirizzo", col_dtype: "T" })?;
    cc.column("street", kw! {})?;
    cc.column("city", kw! {})?;
    cc.column("postal_code", kw! { dtype: "A", size: "10" })?;
    customer.column("email", kw! { dtype: "T", unique: true })?;
    customer.column(
        "created_by",
        kw! { dtype: "T", onInserting: "setCurrentUser" },
    )?;

    let mut invoice = sales.table("invoice", kw! { pkey: "id" })?;
    invoice.column("id", kw! { dtype: "I" })?;
    invoice.column("issued_on", kw! { dtype: "D" })?;
    invoice.column("paid", kw! { dtype: "B" })?;
    invoice.column(
        "amount",
        kw! { dtype: "N", size: "12,2", sqlname: "net_amount" },
    )?;
    invoice
        .column("customer_id", kw! { dtype: "I", sqlname: "customer_ref" })?
        .relation("sales.customer.id", kw! {})?;
    invoice.index("customer_id", kw! {})?;
    invoice.alias_column("client", "@customer_id.name", kw! {})?;
    invoice.formula_column("customer_name", "@customer_id.name", kw! { dtype: "T" })?;
    invoice.formula_column(
        "adjusted_amount",
        "$amount * :env_multiplier",
        kw! { dtype: "N" },
    )?;
    invoice.formula_column("double_amount", "$amount * 2", kw! { dtype: "N" })?;
    invoice.formula_column("quad_amount", "$double_amount * 2", kw! { dtype: "N" })?;
    model.finish()
}
