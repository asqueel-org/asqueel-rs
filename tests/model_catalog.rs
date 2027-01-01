//! Public model inspection is independent of database connections.
use asqueel::prelude::*;

#[test]
fn ordered_snapshot_and_bidirectional_lookup() -> Result<(), Box<dyn std::error::Error>> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("shop", kw! {implementation:"postgres"})?;
    let mut pkg = db.package("sales", kw! {sqlprefix:false})?;
    let mut invoice = pkg.table("invoice", kw! {pkey:"id"})?;
    invoice.column("id::I", kw! {})?;
    invoice
        .column("customer::I", kw! {})?
        .relation("sales.customer.id", kw! {relation_name:"invoices"})?;
    invoice.alias_column("region", "@customer.region", kw! {})?;
    let mut customer = pkg.table("customer", kw! {pkey:"id"})?;
    customer.column("id::I", kw! {})?;
    customer.column("region::T", kw! {})?;
    let source = model.finish()?;
    let cat = SqlModelCatalog::new(&source)?;
    drop(source);
    assert_eq!(cat.db_name(), Some("shop"));
    assert_eq!(cat.package("sales").unwrap().path(), "db.packages.sales");
    assert_eq!(
        cat.tables().map(|t| t.key()).collect::<Vec<_>>(),
        ["sales.invoice", "sales.customer"]
    );
    assert!(cat.table("oops").is_none());
    let t = cat.table("sales.invoice").unwrap();
    let fk = t.field("customer").unwrap();
    assert_eq!(fk.dtype(), Some("I"));
    assert_eq!(cat.node(fk.path()).unwrap().table().unwrap().key(), t.key());
    assert_eq!(fk.parent().unwrap().children().len(), 2);
    assert_eq!(t.fields().len(), 3);
    assert_eq!(t.virtual_columns().len(), 1);
    assert_eq!(t.relations_for("customer").len(), 1);
    assert_eq!(t.relations_for("id").len(), 0);
    assert!(t.follow("unknown").is_err());
    let edge = t.follow("@customer")?;
    assert!(edge.forward && !edge.many);
    assert_eq!(edge.origin_keys, ["customer"]);
    assert_eq!(edge.target_keys, ["id"]);
    let reverse = edge.target.follow("invoices")?;
    assert!(!reverse.forward && reverse.many);
    assert_eq!(reverse.target.key(), t.key());
    assert_eq!(reverse.target_keys, edge.origin_keys);
    Ok(())
}

#[test]
fn expansion_and_composite_keys() -> Result<(), String> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("shop", kw! {implementation:"postgres"})?;
    let mut pkg = db.package("sales", kw! {})?;
    let mut t = pkg.table("item", kw! {pkey:"pair"})?;
    t.column("store::I", kw! {})?;
    t.column("number::I", kw! {})?;
    t.composite_column("pair", "store,number", kw! {})?;
    let mut other = pkg.table("invoice", kw! {pkey:"id"})?;
    other.column("id::I", kw! {})?;
    other.sys_fields(kw! {id:false,draft:true})?;
    let cat = model.finish_catalog()?;
    let t = cat.table("sales.item").unwrap();
    assert_eq!(t.primary_key(), Some("pair"));
    assert_eq!(t.physical_keys(), ["store", "number"]);
    assert_eq!(t.composites().len(), 1);
    assert_eq!(
        cat.table("sales.invoice")
            .unwrap()
            .field("__is_draft")
            .unwrap()
            .dtype(),
        Some("B")
    );
    Ok(())
}

#[test]
fn reject_dangling_edge_before_reading_catalog() -> Result<(), String> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("shop", kw! {implementation:"postgres"})?;
    let mut pkg = db.package("sales", kw! {})?;
    let mut t = pkg.table("item", kw! {pkey:"id"})?;
    t.column("id::I", kw! {})?
        .relation("sales.missing.id", kw! {})?;
    assert!(model.finish_catalog().is_err());
    Ok(())
}
