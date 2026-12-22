use asqueel::prelude::*;
use serde_json::{json, Value};

const DATA: &str =
    "CREATE TABLE person(id INTEGER PRIMARY KEY, name TEXT, parent_id INTEGER, payload TEXT);
INSERT INTO person VALUES
(1,'Ada',NULL,'<GenRoBag><value>hello</value><sub><x>one</x></sub></GenRoBag>'),
(2,'Bea',1,NULL),(3,NULL,1,'<a>first</a><b>second</b>');";

fn model(dialect: &str) -> Table {
    let mut m = ModelBuilder::new();
    let mut db = m.db("macros", kw! {implementation:dialect}).unwrap();
    let schema = if dialect == "postgres" {
        "pg_temp"
    } else {
        "main"
    };
    let mut pkg = db
        .package("app", kw! {sqlprefix:false,sqlschema:schema})
        .unwrap();
    let mut t = pkg.table("person", kw! {pkey:"id"}).unwrap();
    t.column("id", kw! {dtype:"I"}).unwrap();
    t.column("name", kw! {dtype:"T"}).unwrap();
    t.column("parent_id", kw! {dtype:"I"})
        .unwrap()
        .relation("app.person.id", kw! {})
        .unwrap();
    t.column("payload", kw! {dtype:"X"}).unwrap();
    for (name, expr) in [
        ("double_id", "$id * 2"),
        ("successor", "$id+1"),
        ("indirect", "#THIS.successor"),
        ("parent_name", "#THIS.@parent_id.name"),
        ("computed", "#THIS.double_id + #THIS.id"),
        (
            "label",
            "#TEMPLATE('${n} - ${s}', $name AS n, @parent_id.name AS s)",
        ),
        ("who", "#ENV(user)"),
        ("nick", "#ENV(nick,user)"),
        ("tags", "#ENV(tags)"),
        ("region", "#ENV(region)"),
        ("ghost", "#ENV(ghost)"),
        ("cycle", "#THIS.cycle"),
    ] {
        t.formula_column(name, expr, kw! {}).unwrap();
    }
    let child = json!({"table":"app.person","where":"$parent_id=#THIS.id"});
    let sub = |columns: &str| json!({"table":"app.person","where":"$parent_id=#THIS.id","columns":columns});
    t.formula_column("present", Value::Null, kw! {exists:child.clone(),dtype:"B"})
        .unwrap();
    t.formula_column(
        "both",
        "#big AND #total > 1",
        kw! {exists_big:child.clone(),select_total:sub("SUM($id)"),dtype:"B"},
    )
    .unwrap();
    let mut ranked = sub("$name");
    ranked["order_by"] = json!("$id");
    ranked["limit"] = json!(1);
    t.formula_column("ranked", Value::Null, kw! {select:ranked})
        .unwrap();
    t.formula_column("correlated",Value::Null,kw!{select:json!({"table":"app.person","where":"$id=#THIS.double_id","columns":"COUNT(*)"})}).unwrap();
    let scoped = |cut: i32| json!({"table":"app.person","columns":"SUM($id)","where":"$parent_id=#THIS.id AND $id>:cut","sqlparams":{"cut":cut}});
    t.formula_column(
        "scoped",
        "COALESCE(#a,0)+COALESCE(#b,0)",
        kw! {select_a:scoped(1),select_b:scoped(2)},
    )
    .unwrap();
    // Decision host-calls: the subquery_children method becomes its declared mapping.
    t.formula_column("method", Value::Null, kw! {exists:child.clone()})
        .unwrap();
    t.formula_column(
        "unused",
        "#a",
        kw! {select_a:sub("COUNT(*)"),select_b:sub("COUNT(*)")},
    )
    .unwrap();
    let t = Table::from_source(&m.finish().unwrap(), "app.person").unwrap();
    t.update_env([
        ("user", json!("O'Neil")),
        ("tags", json!(["a", true, null])),
        // Decision host-calls: the env_region method becomes an environment key.
        ("region", json!("north")),
    ]);
    t
}

fn database() -> rusqlite::Connection {
    let c = rusqlite::Connection::open_in_memory().unwrap();
    c.execute_batch(DATA).unwrap();
    c
}

