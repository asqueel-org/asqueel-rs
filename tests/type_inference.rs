//! Result dtypes that the compiler infers before a query runs.
use asqueel::prelude::*;
use serde_json::json;
type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;

const DIALECTS: [&str; 5] = ["sqlite", "postgres", "duckdb", "mysql", "mssql"];

fn model(dialect: &str) -> Test<Table> {
    let mut m = ModelBuilder::new();
    let mut db = m.db("sales", kw! {implementation:dialect})?;
    let mut pkg = db.package("app", kw! {sqlschema:"main",sqlprefix:false})?;
    let mut item = pkg.table("item", kw! {pkey:"id"})?;
    for (name, dtype) in [
        ("id", "I"),
        ("units", "I"),
        ("price", "N"),
        ("issued", "D"),
        ("label", "T"),
    ] {
        item.column(name, kw! {dtype:dtype})?;
    }
    item.formula_column("cost", "$units * $price", kw! {dtype:"N"})?;
    item.formula_column("rounded", "$units * $price", kw! {dtype:"I"})?;
    for (name, sql) in [
        ("bare", "$units * $price"),
        ("twice", "$bare * 2"),
        ("positive", "$units > 0"),
        ("spent", "@rows.sum($value)"),
        ("opaque", "custom_function($units)"),
        ("scaled", "$price * :factor"),
        ("loop_a", "$loop_b + 1"),
        ("loop_b", "$loop_a + 1"),
    ] {
        item.formula_column(name, sql, kw! {})?;
    }
    item.alias_column("gross", "$bare", kw! {})?;
    item.sub_query_column(
        "total",
        json!({"table":"app.line","where":"$owner=#THIS.id","columns":"SUM($value)"}),
        kw! {},
    )?;
    let mut line = pkg.table("line", kw! {pkey:"id"})?;
    line.column("id", kw! {dtype:"I"})?;
    line.column("qty", kw! {dtype:"I"})?;
    line.column("value", kw! {dtype:"N"})?;
    line.column("owner", kw! {dtype:"I"})?
        .relation("app.item.id", kw! {relation_name:"rows"})?;
    Ok(Table::from_source(&m.finish()?, "app.item")?.into_raw_sql())
}

fn dtypes(plan: &asqueel::SelectPlan) -> Vec<Option<&str>> {
    plan.columns.iter().map(|c| c.dtype.as_deref()).collect()
}

