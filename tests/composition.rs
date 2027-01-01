//! Composed reads: the cases of Python tests/test_composed_reads_backends.py.
//!
//! On SQLite each case compares Asqueel with hand-written SQL. The reference SQL
//! uses the portable form SELECT * FROM (...) UNION SELECT * FROM (...).
//! Rows without ORDER BY are compared as multisets. The PostgreSQL cases check
//! the SQL forms of the PostgreSQL compiler without a connection.
//! tests/composed_reads_parity.py compares both backends with Python.
use asqueel::prelude::*;
use asqueel::{CompiledQuery, SqlQuery};
use rusqlite::{types::Value as SqlValue, Connection};

#[path = "support/composed.rs"]
mod composed;

const LINE_CUSTOMER: &str =
    "SELECT i.who AS c FROM line l LEFT JOIN invoice i ON i.id = l.invoice_id";

struct Fixture {
    connection: Connection,
    invoice: Table,
    line: Table,
    customer: Table,
}

fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let source = composed::model("sqlite", None)?;
    let connection = Connection::open_in_memory()?;
    connection.execute_batch(
        "CREATE TABLE region(id integer, name text);
         CREATE TABLE customer(id integer, region_id integer, name text);
         CREATE TABLE supplier(id integer, name text);
         CREATE TABLE invoice(id integer, who integer, vendor integer, total integer);
         CREATE TABLE line(id integer, invoice_id integer, qty integer);
         INSERT INTO region VALUES (1,'West'),(2,'East');
         INSERT INTO customer VALUES (1,1,'Ada'),(2,2,'Bea'),(3,1,'Cal'),(4,NULL,'Dan');
         INSERT INTO supplier VALUES (1,'Vendor'),(2,'Firm');
         INSERT INTO invoice VALUES (10,1,1,100),(11,1,2,50),(12,2,1,70),(13,NULL,2,30),(14,3,NULL,20);
         INSERT INTO line VALUES (100,10,5),(101,10,1),(102,12,7),(103,13,2),(104,NULL,9),(105,14,4);",
    )?;
    let environment = QueryEnvironment::default();
    Ok(Fixture {
        invoice: environment.table(&source, "app.invoice")?,
        line: environment.table(&source, "app.line")?,
        customer: environment.table(&source, "app.customer")?,
        connection,
    })
}

type Rows = Vec<Vec<SqlValue>>;

fn fetched(connection: &Connection, query: &CompiledQuery) -> Rows {
    query
        .fetch(connection)
        .unwrap()
        .into_iter()
        .map(|row| row.into_values().collect())
        .collect()
}

fn expected(connection: &Connection, sql: &str) -> Rows {
    let mut statement = connection.prepare(sql).unwrap();
    let width = statement.column_count();
    statement
        .query_map([], |row| (0..width).map(|i| row.get(i)).collect())
        .unwrap()
        .collect::<Result<_, _>>()
        .unwrap()
}

fn sorted(mut rows: Rows) -> Vec<String> {
    let mut text: Vec<_> = rows.drain(..).map(|row| format!("{row:?}")).collect();
    text.sort();
    text
}

fn count(connection: &Connection, query: &SqlQuery<'_>) -> usize {
    let rows = fetched(connection, &query.count().unwrap());
    match rows[0][0] {
        SqlValue::Integer(n) => n as usize,
        ref other => panic!("count {other:?}"),
    }
}

impl Fixture {
    fn billed(&self) -> SqlQuery<'_> {
        self.invoice.sql_query(kw! { columns: "$who AS c" })
    }

    fn buyers(&self) -> SqlQuery<'_> {
        self.line.sql_query(kw! { columns: "@invoice_id.who AS b" })
    }
}

#[test]
fn set_operators_keep_multiplicity_and_nulls() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture()?;
    for operator in ["UNION", "UNION ALL", "INTERSECT", "EXCEPT"] {
        let query = match operator {
            "UNION" => (f.billed() + f.buyers())?,
            "UNION ALL" => (f.billed() | f.buyers())?,
            "INTERSECT" => (f.billed() & f.buyers())?,
            _ => (f.billed() - f.buyers())?,
        };
        let reference = expected(
            &f.connection,
            &format!(
                "SELECT * FROM (SELECT who AS c FROM invoice) AS a {operator} \
                 SELECT * FROM ({LINE_CUSTOMER}) AS b"
            ),
        );
        let rows = fetched(&f.connection, &query.compiled()?);
        assert_eq!(sorted(rows), sorted(reference.clone()), "{operator}");
        assert_eq!(count(&f.connection, &query), reference.len(), "{operator}");
    }
    Ok(())
}

