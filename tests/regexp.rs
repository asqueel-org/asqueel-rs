//! `#REGEXP_MATCH`, `#REGEXP_REPLACE` and `#REGEXP_EXTRACT`.
//!
//! The expected rows are written by hand. They do not come from an engine.
use asqueel::{prelude::*, register_sqlite_regexp, CompiledQuery, Error, SqliteSession};
use rusqlite::{types::Value as SqlValue, Connection};
use serde_json::{json, Value};

type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DIALECTS: [&str; 5] = ["sqlite", "postgres", "duckdb", "mysql", "mssql"];

/// id, code, phone, parent_id
type Row = (i32, Option<&'static str>, Option<&'static str>, Option<i32>);
const ROWS: [Row; 6] = [
    (1, Some("A12b34"), Some("(844) 693-0723"), None),
    (2, Some("xa7"), Some("+39 (02) 55-1"), Some(1)),
    (3, None, None, Some(1)),
    (4, Some(""), Some("555"), Some(2)),
    (5, Some("Été-É9"), Some("n/a"), None),
    (6, Some("abcABC"), Some("a-b"), None),
];

fn table(dialect: &str, schema: &str) -> Test<Table> {
    let mut m = ModelBuilder::new();
    let mut db = m.db("regexp", kw! {implementation:dialect})?;
    let mut pkg = db.package("app", kw! {sqlschema:schema,sqlprefix:false})?;
    let mut t = pkg.table("customer", kw! {pkey:"id"})?;
    t.column("id", kw! {dtype:"I"})?;
    t.column("code", kw! {dtype:"T"})?;
    t.column("phone", kw! {dtype:"T"})?;
    t.column("parent_id", kw! {dtype:"I"})?
        .relation("app.customer.id", kw! {relation_name:"children"})?;
    t.formula_column("digits", "#REGEXP_EXTRACT($code,'[0-9]+')", kw! {dtype:"T"})?;
    t.formula_column(
        "parent_digits",
        "#REGEXP_EXTRACT(#THIS.@parent_id.code,'[0-9]+')",
        kw! {dtype:"T"},
    )?;
    t.formula_column(
        "masked",
        "#REGEXP_REPLACE($code,:digit,'#')",
        kw! {var_digit:"[0-9]",dtype:"T"},
    )?;
    Ok(Table::from_source(&m.finish()?, "app.customer")?)
}

fn schema(dialect: &str) -> &'static str {
    match dialect {
        "postgres" => "pg_temp",
        "mssql" => "dbo",
        _ => "main",
    }
}

fn fixture(dialect: &str) -> Vec<String> {
    let text = match dialect {
        // This collation ignores case. The macros must not depend on it.
        "mysql" => "varchar(80) CHARACTER SET utf8mb4 COLLATE utf8mb4_0900_ai_ci",
        "mssql" => "nvarchar(80)",
        _ => "text",
    };
    let create = if dialect == "postgres" {
        "CREATE TEMP TABLE"
    } else {
        "CREATE TABLE"
    };
    let prefix = if dialect == "mssql" { "N" } else { "" };
    let string = |value: Option<&str>| match value {
        Some(value) => format!("{prefix}'{value}'"),
        None => "NULL".into(),
    };
    let mut statements = vec![format!(
        "{create} customer(id integer PRIMARY KEY, code {text}, phone {text}, parent_id integer)"
    )];
    for (id, code, phone, parent) in ROWS {
        statements.push(format!(
            "INSERT INTO customer VALUES ({id}, {}, {}, {})",
            string(code),
            string(phone),
            parent.map_or("NULL".into(), |id| id.to_string())
        ));
    }
    statements
}

struct Case {
    name: &'static str,
    query: Value,
    rows: Value,
    /// SQL Server refuses this replacement.
    except_mssql: bool,
}

fn case(name: &'static str, query: Value, rows: Value) -> Case {
    Case {
        name,
        query,
        rows,
        except_mssql: false,
    }
}

