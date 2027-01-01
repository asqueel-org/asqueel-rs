//! Compile the original Python SqlSourceBag. The Python harness executes
//! both plans on the same connection and compares positional cursor results.
use asqueel::{kw, Error, Table};
use genro_bag::{
    genro_tytx::{Encoded, Transport},
    Bag,
};
use serde_json::{json, Value};

#[test]
#[ignore = "run tests/virtual_parity.py"]
fn python_virtual_plans() {
    let path = std::env::var("ASQUEEL_VIRTUAL").unwrap();
    let checks = std::path::Path::new(&path).with_extension("errors");
    if checks.exists() {
        let cases: Vec<Value> = serde_json::from_slice(&std::fs::read(checks).unwrap()).unwrap();
        for case in cases {
            let source = Bag::from_tytx(
                &asqueel::declaration::registry(),
                &Encoded::from(case["source"].as_str().unwrap()),
                Transport::Json,
                true,
            )
            .unwrap();
            let errors = asqueel::declaration::validate_references(&source).unwrap_err();
            assert_eq!(json!(errors.lines().collect::<Vec<_>>()), case["errors"]);
            match Table::from_source(&source, "app.items") {
                Err(Error::InvalidModel(reason)) if case["unsupported"] != true => {
                    assert_eq!(reason, errors)
                }
                Err(Error::UnsupportedFeature(reason)) if case["unsupported"] == true => {
                    assert_eq!(reason, errors)
                }
                _ => panic!("invalid model must fail before SQL generation"),
            }
        }
    }
    let mut fixtures: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    for fixture in fixtures.as_array_mut().unwrap() {
        let source = Bag::from_tytx(
            &asqueel::declaration::registry(),
            &Encoded::from(fixture["source"].as_str().unwrap()),
            Transport::Json,
            true,
        )
        .unwrap();
        if fixture["no_catalog"] == true {
            for table in ["_asql_.counter", "_asql_.counter_block"] {
                assert!(matches!(
                    Table::from_source(&source, table),
                    Err(Error::UnknownTable(_))
                ));
            }
        }
        if let Some(expected) = fixture.get("cache_sql") {
            match Table::from_source(&source, "_asql_._asql_cached_fetch") {
                Ok(table) => {
                    let plan = table
                        .into_raw_sql()
                        .plan_query(kw! {columns:"$id,$rowcount,$created"})
                        .unwrap();
                    assert_eq!(expected, &plan.sql);
                }
                Err(Error::UnknownTable(_)) if expected.is_null() => (),
                Err(err) => panic!("cachedFetch table does not match the model: {err}"),
            }
        }
        for case in fixture["cases"].as_array_mut().unwrap() {
            if std::env::var_os("ASQUEEL_PAROL_TRACE").is_some() {
                if let Some(label) = case["trace_label"].as_str() {
                    eprintln!("probe {label}");
                }
            }
            let t = Table::from_source(&source, case["table"].as_str().unwrap()).unwrap();
            let t = if std::env::var("ASQUEEL_RAW_SQL").as_deref() == Ok("1") {
                t.into_raw_sql()
            } else {
                t
            };
            if let Some(env) = case["policy_env"].as_object() {
                t.update_env(env.clone());
            }
            let options = |case: &Value| {
                let mut opts = kw! {columns:case["columns"].clone()};
                for key in [
                    "where",
                    "order_by",
                    "sqlparams",
                    "having",
                    "group_by",
                    "condition",
                    "ignore_partition",
                    "exclude_draft",
                    "exclude_logical_deleted",
                    "language",
                    "limit",
                    "offset",
                    "distinct",
                    "bagFields",
                    "addPkeyColumn",
                    "candidates",
                    "mode",
                    "snippet",
                    "rank",
                    "field",
                ] {
                    if let Some(value) = case.get(key) {
                        opts.push((key, value.clone().into()));
                    }
                }
                opts
            };
            if case["check_bindings"] == true {
                // Compare preparation separately from the semantic plan below.
                case["bound"] = match t.query(options(case)) {
                    Ok(q) => json!({"sql":q.sql,"params":q.params,"inputs":q.input_parameters,
                        "collections":q.collection_parameters,"values":q.value_parameters}),
                    Err(Error::Query(msg)) => json!({"error":msg}),
                    Err(err) => json!({"error":err.to_string()}),
                };
            }
            // Compare raw SQL byte for byte. PostgreSQL may group measures
            // differently in the two optimized plans, so execute both too.
            if case.get("optimized").is_some() {
                let plan = t.plan_query(options(case)).unwrap();
                case["rust_optimized"] = json!({"metadata":plan.columns,"sql":plan.sql,
                    "params":plan.params,"inputs":plan.input_parameters});
            }
            let t = if case.get("optimized").is_some() {
                t.into_raw_sql()
            } else {
                t
            };
            let opts = options(case);
            let result = if let Some(action) = case["action"].as_str() {
                let vector = case["vector"].clone();
                let text = case["text"].clone();
                match action {
                    "text" => t.ts_query(text, opts),
                    "nearest" => t.vector_query("body", vector, opts),
                    "hybrid" => {
                        t.hybrid_query(text, "body", (!vector.is_null()).then_some(vector), opts)
                    }
                    _ => panic!("unknown action"),
                }
                .and_then(|query| query.plan())
            } else if let Some(first) = case.get("first") {
                let left = t.sql_query(options(first));
                let right = || t.sql_query(options(&case["second"]));
                match case["operator"].as_str().unwrap() {
                    "source" => Ok(left),
                    "shared_cte" => left
                        .cte(
                            case["cte"].as_str().unwrap(),
                            case["materialized"].as_bool(),
                        )
                        .and_then(|shared| shared.clone().union_all(shared)),
                    "union" => left.union(right()),
                    "union_all" => left.union_all(right()),
                    "intersect" => left.intersect(right()),
                    "except" => left.except(right()),
                    _ => panic!("unknown set operation"),
                }
                .and_then(|query| query.query(opts).plan())
            } else if case["count_plan"] == true {
                t.plan_count(opts)
            } else if case["derived"] == true {
                t.sql_query(opts)
                    .query(kw! {columns:"*",order_by:"$id"})
                    .plan()
            } else if let Some(right) = case["union"].as_str() {
                let branch = |columns: &str| t.sql_query(kw! {columns:columns,where:"$id=1"});
                branch(case["columns"].as_str().unwrap())
                    .union_all(branch(right))
                    .and_then(|query| query.plan())
            } else {
                t.plan_query(opts)
            };
            case["rust"] = match result {
                Ok(plan) => {
                    json!({"metadata":plan.columns,"sql":plan.sql,"params":plan.params,"inputs":plan.input_parameters})
                }
                Err(Error::Query(msg)) => json!({"error":msg}),
                Err(err) => json!({"error":err.to_string()}),
            };
        }
    }
    std::fs::write(path, serde_json::to_vec(&fixtures).unwrap()).unwrap();
}