#[test]
#[ignore = "run tests/macros_parity.py"]
fn python_macro_plans() {
    let path = std::env::var("ASQUEEL_MACROS").unwrap();
    let cases: Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let db = database();
    for dialect in ["sqlite", "postgres"] {
        let t = model(dialect);
        for case in cases[dialect].as_array().unwrap() {
            let mut opts = kw! {columns:case["columns"].clone()};
            for key in ["where", "order_by", "sqlparams", "having", "group_by"] {
                if let Some(value) = case.get(key) {
                    opts.push((key, value.clone().into()));
                }
            }
            if let Some(expected) = case["error"].as_str() {
                let error = t.plan_query(opts).unwrap_err();
                match error {
                    asqueel::Error::Query(message)
                    | asqueel::Error::UnsupportedFeature(message) => assert_eq!(message, expected),
                    other => panic!("unexpected error {other}"),
                }
                continue;
            }
            let plan = t.plan_query(opts.clone()).unwrap();
            assert_eq!(
                plan.sql,
                case["sql"].as_str().unwrap(),
                "{}",
                case["columns"]
            );
            assert_eq!(json!(plan.params), case["params"]);
            assert_eq!(json!(plan.environment_keys), case["keys"]);
            assert_eq!(json!(plan.input_parameters), case["inputs"]);
            assert_eq!(json!(plan.evaluate_bag_columns), case["bags"]);
            if let Some(expected) = case.get("rows") {
                let rows = t.query(opts).unwrap().fetch_bags(&db).unwrap();
                let actual: Vec<_> = rows
                    .iter()
                    .map(|row| {
                        let mut data = json!({});
                        if let Some(doc) = row.get("doc") {
                            for (path, value) in doc.as_bag().unwrap().get_leaves_static() {
                                data[path] = json!(value.as_str());
                            }
                        } else {
                            for (key, value) in row {
                                if key != "id" {
                                    data[key] = json!(value.as_str());
                                }
                            }
                        }
                        data
                    })
                    .collect();
                assert_eq!(json!(actual), *expected);
            }
        }
    }
}

#[test]
fn formulas_templates_and_scopes() {
    let t = model("sqlite");
    let db = database();
    let q=t.query(kw!{columns:"$id,$parent_name,$computed,$correlated,$who,$nick,$region,$label,$present,$both,$ranked,$method,$scoped",order_by:"$id"}).unwrap();
    t.update_env([("user", json!("new"))]);
    let rows = q.fetch_bags(&db).unwrap();
    assert_eq!(rows[0]["who"].as_str(), Some("O'Neil"));
    assert_eq!(rows[0]["region"].as_str(), Some("north"));
    assert_eq!(rows[0]["ranked"].as_str(), Some("Bea"));
    assert_eq!(rows[1]["label"].as_str(), Some("Bea - Ada"));
    assert_eq!(rows[2]["label"].as_str(), Some(" - Ada"));
    assert_eq!(rows[0]["computed"], 3.into());
    assert_eq!(rows[0]["correlated"], 1.into());
    assert_eq!(rows[0]["scoped"], 8.into());
    assert_eq!(rows[0]["method"], 1.into());
    assert_eq!(rows[0]["both"], 1.into());
    assert_eq!(rows[1]["present"], 0.into());
    let q = t
        .query(kw! {columns:"#BAG($payload) AS doc,#BAGCOLS($payload)",order_by:"$id"})
        .unwrap();
    let rows = q.fetch_bags(&db).unwrap();
    assert!(rows[1]["doc"].as_bag().unwrap().is_empty());
    assert_eq!(rows[2]["payload_b"].as_str(), Some("second"));
    assert_eq!(rows[0]["payload_sub_x"].as_str(), Some("one"));
    assert!(rows[1]["payload_sub_x"].is_null());
}

