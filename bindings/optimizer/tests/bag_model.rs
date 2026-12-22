use asqueel::{asqueel, declaration::registry, Table};
use genro_bag::{genro_tytx::Transport, Bag};

// Use the consumer's direct Bag dependency, just as Gallery does.
#[test]
fn consumer_can_load_a_tytx_model_and_select_a_mapped_column() {
    let registry = registry();
    let source = asqueel!(db [packages [
        package { name: "sales" } [table { name: "customer", pkey: "id" } [
            column { name: "id", dtype: "I" },
            column { name: "city", sqlname: "città" },
        ]]
    ]])
    .unwrap();
    let wire = source.to_tytx(&registry, Transport::Json).unwrap();
    let model = Bag::from_tytx(&registry, &wire, Transport::Json, true).unwrap();
    let table = Table::from_source(&model, "sales.customer").unwrap();
    let plan = table.select("$city", None, None).unwrap();
    assert!(plan.sql.contains("\"città\" AS \"city\""), "{}", plan.sql);
}
