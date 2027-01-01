//! ROLLUP, CUBE and GROUPING SETS: the SQL of each dialect, and the rows on SQLite.
//!
//! tests/grouping_backends.rs executes the same cases on five databases.
use asqueel::prelude::*;
use asqueel::{CompiledQuery, Error, QueryArg};
use rusqlite::{types::Value as SqlValue, Connection};
use serde_json::{json, Value};

#[path = "support/grouping.rs"]
mod support;
use support::{table, Cells};

type Test = Result<(), Box<dyn std::error::Error>>;
const NATIVE: [&str; 2] = ["postgres", "duckdb"];
const DIALECTS: [&str; 5] = ["postgres", "duckdb", "mssql", "mysql", "sqlite"];

fn sale(dialect: &str) -> Table {
    table(dialect, "main", "sale")
}

fn fetch(connection: &Connection, query: &CompiledQuery) -> Vec<Cells> {
    let rows = query
        .fetch(connection)
        .unwrap_or_else(|error| panic!("{error}\n{}", query.sql));
    rows.into_iter()
        .map(|row| {
            row.into_values()
                .map(|value| match value {
                    SqlValue::Null => None,
                    SqlValue::Integer(n) => Some(n.to_string()),
                    SqlValue::Real(n) => Some(n.to_string()),
                    SqlValue::Text(text) => Some(text),
                    SqlValue::Blob(_) => panic!("unexpected blob"),
                })
                .collect()
        })
        .collect()
}

fn sqlite() -> Result<Connection, rusqlite::Error> {
    let connection = Connection::open_in_memory()?;
    connection.execute_batch(&support::script())?;
    Ok(connection)
}

#[test]
fn sqlite_rows_match_independent_aggregation() -> Test {
    let connection = sqlite()?;
    let sale = sale("sqlite");
    let raw = support::table("sqlite", "main", "sale").into_raw_sql();
    for case in support::cases() {
        for table in [&sale, &raw] {
            let query = (case.build)(table)?.compiled()?;
            support::check(&case, "sqlite", fetch(&connection, &query));
        }
    }
    Ok(())
}

#[test]
fn every_case_compiles_on_every_dialect() -> Test {
    for dialect in DIALECTS {
        for table in [sale(dialect), sale(dialect).into_raw_sql()] {
            for case in support::cases() {
                if let Err(error) = (case.build)(&table)?.plan() {
                    panic!("{dialect}: {}: {error}", case.name);
                }
            }
        }
    }
    Ok(())
}

