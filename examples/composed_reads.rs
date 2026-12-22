//! cargo run --example composed_reads -- sqlite DATABASE
//! cargo run --example composed_reads -- postgres DSN SCHEMA
//!
//! Print, as JSON, the SQL, parameters and rows of the composed reads of
//! Python tests/test_composed_reads_backends.py. tests/composed_reads_parity.py
//! compares this output with Python Asqueel.
use asqueel::prelude::*;
use asqueel::{CompiledQuery, Error, SqlQuery};

#[path = "../tests/support/composed.rs"]
mod composed;
use composed::model;
use rusqlite::types::Value as SqlValue;
use serde_json::{json, Map, Value};

enum Connection {
    Sqlite(rusqlite::Connection),
    Postgres(postgres::Client),
}

impl Connection {
    fn rows(&mut self, query: &CompiledQuery) -> Result<Vec<Value>, Box<dyn std::error::Error>> {
        Ok(match self {
            Connection::Sqlite(connection) => query
                .fetch(&*connection)?
                .into_iter()
                .map(|row| {
                    row.into_iter()
                        .map(|(name, value)| {
                            let value = match value {
                                SqlValue::Null => Value::Null,
                                SqlValue::Integer(n) => n.into(),
                                SqlValue::Real(n) => n.into(),
                                SqlValue::Text(s) => s.into(),
                                SqlValue::Blob(bytes) => bytes.into(),
                            };
                            json!([name, value])
                        })
                        .collect()
                })
                .collect(),
            Connection::Postgres(client) => query
                .fetch(client)?
                .into_iter()
                .map(|row| {
                    (0..row.len())
                        .map(|i| {
                            let value = if let Ok(n) = row.try_get::<_, Option<i64>>(i) {
                                json!(n)
                            } else if let Ok(n) = row.try_get::<_, Option<i32>>(i) {
                                json!(n)
                            } else {
                                json!(row.get::<_, Option<String>>(i))
                            };
                            json!([row.columns()[i].name(), value])
                        })
                        .collect()
                })
                .collect(),
        })
    }

    /// SQL, parameters and rows of a query, or the compilation error.
    /// Each row is a list of [column name, value] pairs.
    fn read(
        &mut self,
        query: &SqlQuery<'_>,
        count: bool,
    ) -> Result<Value, Box<dyn std::error::Error>> {
        let compiled = match query.compiled() {
            Ok(compiled) => compiled,
            Err(error) => return Ok(json!({"error": error.to_string()})),
        };
        let mut result = Map::new();
        result.insert("sql".into(), json!(compiled.sql));
        result.insert("params".into(), json!(compiled.params));
        result.insert("rows".into(), Value::Array(self.rows(&compiled)?));
        if count {
            let counted = self.rows(&query.count()?)?;
            result.insert("count".into(), counted[0][0][1].clone());
        }
        Ok(Value::Object(result))
    }
}