/// Python test_named_methods_compile_as_their_operators.
#[test]
fn named_methods_compile_as_their_operators() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture()?;
    for method in ["union", "union_all", "intersect", "except"] {
        let (named, short) = match method {
            "union" => (f.billed().union(f.buyers())?, (f.billed() + f.buyers())?),
            "union_all" => (
                f.billed().union_all(f.buyers())?,
                (f.billed() | f.buyers())?,
            ),
            "intersect" => (
                f.billed().intersect(f.buyers())?,
                (f.billed() & f.buyers())?,
            ),
            _ => (f.billed().except(f.buyers())?, (f.billed() - f.buyers())?),
        };
        let (named, short) = (named.compiled()?, short.compiled()?);
        assert_eq!(named.sql, short.sql, "{method}");
        assert_eq!(
            sorted(fetched(&f.connection, &named)),
            sorted(fetched(&f.connection, &short)),
            "{method}"
        );
    }
    Ok(())
}

/// Python `_combine` raises ValueError for queries of two sessions.
#[test]
fn set_operations_refuse_queries_of_two_sessions() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture()?;
    let other =
        QueryEnvironment::default().table(&composed::model("sqlite", None)?, "app.invoice")?;
    let foreign = other.sql_query(kw! { columns: "$who AS c" });
    let error = f.billed().union(foreign).err().expect("two sessions");
    assert_eq!(
        error.to_string(),
        "Set operations require queries on the same session"
    );
    Ok(())
}

#[test]
fn nested_set_operations_follow_the_operator_grouping() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture()?;
    let small = f.invoice.sql_query(kw! {
        columns: "$who AS c", r#where: "$total<:t", sqlparams: kw! { t: 60 },
    });
    let query = (((f.billed() | f.buyers())? + small)? & f.billed())?;
    let reference = expected(
        &f.connection,
        &format!(
            "SELECT * FROM (\
               SELECT * FROM (SELECT * FROM (SELECT who AS c FROM invoice) AS a \
                UNION ALL SELECT * FROM ({LINE_CUSTOMER}) AS b) AS ab \
               UNION SELECT * FROM (SELECT who AS c FROM invoice WHERE total < 60) AS s) AS abs \
             INTERSECT SELECT * FROM (SELECT who AS c FROM invoice) AS a2"
        ),
    );
    assert_eq!(
        sorted(fetched(&f.connection, &query.compiled()?)),
        sorted(reference)
    );
    Ok(())
}

#[test]
fn query_on_a_grouped_query_filters_orders_and_limits() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture()?;
    let totals = f
        .invoice
        .sql_query(kw! { columns: "$who, SUM($total) AS total", group_by: "$who" });
    let page = totals.query(kw! {
        columns: "@who.name AS name, $total", r#where: "$total >= :minimum",
        sqlparams: kw! { minimum: 50 }, order_by: "$total DESC, $who", limit: 2,
    });
    let reference = expected(
        &f.connection,
        "SELECT c.name, g.total FROM (SELECT who, SUM(total) AS total FROM invoice GROUP BY who) AS g \
         LEFT JOIN customer c ON c.id = g.who WHERE g.total >= 50 ORDER BY g.total DESC, g.who LIMIT 2",
    );
    assert_eq!(fetched(&f.connection, &page.compiled()?), reference);
    Ok(())
}

#[test]
fn relation_after_a_set_operation_and_one_more_step() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture()?;
    let query = (f.billed() + f.buyers())?.query(kw! {
        columns: "$c, @c.name AS name, @c.@region_id.name AS region", order_by: "$c",
    });
    let reference = expected(
        &f.connection,
        &format!(
            "SELECT u.c, c.name, r.name FROM (SELECT * FROM (SELECT who AS c FROM invoice) AS a \
             UNION SELECT * FROM ({LINE_CUSTOMER}) AS b) AS u \
             LEFT JOIN customer c ON c.id = u.c LEFT JOIN region r ON r.id = c.region_id \
             ORDER BY u.c"
        ),
    );
    assert_eq!(fetched(&f.connection, &query.compiled()?), reference);
    Ok(())
}

