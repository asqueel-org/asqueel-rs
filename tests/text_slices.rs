//! Text slices: diagnostics and SQL for each dialect, then real rows.
#[path = "../examples/support/text_slices.rs"]
mod fixture;
use asqueel::{kw, Kwargs};
use fixture::{cases, python_slice, setup, table, Res, DIALECTS};
use serde_json::{json, Value};

#[test]
fn expected_values_follow_python() {
    for (slice, expected) in [
        ("[0]", Some("Z")),
        ("[-1]", Some(" ")),
        ("[6]", None),
        ("[-7]", None),
        ("[3:4]", Some("😀")),
        ("[-3:]", Some("😀x ")),
        ("[:-2]", Some("Zoë😀")),
        ("[-9:2]", Some("Zo")),
        ("[4:1]", Some("")),
        ("[9:]", Some("")),
    ] {
        let value = python_slice(Some("Zoë😀x "), slice);
        assert_eq!(value.as_deref(), expected, "{slice}");
    }
    assert_eq!(python_slice(None, "[0:1]"), None);
}

#[test]
fn every_case_compiles_without_parameters() -> Res {
    for dialect in DIALECTS {
        for case in cases(dialect) {
            let query = case
                .compile(dialect, "main")
                .map_err(|e| format!("{dialect} {}: {e}", case.name))?;
            assert!(query.params.is_empty(), "{dialect} {}", case.name);
            assert!(query.input_parameters.is_empty(), "{dialect} {}", case.name);
        }
    }
    Ok(())
}

