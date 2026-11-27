use asqueel::{Error, Table};
use serde_json::json;

#[test]
fn projection_and_order_resolve_the_same_physical_column() {
    let table = Table::new("main", "Order", &[("name", "a\"b"), ("count", "count")]).unwrap();
    let plan = table
        .select("$name", None, Some("$count DESC, $name"))
        .unwrap();
    assert_eq!(plan.sql,"SELECT \"t0\".\"a\"\"b\" AS \"name\"\n FROM \"main\".\"Order\" AS \"t0\"\nORDER BY \"t0\".\"count\" DESC, \"t0\".\"a\"\"b\"");
    assert!(plan.params.is_empty());
}
#[test]
fn values_are_bound_and_unsupported_expressions_are_reported() {
    let t = Table::new("main", "product", &[("name", "name")]).unwrap();
    let data = json!("O'Brien");
    let q = t
        .select("$name", Some(("$name = :name", data.clone())), None)
        .unwrap();
    assert_eq!(q.params["name"], data);
    assert!(!q.sql.contains("O'Brien"));
    assert!(matches!(
        t.select("$unknown", None, None),
        Err(Error::UnknownColumn(_))
    ));
    assert!(t.select("$name", None, Some("$name SIDEWAYS")).is_err());
    assert!(t
        .select("$name", Some(("$name = :x + 1", json!(2))), None)
        .is_err());
}