#[test]
fn ambiguous_position_stays_readable_and_refuses_navigation(
) -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture()?;
    let vendors = || f.invoice.sql_query(kw! { columns: "$vendor AS v" });
    let mixed = (f.billed() | vendors())?;
    let reference = expected(
        &f.connection,
        "SELECT * FROM (SELECT who AS c FROM invoice) AS a UNION ALL \
         SELECT * FROM (SELECT vendor AS v FROM invoice) AS b",
    );
    let rows = fetched(
        &f.connection,
        &mixed.query(kw! { columns: "$c" }).compiled()?,
    );
    assert_eq!(sorted(rows), sorted(reference));
    let refused = |query: SqlQuery<'_>| {
        let error = query
            .query(kw! { columns: "@c.name AS name" })
            .compiled()
            .unwrap_err();
        assert!(
            error
                .to_string()
                .starts_with("No unambiguous projected relation"),
            "{error}"
        );
    };
    refused(mixed);
    refused(((f.billed() + f.buyers())? + vendors())?);
    Ok(())
}

#[test]
fn each_branch_keeps_its_order_limit_and_parameters() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture()?;
    let top = f.invoice.sql_query(kw! {
        columns: "$who AS c", r#where: "$total>:t", sqlparams: kw! { t: 40 },
        order_by: "$total DESC", limit: 2,
    });
    let heavy = f.line.sql_query(kw! {
        columns: "@invoice_id.who AS b", r#where: "$qty>:t", sqlparams: kw! { t: 3 },
        order_by: "$qty DESC", limit: 1,
    });
    let query = (top | heavy)?.query(kw! { columns: "$c", r#where: "$c IS NOT NULL" });
    let reference = expected(
        &f.connection,
        "SELECT * FROM (SELECT * FROM (SELECT who AS c FROM invoice WHERE total > 40 \
         ORDER BY total DESC LIMIT 2) AS a UNION ALL SELECT * FROM (SELECT i.who AS b FROM line l \
         LEFT JOIN invoice i ON i.id = l.invoice_id WHERE l.qty > 3 ORDER BY l.qty DESC LIMIT 1) AS b) AS u \
         WHERE c IS NOT NULL",
    );
    assert_eq!(
        sorted(fetched(&f.connection, &query.compiled()?)),
        sorted(reference.clone())
    );
    assert_eq!(count(&f.connection, &query), reference.len());
    Ok(())
}

#[test]
fn written_names_keep_their_case_on_every_backend() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture()?;
    let named = f.invoice.sql_query(kw! {
        columns: "$who AS Contact", r#where: "$id=:i", sqlparams: kw! { i: 10 },
    });
    let row = named.compiled()?.fetch(&f.connection)?.remove(0);
    assert_eq!(row.get("Contact"), Some(&SqlValue::Integer(1)));
    let rows = fetched(
        &f.connection,
        &named.query(kw! { columns: "$Contact" }).compiled()?,
    );
    assert_eq!(rows, vec![vec![SqlValue::Integer(1)]]);
    let quoted = f
        .invoice
        .sql_query(kw! { columns: "$who AS \"Contact\"", r#where: "$id=10" });
    let rows = fetched(
        &f.connection,
        &quoted.query(kw! { columns: "$Contact" }).compiled()?,
    );
    assert_eq!(rows, vec![vec![SqlValue::Integer(1)]]);
    Ok(())
}

#[test]
fn parts_lose_their_order_unless_a_limit_needs_it() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture()?;
    let ordered = f
        .invoice
        .sql_query(kw! { columns: "$who AS c", order_by: "$total DESC" });
    let top = f
        .invoice
        .sql_query(kw! { columns: "$who AS c", order_by: "$total DESC", limit: 2 });
    let composed = (ordered.clone() | top)?.query(kw! { columns: "$c", order_by: "$c" });
    let compiled = composed.compiled()?;
    // The limited part and the outer query.
    assert_eq!(compiled.sql.matches("ORDER BY").count(), 2);
    // The query alone keeps its order.
    assert!(ordered.compiled()?.sql.contains("ORDER BY"));
    let reference = expected(
        &f.connection,
        "SELECT c FROM (SELECT * FROM (SELECT who AS c FROM invoice) AS a UNION ALL \
         SELECT * FROM (SELECT who AS c FROM invoice ORDER BY total DESC LIMIT 2) AS b) AS u ORDER BY c",
    );
    assert_eq!(fetched(&f.connection, &compiled), reference);
    Ok(())
}

#[test]
fn shared_aggregates_match_scalar_subqueries() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture()?;
    let query = f.customer.sql_query(kw! {
        columns: "$id, $n_invoices AS n, $invoiced AS total", r#where: "$n_invoices >= :k",
        sqlparams: kw! { k: 1 }, order_by: "$invoiced DESC, $id",
    });
    let reference = expected(
        &f.connection,
        "SELECT c.id, (SELECT count(*) FROM invoice i WHERE i.who = c.id), \
         (SELECT sum(total) FROM invoice i WHERE i.who = c.id) FROM customer c \
         WHERE (SELECT count(*) FROM invoice i WHERE i.who = c.id) >= 1 \
         ORDER BY (SELECT sum(total) FROM invoice i WHERE i.who = c.id) DESC, c.id",
    );
    let compiled = query.compiled()?;
    assert_eq!(fetched(&f.connection, &compiled), reference);
    assert!(!compiled.sql.contains("LEFT JOIN LATERAL"));
    Ok(())
}