/// One expression, with one expected value for each of the six rows.
fn projected(name: &'static str, expression: &str, params: Value, values: Value) -> Case {
    let rows: Vec<_> = values
        .as_array()
        .unwrap()
        .iter()
        .enumerate()
        .map(|(i, value)| json!([i + 1, value]))
        .collect();
    assert_eq!(rows.len(), ROWS.len(), "{name}");
    case(
        name,
        json!({"columns":format!("$id,{expression} AS v"),"sqlparams":params,"order_by":"$id"}),
        json!(rows),
    )
}

fn filtered(name: &'static str, predicate: &str, params: Value, ids: &[i32]) -> Case {
    let rows: Vec<_> = ids.iter().map(|id| json!([id])).collect();
    case(
        name,
        json!({"columns":"$id","where":predicate,"sqlparams":params,"order_by":"$id"}),
        json!(rows),
    )
}

fn cases() -> Vec<Case> {
    let none = || json!({});
    let mut cases = vec![
        projected(
            "match_middle",
            "#REGEXP_MATCH($code,'[0-9][0-9]')",
            none(),
            json!([1, 0, null, 0, 0, 0]),
        ),
        projected(
            "match_start",
            "#REGEXP_MATCH($code,'^a')",
            none(),
            json!([0, 0, null, 0, 0, 1]),
        ),
        projected(
            "match_end",
            "#REGEXP_MATCH($code,'[0-9]$')",
            none(),
            json!([1, 1, null, 0, 1, 0]),
        ),
        projected(
            "match_insensitive",
            "#REGEXP_MATCH($code,'^a','i')",
            none(),
            json!([1, 0, null, 0, 0, 1]),
        ),
        projected(
            "match_unicode_insensitive",
            "#REGEXP_MATCH($code,'^é','i')",
            none(),
            json!([0, 0, null, 0, 1, 0]),
        ),
        projected(
            "match_class_with_colon",
            "#REGEXP_MATCH($code,'[[:digit:]]')",
            none(),
            json!([1, 1, null, 0, 1, 0]),
        ),
        projected(
            "extract_first",
            "#REGEXP_EXTRACT($code,'[0-9]+')",
            none(),
            json!(["12", "7", null, null, "9", null]),
        ),
        projected(
            "extract_whole_match_with_groups",
            "#REGEXP_EXTRACT($code,'([a-z])([0-9]+)')",
            none(),
            json!(["b34", "a7", null, null, null, null]),
        ),
        projected(
            "extract_case",
            "#REGEXP_EXTRACT($code,'[B-C]+')",
            none(),
            json!([null, null, null, null, null, "BC"]),
        ),
        projected(
            "extract_insensitive",
            "#REGEXP_EXTRACT($code,'[b-c]+','i')",
            none(),
            json!(["b", null, null, null, null, "bc"]),
        ),
        projected(
            "extract_unicode",
            "#REGEXP_EXTRACT($code,'[^0-9]+')",
            none(),
            json!(["A", "xa", null, null, "Été-É", "abcABC"]),
        ),
        projected(
            "extract_empty_match",
            "#REGEXP_EXTRACT($code,'[0-9]*')",
            none(),
            json!(["", "", null, "", "", ""]),
        ),
        projected(
            "phone",
            "#REGEXP_REPLACE($phone,'[-() ]','')",
            none(),
            json!(["8446930723", "+3902551", null, "555", "n/a", "ab"]),
        ),
        projected(
            "replace_case",
            "#REGEXP_REPLACE($code,'a','_')",
            none(),
            json!(["A12b34", "x_7", null, "", "Été-É9", "_bcABC"]),
        ),
        projected(
            "replace_insensitive",
            "#REGEXP_REPLACE($code,'a','_','i')",
            none(),
            json!(["_12b34", "x_7", null, "", "Été-É9", "_bc_BC"]),
        ),
        projected(
            "replace_empty_subject",
            "#REGEXP_REPLACE($code,'^$','-')",
            none(),
            json!(["A12b34", "xa7", null, "-", "Été-É9", "abcABC"]),
        ),
        projected(
            "replace_dollar_is_literal",
            "#REGEXP_REPLACE($code,'[0-9]+','$1')",
            none(),
            json!(["A$1b$1", "xa$1", null, "", "Été-É$1", "abcABC"]),
        ),
        projected(
            "bound_match",
            "#REGEXP_MATCH($code,:pattern)",
            json!({"pattern":"^[A-Z]"}),
            json!([1, 0, null, 0, 0, 0]),
        ),
        projected(
            "bound_text_is_not_sql",
            "#REGEXP_MATCH($code,:pattern)",
            json!({"pattern":"' OR '1'='1"}),
            json!([0, 0, null, 0, 0, 0]),
        ),
        projected(
            "bound_null_pattern",
            "#REGEXP_MATCH($code,:pattern)",
            json!({"pattern":null}),
            json!([null, null, null, null, null, null]),
        ),
        projected(
            "extract_null_pattern",
            "#REGEXP_EXTRACT($code,:pattern)",
            json!({"pattern":null}),
            json!([null, null, null, null, null, null]),
        ),
        projected(
            "bound_null_replacement",
            "#REGEXP_REPLACE($code,'a',:text)",
            json!({"text":null}),
            json!([null, null, null, null, null, null]),
        ),
        projected(
            "bound_plain_replacement",
            "#REGEXP_REPLACE($code,:pattern,:text)",
            json!({"pattern":"[0-9]+","text":"'$0"}),
            json!(["A'$0b'$0", "xa'$0", null, "", "Été-É'$0", "abcABC"]),
        ),
        projected(
            "nested_macros",
            "#REGEXP_REPLACE(#REGEXP_EXTRACT($code,'[0-9].*'),'[0-9]','')",
            none(),
            json!(["b", "", null, null, "", null]),
        ),
        projected(
            "relation_path",
            "#REGEXP_EXTRACT(@parent_id.code,'[0-9]+')",
            none(),
            json!([null, "12", "12", "7", null, null]),
        ),
        projected(
            "formula",
            "$digits",
            none(),
            json!(["12", "7", null, null, "9", null]),
        ),
        projected(
            "formula_owner_path",
            "$parent_digits",
            none(),
            json!([null, "12", "12", "7", null, null]),
        ),
        projected(
            "formula_parameter",
            "$masked",
            none(),
            json!(["A##b##", "xa#", null, "", "Été-É#", "abcABC"]),
        ),
        projected(
            "collection_operand",
            "@children.max(#REGEXP_EXTRACT($code,'[0-9]+'))",
            none(),
            json!(["7", null, null, null, null, null]),
        ),
        projected(
            "collection_condition",
            "@children.exists(#REGEXP_MATCH($code,'^$'))",
            none(),
            json!([0, 1, 0, 0, 0, 0]),
        ),
        filtered(
            "where_match",
            "#REGEXP_MATCH($code,'^A') AND NOT #REGEXP_MATCH($code,'z')",
            none(),
            &[1],
        ),
        filtered(
            "where_not_excludes_null",
            "NOT #REGEXP_MATCH($code,'^A')",
            none(),
            &[2, 4, 5, 6],
        ),
        filtered(
            "where_dollar_anchor",
            "#REGEXP_MATCH($code,'^$')",
            none(),
            &[4],
        ),
        filtered(
            "where_marker_characters",
            "#REGEXP_MATCH($code,'^(@parent_id.code|:code|A12)')",
            none(),
            &[1],
        ),
        case(
            "order_by",
            json!({
                "columns":"$id",
                "where":"#REGEXP_MATCH($code,'[0-9]')",
                "order_by":"#REGEXP_EXTRACT($code,'[0-9]+') DESC"
            }),
            json!([[5], [2], [1]]),
        ),
        case(
            "group_by",
            json!({
                "columns":"#REGEXP_EXTRACT($code,'[0-9]') AS v,count(*) AS n",
                "where":"#REGEXP_MATCH($code,'[0-9]')",
                "group_by":"#REGEXP_EXTRACT($code,'[0-9]')",
                "order_by":"#REGEXP_EXTRACT($code,'[0-9]')"
            }),
            json!([["1", 1], ["7", 1], ["9", 1]]),
        ),
    ];
    for (name, expression, params, values) in [
        (
            "replace_backslash_is_literal",
            r"#REGEXP_REPLACE($code,'[0-9]+','\1')",
            none(),
            json!([r"A\1b\1", r"xa\1", null, "", r"Été-É\1", "abcABC"]),
        ),
        (
            "replace_ampersand_is_literal",
            "#REGEXP_REPLACE($code,'[0-9]+','&')",
            none(),
            json!(["A&b&", "xa&", null, "", "Été-É&", "abcABC"]),
        ),
        (
            "bound_replacement_is_literal",
            "#REGEXP_REPLACE($code,'[0-9]+',:text)",
            json!({"text":r"\1&$0\"}),
            json!([
                r"A\1&$0\b\1&$0\",
                r"xa\1&$0\",
                null,
                "",
                r"Été-É\1&$0\",
                "abcABC"
            ]),
        ),
    ] {
        cases.push(Case {
            except_mssql: true,
            ..projected(name, expression, params, values)
        });
    }
    cases
}

/// Queries that compile. The engine must refuse them.
fn failures(dialect: &str) -> Vec<Case> {
    let query = |expression: &str, params: Value| {
        json!({
            "columns":format!("{expression} AS v"),
            "where":"$id=1",
            "sqlparams":params
        })
    };
    let mut cases = vec![
        case(
            "invalid_match",
            query("#REGEXP_MATCH($code,'[')", json!({})),
            json!(null),
        ),
        case(
            "invalid_replace",
            query("#REGEXP_REPLACE($code,'[','')", json!({})),
            json!(null),
        ),
        case(
            "invalid_extract",
            query("#REGEXP_EXTRACT($code,:pattern)", json!({"pattern":"("})),
            json!(null),
        ),
    ];
    if dialect == "mssql" {
        for (name, text) in [
            ("refused_ampersand", "a&b".to_owned()),
            ("refused_backslash", r"\1".to_owned()),
            ("refused_length", "x".repeat(4001)),
        ] {
            cases.push(case(
                name,
                query("#REGEXP_REPLACE($code,'A',:text)", json!({"text":text})),
                json!(null),
            ));
        }
    }
    cases
}

fn compile(table: &Table, query: &Value) -> Result<CompiledQuery, Error> {
    let mut options = kw! {columns:query["columns"].clone()};
    for key in ["where", "order_by", "group_by", "sqlparams"] {
        if let Some(value) = query.get(key) {
            options.push((key, value.clone().into()));
        }
    }
    table.query(options)
}

fn columns(table: &Table, expression: &str) -> Result<asqueel::SelectPlan, Error> {
    table.plan_query(kw! {columns:format!("{expression} AS v")})
}

fn database() -> Test<Connection> {
    let db = Connection::open_in_memory()?;
    db.execute_batch(&fixture("sqlite").join(";"))?;
    Ok(db)
}

fn sqlite_rows(query: &CompiledQuery, db: &Connection) -> rusqlite::Result<Value> {
    let rows = query.query_sqlite(db, |row| {
        (0..row.as_ref().column_count())
            .map(|i| {
                Ok(match row.get::<_, SqlValue>(i)? {
                    SqlValue::Null => Value::Null,
                    SqlValue::Integer(n) => json!(n),
                    SqlValue::Real(n) => json!(n),
                    SqlValue::Text(text) => json!(text),
                    SqlValue::Blob(bytes) => json!(bytes),
                })
            })
            .collect::<rusqlite::Result<Vec<_>>>()
    })?;
    Ok(json!(rows))
}

#[test]
fn sqlite_cases() -> Test {
    let db = database()?;
    register_sqlite_regexp(&db)?;
    for table in [
        table("sqlite", "main")?,
        table("sqlite", "main")?.into_raw_sql(),
    ] {
        for case in cases() {
            let query = compile(&table, &case.query).map_err(|e| format!("{}: {e}", case.name))?;
            assert!(!query.sql.contains('\0'), "{}: {}", case.name, query.sql);
            let rows = sqlite_rows(&query, &db).map_err(|e| format!("{}: {e}", case.name))?;
            assert_eq!(rows, case.rows, "{}: {}", case.name, query.sql);
        }
        for case in failures("sqlite") {
            let query = compile(&table, &case.query)?;
            assert!(sqlite_rows(&query, &db).is_err(), "{}", case.name);
        }
    }
    Ok(())
}

#[test]
fn sqlite_session_has_the_functions_and_the_legacy_operator() -> Test {
    let table = table("sqlite", "main")?;
    let mut session = SqliteSession::open(":memory:");
    for statement in fixture("sqlite") {
        CompiledQuery::new(statement, Default::default()).fetch(&mut session)?;
    }
    let mut ids = |predicate: &str, pattern: &str| -> Test<Vec<i32>> {
        let query = table.query(
            kw! {columns:"$id",where:predicate,order_by:"$id",sqlparams:json!({"pattern":pattern})},
        )?;
        Ok(session.query_map(&query, |row| row.get(0))?)
    };
    assert_eq!(ids("#REGEXP_MATCH($code,:pattern)", "b")?, [1, 6]);
    // The legacy function is anchored at the start of the text.
    assert_eq!(ids("COALESCE($code,'') ~* :pattern", "a")?, [6]);
    assert_eq!(ids("COALESCE($code,'') ~* :pattern", "b")?, [0; 0]);
    Ok(())
}

#[test]
fn caller_connection_keeps_its_functions() -> Test {
    use rusqlite::functions::FunctionFlags;
    let table = table("sqlite", "main")?;
    let db = database()?;
    db.create_scalar_function("regexp", 2, FunctionFlags::SQLITE_UTF8, |_| Ok(true))?;
    let query = table.query(kw! {columns:"$id",where:"#REGEXP_MATCH($code,'^x')"})?;
    let error = sqlite_rows(&query, &db).unwrap_err().to_string();
    assert!(error.contains("asqueel_regexp_match"), "{error}");
    register_sqlite_regexp(&db)?;
    assert_eq!(sqlite_rows(&query, &db)?, json!([[2]]));
    let legacy = table.query(kw! {columns:"$id",where:"$code ~* 'never'",order_by:"$id"})?;
    assert_eq!(
        sqlite_rows(&legacy, &db)?,
        json!([[1], [2], [3], [4], [5], [6]])
    );
    Ok(())
}

#[test]
fn every_dialect_compiles_every_case() -> Test {
    for dialect in DIALECTS {
        let table = table(dialect, schema(dialect))?.into_raw_sql();
        for case in cases().into_iter().chain(failures(dialect)) {
            match compile(&table, &case.query) {
                Ok(query) => {
                    assert!(!query.sql.contains('\0'), "{dialect} {}", case.name);
                    assert!(!query.sql.contains("#REGEXP"), "{dialect} {}", case.name);
                }
                Err(error) => {
                    // A bound replacement is refused by the server instead.
                    let literal = case.name != "bound_replacement_is_literal";
                    assert!(
                        dialect == "mssql"
                            && case.except_mssql
                            && literal
                            && matches!(error, Error::UnsupportedFeature(_)),
                        "{dialect} {}: {error}",
                        case.name
                    );
                }
            }
        }
    }
    Ok(())
}

#[test]
fn native_rendering() -> Test {
    for (dialect, functions) in [
        (
            "sqlite",
            [
                "asqueel_regexp_match(",
                "asqueel_regexp_extract(",
                "asqueel_regexp_replace(",
            ],
        ),
        ("postgres", [" ~ ", "regexp_match(", "'g')"]),
        ("duckdb", ["regexp_matches(", "regexp_extract(", "'g')"]),
        ("mysql", ["REGEXP_LIKE(", "REGEXP_SUBSTR(", ", 1, 0, 'c')"]),
        ("mssql", ["REGEXP_LIKE(", "REGEXP_SUBSTR(", ", 1, 0, 'c')"]),
    ] {
        let table = table(dialect, schema(dialect))?;
        for (expression, function) in [
            "#REGEXP_MATCH($code,'a')",
            "#REGEXP_EXTRACT($code,'a')",
            "#REGEXP_REPLACE($code,'a','b')",
        ]
        .into_iter()
        .zip(functions)
        {
            let plan = columns(&table, expression)?;
            assert!(plan.sql.contains(function), "{dialect}: {}", plan.sql);
            let dtype = plan.columns[0].dtype.as_deref();
            assert_eq!(
                dtype == Some("B"),
                function == functions[0],
                "{dialect} {expression}: {dtype:?}"
            );
        }
    }
    let mssql = columns(&table("mssql", "dbo")?, "#REGEXP_MATCH($code,'a')")?;
    assert!(mssql.sql.contains("WHEN NOT ("), "{}", mssql.sql);
    Ok(())
}

#[test]
fn unsupported_flags_and_argument_counts() -> Test {
    for dialect in DIALECTS {
        let table = table(dialect, schema(dialect))?;
        for flag in ["'g'", "'I'", "'c'", "''", "'ii'", "NULL", ":flag", "$code"] {
            for call in [
                format!("#REGEXP_MATCH($code,'a',{flag})"),
                format!("#REGEXP_EXTRACT($code,'a',{flag})"),
                format!("#REGEXP_REPLACE($code,'a','b',{flag})"),
            ] {
                let result = table
                    .plan_query(kw! {columns:format!("{call} AS v"),sqlparams:json!({"flag":"i"})});
                assert!(
                    matches!(&result, Err(Error::UnsupportedFeature(m)) if m.contains("unsupported flag")),
                    "{dialect} {call}: {result:?}"
                );
            }
        }
        for call in [
            "#REGEXP_MATCH()",
            "#REGEXP_MATCH($code)",
            "#REGEXP_MATCH($code,)",
            "#REGEXP_MATCH($code,/* pattern */)",
            "#REGEXP_MATCH($code,'a','i','i')",
            "#REGEXP_EXTRACT($code)",
            "#REGEXP_REPLACE($code,'a')",
            "#REGEXP_REPLACE($code,'a','b','i','i')",
        ] {
            let result = columns(&table, call);
            assert!(
                matches!(result, Err(Error::Query(_))),
                "{dialect} {call}: {result:?}"
            );
        }
        // A name without arguments is not a macro call.
        assert!(matches!(
            columns(&table, "#REGEXP_MATCH"),
            Err(Error::UnsupportedFeature(_))
        ));
    }
    Ok(())
}

#[test]
fn literals_do_not_expand_parameters() -> Test {
    for raw in [false, true] {
        let mut table = table("sqlite", "main")?;
        if raw {
            table = table.into_raw_sql();
        }
        // The parameter has the name of the character class.
        let query = table.query(kw! {
            columns:"$id",
            where:"#REGEXP_MATCH($code,'[[:digit:]]')",
            sqlparams:json!({"digit":"$code"})
        })?;
        assert!(query.sql.contains("'[[:digit:]]'"), "{}", query.sql);
    }
    Ok(())
}

#[test]
fn sql_server_capabilities() -> Test {
    let table = table("mssql", "dbo")?;
    let query = |expression: &str| table.query(kw! {columns:format!("{expression} AS v")});
    let matched = query("#REGEXP_MATCH($code,'a')")?;
    let extracted = query("#REGEXP_EXTRACT($code,'a')")?;
    let replaced = query("#REGEXP_REPLACE($code,'a','b')")?;
    let unrelated = query("'REGEXP_LIKE(1)'")?;
    for query in [&matched, &extracted, &replaced, &unrelated] {
        query.require_sqlserver_regexp(17, 170)?;
    }
    let message = |query: &CompiledQuery, major, compatibility| match query
        .require_sqlserver_regexp(major, compatibility)
    {
        Err(Error::UnsupportedFeature(message)) => message,
        other => panic!("{other:?}"),
    };
    assert!(message(&matched, 17, 160).contains("compatibility level 170"));
    extracted.require_sqlserver_regexp(17, 160)?;
    replaced.require_sqlserver_regexp(17, 160)?;
    for query in [&matched, &extracted, &replaced] {
        assert!(message(query, 16, 160).contains("SQL Server 2025"));
    }
    unrelated.require_sqlserver_regexp(16, 160)?;
    for text in [r"\1", "&"] {
        assert!(matches!(
            query(&format!("#REGEXP_REPLACE($code,'a','{text}')")),
            Err(Error::UnsupportedFeature(_))
        ));
    }
    Ok(())
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN pointing to a disposable PostgreSQL database"]
fn postgres_cases() -> Test {
    use postgres::types::Type;
    fn value(row: &postgres::Row, i: usize) -> Test<Value> {
        let ty = row.columns()[i].type_();
        Ok(if *ty == Type::BOOL {
            json!(row.try_get::<_, Option<bool>>(i)?.map(i32::from))
        } else if *ty == Type::INT4 {
            json!(row.try_get::<_, Option<i32>>(i)?)
        } else if *ty == Type::INT8 {
            json!(row.try_get::<_, Option<i64>>(i)?)
        } else {
            json!(row.try_get::<_, Option<String>>(i)?)
        })
    }
    let mut client =
        postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    client.batch_execute(&fixture("postgres").join(";"))?;
    for table in [
        table("postgres", "pg_temp")?,
        table("postgres", "pg_temp")?.into_raw_sql(),
    ] {
        for case in cases() {
            let query = compile(&table, &case.query)?;
            let rows = query
                .fetch(&mut client)
                .map_err(|e| format!("{}: {e:?}", case.name))?
                .iter()
                .map(|row| (0..row.len()).map(|i| value(row, i)).collect())
                .collect::<Test<Vec<Vec<Value>>>>()?;
            assert_eq!(json!(rows), case.rows, "{}: {}", case.name, query.sql);
        }
        for case in failures("postgres") {
            let query = compile(&table, &case.query)?;
            assert!(query.fetch(&mut client).is_err(), "{}", case.name);
        }
        // The legacy operator still ignores case and searches anywhere.
        let legacy =
            table.query(kw! {columns:"$id",where:"$code ~* :p",p:"B3|^X",order_by:"$id"})?;
        let ids: Vec<i32> = legacy
            .fetch(&mut client)?
            .iter()
            .map(|r| r.get(0))
            .collect();
        assert_eq!(ids, [1, 2]);
    }
    Ok(())
}

/// Write the SQL and the expected rows for `tests/regexp_dialects.py`.
#[test]
#[ignore = "run tests/regexp_dialects.py"]
fn export_regexp_cases() -> Test {
    let path = std::env::var("ASQUEEL_REGEXP_CASES")?;
    let mysql = std::env::var("ASQUEEL_MYSQL_SCHEMA")?;
    let mut report = json!({});
    for dialect in ["duckdb", "mysql", "mssql"] {
        let schema = if dialect == "mysql" {
            mysql.as_str()
        } else {
            schema(dialect)
        };
        let table = table(dialect, schema)?.into_raw_sql();
        let export = |case: &Case| -> Test<Value> {
            let query = compile(&table, &case.query)?;
            Ok(json!({"name":case.name,"sql":query.sql,"params":query.params,"rows":case.rows}))
        };
        let queries = cases()
            .iter()
            .filter(|case| dialect != "mssql" || !case.except_mssql)
            .map(export)
            .collect::<Test<Vec<_>>>()?;
        let errors = failures(dialect)
            .iter()
            .map(export)
            .collect::<Test<Vec<_>>>()?;
        report[dialect] = json!({"ddl":fixture(dialect),"queries":queries,"errors":errors});
    }
    std::fs::write(path, serde_json::to_vec(&report)?)?;
    Ok(())
}