#[test]
fn declared_virtuals_on_sqlite() {
    use asqueel::prelude::ModelBuilder;
    let mut m = ModelBuilder::new();
    let mut db = m.db("test", kw! {implementation:"sqlite"}).unwrap();
    let mut pkg = db.package("app", kw! {sqlprefix:false}).unwrap();
    let mut t = pkg.table("item", kw! {pkey:"id"}).unwrap();
    t.column("id", kw! {dtype:"L"}).unwrap();
    t.column("payload", kw! {dtype:"X"}).unwrap();
    t.column("parent_id", kw! {dtype:"L"})
        .unwrap()
        .relation("app.item.id", kw! {relation_name:"children"})
        .unwrap();
    t.alias_column("parent", "$parent_id", kw! {}).unwrap();
    t.composite_column("pair", "id,parent_id", kw! {}).unwrap();
    t.virtual_relation(
        "later",
        kw! {relation:"@children",condition:"$id>:var_limit",var_limit:"$id+1"},
    )
    .unwrap();
    t.sub_query_column(
        "last_id",
        json!({"table":"app.item","columns":"MAX($id)","where":"$parent_id=#THIS.id"}),
        kw! {},
    )
    .unwrap();
    t.bag_item_column("color", "$payload", "specs.color", kw! {dtype:"T"})
        .unwrap();
    let table = Table::from_source(&m.finish().unwrap(), "app.item").unwrap();
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE item(id INTEGER PRIMARY KEY,parent_id INTEGER,payload TEXT);
    INSERT INTO item(id,parent_id) VALUES(1,NULL),(2,1),(3,1),(4,2)",
    )
    .unwrap();
    let rows=table.query(kw!{columns:"@parent.id AS pid,$pair,$last_id,@later.aggregate(count() AS n)",where:"$id=2"}).unwrap()
    .query_sqlite(&conn,|row|Ok((row.get::<_,i64>(0)?,row.get::<_,String>(1)?,row.get::<_,i64>(2)?,row.get::<_,i64>(3)?))).unwrap();
    assert_eq!(rows, [(1, "[2, 1]".to_owned(), 4, 1)]);
    assert!(matches!(
        table.plan_query(kw! {columns:"$color"}),
        Err(Error::UnsupportedFeature(_))
    ));
}

