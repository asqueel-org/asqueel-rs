use asqueel::asqueel;
use asqueel::declaration::{compose_recipe, validate_references, ModelBuilder};
use asqueel::kw;

const TABLE: &str = "db.packages.sales.tables.invoice";

#[test]
fn forward_relation_is_resolved_after_the_last_package() {
    let mut sales = ModelBuilder::new();
    let mut db = sales.db("d", kw! {}).unwrap();
    let mut package = db.package("sales", kw! {}).unwrap();
    let mut invoice = package.table("invoice", kw! { pkey: "id" }).unwrap();
    invoice.column("id", kw! { dtype: "I" }).unwrap();
    invoice
        .column("customer", kw! { dtype:"I" })
        .unwrap()
        .relation("crm.customer.id", kw! {})
        .unwrap();
    let base = sales.into_recipe();
    let crm = asqueel!(
        db { name: "d" }[packages[package { name: "crm" }[table {
            name: "customer",
            pkey: "id"
        }[column {
            name: "id",
            dtype: "I"
        }]]]]
    )
    .unwrap();
    let mut model = ModelBuilder::new();
    model.contribute("sales", &base).unwrap();
    assert!(model.clone().finish().is_err());
    model.contribute("crm", &crm).unwrap();
    model.finish().unwrap();
    assert!(validate_references(&base).is_err());
}

#[test]
fn named_contributions_are_atomic_and_maintain_attribute_ownership() {
    let base = asqueel!(
        db[packages[package { name: "sales" }[table {
            name: "invoice",
            name_long: "Bill",
            comment: "original"
        }]]]
    )
    .unwrap();
    let edit = asqueel!(
        db[packages[package { name: "sales" }[table {
            name: "invoice",
            name_long: "Invoice"
        }]]]
    )
    .unwrap();
    let bad = asqueel!(db[packages[package {name:"sales"}[
        table {name:"other"}, table {name:"invoice", comment:"different"}
    ]]])
    .unwrap();
    let mut model = ModelBuilder::new();
    assert!(model.contribute(" ", &base).is_err());
    model.contribute("sales", &base).unwrap();
    model.contribute("editor", &edit).unwrap();
    model.contribute("editor", &edit).unwrap();
    assert!(model
        .contribute("sales", &bad)
        .unwrap_err()
        .contains("comment"));
    let result = model.into_recipe();
    assert!(result.get_node("db.packages.sales.tables.other").is_none());
    let path = format!("{TABLE}?name_long");
    assert_eq!(result.get_item_static(&path), Some("Invoice".into()));
    assert_eq!(base.get_item_static(&path), Some("Bill".into()));
}

#[test]
fn switching_virtual_kind_discards_the_old_definition_only() {
    let before = asqueel!(
        db[packages[package { name: "sales" }[table { name: "invoice" }[aliasColumn {
            name: "total",
            relation_path: "$amount",
            name_long: "Total"
        }]]]]
    )
    .unwrap();
    let after = asqueel!(
        db[packages[package { name: "sales" }[table { name: "invoice" }[formulaColumn {
            name: "total",
            sql_formula: "$amount * 2"
        }]]]]
    )
    .unwrap();
    let physical = asqueel!(
        db[packages
            [package { name: "sales" }[table { name: "invoice" }[column { name: "total" }]]]]
    )
    .unwrap();
    assert!(compose_recipe(&[]).is_err());
    assert!(compose_recipe(&[&before, &physical]).is_err());
    let result = compose_recipe(&[&before, &after]).unwrap();
    let n = result
        .get_node(&format!("{TABLE}.virtual_columns.total"))
        .unwrap();
    assert_eq!(n.node_tag.as_deref(), Some("formulaColumn"));
    assert!(!n.attrs.contains_key("relation_path"));
    assert_eq!(n.attrs.get("name_long"), Some(&"Total".into()));
}

#[test]
fn option_settings_survive_a_temporary_disable() {
    let before = asqueel!(
        db[packages[package { name: "sales" }[table { name: "invoice" }[options[sysFields {
            id: serde_json::json!({"type":"uuid","indexed":true})
        }]]]]]
    )
    .unwrap();
    let off = asqueel!(
        db[packages[package { name: "sales" }
            [table { name: "invoice" }[options[sysFields { id: false }]]]]]
    )
    .unwrap();
    let on = asqueel!(
        db[packages[package { name: "sales" }
            [table { name: "invoice" }[options[sysFields { id: true }]]]]]
    )
    .unwrap();
    let interim = compose_recipe(&[&before, &off]).unwrap();
    let result = compose_recipe(&[&interim, &on]).unwrap();
    let path = format!("{TABLE}.options.sysFields?id");
    assert_eq!(result.get_item_static(&path), before.get_item_static(&path));
    assert_ne!(result.get_item_static(&path), Some(true.into()));
}