#[test]
fn direct_expressions_have_dtypes() -> Test {
    for dialect in DIALECTS {
        let t = model(dialect)?;
        let plan = t.plan_query(kw! {
            columns:"$cost,$units * $price AS inline_cost,$units > 0 AS positive_units"
        })?;
        assert_eq!(
            dtypes(&plan),
            [Some("N"), Some("N"), Some("B")],
            "{dialect}"
        );
        assert_eq!(plan.columns[0].source.as_deref(), Some("app.item.cost"));
        assert!(plan.columns[1].source.is_none());
        assert_eq!(plan.columns[1].name, "inline_cost");
        assert!(
            plan.sql.contains(r#""t0"."units" * "t0"."price""#),
            "{}",
            plan.sql
        );
        let plan = t.plan_query(kw! {
            columns:"SUM($price) AS total_price,COUNT(*) AS n,MAX($issued) AS latest"
        })?;
        assert_eq!(
            dtypes(&plan),
            [Some("N"), Some("L"), Some("D")],
            "{dialect}"
        );
    }
    Ok(())
}

#[test]
fn aggregates_follow_backend_widening() -> Test {
    for (dialect, sum, average) in [
        ("sqlite", "L", "R"),
        ("postgres", "L", "N"),
        ("duckdb", "L", "R"),
        ("mysql", "N", "N"),
        ("mssql", "I", "I"),
    ] {
        let t = model(dialect)?;
        let plan = t.plan_query(kw! {columns:"SUM($units) AS a,AVG($units) AS b"})?;
        assert_eq!(dtypes(&plan), [Some(sum), Some(average)], "{dialect}");
        let plan = t.plan_query(kw! {columns:"@rows.sum($qty) AS a,@rows.count() AS b"})?;
        assert_eq!(dtypes(&plan), [Some(sum), Some("L")], "{dialect}");
    }
    Ok(())
}

#[test]
fn model_and_inline_expressions_agree() -> Test {
    for dialect in DIALECTS {
        let t = model(dialect)?;
        let plan = t.plan_query(kw! {
            columns:"$bare,$twice,$gross,$positive,$spent,$total"
        })?;
        assert_eq!(
            dtypes(&plan),
            [
                Some("N"),
                Some("N"),
                Some("N"),
                Some("B"),
                Some("N"),
                Some("N")
            ],
            "{dialect}"
        );
        assert_eq!(plan.columns[0].source.as_deref(), Some("app.item.bare"));
        let inline = t.plan_query(kw! {
            columns:"$units * $price AS a,($units * $price) * 2 AS b,$bare AS c,$units > 0 AS d,@rows.sum($value) AS e,$total + 0 AS f"
        })?;
        assert_eq!(dtypes(&plan), dtypes(&inline), "{dialect}");
    }
    Ok(())
}

#[test]
fn a_declared_dtype_has_priority() -> Test {
    for dialect in DIALECTS {
        let plan = model(dialect)?.plan_query(kw! {columns:"$rounded,MAX($rounded) AS top"})?;
        assert_eq!(dtypes(&plan), [Some("I"), Some("I")], "{dialect}");
    }
    Ok(())
}

#[test]
fn derived_and_combined_queries_keep_dtypes() -> Test {
    for dialect in DIALECTS {
        let t = model(dialect)?;
        let inner = || t.sql_query(kw! {columns:"$id,$units * $price AS v,$bare AS w"});
        let plan = inner().query(kw! {columns:"$v,$w,$v + 1 AS more"}).plan()?;
        assert_eq!(dtypes(&plan), [Some("N"); 3], "{dialect}");
        let plan = inner().query(kw! {columns:"SUM($v) AS s"}).plan()?;
        assert_eq!(dtypes(&plan), [Some("N")], "{dialect}");
        let both = inner().union_all(inner())?.plan()?;
        assert_eq!(dtypes(&both), [Some("I"), Some("N"), Some("N")]);
        // An inferred dtype does not reject a query that was valid before.
        let text = t.sql_query(kw! {columns:"$id,$label AS v,$label AS w"});
        let mixed = inner().union_all(text)?.plan()?;
        assert_eq!(dtypes(&mixed), [Some("I"), None, None], "{dialect}");
    }
    Ok(())
}

#[test]
fn parameters_need_a_typed_value() -> Test {
    for dialect in DIALECTS {
        let t = model(dialect)?;
        let plan = t.plan_query(kw! {
            columns:"$price * :n AS a,$price * :none AS b,:text AS c,$scaled",
            n:2,none:json!(null),text:"2026-01-01",factor:3
        })?;
        assert_eq!(
            dtypes(&plan),
            [Some("N"), None, None, Some("N")],
            "{dialect}"
        );
    }
    Ok(())
}

#[test]
fn unproven_expressions_stay_unresolved() -> Test {
    for dialect in DIALECTS {
        let t = model(dialect)?;
        let plan = t.plan_query(kw! {
            columns:"NULL AS a,'x' AS b,custom_function($units) AS c,unknown_fn($issued) AS d,$opaque + 1 AS e"
        })?;
        assert_eq!(dtypes(&plan), [None; 5], "{dialect}");
        // The model keeps its default dtype when inference has no result.
        let plan = t.plan_query(kw! {columns:"$opaque"})?;
        assert_eq!(dtypes(&plan), [Some("A")], "{dialect}");
    }
    Ok(())
}

#[test]
fn cyclic_formulas_are_still_rejected() -> Test {
    for dialect in DIALECTS {
        let t = model(dialect)?;
        for columns in ["$loop_a", "$loop_a + 1 AS n"] {
            assert!(matches!(
                t.plan_query(kw! {columns:columns}),
                Err(asqueel::Error::CyclicFormula(_))
            ));
        }
    }
    Ok(())
}

#[test]
fn an_empty_result_has_dtypes() -> Test {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(
        "CREATE TABLE item(id INTEGER,units INTEGER,price NUMERIC,issued TEXT,label TEXT);",
    )?;
    let t = model("sqlite")?;
    let columns = "$units * $price AS v,$bare";
    assert_eq!(
        dtypes(&t.plan_query(kw! {columns:columns})?),
        [Some("N"), Some("N")]
    );
    let rows = t
        .query(kw! {columns:columns})?
        .query_sqlite(&db, |row| row.get::<_, Option<f64>>(0))?;
    assert!(rows.is_empty());
    Ok(())
}

#[test]
fn format_labels() -> Test {
    for d in DIALECTS {
        let t = model(d)?;
        for expr in [
            "#FORMAT($issued, 'YYYY-MM')",
            "#FORMAT($units, '00000')",
            "#FORMAT(-42, 'FM00000')",
            "#FORMAT(42, '99999')",
            "#FORMAT(:n, '00000')",
        ] {
            let plan = t.plan_query(kw! {columns:format!("{expr} AS label").as_str(),n:42})?;
            assert_eq!(dtypes(&plan), [Some("T")], "{d}: {}", plan.sql);
        }
        assert!(t
            .plan_query(kw! {columns:"#FORMAT($issued, :mask) AS ym",mask:"YYYY"})
            .is_err());
        assert!(t
            .plan_query(kw! {columns:"#FORMAT($label,'YYYY') AS ym"})
            .is_err());
        let plan=t.plan_query(kw!{columns:"#FORMAT($issued,'YYYY-MM') AS ym,COUNT(*) AS n",group_by:"#FORMAT($issued,'YYYY-MM')",order_by:"ym"})?;
        assert_eq!(dtypes(&plan), [Some("T"), Some("L")]);
    }
    let t = model("postgres")?;
    for expr in [
        "#FORMAT($issued - CURRENT_DATE, '9990')",
        "#FORMAT(SUM($price), '9999990.00')",
        "#FORMAT($bare, 'FM99990.00')",
    ] {
        let plan = t.plan_query(kw! {columns:format!("{expr} AS result").as_str()})?;
        assert!(plan.sql.contains("to_char("), "{}", plan.sql);
    }
    Ok(())
}

#[test]
fn temporal_arithmetic_contract() -> Test {
    for d in DIALECTS {
        let t = model(d)?;
        let result = t.plan_query(kw! {columns:"$issued - CURRENT_DATE AS elapsed"});
        match d {
            "postgres" | "duckdb" => {
                let code = if d == "postgres" { "I" } else { "L" };
                assert_eq!(dtypes(&result?), [Some(code)]);
                let derived = t
                    .sql_query(kw! {columns:"$issued AS day_a"})
                    .query(kw! {columns:"$day_a - CURRENT_DATE AS elapsed"})
                    .plan()?;
                assert_eq!(dtypes(&derived), [Some(code)]);
            }
            _ => assert!(
                matches!(result, Err(asqueel::Error::UnsupportedFeature(_))),
                "{d}"
            ),
        }
    }
    Ok(())
}

#[test]
fn json_paths_are_not_comparisons() -> Test {
    let t = model("postgres")?;
    let p=t.plan_query(kw!{columns:"CAST($label AS jsonb) ->> 'key' AS value, CAST($label AS jsonb) ->> 'key' = 'x' AS matches_key"})?;
    assert_ne!(dtypes(&p)[0], Some("B"));
    assert_eq!(dtypes(&p)[1], Some("B"));
    Ok(())
}
