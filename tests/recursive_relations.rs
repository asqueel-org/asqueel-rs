//! Recursive relations: declaration, invalid paths, statement form and SQLite rows.
use asqueel::{declaration::json, prelude::*, Error};
use rusqlite::types::ValueRef;
use serde_json::Value;

#[path = "support/recursive_matrix.rs"]
mod recursive_matrix;
use recursive_matrix::{cases, fixture, model, table, Test, DIALECTS};

#[test]
fn sqlite_rows() -> Test {
    let db = rusqlite::Connection::open_in_memory()?;
    db.execute_batch(&fixture("sqlite").join(";"))?;
    for raw in [false, true] {
        for case in cases() {
            let t = table("sqlite", case.table)?;
            let t = if raw { t.into_raw_sql() } else { t };
            let query = (case.build)(&t).map_err(|e| format!("{}: {e}", case.name))?;
            let width = case.expected.first().map_or(1, Vec::len);
            let rows: Vec<Vec<Value>> = query
                .query_sqlite(&db, |row| {
                    (0..width)
                        .map(|i| {
                            Ok(match row.get_ref(i)? {
                                ValueRef::Null => Value::Null,
                                ValueRef::Integer(n) => n.into(),
                                ValueRef::Real(n) => n.into(),
                                ValueRef::Text(s) => String::from_utf8_lossy(s).into(),
                                ValueRef::Blob(_) => panic!("no blob in {}", case.name),
                            })
                        })
                        .collect()
                })
                .map_err(|e| format!("{}: {e}\n{}", case.name, query.sql))?;
            assert_eq!(
                rows, case.expected,
                "{} raw={raw}\n{}",
                case.name, query.sql
            );
        }
    }
    Ok(())
}

#[test]
fn statement_form() -> Test {
    for dialect in DIALECTS {
        for raw in [false, true] {
            for case in cases() {
                let t = table(dialect, case.table)?;
                let t = if raw { t.into_raw_sql() } else { t };
                let sql = (case.build)(&t)
                    .map_err(|e| format!("{dialect} {}: {e}", case.name))?
                    .sql;
                let label = format!("{dialect} {}\n{sql}", case.name);
                assert!(!sql.contains('\0'), "{label}");
                if dialect == "mssql" {
                    assert!(sql.starts_with("WITH \"__asq_walk."), "{label}");
                    assert!(sql.ends_with("\nOPTION (MAXRECURSION 0)"), "{label}");
                    assert_eq!(sql.matches("WITH ").count(), 1, "{label}");
                    assert_eq!(sql.matches("OPTION").count(), 1, "{label}");
                    assert!(!sql.contains("RECURSIVE \""), "{label}");
                } else if dialect == "mysql" {
                    assert!(sql.starts_with("WITH RECURSIVE "), "{label}");
                    assert!(sql.contains(" UNION DISTINCT "), "{label}");
                    assert!(!sql.contains("OPTION"), "{label}");
                } else {
                    assert!(sql.contains("IN (WITH RECURSIVE \"__asq_walk\""), "{label}");
                    assert!(!sql.contains("OPTION"), "{label}");
                }
            }
        }
    }
    Ok(())
}

/// A repeated use of one relation needs one CTE for all the owners.
#[test]
fn sql_server_declares_each_relation_once() -> Test {
    let t = table("mssql", "app.employee")?.into_raw_sql();
    let sql = t
        .query(kw! {columns:"@descendants.count() AS n,@descendants.sum($salary) AS s,@ancestors.count() AS a"})?
        .sql;
    assert_eq!(sql.matches(" UNION ALL ").count(), 2, "{sql}");
    let plain = t.query(kw! {columns:"$id,@subordinates.count() AS n"})?.sql;
    assert!(
        !plain.contains("WITH") && !plain.contains("OPTION"),
        "{plain}"
    );
    Ok(())
}

#[test]
fn dependencies_name_the_traversed_tables() -> Test {
    for dialect in DIALECTS {
        let plan = table(dialect, "app.product")?
            .into_raw_sql()
            .plan_query(kw! {columns:"@components.count() AS n"})?;
        let fields = &plan.dependencies.clauses[0].references[0].fields;
        for (table, name) in [
            ("app.product", "id"),
            ("app.bom_row", "parent_id"),
            ("app.bom_row", "component_id"),
        ] {
            assert!(
                fields.iter().any(|f| f.table == table && f.name == name),
                "{dialect}: {fields:?}"
            );
        }
    }
    Ok(())
}

/// The collection has no implicit projection and no single next hop.
#[test]
fn no_implicit_navigation() -> Test {
    let t = table("sqlite", "app.employee")?.into_raw_sql();
    for columns in [
        "@descendants.name",
        "$id,@descendants.@manager_id.name AS boss",
    ] {
        assert!(t.query(kw! {columns:columns}).is_err(), "{columns}");
    }
    Ok(())
}

