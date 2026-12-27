use asqueel::prelude::*;
use serde_json::{json, Value};

fn invoice(dialect: &str) -> Table {
    let mut m = ModelBuilder::new();
    let mut db = m.db("dates", kw! {implementation:dialect}).unwrap();
    let mut pkg = db.package("app", kw! {sqlprefix:false}).unwrap();
    let mut t = pkg.table("invoice", kw! {pkey:"id"}).unwrap();
    t.column("id", kw! {dtype:"I"}).unwrap();
    t.column("issued", kw! {dtype:"D"}).unwrap();
    for (name, period) in [("today", "oggi"), ("yesterday", "ieri")] {
        let select = json!({"table":"app.invoice","columns":"COUNT(*)","where":"$id=#THIS.id AND #PERIOD($issued,period)","sqlparams":{"period":period}});
        t.formula_column(name, Value::Null, kw! {select:select,dtype:"L"})
            .unwrap();
    }
    let table = Table::from_source(&m.finish().unwrap(), "app.invoice").unwrap();
    table.update_env([("workdate", json!("2026-10-14")), ("locale", json!("it"))]);
    table
}

#[test]
fn symbolic_dates_match_python_and_execute() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE invoice(id INTEGER, issued DATE);
    INSERT INTO invoice VALUES(1,'2026-09-01'),(2,'2026-09-30'),(3,'2026-10-14'),(4,NULL);",
    )
    .unwrap();
    let t = invoice("sqlite");
    for (period, op, dates, n) in [
        ("oggi", " = ", vec!["2026-10-14"], 1),
        (
            "mese scorso",
            " BETWEEN ",
            vec!["2026-09-01", "2026-09-30"],
            2,
        ),
        ("2025", " BETWEEN ", vec!["2025-01-01", "2025-12-31"], 0),
        (
            "2026-09-01,2026-09-30",
            " BETWEEN ",
            vec!["2026-09-01", "2026-09-30"],
            2,
        ),
        ("dal 2026-09-30", " >= ", vec!["2026-09-30"], 2),
        ("al 2026-09-01", " <= ", vec!["2026-09-01"], 1),
        ("sempre", " true ", vec![], 4),
        ("", " true ", vec![], 4),
    ] {
        let opts =
            kw! {columns:"$id",where:"#PERIOD($issued,:period)",sqlparams:kw!{period:period}};
        let plan = t.plan_query(opts.clone()).unwrap();
        assert!(plan.sql.contains(op), "{}", plan.sql);
        assert_eq!(plan.input_parameters, ["period"]);
        assert_eq!(
            plan.environment_keys.into_iter().collect::<Vec<_>>(),
            ["locale", "workdate"]
        );
        assert_eq!(plan.params["period"], period);
        assert_eq!(
            plan.params
                .values()
                .skip(1)
                .map(|v| v.as_str().unwrap())
                .collect::<Vec<_>>(),
            dates
        );
        assert_eq!(t.query(opts).unwrap().fetch(&conn).unwrap().len(), n);
    }
}

#[test]
fn period_bindings_are_scoped_and_frozen() {
    let t = invoice("postgres");
    let build = || {
        t.plan_query(kw!{columns:"$id",where:"(#PERIOD($issued,period) OR #PERIOD($issued,:period)) AND $id=:period_from",sqlparams:kw!{period:"oggi",period_from:41}}).unwrap()
    };
    let first = build();
    assert_eq!(first.params["period_from"], 41);
    assert_eq!(first.params["__asq_p0_period_from"], "2026-10-14");
    assert_eq!(first.sql.matches(":__asq_p0_period_from").count(), 2);
    assert_eq!(first.input_parameters, ["period", "period_from"]);
    t.update_env([("workdate", json!("2026-10-15")), ("range", json!("ieri"))]);
    assert_eq!(build().params["__asq_p0_period_from"], "2026-10-15");
    let env = t
        .plan_query(kw! {columns:"$id",where:"#PERIOD(issued,env_range)"})
        .unwrap();
    assert!(env.environment_keys.contains("range"));
    assert_eq!(env.params["__asq_p0_env_range_from"], "2026-10-14");
    let child=t.plan_query(kw!{columns:"$today,$yesterday",where:"$id=:s1_period_from",sqlparams:kw!{s1_period_from:42}}).unwrap();
    assert_eq!(child.params["__asq_s1_period_from"], "2026-10-15");
    assert_eq!(child.params["__asq_s2_period_from"], "2026-10-14");
    assert_eq!(child.params["s1_period_from"], 42);
    assert_eq!(child.input_parameters, ["s1_period_from"]);
    assert!(child.environment_keys.contains("workdate"));
}

#[test]
fn invalid_period_never_reaches_the_driver() {
    let t = invoice("sqlite");
    for params in [
        json!({}),
        json!({"period":4}),
        json!({"period":"not-a-period"}),
    ] {
        assert!(t
            .plan_query(kw! {columns:"$id",where:"#PERIOD($issued,period)",sqlparams:params})
            .is_err());
    }
}

