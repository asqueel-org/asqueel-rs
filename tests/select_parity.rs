use asqueel::prelude::*;
use serde_json::{json, Value};

fn model(dialect: &str, data: &Value) -> Table {
    let mut m = ModelBuilder::new();
    let mut db = m.db("parity", kw! {implementation:dialect}).unwrap();
    let schema = if dialect == "sqlite" {
        "main"
    } else {
        "pg_temp"
    };
    let mut pkg = db
        .package("app", kw! {sqlprefix:false,sqlschema:schema})
        .unwrap();
    let mut t = pkg
        .table("person", kw! {pkey:"id",logicalDeletionField:"deleted"})
        .unwrap();
    for field in ["id", "parent_id", "deleted", "code", "low", "high"] {
        let mut col = t.column(field, kw! {dtype:"I"}).unwrap();
        for key in ["join_on", "cnd", "between"] {
            if let Some(v) = data["joins"][field].get(key) {
                col.relation("app.person.id", vec![(key, v.clone())])
                    .unwrap();
            }
        }
    }
    t.composite_column("pair", "id,code", kw! {}).unwrap();
    t.composite_column("ref", "parent_id,code", kw! {})
        .unwrap()
        .relation("app.person.pair", kw! {})
        .unwrap();
    for (name, attrs) in data["formulas"].as_object().unwrap() {
        let mut options = kw! {select:attrs["select"].clone()};
        if let Some(value) = attrs.get("var_coef") {
            options.push(("var_coef", value.clone()));
        }
        t.formula_column(name, Value::Null, options).unwrap();
    }
    Table::from_source(&m.finish().unwrap(), "app.person").unwrap()
}

#[test]
#[ignore = "run tests/select_parity.py"]
fn python_select_plans_and_rows() {
    let data: Value =
        serde_json::from_slice(&std::fs::read(std::env::var("ASQUEEL_SELECT").unwrap()).unwrap())
            .unwrap();
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(data["data"].as_str().unwrap()).unwrap();
    let mut pg = std::env::var("ASQUEEL_TEST_DSN").ok().map(|dsn| {
        let mut client = postgres::Client::connect(&dsn, postgres::NoTls).unwrap();
        client
            .batch_execute(
                &data["data"]
                    .as_str()
                    .unwrap()
                    .replace("CREATE TABLE", "CREATE TEMP TABLE")
                    .replace("INSERT INTO person", "INSERT INTO pg_temp.person"),
            )
            .unwrap();
        client
    });
    for dialect in ["sqlite", "postgres"] {
        let t = model(dialect, &data);
        let t = if std::env::var("ASQUEEL_RAW_SQL").as_deref() == Ok("1") {
            t.into_raw_sql()
        } else {
            t
        };
        for case in data[dialect].as_array().unwrap() {
            let mut opts = kw! {columns:case["options"]["columns"].clone()};
            for key in [
                "where",
                "order_by",
                "sqlparams",
                "having",
                "group_by",
                "exclude_logical_deleted",
                "limit",
                "offset",
                "distinct",
                "addPkeyColumn",
                "for_update",
                "rowidx",
            ] {
                if let Some(v) = case["options"].get(key) {
                    opts.push((key, v.clone().into()));
                }
            }
            if let Some(expected) = case.get("error") {
                match t.plan_query(opts).unwrap_err() {
                    asqueel::Error::Query(s) | asqueel::Error::UnsupportedFeature(s) => {
                        assert_eq!(s, *expected)
                    }
                    err @ asqueel::Error::UnknownColumn(_) => {
                        assert_eq!(err.to_string(), *expected)
                    }
                    other => panic!("unexpected error {other}"),
                }
                continue;
            }
            let count = case["options"]["count"] == true;
            let source = if let Some(base) = case["options"]["base"].as_str() {
                t.sql_query(kw! {columns:base}).query(opts.clone())
            } else {
                t.sql_query(opts.clone())
            };
            let plan = if count {
                t.plan_count(opts)
            } else {
                source.plan()
            }
            .unwrap();
            assert_eq!(plan.sql, case["sql"], "{}", case["options"]);
            assert_eq!(json!(plan.params), case["params"]);
            assert_eq!(json!(plan.input_parameters), case["inputs"]);
            let query = if count {
                source.count()
            } else {
                source.compiled()
            }
            .unwrap();
            if dialect == "sqlite" {
                let rows = query
                    .query_sqlite(&db, |row| {
                        (0..row.as_ref().column_count())
                            .map(|i| row.get::<_, Option<i64>>(i))
                            .collect::<Result<Vec<_>, _>>()
                    })
                    .unwrap();
                if case["options"]["for_update"] == true {
                    assert!(!db.is_autocommit());
                    query.fetch(&db).unwrap();
                    db.execute_batch("ROLLBACK").unwrap();
                }
                assert_eq!(json!(rows), case["rows"], "{}", case["options"]);
            } else if let Some(client) = pg.as_mut() {
                let result = query
                    .fetch(client)
                    .unwrap_or_else(|e| panic!("{}: {e:?}", query.sql));
                let rows: Vec<Vec<Option<i64>>> = result
                    .iter()
                    .map(|row| {
                        row.columns()
                            .iter()
                            .enumerate()
                            .map(|(i, col)| match *col.type_() {
                                postgres::types::Type::INT4 => {
                                    row.get::<_, Option<i32>>(i).map(i64::from)
                                }
                                postgres::types::Type::INT8 => row.get(i),
                                ref other => panic!("unexpected type {other:?}"),
                            })
                            .collect()
                    })
                    .collect();
                assert_eq!(json!(rows), case["rows"], "{}", case["options"]);
            }
        }
    }
}

#[test]
fn shadowed_parameters_change_neither_parent_inputs_nor_child_results() {
    let child = json!({"table":"app.person","where":"$parent_id=#THIS.id AND $id>:coef","columns":"SUM($id*:coef)","sqlparams":{"coef":5}});
    let table = model(
        "sqlite",
        &json!({"formulas":{
            "weighted":{"select":child},
            "qualified":{"select":{"table":"app.person","columns":"SUM($id)","where":"$parent_id=#THIS.id","having":"COUNT(*)>:coef","sqlparams":{"coef":5}}},
            "inherited":{"var_coef":8,"select":{"table":"app.person","columns":"SUM($id)","where":"$parent_id=#THIS.id AND $id>:coef"}}
        }}),
    );
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(
        "CREATE TABLE person(id INTEGER PRIMARY KEY,parent_id INTEGER,deleted INTEGER);
        INSERT INTO person(id,parent_id) VALUES(1,NULL),(6,1),(7,1),(8,1),(9,1),(10,1),(11,1)",
    )
    .unwrap();
    let opts = kw! {columns:"$weighted,$qualified,$inherited",where:"$id=1",sqlparams:kw!{coef:99,s1_coef:100}};
    let plan = table.plan_query(opts.clone()).unwrap();
    assert!(plan.input_parameters.is_empty());
    assert_eq!(plan.params["__asq_s1_coef"], 5);
    assert_eq!(plan.params["__asq_s2_coef"], 5);
    assert_eq!(plan.params["__asq_f3_coef"], 8);
    let rows = table
        .query(opts)
        .unwrap()
        .query_sqlite(&db, |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
            ))
        })
        .unwrap();
    assert_eq!(rows, [(255, 51, 30)]);
}
