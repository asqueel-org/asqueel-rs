use asqueel::{
    asqueel,
    declaration::{compose_recipe, metadata},
    prelude::*,
};
use genro_bag::{genro_tytx::Transport, Bag, Value};
use serde_json::json;

fn fixture() -> Bag {
    asqueel!(db[package{name:"app"}[table{name:"item",pkey:"id"}[
        column{name:"id::I"},column{name:"amount::N"},
        formulaColumn{name:"total",sql_formula:"$amount * 2",dtype:"N"}
    ]]])
    .unwrap()
}
const ID: &str = "db.packages.app.tables.item.columns.id";

#[test]
fn shared_across_nodes_and_absent_from_recipe() {
    let b = fixture();
    let id = b.get_node(ID).unwrap();
    assert!(!id.attrs.contains_key("_meta"));
    assert_eq!(metadata(id, "projects_column"), Some(&Value::from(true)));
    let c = SqlModelCatalog::new(&b).unwrap();
    for n in c.nodes() {
        assert!(!n.attrs.contains_key("_meta"), "{}", n.path());
    }
    let t = c.table("app.item").unwrap();
    assert_eq!(
        t.node().meta("attribute_families"),
        Some(&Value::from(json!(["partition_"])))
    );
    let a = t.field("amount").unwrap();
    assert!(std::ptr::eq(
        a.meta("projects_column").unwrap(),
        metadata(id, "projects_column").unwrap()
    ));
    assert_eq!(a.meta("projects_relation"), Some(&true.into()));
    assert_eq!(
        a.meta("attribute_families"),
        Some(&Value::from(json!(["validate_"])))
    );
    assert_eq!(
        t.field("total").unwrap().meta("attribute_families"),
        Some(&Value::from(json!(["var_", "select_", "exists_"])))
    );
    assert!(a.meta("missing").is_none());
}

#[test]
fn roundtrip_and_override() {
    let mut legacy = SqlModelCatalog::new(&fixture()).unwrap().expanded_source();
    legacy.get_node_mut(ID).unwrap().attrs.insert("_meta".into(),Value::from(json!({
        "projects_column":true,"attribute_families":["validate_"],"projects_relation":false,"custom":"città"
    })));
    let mut smaller = compose_recipe(&[&legacy]).unwrap();
    assert_eq!(
        smaller.get_node(ID).unwrap().attrs["_meta"],
        Value::from(json!({"projects_relation":false,"custom":"città"}))
    );
    let cat = SqlModelCatalog::new(&legacy).unwrap();
    assert_eq!(
        cat.node(ID).unwrap().meta("projects_relation"),
        Some(&false.into())
    );
    assert_eq!(
        cat.node(ID).unwrap().meta("custom").unwrap().as_str(),
        Some("città")
    );
    let merged = compose_recipe(&[&fixture(), &legacy]).unwrap();
    assert_eq!(merged, smaller);
    let reg = asqueel::declaration::registry();
    for bag in [&smaller, &cat.expanded_source()] {
        let packed = bag.to_tytx(&reg, Transport::Msgpack).unwrap();
        assert_eq!(
            &Bag::from_tytx(&reg, &packed, Transport::Msgpack, true).unwrap(),
            bag
        );
        let text = bag.to_tytx(&reg, Transport::Json).unwrap();
        let round = Bag::from_tytx(&reg, &text, Transport::Json, true).unwrap();
        let c = SqlModelCatalog::new(&round).unwrap();
        assert_eq!(
            c.node(ID).unwrap().meta("projects_column"),
            Some(&true.into())
        );
        assert_eq!(
            c.node(ID).unwrap().meta("projects_relation"),
            Some(&false.into())
        );
        assert_eq!(
            c.node(ID).unwrap().meta("custom").unwrap().as_str(),
            Some("città")
        );
        assert_eq!(c.source(), cat.source());
    }
    smaller
        .get_node_mut(ID)
        .unwrap()
        .attrs
        .insert("_meta".into(), true.into());
    assert!(SqlModelCatalog::new(&smaller).is_err());
    assert!(legacy.get_node(ID).unwrap().attrs.contains_key("_meta"));
}

#[test]
fn expand_unprepared_recipe_without_changing_the_input() {
    let source = fixture();
    let full = asqueel::declaration::expanded_recipe(&source).unwrap();
    assert_eq!(
        full.get_node(ID).unwrap().attrs["_meta"],
        Value::from(json!({
            "projects_column":true,"attribute_families":["validate_"],"projects_relation":true
        }))
    );
    assert!(!source.get_node(ID).unwrap().attrs.contains_key("_meta"));
    assert_eq!(compose_recipe(&[&full]).unwrap(), source);
}
