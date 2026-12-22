//! Model snapshot contract, exercised without a host runtime.
use asqueel::{prelude::*, ApplicationInputs, Error};
use serde_json::{json, Value};
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

fn table(dialect: &str, inputs: ApplicationInputs) -> Test<Table> {
    let mut m = ModelBuilder::new();
    let mut db = m.db("app", kw! {implementation:dialect})?;
    let schema = if dialect == "postgres" {
        "pg_temp"
    } else {
        "main"
    };
    let mut pkg = db.package("app", kw! {sqlschema:schema,sqlprefix:false})?;
    let mut t = pkg.table("item", kw! {pkey:"id"})?;
    t.column("id", kw! {dtype:"I"})?;
    t.column("parent_id", kw! {dtype:"I"})?;
    t.formula_column("adjusted", json!(true), kw! {dtype:"I"})?;
    t.formula_column("region", "#ENV(region)", kw! {dtype:"T"})?;
    t.formula_column("peak", Value::Null, kw! {select:"children",dtype:"I"})?;
    Ok(Table::from_source(&m.finish()?, "app.item")?
        .into_raw_sql()
        .with_application_inputs(inputs)?)
}

fn snapshot(factor: i32) -> ApplicationInputs {
    serde_json::from_value(json!({
        "columns":{"app.item":[{"name":"dynamic","sql_formula":"$adjusted + $id","dtype":"I","static":true}]},
        "methods":{"app.item":{
            "sql_formula_adjusted":{"sql_formula":"$id * :factor","var_factor":factor},
            "env_region":"'east'",
            "subquery_children":{"table":"app.item","columns":"MAX($adjusted)","where":"$parent_id=#THIS.id AND $id>:factor","sqlparams":{"factor":2}}
        }}
    })).unwrap()
}
fn query(t: &Table) -> Test<asqueel::CompiledQuery> {
    Ok(t.query(
        kw! {columns:"$id,$dynamic,$peak,$region,CAST(:factor AS INTEGER) AS caller",order_by:"$id",factor:12},
    )?)
}
const DATA: &str = "CREATE TEMP TABLE item(id INTEGER PRIMARY KEY,parent_id INTEGER);
INSERT INTO item VALUES(1,NULL),(2,1),(3,1),(4,2);";
#[test]
fn scoped_inputs_sqlite() -> Test {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(&DATA.replace("CREATE TEMP", "CREATE"))?;
    for factor in [3, 7] {
        let t = table("sqlite", snapshot(factor))?;
        let compiled = query(&t)?;
        let rows = compiled.query_sqlite(&db, |r| {
            Ok((
                r.get::<_, i32>(0)?,
                r.get::<_, i32>(1)?,
                r.get::<_, Option<i32>>(2)?,
                r.get::<_, String>(3)?,
                r.get::<_, i32>(4)?,
            ))
        })?;
        assert_eq!(rows.len(), 4);
        assert_eq!(
            rows[0],
            (1, factor + 1, Some(3 * factor), "east".into(), 12)
        );
        assert_eq!(
            rows[1],
            (2, 2 * factor + 2, Some(4 * factor), "east".into(), 12)
        );
        assert_eq!(rows[2].2, None);
        t.update_env([("region", json!("O'Hare"))]);
        assert_eq!(
            compiled.query_sqlite(&db, |r| r.get::<_, String>(3))?,
            vec!["east"; 4]
        );
        assert_eq!(
            query(&t)?.query_sqlite(&db, |r| r.get::<_, String>(3))?,
            vec!["O'Hare"; 4]
        );
        assert!(t
            .plan_query(kw! {columns:"* "})?
            .columns
            .iter()
            .any(|c| c.name == "dynamic"));
    }
    Ok(())
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN and temporary tables"]
fn scoped_inputs_postgres() -> Test {
    let mut db = postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    db.batch_execute(DATA)?;
    let t = table("postgres", snapshot(3))?;
    let compiled = query(&t)?;
    let rows = compiled.fetch(&mut db)?;
    assert_eq!(rows.len(), 4);
    assert_eq!(rows[0].get::<_, i32>(1), 4);
    assert_eq!(rows[0].get::<_, i32>(2), 9);
    assert_eq!(rows[1].get::<_, i32>(2), 12);
    assert_eq!(rows[2].get::<_, Option<i32>>(2), None);
    assert_eq!(rows[0].get::<_, &str>(3), "east");
    assert_eq!(rows[0].get::<_, i32>(4), 12);
    let count = t
        .sql_query(kw! {columns:"$id",where:"$region=:region",region:"east"})
        .count()?;
    assert_eq!(count.fetch(&mut db)?[0].get::<_, i64>(0), 4);
    t.update_env(kw! {region:"O'Hare"});
    assert_eq!(compiled.fetch(&mut db)?[0].get::<_, &str>(3), "east");
    assert_eq!(query(&t)?.fetch(&mut db)?[0].get::<_, &str>(3), "O'Hare");
    assert_eq!(count.fetch(&mut db)?[0].get::<_, i64>(0), 0);
    Ok(())
}

#[test]
fn invalid_inputs() -> Test {
    let t = table("sqlite", ApplicationInputs::default())?;
    for (field, expected) in [
        ("$adjusted", "sql_formula_adjusted"),
        ("$peak", "subquery_children"),
        ("$region", "env_region"),
    ] {
        assert!(
            matches!(t.plan_query(kw!{columns:field}),Err(Error::MissingModelInput{table,method,..}) if table=="app.item" && method==expected)
        );
    }
    for key in ["id", "peak"] {
        let mut inputs = snapshot(2);
        inputs.columns.get_mut("app.item").unwrap()[0].insert("name".into(), key.into());
        assert!(table("sqlite", inputs).is_err());
    }
    for (key, value) in [
        ("unknown", json!(true)),
        ("static", json!("false")),
        ("var_invalid", json!({})),
    ] {
        let mut inputs = snapshot(2);
        inputs.columns.get_mut("app.item").unwrap()[0].insert(key.into(), value);
        assert!(table("sqlite", inputs).is_err());
    }
    let mut inputs = snapshot(2);
    let methods = inputs.methods.get_mut("app.item").unwrap();
    methods.insert("sql_formula_adjusted".into(), json!({"sql_formula":" "}));
    methods.insert("env_region".into(), Value::Null);
    methods.insert("subquery_children".into(), json!({"columns":"MAX($id)"}));
    let t = table("sqlite", inputs)?;
    for field in ["$adjusted", "$peak", "$region"] {
        assert!(t.plan_query(kw! {columns:field}).is_err());
    }
    Ok(())
}