#[test]
fn postgres_compiler_forms() -> Result<(), Box<dyn std::error::Error>> {
    let source = composed::model("postgres", Some("app"))?;
    let environment = QueryEnvironment::default();
    let invoice = environment.table(&source, "app.invoice")?;
    let customer = environment.table(&source, "app.customer")?;
    let billed = invoice.sql_query(kw! { columns: "$who AS c" });
    let union = (billed.clone() + billed.clone())?.plan()?.sql;
    assert!(
        union.starts_with("(SELECT") && union.contains(") UNION (SELECT"),
        "{union}"
    );
    // A written name with capitals is quoted, so PostgreSQL keeps its case.
    let named = invoice.sql_query(kw! { columns: "$who AS Contact" });
    assert!(named.plan()?.sql.contains("AS \"Contact\""));
    assert!(named.query(kw! { columns: "$Contact" }).plan().is_ok());
    let error = named.query(kw! { columns: "$contact" }).plan().unwrap_err();
    assert_eq!(
        error.to_string(),
        "Column contact is not exposed by the inner query"
    );
    let long = format!("$who AS \"{}\"", "x".repeat(64));
    let error = invoice
        .sql_query(kw! { columns: long.as_str() })
        .query(kw! { columns: "$id" })
        .plan()
        .unwrap_err();
    assert_eq!(
        error.to_string(),
        "Composed query requires column names of at most 63 bytes"
    );
    let shared = customer
        .sql_query(kw! { columns: "$id, $n_invoices AS n, $invoiced AS total", order_by: "$id" })
        .plan()?
        .sql;
    assert!(shared.contains(
        "LEFT JOIN LATERAL (SELECT count(*) AS \"m0\", sum(\"t0_t0\".\"total\") AS \"m1\" \
         FROM \"app\".\"invoice\" AS \"t0_t0\" WHERE (\"t0_t0\".\"who\"=\"t0\".\"id\")) \
         AS \"_asq_measure2\" ON true"
    ));
    // An aggregate used once keeps its scalar subquery.
    let single = customer
        .sql_query(kw! { columns: "$id, $n_invoices AS n", order_by: "$id" })
        .plan()?
        .sql;
    assert!(
        !single.contains("LATERAL") && single.contains("( SELECT count(*)"),
        "{single}"
    );
    Ok(())
}