/// The macro, the builder and the TYTX transport give the same source.
#[test]
fn portable_declaration() -> Test {
    let source = asqueel::asqueel!(db {name:"staff",implementation:"sqlite"} [package {name:"app"} [
        table {name:"employee",pkey:"id"} [
            column {name:"id",dtype:"I"},
            column {name:"manager_id",dtype:"I"} [
                relation {related_column:"app.employee.id",relation_name:"subordinates"}
            ],
            recursiveRelation {name:"descendants",relation:"@subordinates"}
        ]
    ]])?;
    asqueel::declaration::validate_references(&source)?;
    let mut m = ModelBuilder::new();
    let mut db = m.db("staff", kw! {implementation:"sqlite"})?;
    let mut p = db.package("app", kw! {})?;
    let mut t = p.table("employee", kw! {pkey:"id"})?;
    t.column("id", kw! {dtype:"I"})?;
    t.column("manager_id", kw! {dtype:"I"})?
        .relation("app.employee.id", kw! {relation_name:"subordinates"})?;
    t.recursive_relation("descendants", kw! {relation:"@subordinates"})?;
    let built = m.finish()?;
    let read = |source: &genro_bag::Bag| -> Test<String> {
        use genro_bag::genro_tytx::{Encoded, Transport};
        let wire = source.to_tytx(&asqueel::declaration::registry(), Transport::Json)?;
        let Encoded::Str(wire) = wire else {
            return Err("expected JSON text".into());
        };
        let plan = asqueel::raw::RawCompiler::new(&wire)?
            .compile(json!({"table":"app.employee","columns":"@descendants.count() AS n"}))?;
        Ok(plan["sql"].as_str().ok_or("missing SQL")?.to_owned())
    };
    assert_eq!(read(&source)?, read(&built)?);
    Ok(())
}

fn declared(name: &str, options: asqueel::Kwargs<Value>) -> Result<(), String> {
    let mut m = ModelBuilder::new();
    let mut db = m.db("invalid", kw! {implementation:"sqlite"})?;
    let mut p = db.package("app", kw! {})?;
    let mut product = p.table("product", kw! {pkey:"id"})?;
    product.column("id", kw! {dtype:"I"})?;
    product.virtual_relation("recent", kw! {relation:"@rows",limit:2})?;
    product.recursive_relation(name, options)?;
    let mut row = p.table("bom_row", kw! {pkey:"id"})?;
    row.column("id", kw! {dtype:"I"})?;
    row.column("parent_id", kw! {dtype:"I"})?
        .relation("app.product.id", kw! {relation_name:"rows"})?;
    row.column("component_id", kw! {dtype:"I"})?
        .relation("app.product.id", kw! {relation_name:"used_in"})?;
    row.column("other_id", kw! {dtype:"I"})?.relation(
        "app.product.id",
        kw! {relation_name:"conditional",cnd:"$other_id=@other_id.id"},
    )?;
    row.column("log_id", kw! {dtype:"I"})?
        .relation("app.log.id", kw! {relation_name:"entries"})?;
    let mut log = p.table("log", kw! {})?;
    log.column("id", kw! {dtype:"I"})?;
    log.column("product_id", kw! {dtype:"I"})?
        .relation("app.product.id", kw! {relation_name:"logs"})?;
    m.finish().map(|_| ())
}

#[test]
fn invalid_paths() {
    declared("parts", kw! {relation:"@rows",through:"@component_id"}).unwrap();
    for (options, message) in [
        (kw! {}, "Missing recursiveRelation.relation"),
        (kw! {relation:"rows"}, "relation requires a relation path"),
        (kw! {relation:""}, "relation requires a relation path"),
        (
            kw! {relation:"@rows",through:" "},
            "through requires a relation path",
        ),
        (
            kw! {relation:"@rows",limit:2},
            "Unknown recursiveRelation.limit",
        ),
        (
            kw! {relation:"@rows",condition:"$id>1"},
            "Unknown recursiveRelation.condition",
        ),
        (
            kw! {relation:"@rows"},
            "must return to app.product, not to app.bom_row",
        ),
        (
            kw! {relation:"@rows",through:"@log_id"},
            "must return to app.product, not to app.log",
        ),
        (
            kw! {relation:"@missing"},
            "unknown relation app.product.@missing",
        ),
        (
            kw! {relation:"@rows",through:"@missing"},
            "unknown relation app.bom_row.@missing",
        ),
        (
            kw! {relation:"@rows",through:"@component_id.id"},
            "expected a relation path",
        ),
        (
            kw! {relation:"@rows.@component_id"},
            "@rows must reach one record",
        ),
        (
            kw! {relation:"@rows",through:"@component_id.@rows"},
            "@rows must reach one record",
        ),
        (
            kw! {relation:"@recent",through:"@component_id"},
            "@recent is a virtual relation",
        ),
        (
            kw! {relation:"@conditional",through:"@component_id"},
            "@conditional with cnd=",
        ),
        (
            kw! {relation:"@logs",through:"@product_id"},
            "app.log requires a primary key",
        ),
    ] {
        let error = declared("parts", options).expect_err(message);
        assert!(error.contains(message), "{message}\n{error}");
    }
    for name in ["rows", "recent"] {
        let error = declared(name, kw! {relation:"@rows",through:"@component_id"}).unwrap_err();
        assert!(error.contains("Duplicate relation"), "{name}: {error}");
    }
}

/// A source that skips the reference validation gives the same error on use.
#[test]
fn invalid_path_on_use() -> Test {
    let source = asqueel::asqueel!(db {implementation:"mssql"} [package {name:"app"} [
        table {name:"item",pkey:"id"} [
            column {name:"id",dtype:"I"},
            recursiveRelation {name:"parts",relation:"@missing"}
        ]
    ]])?;
    let t = Table::from_source(&source, "app.item")?;
    assert!(t.query(kw! {columns:"$id"}).is_ok());
    assert_eq!(
        t.query(kw! {columns:"@parts.count()"}).unwrap_err(),
        Error::Relation("app.item.@parts: unknown relation app.item.@missing".into())
    );
    assert!(model("mssql").is_ok());
    Ok(())
}
