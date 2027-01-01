use asqueel::{
    asqueel,
    declaration::{compose_recipe, registry, validate_references, validate_source, ModelBuilder},
    raw::RawCompiler,
    Table,
};
use genro_bag::{
    genro_tytx::{Encoded, Transport},
    Bag, Value,
};
use serde_json::json;

const TABLE: &str = "db.packages.app.tables.invoice";
const ID: &str = "db.packages.app.tables.invoice.columns.id";

fn model() -> Bag {
    asqueel!(db {name:"shop"}[package {name:"app"}[table {name:"invoice",pkey:"id"}[
        column {name:"id::I"},column {name:"title::T"}
    ]]])
    .unwrap()
}

fn wire(b: &Bag) -> String {
    let Encoded::Str(s) = b.to_tytx(&registry(), Transport::Json).unwrap() else {
        panic!()
    };
    s
}

#[test]
fn invalid_attribute_rejected_at_every_entry_point_without_partial_edits() {
    let base = model();
    let mut broken = model();
    broken
        .get_node_mut(TABLE)
        .unwrap()
        .attrs
        .insert("comment".into(), "new".into());
    broken
        .get_node_mut(ID)
        .unwrap()
        .attrs
        .insert("typo".into(), true.into());
    let mut b = ModelBuilder::new();
    b.contribute("base", &base).unwrap();
    let before = wire(&b.clone().into_recipe());
    for e in [
        validate_source(&broken).unwrap_err(),
        validate_references(&broken).unwrap_err(),
        compose_recipe(&[&base, &broken]).err().unwrap(),
        b.contribute("late", &broken).unwrap_err(),
        Table::from_source(&broken, "app.invoice")
            .err()
            .unwrap()
            .to_string(),
        RawCompiler::new(&wire(&broken)).err().unwrap().to_string(),
    ] {
        assert!(e.contains(ID) && e.contains("typo"), "{e}");
    }
    assert_eq!(wire(&b.finish().unwrap()), before);
}

#[test]
fn node_identity_parent_and_payload_are_checked() {
    for tag in ["unknown", "db", "table", "aliasColumn"] {
        let mut b = model();
        b.get_node_mut(ID).unwrap().node_tag = Some(tag.into());
        assert!(validate_source(&b).is_err());
    }
    let mut b = model();
    b.get_node_mut(ID)
        .unwrap()
        .attrs
        .insert("name".into(), "another".into());
    assert!(validate_source(&b).is_err());
    let mut b = model();
    b.get_node_mut(ID).unwrap().value = 42_i64.into();
    assert!(validate_source(&b).is_err());
    let mut b = model();
    b.get_node_mut(ID).unwrap().attrs.shift_remove("name");
    assert!(validate_source(&b).is_err());
}

#[test]
fn invalid_metadata_cannot_suppress_an_unknown_attribute() {
    let mut b = asqueel!(
        db[package { name: "app" }[table { name: "invoice" }[formulaColumn {
            name: "value",
            sql_formula: "1"
        }]]]
    )
    .unwrap();
    let n = b
        .get_node_mut(&format!("{TABLE}.virtual_columns.value"))
        .unwrap();
    n.attrs.insert("typo".into(), true.into());
    n.attrs.insert(
        "_meta".into(),
        json!({"inherited_attributes":["typo"]}).into(),
    );
    assert!(validate_source(&b).unwrap_err().contains("typo"));
}

#[test]
fn disabled_settings_and_resets_are_validated_before_the_next_layer() {
    let off = asqueel!(
        db[package { name: "app" }[table { name: "invoice" }[options[sysFields { id: false }]]]]
    )
    .unwrap();
    let mut bad = off.clone();
    bad.get_node_mut(&format!("{TABLE}.options.sysFields"))
        .unwrap()
        .attrs
        .insert(
            "_meta".into(),
            json!({"disabled_fields":{"id":{"typo":true}}}).into(),
        );
    assert!(validate_source(&bad).is_err());
    let mut bad = off.clone();
    bad.get_node_mut(&format!("{TABLE}.options"))
        .unwrap()
        .attrs
        .insert("_meta".into(), json!({"option_resets":["driver"]}).into());
    assert!(compose_recipe(&[&off, &bad]).is_err());
    let mut bad = off.clone();
    bad.get_node_mut(&format!("{TABLE}.options"))
        .unwrap()
        .attrs
        .insert("_meta".into(), Value::from("invalid"));
    assert!(validate_source(&bad).is_err());
}

#[test]
fn cross_layer_conflict_is_detected_after_the_merge() {
    let first = asqueel!(
        db[package { name: "app" }[table { name: "invoice" }[virtualRelation {
            name: "selected",
            relation: "@items",
            one_one: true
        }]]]
    )
    .unwrap();
    let second = asqueel!(
        db[package { name: "app" }[table { name: "invoice" }[virtualRelation {
            name: "selected",
            relation: "@items",
            limit: 2
        }]]]
    )
    .unwrap();
    validate_source(&first).unwrap();
    validate_source(&second).unwrap();
    assert!(compose_recipe(&[&first, &second])
        .err()
        .unwrap()
        .contains("one_one"));
}

#[test]
fn connection_errors_do_not_expose_credentials() {
    let mut b = asqueel!(
        db[connection {
            name: "main",
            database: "shop"
        }]
    )
    .unwrap();
    b.get_node_mut("db.connection")
        .unwrap()
        .attrs
        .insert("password".into(), json!({"invalid":"private-value"}).into());
    assert!(!validate_source(&b).unwrap_err().contains("private-value"));
}