#[test]
fn native_dialects_keep_the_compact_form() -> Test {
    for dialect in NATIVE {
        let sale = sale(dialect);
        let query = |option: &str| {
            let base = sale.sql_query(kw! { columns: "$region, SUM($amount) AS total" });
            match option {
                "rollup" => base.rollup("($region, $product), $year"),
                "cube" => base.cube("$region, $product"),
                _ => base.grouping_sets(&["$region, $product", "$region", ""]),
            }
        };
        for (option, expected) in [
            (
                "rollup",
                r#"GROUP BY ROLLUP (("t0"."region", "t0"."product"), "t0"."year")"#,
            ),
            ("cube", r#"GROUP BY CUBE ("t0"."region", "t0"."product")"#),
            (
                "grouping_sets",
                r#"GROUP BY GROUPING SETS (("t0"."region", "t0"."product"), ("t0"."region"), ())"#,
            ),
        ] {
            let sql = query(option)?.plan()?.sql;
            assert!(sql.contains(expected), "{dialect}: {sql}");
            assert!(!sql.contains("UNION"), "{dialect}: {sql}");
        }
    }
    Ok(())
}

#[test]
fn builders_match_the_standard_sql() -> Test {
    for dialect in NATIVE {
        let sale = sale(dialect);
        for (option, value, authored) in [
            (
                "rollup",
                json!("$region, $product"),
                "ROLLUP ($region, $product)",
            ),
            (
                "cube",
                json!("$region, $product"),
                "CUBE ($region, $product)",
            ),
            (
                "grouping_sets",
                json!(["$region", ""]),
                "GROUPING SETS (($region), ())",
            ),
        ] {
            let columns = "$region, SUM($amount) AS total";
            let standard = sale.plan_query(kw! { columns: columns, group_by: authored })?;
            let declared = sale.plan_query(vec![
                ("columns", columns.into()),
                (option, QueryArg::Json(value)),
            ])?;
            assert_eq!(declared.sql, standard.sql, "{dialect}");
        }
    }
    Ok(())
}

#[test]
fn sql_server_uses_grouping_id_for_a_mask() -> Test {
    let sale = sale("mssql");
    let plan = sale.plan_query(kw! {
        columns: "GROUPING($region, $product) AS mask, GROUPING($region) AS flag",
        cube: "$region, $product",
        having: "GROUPING($region, $product) < 3"
    })?;
    assert_eq!(plan.sql.matches("GROUPING_ID(").count(), 2, "{}", plan.sql);
    assert_eq!(plan.sql.matches("GROUPING(").count(), 1, "{}", plan.sql);
    Ok(())
}

#[test]
fn rewrites_read_the_source_once() -> Test {
    for (dialect, branches) in [("sqlite", 3), ("mysql", 2)] {
        let sale = sale(dialect);
        let rollup = sale
            .sql_query(kw! { columns: "$region, SUM($amount) AS total" })
            .rollup("$region, $product")?;
        let sql = rollup.plan()?.sql;
        assert_eq!(sql.matches(r#""main"."sale""#).count(), 1, "{sql}");
        assert_eq!(sql.matches("UNION ALL").count(), branches - 1, "{sql}");
        assert_eq!(sql.contains("WITH ROLLUP"), dialect == "mysql", "{sql}");
        // MySQL has no native form for a composite dimension or for CUBE.
        for query in [
            sale.sql_query(kw! { columns: "SUM($amount) AS total" })
                .rollup("($region, $product), $year")?,
            sale.sql_query(kw! { columns: "SUM($amount) AS total" })
                .cube("$region")?,
        ] {
            assert!(!query.plan()?.sql.contains("WITH ROLLUP"));
        }
    }
    Ok(())
}

#[test]
fn a_relation_path_uses_one_join_for_each_hop() -> Test {
    for dialect in DIALECTS {
        let sale = sale(dialect);
        for option in ["group_by", "rollup", "cube"] {
            let plan = sale.plan_query(vec![
                (
                    "columns",
                    "@invoice.@customer.region AS area, COUNT(*) AS n".into(),
                ),
                (option, "@invoice.@customer.region, $product".into()),
                ("order_by", "@invoice.@customer.region".into()),
            ])?;
            let scans = if dialect == "mssql" && option != "group_by" {
                2
            } else {
                1
            };
            assert_eq!(
                plan.sql.matches("JOIN").count(),
                2 * scans,
                "{dialect}: {option}"
            );
        }
    }
    Ok(())
}

#[test]
fn a_many_relation_follows_the_ordinary_rule() -> Test {
    for dialect in DIALECTS {
        let invoice = table(dialect, "main", "invoice");
        let refused = |option: &'static str| {
            invoice
                .plan_query(vec![
                    ("columns", "COUNT(*) AS n".into()),
                    (option, "@sales.region".into()),
                ])
                .expect_err("a many relation is not a dimension")
        };
        let ordinary = refused("group_by");
        for option in ["rollup", "cube"] {
            assert_eq!(refused(option), ordinary, "{dialect}: {option}");
        }
    }
    Ok(())
}

#[test]
fn count_returns_one_row_for_each_group() -> Test {
    let connection = sqlite()?;
    let sale = sale("sqlite");
    let base = || sale.sql_query(kw! { columns: "$region", order_by: "$region" });
    let total = sale.sql_query(kw! { columns: "SUM($amount) AS total" });
    let distinct = sale.sql_query(kw! { columns: "$region", distinct: true });
    for (query, expected) in [
        (base().rollup("$region, $product")?, 7 + 3 + 1),
        (base().grouping_sets(&["$region", "", ""])?, 3 + 2),
        (total.grouping_sets(&[""])?, 1),
        (distinct.cube("$region, $product")?, 3),
    ] {
        let rows = fetch(&connection, &query.compiled()?);
        assert_eq!(rows.len(), expected);
        assert_eq!(fetch(&connection, &query.count()?).len(), expected);
        let nested = query.query(kw! { columns: "*" }).count()?;
        assert_eq!(
            fetch(&connection, &nested),
            [vec![Some(expected.to_string())]]
        );
    }
    Ok(())
}

/// A synthetic grid with the shape of the PGExercises case: nine facilities, three months.
#[test]
fn grid_cardinality() -> Test {
    let connection = Connection::open_in_memory()?;
    connection.execute_batch(
        "CREATE TABLE booking(id integer, facid integer, starttime text, slots integer);
         WITH RECURSIVE n(i) AS (SELECT 0 UNION ALL SELECT i + 1 FROM n WHERE i < 53)
         INSERT INTO booking
         SELECT i, i % 9, printf('2012-%02d-01 10:00:00', 7 + (i / 9) % 3), i FROM n;",
    )?;
    let booking = table("sqlite", "main", "booking");
    let month = "CAST(strftime('%m', $starttime) AS INTEGER)";
    let columns = format!("$facid, {month} AS month, SUM($slots) AS slots");
    let dimensions = format!("$facid, {month}");
    for (option, expected) in [("group_by", 27), ("rollup", 37), ("cube", 40)] {
        let query = booking.query(vec![
            ("columns", columns.as_str().into()),
            (option, dimensions.as_str().into()),
        ])?;
        let rows = fetch(&connection, &query);
        assert_eq!(rows.len(), expected, "{option}");
        let total = vec![None, None, Some((53 * 54 / 2).to_string())];
        assert_eq!(rows.contains(&total), option != "group_by", "{option}");
    }
    Ok(())
}

#[test]
fn invalid_arguments() {
    let thirteen = (0..13)
        .map(|n| format!("$id + {n}"))
        .collect::<Vec<_>>()
        .join(", ");
    let mut cases: Vec<(&'static str, Value)> = vec![
        ("cube", json!(thirteen)),
        ("grouping_sets", json!([])),
        ("grouping_sets", json!("$region")),
        ("grouping_sets", json!([1])),
        ("grouping_sets", json!([null])),
        ("grouping_sets", json!(["()"])),
        ("grouping_sets", json!(["$region, $region"])),
        ("grouping_sets", json!(["$region,"])),
        ("grouping_sets", json!(["ROLLUP($region)"])),
    ];
    for option in ["rollup", "cube"] {
        for value in [
            json!(""),
            json!("  "),
            json!(1),
            json!(["$region"]),
            json!("$region,"),
            json!(",$region"),
            json!("$region,,$product"),
            json!("$region, $region"),
            json!("($region, $product), $region"),
            json!("region"),
            json!("1"),
            json!("*"),
            json!("()"),
            json!("CUBE($region)"),
            json!("$region WITH ROLLUP"),
            json!("$region /* detail */"),
            json!("$region -- detail"),
        ] {
            cases.push((option, value));
        }
    }
    for dialect in DIALECTS {
        let sale = sale(dialect);
        for (option, value) in &cases {
            let plan = sale.plan_query(vec![
                ("columns", "COUNT(*) AS n".into()),
                (*option, QueryArg::Json(value.clone())),
            ]);
            assert!(
                matches!(plan, Err(Error::Query(_))),
                "{dialect}: {option} {value}"
            );
        }
    }
}

#[test]
fn incompatible_options() -> Test {
    for dialect in DIALECTS {
        let sale = sale(dialect);
        for options in [
            kw! { columns: "COUNT(*) AS n", group_by: "$region", rollup: "$region" },
            kw! { columns: "COUNT(*) AS n", rollup: "$region", cube: "$region" },
            kw! { columns: "COUNT(*) AS n", cube: "$region", grouping_sets: [""] },
            kw! { columns: "$region", rollup: "$region", for_update: true },
            kw! { columns: "$absent", rollup: "$region" },
            kw! { columns: "$region", rollup: "$region, $absent" },
        ] {
            assert!(sale.plan_query(options).is_err(), "{dialect}");
        }
        // NULL has the same meaning as an omitted option.
        let ordinary = kw! {
            columns: "$region, COUNT(*) AS n", group_by: "$region",
            rollup: Value::Null, cube: Value::Null, grouping_sets: Value::Null
        };
        assert_eq!(
            sale.plan_query(ordinary)?.sql,
            sale.plan_query(kw! { columns: "$region, COUNT(*) AS n", group_by: "$region" })?
                .sql
        );
        let left = sale.sql_query(kw! { columns: "$region" });
        let set = left.clone().union_all(left)?;
        assert!(set.clone().rollup("$region").is_err());
        let report = set.query(kw! { columns: "$region, COUNT(*) AS n" });
        assert!(report.rollup("$region")?.plan().is_ok(), "{dialect}");
    }
    Ok(())
}

#[test]
fn rewrites_reject_forms_without_an_equivalent() {
    for dialect in ["sqlite", "mysql"] {
        let sale = sale(dialect);
        for options in [
            kw! { columns: "$product", cube: "$region" },
            kw! { columns: "GROUPING($product) AS flag", cube: "$region" },
            kw! {
                columns: "$region, ROW_NUMBER() OVER (ORDER BY SUM($amount)) AS position",
                cube: "$region"
            },
            kw! { columns: "$region, SUM($amount) AS total", cube: "$region", having: "total > 1" },
            kw! {
                columns: "$region", cube: "$region", distinct: true, order_by: "SUM($amount)"
            },
            kw! {
                columns: "COUNT(*) AS n",
                cube: "$id + 1, $id + 2, $id + 3, $id + 4, $id + 5, $id + 6, $id + 7"
            },
        ] {
            assert!(sale.plan_query(options).is_err(), "{dialect}");
        }
    }
}

#[test]
fn ordinary_grouping_has_no_rewrite() -> Test {
    let connection = sqlite()?;
    for dialect in DIALECTS {
        let plan = sale(dialect).plan_query(kw! {
            columns: "$region, SUM($amount) AS total", group_by: "$region",
            having: "COUNT(*) > 2"
        })?;
        assert!(plan
            .sql
            .ends_with("\nGROUP BY \"t0\".\"region\"\nHAVING COUNT(*) > 2"));
    }
    let query = sale("sqlite").query(kw! {
        columns: "$region, SUM($amount) AS total", group_by: "$region",
        having: "COUNT(*) > 2", order_by: "$region"
    })?;
    assert_eq!(
        fetch(&connection, &query),
        [
            vec![None, Some("3".to_owned())],
            vec![Some("North".to_owned()), Some("25".to_owned())]
        ]
    );
    Ok(())
}

#[test]
fn sql_server_preserves_native_sets_and_corrects_empty_totals() -> Test {
    let t = sale("mssql");
    let base = t.sql_query(kw! {columns:"$region, COUNT(*) AS n"});
    for (q, syntax) in [
        (base.clone().rollup("$region")?, "ROLLUP"),
        (base.clone().cube("$region")?, "CUBE"),
        (
            base.clone().grouping_sets(&["$region", ""])?,
            "GROUPING SETS",
        ),
    ] {
        let sql = q.plan()?.sql;
        assert!(sql.contains(&format!("GROUP BY {syntax}")), "{sql}");
        assert_eq!(sql.matches("UNION ALL").count(), 1, "{sql}");
        assert!(sql.contains("COUNT_BIG(*) = 0"), "{sql}");
    }
    assert!(!base
        .grouping_sets(&["$region"])?
        .plan()?
        .sql
        .contains("UNION"));
    Ok(())
}