#[test]
fn package_types_templates_and_encrypted_projections() {
    use asqueel::prelude::ModelBuilder;
    let mut m = ModelBuilder::new();
    let mut db = m.db("test", kw! {implementation:"sqlite"}).unwrap();
    let mut pkg = db.package("app", kw! {sqlprefix:false}).unwrap();
    pkg.column_type("money", "N", kw! {name_long:"Amount",size:"14,2"})
        .unwrap();
    pkg.column_type("xmlbag", "X", kw! {}).unwrap();
    let mut t = pkg.table("item", kw! {pkey:"id"}).unwrap();
    t.column("id", kw! {dtype:"L"}).unwrap();
    t.column("cash", kw! {dtype:"money"}).unwrap();
    t.column("pack", kw! {dtype:"xmlbag"}).unwrap();
    t.column("secret", kw! {dtype:"T",encrypted:true,name_long:"Secret"})
        .unwrap();
    t.column("plain", kw! {dtype:"T"}).unwrap();
    t.alias_column("private", "$secret", kw! {name_short:"S"})
        .unwrap();
    t.composite_column("pair", "id,cash", kw! {}).unwrap();
    let table = Table::from_source(&m.finish().unwrap(), "app.item").unwrap();
    let star = table.plan_query(kw! {columns:"*"}).unwrap();
    assert_eq!(
        star.columns
            .iter()
            .map(|c| c.name.as_str())
            .collect::<Vec<_>>(),
        ["id", "cash", "secret", "plain"]
    );
    assert_eq!(star.columns[1].ui["name_long"], "Amount");
    let plan = table.plan_query(kw! {columns:"$private"}).unwrap();
    assert_eq!(plan.columns[0].encrypted.as_deref(), Some("R"));
    assert_eq!(plan.columns[0].ui["name_short"], "S");
    assert_eq!(plan.columns[0].ui["name_long"], "Secret");
    assert_eq!(plan.columns[0].source.as_deref(), Some("app.item.secret"));
    let query = table
        .sql_query(kw! {columns:"$private AS value"})
        .union_all(table.sql_query(kw! {columns:"$plain AS value"}))
        .unwrap();
    assert_eq!(
        query.plan().unwrap_err().to_string(),
        "Incompatible encryption modes for set column value"
    );
    assert!(table
        .plan_query(kw! {columns:"$id",where:"'$' = '$'"})
        .is_err());
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "CREATE TABLE item(id INTEGER,cash NUMERIC); INSERT INTO item VALUES(1,12.5)",
    )
    .unwrap();
    let rows = table
        .query(kw! {columns:"$pair,'a$zzz' AS label"})
        .unwrap()
        .query_sqlite(&conn, |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap();
    assert_eq!(rows, [(r#"[1, "12.5::N"]"#.into(), "a$zzz".into())]);
}

#[test]
fn raw_model_preserves_aliases_policies_and_inferred_types() {
    use asqueel::prelude::ModelBuilder;
    let mut m = ModelBuilder::new();
    let mut db = m.db("test", kw! {implementation:"sqlite"}).unwrap();
    let mut pkg = db.package("app", kw! {sqlprefix:false}).unwrap();
    let mut t = pkg.table("doc", kw! {pkey:"id"}).unwrap();
    t.column("id", kw! {dtype:"L"}).unwrap();
    t.column("qty", kw! {dtype:"L"}).unwrap();
    t.sys_fields(kw! {id:false,ins:false,upd:false,user_ins:false,user_upd:false})
        .unwrap();
    let mut line = pkg.table("line", kw! {pkey:"id"}).unwrap();
    line.column("id", kw! {dtype:"L"}).unwrap();
    line.column("doc_id", kw! {})
        .unwrap()
        .relation("app.doc.id", kw! {})
        .unwrap();
    line.composite_column("pair", "id,doc_id", kw! {}).unwrap();
    let source = m.finish().unwrap();
    let docs = Table::from_source(&source, "app.doc").unwrap();
    let lines = Table::from_source(&source, "app.line").unwrap();
    assert!(source
        .get_node("db.packages.app.tables.doc.columns.__del_ts")
        .is_none());
    let con = rusqlite::Connection::open_in_memory().unwrap();
    con.execute_batch(
        "CREATE TABLE doc(id INTEGER,qty INTEGER,__del_ts TEXT);
        INSERT INTO doc VALUES(10,4,NULL),(11,5,'deleted');
        CREATE TABLE line(id INTEGER,doc_id INTEGER); INSERT INTO line VALUES(7,10)",
    )
    .unwrap();
    let rows = docs
        .sql_query(kw! {columns:r#"$id,$qty AS "id+1""#})
        .query(kw! {columns:"*"})
        .compiled()
        .unwrap()
        .query_sqlite(&con, |r| Ok((r.get::<_, i64>(0)?, r.get::<_, i64>(1)?)))
        .unwrap();
    assert_eq!(rows, [(10, 4)]);
    let pairs = lines
        .query(kw! {columns:"$pair"})
        .unwrap()
        .query_sqlite(&con, |r| r.get::<_, String>(0))
        .unwrap();
    assert_eq!(pairs, ["[7, 10]"]);
}

fn subquery_measures() -> Table {
    use asqueel::prelude::ModelBuilder;
    let mut m = ModelBuilder::new();
    let mut db = m.db("test", kw! {implementation:"sqlite"}).unwrap();
    let mut pkg = db.package("app", kw! {sqlprefix:false}).unwrap();
    let mut t = pkg.table("item", kw! {pkey:"id"}).unwrap();
    t.column("id", kw! {dtype:"L"}).unwrap();
    t.column("parent_id", kw! {dtype:"L"})
        .unwrap()
        .relation("app.item.id", kw! {relation_name:"children"})
        .unwrap();
    for (name, spec) in [
        ("scaled", "sum($id * :factor)"),
        ("distinct_total", "sum(DISTINCT $parent_id)"),
        ("fallback", "sum(COALESCE($id,0))"),
        ("bucket", "count(),pivot=($id,[2])"),
        ("buckets", "count(),pivot=($id,[2,3])"),
        ("several", "count(),sum($id)"),
    ] {
        t.sub_query_column(
            name,
            json!({"table":"app.item","where":"$parent_id=#THIS.id"}),
            kw! {aggr:spec,var_factor:3,dtype:"L"},
        )
        .unwrap();
    }
    t.formula_column("removed", json!("@children.aggr(count())"), kw! {dtype:"L"})
        .unwrap();
    Table::from_source(&m.finish().unwrap(), "app.item")
        .unwrap()
        .into_raw_sql()
}

#[test]
fn subquery_name_supplies_the_computed_measure_label() {
    let t = subquery_measures();
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE item(id int PRIMARY KEY,parent_id int); INSERT INTO item VALUES(1,NULL),(2,1),(3,1)").unwrap();
    let q = t
        .query(kw! {columns:"$id,$scaled,$fallback,$distinct_total",order_by:"$id"})
        .unwrap();
    let rows = q
        .query_sqlite(&db, |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, Option<i64>>(1)?,
                row.get::<_, Option<i64>>(2)?,
                row.get::<_, Option<i64>>(3)?,
            ))
        })
        .unwrap();
    assert_eq!(
        rows,
        [
            (1, Some(15), Some(5), Some(1)),
            (2, None, None, None),
            (3, None, None, None)
        ]
    );
    assert!(t
        .plan_query(kw! {columns:"@children.aggregate(sum(DISTINCT $parent_id) AS subtotal)"})
        .is_ok());
    assert!(t
        .plan_query(kw! {columns:"@children.aggregate(sum(DISTINCT) AS subtotal)"})
        .is_err());
    assert!(t
        .plan_query(kw! {columns:"@children.aggregate(sum($id * 3))"})
        .is_err());
}

#[test]
fn subquery_aggr_must_not_discard_a_pivot() {
    let t = subquery_measures();
    for field in ["$bucket", "$buckets"] {
        assert!(
            matches!(t.plan_query(kw!{columns:field}),Err(Error::Relation(msg)) if msg=="aggregate requires aggregate function calls"),
            "{field}"
        );
    }
    assert!(t.plan_query(kw! {columns:"$several"}).is_err());
    assert!(t
        .plan_query(kw! {columns:"@children.aggregate(count() AS n,pivot=($id,[2]))"})
        .is_ok());
}

#[test]
fn removed_relation_operation_is_not_native_sql() {
    let t = subquery_measures();
    for options in [
        kw! {columns:"$removed"},
        kw! {columns:"@children.aggr(count())"},
        kw! {columns:"COALESCE(@children.aggr(count()),0) AS n"},
        kw! {columns:"$id",where:"@children.aggr(count())>0"},
        kw! {columns:"$id",order_by:"@children.aggr(count())"},
        kw! {columns:"$id",group_by:"@children.aggr(count())"},
        kw! {columns:"$id",group_by:"$id",having:"@children.aggr(count())>0"},
    ] {
        assert!(t.plan_query(options).is_err());
    }
    let q = t.query(kw! {columns:"'aggr(count())' AS txt"}).unwrap();
    assert!(q.sql.contains("'aggr(count())'"));
}

#[test]
fn numeric_measures_require_one_value_per_output() {
    let table = subquery_measures();
    let mut accepted = Vec::new();
    for columns in [
        "@children.sum(DISTINCT DISTINCT $id)",
        "@children.sum(DISTINCT ALL $id)",
        "@children.sum(ALL *)",
        "@children.aggregate(sum($id) AS n, sum(ALL DISTINCT $id) AS s)",
        "@children.aggregate(sum(ALL *) AS s)",
        "@children.count(DISTINCT DISTINCT $id)",
        "@children.aggregate(sum(*) AS s)",
        "@children.aggregate(sum(DISTINCT *) AS s)",
        "@children.aggregate(sum(DISTINCT DISTINCT $id) AS s)",
        "@children.aggregate(sum($id) AS n, sum(DISTINCT *) AS s)",
        "@children.aggregate(sum($id) AS n, sum(DISTINCT DISTINCT $id) AS s)",
        "@children.aggregate(sum($id) AS n, sum(DISTINCT) AS s)",
    ] {
        if table.plan_query(kw! {columns:columns}).is_ok() {
            accepted.push(columns);
        }
    }
    assert!(accepted.is_empty(), "{accepted:?}");
}

#[test]
fn numeric_measure_modifiers_are_scoped_to_each_argument() {
    let table = subquery_measures();
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE item(id int PRIMARY KEY,parent_id int); INSERT INTO item VALUES(1,NULL),(2,1),(3,1)").unwrap();
    let q = table.query(kw!{columns:"@children.aggregate(sum($parent_id) AS all_ids, sum(distinct $parent_id) AS ids, sum($id * 2) AS doubled, sum(COALESCE($id,0)) AS total),@children.count(DISTINCT $parent_id) AS n",where:"$id=1"}).unwrap();
    let rows = q
        .query_sqlite(&db, |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, i64>(1)?,
                row.get::<_, i64>(2)?,
                row.get::<_, i64>(3)?,
                row.get::<_, i64>(4)?,
            ))
        })
        .unwrap();
    assert_eq!(rows, [(2, 1, 10, 5, 1)]);
}