#[test]
fn sqlite_rows() -> Res {
    use rusqlite::types::Value as SqlValue;
    let db = rusqlite::Connection::open_in_memory()?;
    for statement in setup("sqlite", "main") {
        db.execute_batch(&statement)?;
    }
    for case in cases("sqlite") {
        let query = case.compile("sqlite", "main")?;
        let mut rows = Vec::new();
        for row in query.fetch(&db)? {
            let mut values = Vec::new();
            for (_, value) in row {
                values.push(match value {
                    SqlValue::Null => Value::Null,
                    SqlValue::Integer(n) => json!(n),
                    SqlValue::Text(text) => json!(text),
                    other => return Err(format!("unexpected value {other:?}").into()),
                });
            }
            rows.push(values);
        }
        assert_eq!(rows, case.expected, "{}: {}", case.name, query.sql);
    }
    Ok(())
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN pointing to a disposable PostgreSQL database"]
fn postgres_rows() -> Res {
    use postgres::types::Type;
    let mut client =
        postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    for statement in setup("postgres", "pg_temp") {
        client.batch_execute(&statement)?;
    }
    for case in cases("postgres") {
        let query = case.compile("postgres", "pg_temp")?;
        let mut rows = Vec::new();
        for row in query.fetch(&mut client)? {
            let mut values = Vec::new();
            for (i, column) in row.columns().iter().enumerate() {
                values.push(match *column.type_() {
                    Type::INT4 => json!(row.try_get::<_, Option<i32>>(i)?),
                    Type::INT8 => json!(row.try_get::<_, Option<i64>>(i)?),
                    Type::TEXT | Type::VARCHAR => json!(row.try_get::<_, Option<String>>(i)?),
                    ref other => return Err(format!("unexpected type {other}").into()),
                });
            }
            rows.push(values);
        }
        assert_eq!(rows, case.expected, "{}: {}", case.name, query.sql);
    }
    // The solution that PGExercises publishes, on the same rows.
    let original = client.query(
        "SELECT substr(mems.surname,1,1) AS letter, count(*) AS count
         FROM member mems GROUP BY letter ORDER BY letter",
        &[],
    )?;
    let original: Vec<Vec<Value>> = original
        .iter()
        .map(|row| vec![json!(row.get::<_, String>(0)), json!(row.get::<_, i64>(1))])
        .collect();
    let expected = cases("postgres")
        .into_iter()
        .find(|case| case.name == "pgexercises substr")
        .unwrap()
        .expected;
    assert_eq!(original, expected);
    Ok(())
}

fn error(dialect: &str, options: Kwargs<asqueel::QueryArg>) -> String {
    match table(dialect, "main", "app.item").unwrap().query(options) {
        Ok(query) => panic!("{dialect}: accepted {}", query.sql),
        Err(error) => error.to_string(),
    }
}

#[test]
fn diagnostics_name_the_dialect_and_the_clause() {
    for (dialect, label) in [
        ("postgres", "PostgreSQL"),
        ("sqlite", "SQLite"),
        ("mysql", "MySQL"),
        ("duckdb", "DuckDB"),
        ("mssql", "SQL Server"),
    ] {
        for (columns, reason) in [
            ("$code[0:4:2] AS v", "has no step"),
            ("$code[::2] AS v", "has no step"),
            ("$code[:stop] AS v", "only integer literals"),
            ("$code[first] AS v", "only integer literals"),
            ("$code [0:1] AS v", "immediately after its operand"),
            ("$code::text[0:1] AS v", "cast in parentheses"),
        ] {
            let message = error(dialect, kw! {columns:columns});
            assert!(
                message.starts_with(&format!("{label} columns: ")),
                "{message}"
            );
            assert!(message.contains(reason), "{dialect} {columns}: {message}");
        }
    }
    for dialect in ["sqlite", "mysql", "mssql"] {
        let message = error(dialect, kw! {columns:"$id",where:"$amount[0:1]='1'"});
        assert!(message.contains(" where: "), "{message}");
        assert!(message.contains("no subscript"), "{message}");
    }
    for dialect in ["sqlite", "mysql", "mssql", "duckdb"] {
        let message = error(
            dialect,
            kw! {columns:"$id",where:":label[0:1]='1'",sqlparams:kw!{label:"12"}},
        );
        assert!(message.contains("type of the operand"), "{message}");
    }
    let message = error("sqlite", kw! {columns:"$id",order_by:"LOWER(random())[0]"});
    assert!(message.contains("SQLite order_by: "), "{message}");
    assert!(message.contains("volatile"), "{message}");
}

#[test]
fn native_subscripts_and_literals_are_unchanged() -> Res {
    let item = table("postgres", "public", "app.item")?;
    for (columns, expected) in [
        ("ARRAY['a','b'][1] AS v", "ARRAY['a','b'][1]"),
        ("string_to_array($code,'-')[1] AS v", ",'-')[1]"),
        // The colon in a native interval is not a parameter marker.
        ("string_to_array($code,'-')[1:2] AS v", ",'-')[1:2]"),
        ("$amount[1] AS v", "\"amount\"[1]"),
        ("ARRAY[1,2,3][1:2] AS v", "ARRAY[1,2,3][1:2]"),
        ("'text[0:1]' AS v", "'text[0:1]'"),
        ("1 /* $code[0:1] */ AS v", "/* $code[0:1] */"),
    ] {
        let query = item.query(kw! {columns:columns})?;
        assert!(query.sql.contains(expected), "{columns}: {}", query.sql);
        assert!(!query.params.contains_key("2"), "{columns}");
    }
    let duck = table("duckdb", "main", "app.item")?;
    let query = duck.query(kw! {columns:"some_function($code) [1] AS v"})?;
    assert!(query.sql.contains(") [1]"), "{}", query.sql);
    Ok(())
}

#[test]
fn unaliased_slices_have_the_same_name_in_each_dialect() -> Res {
    for dialect in DIALECTS {
        let item = table(dialect, "main", "app.item")?;
        let plan = item.plan_query(
            kw! {columns:"$code[0:1],$code[1],$code[-1],$code[-4:],@customer_id.surname[2:]"},
        )?;
        let names: Vec<_> = plan.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "code_0_1",
                "code_1",
                "code_m1",
                "code_m4_",
                "_at_customer_id_surname_2_"
            ],
            "{dialect}"
        );
        let message = error(dialect, kw! {columns:"$code[0:1],$name AS code_0_1"});
        assert!(message.contains("Duplicate generated column"), "{message}");
    }
    Ok(())
}

#[test]
fn slice_bounds_are_not_dependencies() -> Res {
    let customer = table("postgres", "public", "app.customer")?;
    let query = customer.query(kw! {columns:"@items.max($code[0:3]) AS v"})?;
    let dependencies = serde_json::to_string(&query.dependencies)?;
    assert!(!dependencies.contains("\"3\""), "{dependencies}");
    assert!(dependencies.contains("code"), "{dependencies}");
    Ok(())
}