fn error(result: Result<CompiledQuery, Error>) -> Value {
    match result {
        Ok(compiled) => json!({"sql": compiled.sql}),
        Err(error) => json!({"error": error.to_string()}),
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let (source, mut connection) = match args.as_slice() {
        [dialect, path] if dialect == "sqlite" => (
            model("sqlite", None)?,
            Connection::Sqlite(rusqlite::Connection::open(path)?),
        ),
        [dialect, dsn, schema] if dialect == "postgres" => (
            model("postgres", Some(schema))?,
            Connection::Postgres(postgres::Client::connect(dsn, postgres::NoTls)?),
        ),
        _ => return Err("expected: sqlite DATABASE | postgres DSN SCHEMA".into()),
    };
    let environment = QueryEnvironment::default();
    let invoice = environment.table(&source, "app.invoice")?;
    let invoice = if std::env::var("ASQUEEL_RAW_SQL").as_deref() == Ok("1") {
        invoice.into_raw_sql()
    } else {
        invoice
    };
    let line = environment.table(&source, "app.line")?;
    let line = if std::env::var("ASQUEEL_RAW_SQL").as_deref() == Ok("1") {
        line.into_raw_sql()
    } else {
        line
    };
    let customer = environment.table(&source, "app.customer")?;
    let customer = if std::env::var("ASQUEEL_RAW_SQL").as_deref() == Ok("1") {
        customer.into_raw_sql()
    } else {
        customer
    };
    let billed = || invoice.sql_query(kw! { columns: "$who AS c" });
    let buyers = || line.sql_query(kw! { columns: "@invoice_id.who AS b" });
    let vendors = || invoice.sql_query(kw! { columns: "$vendor AS v" });

    let mut output = Map::new();
    for name in ["UNION", "UNION ALL", "INTERSECT", "EXCEPT"] {
        let query = match name {
            "UNION" => (billed() + buyers())?,
            "UNION ALL" => (billed() | buyers())?,
            "INTERSECT" => (billed() & buyers())?,
            _ => (billed() - buyers())?,
        };
        output.insert(format!("set {name}"), connection.read(&query, true)?);
    }

    let small = invoice.sql_query(kw! {
        columns: "$who AS c", r#where: "$total<:t", sqlparams: kw! { t: 60 },
    });
    let nested = (((billed() | buyers())? + small)? & billed())?;
    output.insert("nested".into(), connection.read(&nested, false)?);

    let totals = invoice.sql_query(kw! { columns: "$who, SUM($total) AS total", group_by: "$who" });
    let page = totals.query(kw! {
        columns: "@who.name AS name, $total", r#where: "$total >= :minimum",
        sqlparams: kw! { minimum: 50 }, order_by: "$total DESC, $who", limit: 2,
    });
    output.insert("grouped".into(), connection.read(&page, false)?);

    let relation = (billed() + buyers())?.query(kw! {
        columns: "$c, @c.name AS name, @c.@region_id.name AS region", order_by: "$c",
    });
    output.insert("relation".into(), connection.read(&relation, false)?);

    let mixed = (billed() | vendors())?;
    output.insert(
        "ambiguous".into(),
        connection.read(&mixed.query(kw! { columns: "$c" }), false)?,
    );
    output.insert(
        "ambiguous navigation".into(),
        error(mixed.query(kw! { columns: "@c.name AS name" }).compiled()),
    );
    output.insert(
        "ambiguous navigation of three".into(),
        error(
            ((billed() + buyers())? + vendors())?
                .query(kw! { columns: "@c.name AS name" })
                .compiled(),
        ),
    );

    let top = invoice.sql_query(kw! {
        columns: "$who AS c", r#where: "$total>:t", sqlparams: kw! { t: 40 },
        order_by: "$total DESC", limit: 2,
    });
    let heavy = line.sql_query(kw! {
        columns: "@invoice_id.who AS b", r#where: "$qty>:t", sqlparams: kw! { t: 3 },
        order_by: "$qty DESC", limit: 1,
    });
    let branches = (top | heavy)?.query(kw! { columns: "$c", r#where: "$c IS NOT NULL" });
    output.insert("branches".into(), connection.read(&branches, true)?);

    let named = invoice.sql_query(kw! {
        columns: "$who AS Contact", r#where: "$id=:i", sqlparams: kw! { i: 10 },
    });
    output.insert("written names".into(), connection.read(&named, false)?);
    output.insert(
        "written names on a query".into(),
        connection.read(&named.query(kw! { columns: "$Contact" }), false)?,
    );
    let quoted = invoice.sql_query(kw! { columns: "$who AS \"Contact\"", r#where: "$id=10" });
    output.insert(
        "quoted names".into(),
        connection.read(&quoted.query(kw! { columns: "$Contact" }), false)?,
    );

    let shared = customer.sql_query(kw! {
        columns: "$id, $n_invoices AS n, $invoiced AS total", r#where: "$n_invoices >= :k",
        sqlparams: kw! { k: 1 }, order_by: "$invoiced DESC, $id",
    });
    output.insert("shared aggregates".into(), connection.read(&shared, false)?);

    let ordered = invoice.sql_query(kw! { columns: "$who AS c", order_by: "$total DESC" });
    let top = invoice.sql_query(kw! { columns: "$who AS c", order_by: "$total DESC", limit: 2 });
    output.insert(
        "ordered part alone".into(),
        connection.read(&ordered, false)?,
    );
    let parts = (ordered | top)?.query(kw! { columns: "$c", order_by: "$c" });
    output.insert(
        "parts lose their order".into(),
        connection.read(&parts, false)?,
    );
    println!("{}", Value::Object(output));
    Ok(())
}