#[test]
fn inverse_aggregates_use_the_same_measure_planner_as_formulas(
) -> Result<(), Box<dyn std::error::Error>> {
    let source = composed::model("postgres", Some("app"))?;
    let customer = Table::from_source(&source, "app.customer")?;
    let plan = |columns: &str| customer.plan_query(kw! {columns: columns});
    let single = plan("$id,@app_invoice_who.aggregate(count() AS n)")?;
    assert!(!single.sql.contains("LATERAL"));
    assert!(single.sql.contains("SELECT COUNT(*)"));

    // A formula and an inverse projection share the same child correlation.
    let mixed = plan("$n_invoices,@app_invoice_who.aggregate(sum($total) AS amount)")?;
    assert_eq!(mixed.sql.matches("LEFT JOIN LATERAL").count(), 1);
    assert_eq!(mixed.sql.matches("FROM \"app\".\"invoice\"").count(), 1);

    // Repeated uses count towards sharing but only one measure is projected.
    let duplicate = plan("@app_invoice_who.aggregate(sum($total) AS a,sum($total) AS b)")?;
    assert_eq!(duplicate.sql.matches("LEFT JOIN LATERAL").count(), 1);
    assert_eq!(duplicate.sql.matches("SUM(").count(), 1);

    let opaque = plan("@app_invoice_who.aggregate(count() AS n,max($total) AS highest)")?;
    assert!(!opaque.sql.contains("LATERAL"));
    let columns = "$id,@app_invoice_who.aggregate(count() AS n,sum($total) AS amount)";
    let grouped = customer.plan_query(kw! {columns: columns, group_by: "$id"})?;
    assert!(!grouped.sql.contains("LATERAL"));

    let sqlite = fixture()?;
    let query = sqlite
        .customer
        .query(kw! {columns: columns, order_by: "$id"})?;
    assert!(!query.sql.contains("LATERAL"));
    assert_eq!(fetched(&sqlite.connection, &query), expected(&sqlite.connection,
        "SELECT c.id, COUNT(i.id), SUM(i.total) FROM customer c LEFT JOIN invoice i ON i.who=c.id GROUP BY c.id ORDER BY c.id"));
    Ok(())
}

#[test]
fn raw_translation_preserves_independent_correlations() -> Result<(), Box<dyn std::error::Error>> {
    let source = composed::model("postgres", Some("app"))?;
    let env = QueryEnvironment::default();
    let normal = env.table(&source, "app.customer")?;
    let raw = env.table(&source, "app.customer")?.into_raw_sql();
    let columns = "$id,@app_invoice_who.aggregate(count() AS n,sum($total) AS amount)";
    let query = raw.sql_query(
        kw! {columns:columns, where:"$id > :bound", sqlparams:serde_json::json!({"bound":3})},
    );
    let plan = query.plan()?;
    assert!(!plan.sql.contains("LATERAL"));
    assert_eq!(plan.sql.matches("FROM \"app\".\"invoice\"").count(), 2);
    assert_eq!(plan.params["bound"], 3);
    assert!(plan.sql.contains(":bound"));
    assert!(raw
        .plan_query(kw! {columns:columns.replace("aggregate","aggr")})
        .is_err());
    assert!(raw
        .plan_query(kw! {columns:"@app_invoice_who.order_by('$id').aggregate(count())"})
        .is_err());
    let derived = query.query(kw! {columns:"$id,$n,$amount"}).plan()?;
    assert!(!derived.sql.contains("LATERAL"));
    let standard = normal.sql_query(kw! {columns:columns});
    assert!(standard.plan()?.sql.contains("LEFT JOIN LATERAL"));
    assert!(query.clone().union_all(standard).is_err());
    let union = query.clone().union_all(query)?.plan()?;
    assert!(!union.sql.contains("LATERAL"));
    assert_eq!(union.sql.matches("FROM \"app\".\"invoice\"").count(), 4);
    Ok(())
}

#[test]
fn shared_cte_scopes_and_names() -> Result<(), Box<dyn std::error::Error>> {
    let f = fixture()?;
    let q = f.invoice.sql_query(
        kw! {columns:"$id,$who",where:"$total > :min",sqlparams:serde_json::json!({"min":40})},
    );
    let named = q.cte("sales", Some(true))?;
    let both = named
        .clone()
        .union_all(named.clone())?
        .cte("twice", Some(false))?;
    let compiled = both
        .query(kw! {columns:"$id,@who.name", order_by:"$id"})
        .compiled()?;
    assert_eq!(compiled.sql.matches(" AS MATERIALIZED").count(), 1);
    assert_eq!(compiled.params.len(), 1);
    assert_eq!(fetched(&f.connection,&compiled),expected(&f.connection,"SELECT i.id,c.name FROM invoice i JOIN customer c ON i.who=c.id CROSS JOIN (SELECT 1 UNION ALL SELECT 1) WHERE i.total>40 ORDER BY i.id"));
    assert!(named.union_all(q.cte("SALES", None)?)?.plan().is_err());
    assert!(q.cte("invoice", None)?.plan().is_err());
    for name in ["", "12", "a b", "a-b", "a)"] {
        assert!(q.cte(name, None).is_err())
    }
    Ok(())
}