#[test]
fn quoted_aliases_do_not_introduce_references() {
    let table = subquery_measures();
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch("CREATE TABLE item(id int PRIMARY KEY,parent_id int); INSERT INTO item VALUES(1,NULL),(2,1),(3,1)").unwrap();
    for (columns, name, expected) in [
        (r#"$id AS "a$$b""#, "a$$b", 1),
        (r#"$id AS "price $id""#, "price $id", 1),
        (r#"$id AS "$missing""#, "$missing", 1),
        (
            r#"@children.aggregate(count() AS "from @ghost.field")"#,
            "from @ghost.field",
            2,
        ),
        (
            r#"@children.aggregate(sum($id) AS "€ ""$id"" AS x, n")"#,
            "€ \"$id\" AS x, n",
            5,
        ),
        (r#"$id AS "with :missing""#, "with :missing", 1),
    ] {
        let q = table.query(kw! {columns:columns,where:"$id=1"}).unwrap();
        let data = q
            .query_sqlite(&db, |row| {
                Ok((
                    row.as_ref().column_name(0)?.to_owned(),
                    row.get::<_, i64>(0)?,
                ))
            })
            .unwrap();
        assert_eq!(data, [(name.to_owned(), expected)], "{columns}");
    }
}

#[test]
fn raw_field_parameters_leave_identifiers_and_comments_intact() {
    let table = subquery_measures();
    let db = rusqlite::Connection::open_in_memory().unwrap();
    db.execute_batch(
        r#"CREATE TABLE item(id int PRIMARY KEY,parent_id int,":other" int);
        INSERT INTO item VALUES(1,NULL,0),(2,1,1),(3,1,0)"#,
    )
    .unwrap();
    let filter = r#":other=$id AND ":other"=1 /* :other */"#;
    let opts = kw! {columns:"$id",where:filter,sqlparams:kw!{other:"$id"}};
    let plan = table.plan_query(opts.clone()).unwrap();
    assert!(
        plan.sql.contains(r#"":other"=1 /* :other */"#),
        "{}",
        plan.sql
    );
    let rows = table
        .query(opts)
        .unwrap()
        .query_sqlite(&db, |row| row.get::<_, i64>(0))
        .unwrap();
    assert_eq!(rows, [2]);
}
