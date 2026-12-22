use asqueel::prelude::*;
use serde_json::{json, Value};

fn invoice(dialect: &str) -> Table {
    let mut m = ModelBuilder::new();
    let mut db = m.db("bounds", kw! {implementation:dialect}).unwrap();
    let mut pkg = if dialect == "postgres" {
        db.package("app", kw! {sqlprefix:false,sqlschema:"pg_temp"})
            .unwrap()
    } else {
        db.package("app", kw! {sqlprefix:false}).unwrap()
    };
    let mut t = pkg.table("invoice", kw! {pkey:"id"}).unwrap();
    t.column("id", kw! {dtype:"I"}).unwrap();
    t.column("total", kw! {dtype:"I"}).unwrap();
    t.column("issued", kw! {dtype:"D"}).unwrap();
    t.column("parent_id", kw! {dtype:"I"})
        .unwrap()
        .relation("app.invoice.id", kw! {})
        .unwrap();
    t.formula_column(
        "within",
        "#IN_RANGE($total,:low,:high)",
        kw! {var_low:0,var_high:9,dtype:"B"},
    )
    .unwrap();
    t.formula_column("cycle", "#IN_RANGE($cycle,0,9)", kw! {dtype:"B"})
        .unwrap();
    let table = Table::from_source(&m.finish().unwrap(), "app.invoice").unwrap();
    table.update_env([("workdate", json!("2026-10-14")), ("locale", json!("it"))]);
    table
}

const DATA:&str="CREATE TEMP TABLE invoice(id INTEGER, total INTEGER, issued DATE, parent_id INTEGER);
INSERT INTO invoice VALUES(1, NULL, '2026-10-14', NULL),(2,0,'2026-10-14',1),(3,9,'2026-09-01',2),(4,10,NULL,3);";
fn queries(t: &Table) -> Vec<(asqueel::CompiledQuery, Vec<i32>)> {
    [
        (json!(null),json!(null),vec![1,2,3,4]),
        (json!(0),json!(null),vec![2,3,4]),
        (json!(null),json!(9),vec![2,3]),
        (json!(0),json!(9),vec![2,3]),
        (json!(9),json!(9),vec![3]),
        (json!(10),json!(9),vec![]),
    ].into_iter().map(|(low,high,ids)|{
        let opts=kw!{columns:"$id",where:"#IN_RANGE($total,:low,:high)",sqlparams:kw!{low:low,high:high},order_by:"$id"};
        let plan=t.plan_query(opts.clone()).unwrap();
        assert_eq!(plan.input_parameters,["high","low"]);
        assert!(!plan.sql.contains("#IN_RANGE"));
        (t.query(opts).unwrap(),ids)
    }).collect()
}

#[test]
fn sqlite_range_and_formula() {
    let t = invoice("sqlite");
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(&DATA.replace("TEMP ", "")).unwrap();
    for (q, ids) in queries(&t) {
        assert_eq!(
            q.query_sqlite(&db, |row| row.get::<_, i32>(0)).unwrap(),
            ids
        );
    }
    let q=t.query(kw!{columns:"$id",where:"$within AND $id>=:f1_low",sqlparams:kw!{f1_low:1},order_by:"$id"}).unwrap();
    assert_eq!(q.params["__asq_f1_low"], 0);
    assert_eq!(
        q.query_sqlite(&db, |row| row.get::<_, i32>(0)).unwrap(),
        [2, 3]
    );
    let q = t
        .query(kw! {columns:"$id",where:"@parent_id.within",order_by:"$id"})
        .unwrap();
    assert_eq!(
        q.query_sqlite(&db, |row| row.get::<_, i32>(0)).unwrap(),
        [3, 4]
    );
    assert!(matches!(
        t.plan_query(kw! {columns:"$cycle"}),
        Err(asqueel::Error::CyclicFormula(_))
    ));
    assert!(t
        .plan_query(kw! {columns:"$id",where:"#IN_RANGE($total+1,:low,:high)"})
        .is_err());
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN pointing to a disposable PostgreSQL database"]
fn postgres_range() -> Result<(), Box<dyn std::error::Error>> {
    let mut client =
        postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    client.batch_execute(DATA)?;
    for (q, ids) in queries(&invoice("postgres")) {
        assert_eq!(
            q.fetch(&mut client)?
                .iter()
                .map(|r| r.get::<_, i32>(0))
                .collect::<Vec<_>>(),
            ids
        );
    }
    Ok(())
}

#[test]
#[ignore = "run tests/in_range_parity.py"]
fn python_range_plans() {
    let path = std::env::var("ASQUEEL_RANGE_PLANS").unwrap();
    let cases: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert!(!cases.is_empty());
    let t = invoice("sqlite");
    for c in cases {
        let p=t.plan_query(kw!{columns:c["columns"].clone(),where:c["where"].clone(),sqlparams:c["values"].clone()}).unwrap();
        assert_eq!(p.sql, c["sql"]);
        assert_eq!(json!(p.params), c["params"]);
        assert_eq!(json!(p.input_parameters), c["inputs"]);
        assert_eq!(json!(p.environment_keys), c["keys"]);
    }
}