#[test]
fn invalid_macros_are_refused() {
    let t = model("sqlite");
    for columns in [
        "$cycle",
        "$ghost",
        "$unused",
        "#BAG(@parent_id.payload)",
        "#TEMPLATE('${a}', $id AS b)",
        "#TEMPLATE('${a}', $id AS a, $name AS b)",
        "#TEMPLATE('${a}', $name)",
        "#TEMPLATE('${a}', $name AS a, $id AS a)",
        "#TEMPLATE($name AS a)",
        "#TEMPLATE('${a}', $name AS a",
    ] {
        assert!(t.plan_query(kw! {columns:columns}).is_err(), "{columns}");
    }
    for clause in [
        "#PREF(company)",
        "#BAG($payload)",
        "#BAGCOLS($payload)",
        "#ENV(user)",
        "#TSQUERY($id,:s)",
    ] {
        assert!(
            t.plan_query(kw! {columns:"$id",where:clause}).is_err(),
            "{clause}"
        );
    }
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN pointing to disposable PostgreSQL"]
fn postgres_macros() -> Result<(), Box<dyn std::error::Error>> {
    let mut client =
        postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    client.batch_execute(&DATA.replace("CREATE TABLE", "CREATE TEMP TABLE"))?;
    let t = model("postgres");
    let q=t.query(kw!{columns:"$id,$label,$computed,$both,$region,$ranked,#BAG($payload) AS doc,#BAGCOLS($payload)",order_by:"$id"})?;
    let rows = q.fetch_bags(&mut client)?;
    assert_eq!(rows[1]["label"].as_str(), Some("Bea - Ada"));
    assert_eq!(rows[0]["both"], true.into());
    assert!(rows[1]["doc"].as_bag().unwrap().is_empty());
    assert_eq!(rows[0]["payload_sub_x"].as_str(), Some("one"));
    Ok(())
}

#[test]
fn bag_conversions_follow_the_outer_projection() {
    let t = model("sqlite");
    let left = t.sql_query(kw! {columns:"#BAG($payload)"});
    let right = t.sql_query(kw! {columns:"#BAGCOLS($payload)"});
    assert!(left.clone().union_all(right).unwrap().plan().is_err());
    assert!(left.query(kw! {columns:"$payload"}).plan().is_err());
    let raw = t.sql_query(kw! {columns:"$payload"});
    let outer = raw.query(kw! {columns:"#BAG($payload) AS doc"});
    assert_eq!(
        outer.plan().unwrap().evaluate_bag_columns,
        vec![("doc".to_owned(), false)]
    );
    let db = database();
    db.execute("UPDATE person SET payload='<unclosed>' WHERE id=2", [])
        .unwrap();
    assert!(outer.compiled().unwrap().fetch_bags(&db).is_err());
}

fn word_bag_aliases(t: &Table) -> Result<Vec<asqueel::CompiledQuery>, Box<dyn std::error::Error>> {
    let columns = r#"$id,#BAG($payload) AS 2nd,#BAGCOLS($payload) AS città"#;
    let base = t.sql_query(kw! {columns:columns,order_by:"$id"});
    let derived = t
        .sql_query(kw! {columns:"$id,$payload"})
        .query(kw! {columns:columns,order_by:"$id"});
    let mut plans = Vec::new();
    for q in [base, derived] {
        let p = q.plan()?;
        assert_eq!(
            p.columns
                .iter()
                .map(|c| c.name.as_str())
                .collect::<Vec<_>>(),
            ["id", "2nd", "città"]
        );
        assert_eq!(
            p.evaluate_bag_columns,
            vec![("2nd".to_owned(), false), ("città".to_owned(), true)]
        );
        let prepared = q.compiled()?;
        assert_eq!(prepared.evaluate_bag_columns, p.evaluate_bag_columns);
        plans.push(prepared);
    }
    Ok(plans)
}

fn check_word_bag_aliases(rows: &[asqueel::BagRow]) {
    assert_eq!(rows.len(), 3);
    assert!(rows[1]["2nd"].as_bag().unwrap().is_empty());
    assert_eq!(rows[0]["città_sub_x"].as_str(), Some("one"));
    assert!(rows[1]["città_sub_x"].is_null());
    assert_eq!(rows[2]["città_b"].as_str(), Some("second"));
}

#[test]
fn sqlite_word_bag_aliases() -> Result<(), Box<dyn std::error::Error>> {
    let db = database();
    for q in word_bag_aliases(&model("sqlite").into_raw_sql())? {
        check_word_bag_aliases(&q.fetch_bags(&db)?);
    }
    Ok(())
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN pointing to disposable PostgreSQL"]
fn postgres_word_bag_aliases() -> Result<(), Box<dyn std::error::Error>> {
    let mut db = postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    db.batch_execute(&DATA.replace("CREATE TABLE", "CREATE TEMP TABLE"))?;
    for q in word_bag_aliases(&model("postgres").into_raw_sql())? {
        check_word_bag_aliases(&q.fetch_bags(&mut db)?);
    }
    Ok(())
}

#[test]
fn bag_alias_requires_a_word() {
    let t = model("sqlite").into_raw_sql();
    for alias in [r#""a$$b""#, r#""€ ""doc"" $id""#, "'bad'", "!", "?", "3.4"] {
        for name in ["BAG", "BAGCOLS"] {
            let columns = format!("#{name}($payload) AS {alias}");
            assert!(
                t.plan_query(kw! {columns:columns.as_str()}).is_err(),
                "accepted {columns}"
            );
        }
    }
}

#[test]
fn invalid_aliases_in_projection_and_nested_arguments() {
    let t = model("sqlite").into_raw_sql();
    for alias in ["'bad'", "!", "?", "3.4"] {
        for columns in [
            format!("$id AS {alias}"),
            format!("#TEMPLATE('${{x}}', $id AS {alias}) AS description"),
        ] {
            let error = t.plan_query(kw! {columns:columns.as_str()}).unwrap_err();
            assert!(
                error.to_string().contains("Invalid result alias"),
                "{columns}: {error}"
            );
        }
    }
}