#[test]
#[ignore = "run tests/period_parity.py with the shared Toolbox corpus"]
fn python_period_plans() {
    let path = std::env::var("ASQUEEL_PERIOD_PLANS").unwrap();
    let cases: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert!(!cases.is_empty());
    let t = invoice("sqlite");
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE invoice(id INTEGER PRIMARY KEY,issued TEXT)")
        .unwrap();
    let mut failures = 0;
    for case in cases {
        t.update_env([
            ("workdate", case["workdate"].clone()),
            ("locale", case["locale"].clone()),
        ]);
        let opts = kw! {columns:"$id",order_by:"$id",where:"#PERIOD($issued,:period)",sqlparams:kw!{period:case["text"].clone()}};
        let result = t.plan_query(opts.clone());
        let matches = match &result {
            Ok(p) if case["error"] != true => {
                db.execute("DELETE FROM invoice", []).unwrap();
                for (id, date) in case["dates"].as_array().unwrap().iter().enumerate() {
                    db.execute(
                        "INSERT INTO invoice VALUES (?,?)",
                        rusqlite::params![i64::try_from(id).unwrap(), date.as_str()],
                    )
                    .unwrap();
                }
                let ids = t
                    .query(opts)
                    .unwrap()
                    .query_sqlite(&db, |row| row.get::<_, i64>(0))
                    .unwrap();
                json!(ids) == case["ids"]
                    && case["sql"] == p.sql
                    && case["params"] == json!(p.params)
                    && case["keys"] == json!(p.environment_keys)
                    && case["inputs"] == json!(p.input_parameters)
            }
            Ok(_) => false,
            Err(_) => case["error"] == true,
        };
        if !matches {
            failures += 1;
            if failures <= 3 {
                eprintln!("Python {case}, Rust {result:?}");
            }
        }
    }
    assert_eq!(failures, 0);
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN pointing to a disposable PostgreSQL database"]
fn postgres_period_dates() -> Result<(), Box<dyn std::error::Error>> {
    let mut client =
        postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    client.batch_execute(
        "CREATE TEMP TABLE invoice(id int, issued date);
        INSERT INTO invoice VALUES(1,'2026-09-01'),(2,'2026-09-30'),(3,'2026-10-14'),(4,NULL)",
    )?;
    let source = asqueel::asqueel!(db { implementation: "postgres" } [packages [
        package { name: "app", sqlschema: "pg_temp", sqlprefix: false } [
            table { name: "invoice", pkey: "id" } [
                column { name: "id", dtype: "I" },
                column { name: "issued", dtype: "D" },
            ]
        ]
    ]])?;
    let t = Table::from_source(&source, "app.invoice")?;
    t.update_env([("workdate", json!("2026-10-14")), ("locale", json!("it"))]);
    for (period, expected) in [
        ("mese scorso", vec![1, 2]),
        ("oggi", vec![3]),
        ("sempre", vec![1, 2, 3, 4]),
    ] {
        let q=t.query(kw!{columns:"$id",where:"#PERIOD($issued,:period)",sqlparams:kw!{period:period},order_by:"$id"})?;
        let rows = q.fetch(&mut client)?;
        assert_eq!(
            rows.iter().map(|r| r.get::<_, i32>(0)).collect::<Vec<_>>(),
            expected
        );
    }
    Ok(())
}

#[test]
fn period_requires_a_complete_standalone_snapshot() {
    let t = Table::new("main", "invoice", &[("issued", "issued")]).unwrap();
    let plan =
        || t.plan_query(kw! {columns:"$issued",where:"#PERIOD($issued,p)",sqlparams:kw!{p:"oggi"}});
    for missing in [true, false] {
        if !missing {
            t.update_env([("workdate", json!("2026-10-14"))]);
        }
        assert!(
            matches!(plan(),Err(asqueel::Error::Query(s)) if s=="#PERIOD requires workdate and locale in the compilation environment")
        );
    }
    t.update_env([("locale", json!("it"))]);
    assert_eq!(plan().unwrap().params["__asq_p0_p_from"], "2026-10-14");
    let source = asqueel::asqueel!(
        db[packages[package { name: "app" }[table { name: "invoice" }[column {
            name: "issued",
            dtype: "D"
        }]]]]
    )
    .unwrap();
    let app = asqueel::QueryEnvironment::application()
        .table(&source, "app.invoice")
        .unwrap();
    assert!(app
        .plan_query(kw! {columns:"$issued",where:"#PERIOD($issued,p)",sqlparams:kw!{p:"2026"}})
        .is_ok());
}

#[test]
fn live_period_changes_bounds_and_cardinality() -> Result<(), Box<dyn std::error::Error>> {
    let conn = rusqlite::Connection::open_in_memory()?;
    conn.execute_batch(
        "CREATE TABLE invoice(id INTEGER,issued DATE);
        INSERT INTO invoice VALUES(1,'2026-09-01'),(2,'2026-09-30'),(3,'2026-10-14'),(4,NULL);",
    )?;
    let t = invoice("sqlite").into_raw_sql();
    t.update_env(kw! {range:"oggi"});
    let q = t.sql_query(kw! {columns:"$id",where:"#PERIOD($issued,env_range)",order_by:"$id"});
    let compiled = q.compiled()?;
    let count = q.count()?;
    let outer = q.query(kw! {columns:"$id",order_by:"$id"});
    let derived = outer.compiled()?;
    let derived_count = outer.count()?;
    for (date, range, ids) in [
        ("2026-10-14", "oggi", vec![3]),
        ("2026-09-30", "oggi", vec![2]),
        ("2026-10-14", "mese scorso", vec![1, 2]),
        ("2026-10-14", "sempre", vec![1, 2, 3, 4]),
    ] {
        t.update_env(kw! {workdate:date,range:range});
        assert_eq!(compiled.query_sqlite(&conn, |r| r.get::<_, i32>(0))?, ids);
        assert_eq!(derived.query_sqlite(&conn, |r| r.get::<_, i32>(0))?, ids);
        assert_eq!(
            derived_count.query_sqlite(&conn, |r| r.get::<_, i64>(0))?,
            [i64::try_from(ids.len()).unwrap()]
        );
        assert_eq!(
            count.query_sqlite(&conn, |r| r.get::<_, i64>(0))?,
            [i64::try_from(ids.len()).unwrap()]
        );
    }
    Ok(())
}
