use asqueel::{asqueel, declaration::ModelBuilder, kw};
use serde_json::json;

const TABLE: &str = "db.packages.app.tables.bill";

#[test]
fn repeated_macro_blocks_keep_the_first_position_and_reject_contradictions() {
    let source = asqueel!(db[
        package {name:"app"}[table {name:"bill",pkey:"id"}[
            column {name:"id::I"},column {name:"amount::N",indexed:"no"}
        ]],
        package {name:"app",comment:"Sales"}[table {name:"bill",name_long:"Bill"}[
            column {name:"amount",indexed:false,unique:"true"},
            aliasColumn {name:"total::N",relation_path:"$amount"},
            formulaColumn {name:"total::N",sql_formula:"$amount*2"}
        ]]
    ])
    .unwrap();
    let t = source.get_node(TABLE).unwrap().value.as_bag().unwrap();
    let cols = t.get_node("columns").unwrap().value.as_bag().unwrap();
    assert_eq!(
        cols.nodes()
            .iter()
            .map(|n| n.label.as_str())
            .collect::<Vec<_>>(),
        ["id", "amount"]
    );
    assert_eq!(cols.get_item_static("amount?indexed"), Some(false.into()));
    assert_eq!(cols.get_item_static("amount?unique"), Some(true.into()));
    assert_eq!(cols.get_item_static("amount?dtype"), Some("N".into()));
    let total = t.get_node("virtual_columns.total").unwrap();
    assert_eq!(total.node_tag.as_deref(), Some("formulaColumn"));
    assert!(!total.attrs.contains_key("relation_path"));
    assert!(
        asqueel!(db[package {name:"app",comment:"one"},package {name:"app",comment:"two"}])
            .is_err()
    );
}

#[test]
fn rejected_changes_leave_the_original_column_and_its_group_intact() -> Result<(), String> {
    let mut m = ModelBuilder::new();
    let mut db = m.db("d", kw! {})?;
    let mut p = db.package("app", kw! {})?;
    let mut t = p.table("bill", kw! {pkey:"id"})?;
    t.column("id::I", kw! {})?;
    let mut g = t.colgroup("cost", kw! {col_dtype:"T"})?;
    g.column("net::N", kw! {indexed:"yes"})?;
    for bad in ["net::N::T", "::I", "net::", "net::I"] {
        assert!(g.column(bad, kw! {}).is_err());
    }
    assert!(g.column("net::N", kw! {dtype:"N"}).is_err());
    g.column("net", kw! {indexed:true,name_long:"Value"})?;
    g.column("unit", kw! {})?;
    let source = m.finish()?;
    let cols = source
        .get_node(&format!("{TABLE}.columns"))
        .unwrap()
        .value
        .as_bag()
        .unwrap();
    assert_eq!(cols.get_item_static("net?dtype"), Some("N".into()));
    assert_eq!(cols.get_item_static("unit?group"), Some("cost.002".into()));
    assert_eq!(cols.get_item_static("unit?dtype"), Some("T".into()));
    Ok(())
}

#[test]
fn native_handles_for_connections_extensions_constraints_and_virtual_columns() -> Result<(), String>
{
    let mut m = ModelBuilder::new();
    let mut db = m.db("d", kw! {implementation:"postgres"})?;
    db.extension("vector", kw! {})?;
    db.connection("main", kw! {database:"d"})?
        .driver(kw! {connect_timeout:3})?;
    let mut p = db.package("app", kw! {})?;
    let mut t = p.table("bill", kw! {pkey:"id"})?;
    t.column("id::I", kw! {})?;
    t.column("code::T", kw! {encrypted:json!(null)})?;
    t.index(json!(["id", "code"]), kw! {})?;
    t.constraint("positive", "CHECK", kw! {check_clause:"id > 0"})?;
    t.computed_column("caption::T", kw! {})?;
    assert!(t.virtual_column("id").is_err());
    t.formula_column("link::I", "$id", kw! {})?;
    t.virtual_column("link")?
        .relation("app.bill.id", kw! {relation_name:"copies"})?;
    let source = m.finish()?;
    for path in [
        "db.extensions.vector",
        "db.connection.options.driver",
        "db.packages.app.tables.bill.constraints.positive",
        "db.packages.app.tables.bill.indexes.bill_id_code_key",
        "db.packages.app.tables.bill.virtual_columns.caption",
    ] {
        assert!(source.get_node(path).is_some(), "{path}");
    }
    assert_eq!(
        source.get_item_static(&format!(
            "{TABLE}.virtual_columns.link.relation_0?foreign_key"
        )),
        Some(false.into())
    );
    Ok(())
}

#[test]
fn driver_settings_are_checked_at_finish() -> Result<(), String> {
    let mut m = ModelBuilder::new();
    m.db("d", kw! {implementation:"sqlite"})?
        .connection("main", kw! {database:":memory:"})?
        .driver(kw! {connect_timeout:3})?;
    assert!(m.finish().err().unwrap().contains("connect_timeout"));
    Ok(())
}

#[test]
fn removed_options_are_rejected_without_changing_the_table() -> Result<(), String> {
    let mut m = ModelBuilder::new();
    let mut db = m.db("d", kw! {})?;
    let mut p = db.package("app", kw! {})?;
    let mut t = p.table("bill", kw! {pkey:"id"})?;
    t.column("id::I", kw! {})?;
    for name in [
        "reset",
        "df",
        "fullUpd",
        "archive",
        "release",
        "retention",
        "broadcast",
        "enabled_when",
        "sysrecords",
    ] {
        assert!(t.option(name, kw! {}).is_err(), "{name}");
    }
    t.option("counter", kw! {})?;
    m.finish()?;
    Ok(())
}
