//! SQL-standard window expressions: native text, exact rejections and results.
use asqueel::{prelude::*, Error};
use postgres::types::Type;

#[path = "support/window_matrix.rs"]
mod window_matrix;
use window_matrix::{
    cases, fixture, schema, table, unsupported, Rows, Test, DIALECTS, INVALID, REJECTIONS,
};

fn compact(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn check(name: &str, actual: &Rows, expected: &Rows) {
    let same = actual.len() == expected.len()
        && actual.iter().flatten().count() == expected.iter().flatten().count()
        && actual
            .iter()
            .flatten()
            .zip(expected.iter().flatten())
            .all(|(a, b)| match (a, b) {
                (Some(a), Some(b)) => (a - b).abs() < 0.00005,
                (a, b) => a == b,
            });
    assert!(same, "{name}\nactual   {actual:?}\nexpected {expected:?}");
}

#[test]
fn each_dialect_accepts_or_names_the_feature() -> Test {
    for dialect in DIALECTS {
        let t = table(dialect, schema(dialect))?;
        for case in cases() {
            let result = case.compile(&t);
            match case.rejection(dialect) {
                Some(message) => assert_eq!(
                    result.err(),
                    Some(Error::UnsupportedFeature(message)),
                    "{dialect} {}",
                    case.name
                ),
                None => {
                    if let Err(error) = result {
                        panic!("{dialect} {}: {error}", case.name);
                    }
                }
            }
        }
        for (_, expression, feature) in REJECTIONS.iter().filter(|r| r.0 == dialect) {
            let result = t.query(kw! {columns:format!("$id,{expression} AS metric")});
            assert_eq!(
                result.err(),
                Some(Error::UnsupportedFeature(unsupported(dialect, feature))),
                "{dialect} {expression}"
            );
        }
    }
    Ok(())
}

#[test]
fn invalid_expressions_are_not_dialect_features() -> Test {
    let place = "window functions are not allowed in";
    for dialect in DIALECTS {
        let t = table(dialect, schema(dialect))?;
        let expect =
            |name: &str, result: Result<asqueel::CompiledQuery, Error>, start: &str| match result {
                Err(Error::Query(message)) if message.starts_with(start) => (),
                other => panic!("{dialect} {name}: {:?}", other.map(|q| q.sql)),
            };
        for (name, expression, start) in INVALID {
            let columns = format!("$id,{expression} AS metric");
            expect(name, t.query(kw! {columns:columns}), start);
        }
        expect(
            "where",
            t.query(kw! {columns:"$id",r#where:"$pos<=2"}),
            &format!("{place} WHERE"),
        );
        expect(
            "having",
            t.query(
                kw! {columns:"$cid",group_by:"$cid",having:"RANK() OVER (ORDER BY SUM($amount))=1"},
            ),
            &format!("{place} HAVING"),
        );
        expect(
            "alias",
            t.query(kw! {columns:"$id,$pos AS metric",r#where:"metric=1"}),
            "window result metric is not available in WHERE",
        );
        // An outer query cannot filter its own window.
        expect(
            "outer",
            t.sql_query(kw! {columns:"$id,$pos"})
                .query(kw! {columns:"$id",r#where:"RANK() OVER (ORDER BY $pos)=1"})
                .compiled(),
            &format!("{place} WHERE"),
        );
    }
    Ok(())
}

#[test]
fn standard_clauses_stay_in_the_sql() -> Test {
    for dialect in ["postgres", "sqlite", "duckdb"] {
        let t = table(dialect, schema(dialect))?;
        for clause in [
            "NULLS LAST",
            "GROUPS BETWEEN 1 PRECEDING AND CURRENT ROW",
            "RANGE BETWEEN 10 PRECEDING AND 10 FOLLOWING",
            "EXCLUDE TIES",
            "FILTER (WHERE",
        ] {
            let mut found = false;
            for case in cases().iter().filter(|c| c.columns.contains(clause)) {
                let sql = compact(&case.compile(&t)?.sql);
                assert!(sql.contains(clause), "{dialect} {}: {sql}", case.name);
                found = true;
            }
            assert!(found, "{clause}");
        }
    }
    Ok(())
}

/// The baseline forms that all five engines execute with correct results.
#[test]
fn baseline_forms_compile_on_each_dialect() -> Test {
    let w = "PARTITION BY $cid ORDER BY $stamp,$id";
    let frame = "ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW";
    for dialect in DIALECTS {
        let t = table(dialect, schema(dialect))?;
        for expression in [
            "COUNT(*) OVER ()".to_owned(),
            format!("ROW_NUMBER() OVER ({w})"),
            "RANK() OVER (PARTITION BY $cid ORDER BY $stamp)".into(),
            "DENSE_RANK() OVER (PARTITION BY $cid ORDER BY $stamp)".into(),
            format!("NTILE(3) OVER ({w})"),
            format!("LAG($amount) OVER ({w})"),
            format!("LEAD($amount,1,-1) OVER ({w})"),
            format!("SUM($amount) OVER ({w} {frame})"),
            format!("AVG(1.0*$amount) OVER ({w} ROWS BETWEEN 2 PRECEDING AND CURRENT ROW)"),
            "SUM($amount) OVER (PARTITION BY $cid ORDER BY $stamp RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW)".into(),
            format!("FIRST_VALUE($amount) OVER ({w})"),
            format!("LAST_VALUE($amount) OVER ({w} ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING)"),
            format!("MAX($amount) OVER ({w})-MIN($amount) OVER ({w})"),
            format!("SUM($net) OVER ({w} {frame})"),
            "$pos".into(),
            "$running".into(),
            "ROW_NUMBER() OVER (PARTITION BY @cid.rid ORDER BY $stamp,$id)".into(),
            "RANK() OVER (PARTITION BY @cid.@rid.area ORDER BY $stamp)".into(),
            format!("SUM($adjusted) OVER (PARTITION BY @cid.@rid.area ORDER BY $stamp,$id {frame})"),
            "ROW_NUMBER() OVER (PARTITION BY @cid.@rid.area ORDER BY @cid.boost,$id)".into(),
            "COUNT(*) OVER (PARTITION BY @cid.@rid.area,$stamp)".into(),
        ] {
            let columns = format!("$id,{expression} AS metric");
            if let Err(error) = t.query(kw! {columns:columns,order_by:"$id"}) {
                panic!("{dialect} {expression}: {error}");
            }
        }
        t.sql_query(kw! {columns:"$id,$cid,$stamp"})
            .query(kw! {
                columns:"$id,ROW_NUMBER() OVER (PARTITION BY @cid.@rid.area ORDER BY $stamp,$id) AS metric",
                order_by:"$id"
            })
            .compiled()?;
    }
    Ok(())
}

#[test]
fn sqlite_results() -> Test {
    let db = rusqlite::Connection::open_in_memory()?;
    for statement in fixture("CREATE TABLE") {
        db.execute_batch(&statement)?;
    }
    let t = table("sqlite", "main")?;
    for case in cases() {
        if case.rejection("sqlite").is_some() {
            continue;
        }
        let rows = case
            .compile(&t)?
            .query_sqlite(&db, |r| Ok(vec![r.get(0)?, r.get(1)?]))
            .map_err(|error| format!("{}: {error}", case.name))?;
        check(case.name, &rows, &case.expected);
    }
    Ok(())
}

#[test]
#[ignore = "uses ASQUEEL_TEST_DSN and temporary tables; IGNORE NULLS requires PostgreSQL 19"]
fn postgres_results() -> Test {
    let mut db = postgres::Client::connect(&std::env::var("ASQUEEL_TEST_DSN")?, postgres::NoTls)?;
    let version: i32 = db
        .query_one("SELECT current_setting('server_version_num')::int", &[])?
        .get(0);
    for statement in fixture("CREATE TEMP TABLE") {
        db.batch_execute(&statement)?;
    }
    let t = table("postgres", "pg_temp")?;
    for case in cases() {
        if case.rejection("postgres").is_some() || (case.name == "ignore_nulls" && version < 190000)
        {
            continue;
        }
        let rows = case
            .compile(&t)?
            .fetch(&mut db)
            .map_err(|error| format!("{}: {error}", case.name))?;
        let rows: Rows = rows
            .iter()
            .map(|row| {
                (0..row.len())
                    .map(|i| match *row.columns()[i].type_() {
                        Type::INT4 => row.get::<_, Option<i32>>(i).map(f64::from),
                        Type::INT8 => row.get::<_, Option<i64>>(i).map(|v| v as f64),
                        _ => row.get(i),
                    })
                    .collect()
            })
            .collect();
        check(case.name, &rows, &case.expected);
    }
    Ok(())
}