#[test]
fn explicit_null_formula_is_omitted_only_with_a_subquery() {
    let mut b = asqueel!(
        db[package { name: "app" }[table { name: "invoice" }[formulaColumn {
            name: "cnt",
            select: json!({"table":"app.invoice","columns":"COUNT(*)"})
        }]]]
    )
    .unwrap();
    let path = format!("{TABLE}.virtual_columns.cnt");
    b.get_node_mut(&path)
        .unwrap()
        .attrs
        .insert("sql_formula".into(), Value::default());
    validate_source(&b).unwrap();
    b.get_node_mut(&path).unwrap().attrs.shift_remove("select");
    assert!(validate_source(&b).is_err());
}

#[test]
fn invalid_group_defaults_are_rejected_even_when_added_after_construction() {
    let mut b = asqueel!(
        db[package { name: "app" }[table { name: "invoice" }[colgroup { name: "details" }]]]
    )
    .unwrap();
    b.get_node_mut(&format!("{TABLE}.colgroup_details"))
        .unwrap()
        .attrs
        .insert("col_typo".into(), true.into());
    assert!(validate_source(&b).unwrap_err().contains("col_typo"));
}

#[test]
fn inherited_named_queries_survive_wire_and_another_contribution() {
    let first = asqueel!(
        db[package { name: "app" }[table { name: "invoice" }[formulaColumn {
            name: "value",
            sql_formula: "#rows",
            select_rows: json!({"table":"app.invoice","columns":"MAX($id)"}),
            var_threshold: 7
        }]]]
    )
    .unwrap();
    let next = asqueel!(
        db[package { name: "app" }[table { name: "invoice" }[aliasColumn {
            name: "value",
            relation_path: "$id"
        }]]]
    )
    .unwrap();
    let merged = compose_recipe(&[&first, &next]).unwrap();
    let encoded = merged.to_tytx(&registry(), Transport::Json).unwrap();
    let imported = Bag::from_tytx(&registry(), &encoded, Transport::Json, true).unwrap();
    let final_model = compose_recipe(&[&model(), &imported]).unwrap();
    let value = final_model
        .get_node(&format!("{TABLE}.virtual_columns.value"))
        .unwrap();
    assert_eq!(value.attrs.get("var_threshold"), Some(&7_i64.into()));
    assert!(value.attrs.contains_key("select_rows"));
    assert!(!value.attrs.contains_key("sql_formula"));
    validate_references(&final_model).unwrap();
}

#[test]
fn prepared_bag_item_size_must_match_a_local_type() {
    use asqueel::kw;
    const PRICE: &str = "db.packages.app.tables.invoice.virtual_columns.price";
    for dialect in ["sqlite", "postgres", "mysql", "duckdb", "mssql"] {
        let mut builder = ModelBuilder::new();
        let mut db = builder.db("shop", kw! {implementation:dialect}).unwrap();
        let mut pkg = db.package("app", kw! {}).unwrap();
        pkg.column_type("money", "N", kw! {size:"14,2",name_long:"Amount"})
            .unwrap();
        let mut table = pkg.table("invoice", kw! {pkey:"id"}).unwrap();
        table.column("id", kw! {dtype:"I"}).unwrap();
        table.column("details", kw! {dtype:"X"}).unwrap();
        table
            .bag_item_column("price", "$details", "price", kw! {dtype:"money"})
            .unwrap();
        let mut bag = builder.finish().unwrap();
        Table::from_source(&bag, "app.invoice").unwrap();
        let attrs = &mut bag.get_node_mut(PRICE).unwrap().attrs;
        attrs.insert("size".into(), "14,2".into());
        assert!(validate_source(&bag).is_err());
        let attrs = &mut bag.get_node_mut(PRICE).unwrap().attrs;
        attrs.insert("dtype".into(), "N".into());
        attrs.insert("name_long".into(), "Amount".into());
        let prepared = Bag::from_tytx(
            &registry(),
            &Encoded::from(wire(&bag).as_str()),
            Transport::Json,
            true,
        )
        .unwrap();
        Table::from_source(&prepared, "app.invoice").unwrap();
        for (field, value) in [("size", "15,2"), ("dtype", "T"), ("unknown", "14,2")] {
            let mut invalid = prepared.clone();
            invalid
                .get_node_mut(PRICE)
                .unwrap()
                .attrs
                .insert(field.into(), value.into());
            assert!(validate_source(&invalid).is_err(), "{dialect} {field}");
        }
    }
}

#[test]
fn nullable_document_parent_is_specific_to_full_text_metadata() {
    let mut bag = model();
    let path = "db.packages.app.tables.invoice.columns.title";
    bag.get_node_mut(path)
        .unwrap()
        .attrs
        .insert("fts_parent".into(), json!(null).into());
    assert!(validate_source(&bag).is_err());
    let attrs = &mut bag.get_node_mut(path).unwrap().attrs;
    attrs.insert("fts_source".into(), "app_invoice_id".into());
    attrs.insert("fts_language".into(), "english".into());
    validate_source(&bag).unwrap();
    bag.get_node_mut(path)
        .unwrap()
        .attrs
        .insert("fts_parent".into(), false.into());
    assert!(validate_source(&bag).is_err());
}