#[test]
fn public_parameters_span_all_branches() -> Result<(), Box<dyn std::error::Error>> {
    use serde_json::json;
    let f = fixture()?;
    let t = f.invoice.into_raw_sql();
    let left =
        t.sql_query(kw! {columns:"$id",where:"$total>=:Minimum",sqlparams:json!({"Minimum":100})});
    let right = t.sql_query(kw! {columns:"$id",where:"$total<=:Minimum OR $total=:Minimum"});
    let q = left
        .union_all(right)?
        .query(kw! {columns:"$id",order_by:"$id"});
    for statement in [q.compiled()?, q.count()?] {
        assert_eq!(
            statement.parameter_targets["Minimum"],
            ["read1_Minimum", "read2_Minimum"]
        );
        assert_eq!(statement.missing_parameters, ["Minimum"]);
        assert!(statement.rebind(&Default::default()).is_err());
        let bound = statement.rebind(&[("Minimum".into(), json!(70))].into())?;
        let rows = fetched(&f.connection, &bound);
        if statement.sql.contains(" AS gnr_row_count") {
            assert_eq!(rows, [vec![SqlValue::Integer(6)]]);
        } else {
            assert_eq!(rows.len(), 6);
        }
        assert_eq!(statement.params["read1_Minimum"], json!(100));
        assert!(statement
            .rebind(&[("read1_Minimum".into(), json!(99))].into())
            .is_err());
    }
    let part = t.sql_query(
        kw! {columns:"$id",where:"$id IN :ids AND $id <> :ids_0",sqlparams:json!({"ids_0":13})},
    );
    let union = part.clone().union_all(part)?.compiled()?;
    for (ids, n) in [
        (json!([11, 12, 13, null]), 4),
        (json!([]), 0),
        (json!([10]), 2),
    ] {
        let bound = union.rebind(&[("ids".into(), ids)].into())?;
        assert_eq!(fetched(&f.connection, &bound).len(), n);
    }
    assert_eq!(union.missing_parameters, ["ids"]);
    Ok(())
}

#[test]
fn raw_cte_can_share_a_qualified_table_name() -> Result<(), Box<dyn std::error::Error>> {
    let conn = Connection::open_in_memory()?;
    conn.execute_batch("CREATE TABLE Straße(id integer); INSERT INTO Straße VALUES(7)")?;
    for qualified in [false, true] {
        let mut model = ModelBuilder::new();
        let mut db = model.db("streets", kw! {implementation:"sqlite"})?;
        let mut pkg = if qualified {
            db.package("app", kw! {sqlprefix:false,sqlschema:"main"})?
        } else {
            db.package("app", kw! {sqlprefix:false})?
        };
        let mut table = pkg.table("street", kw! {pkey:"id",sqlname:"Straße"})?;
        table.column("id", kw! {dtype:"I"})?;
        let t = Table::from_source(&model.finish()?, "app.street")?.into_raw_sql();
        let q = t.sql_query(kw! {columns:"$id"});
        for name in ["STRASSE", "other"] {
            let cte = q.cte(name, None)?;
            let plan = cte.compiled()?;
            assert!(plan.sql.contains(r#""main"."Straße""#));
            assert_eq!(fetched(&conn, &plan), vec![vec![SqlValue::Integer(7)]]);
        }
    }
    let f = fixture()?;
    let t = f.invoice.into_raw_sql();
    let q = t.sql_query(kw! {columns:"$id",order_by:"$id"});
    assert_eq!(
        fetched(&f.connection, &q.cte("invoice", None)?.compiled()?),
        fetched(&f.connection, &q.compiled()?)
    );
    Ok(())
}
