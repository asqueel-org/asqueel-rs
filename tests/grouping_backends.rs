//! Execute the grouping cases on real databases through their CLI clients.
//!
//! Each ignored test needs an empty database. It reads the complete client
//! command from ASQUEEL_GROUPING_<DIALECT>. The client reads SQL from its
//! standard input. ASQUEEL_PGEXERCISES is the path of clubdata.sql.
//! .github/workflows/grouping.yml has the commands.
use asqueel::prelude::*;
use asqueel::SelectPlan;
use regex::Regex;
use serde_json::Value;
use std::io::Write;
use std::process::{Command, Stdio};

#[path = "support/grouping.rs"]
mod support;
use support::{table, Cells};

struct Client {
    dialect: &'static str,
    schema: &'static str,
    command: Vec<String>,
}

impl Client {
    fn new(dialect: &'static str, schema: &'static str) -> Self {
        let name = format!("ASQUEEL_GROUPING_{}", dialect.to_uppercase());
        let command = std::env::var(&name).unwrap_or_else(|_| panic!("{name} is not set"));
        Self {
            dialect,
            schema,
            command: command.split_whitespace().map(str::to_owned).collect(),
        }
    }

    /// Run a script. Return its result rows: fields have a separator, NULL is the text NULL.
    fn run(&self, sql: &str) -> Vec<Cells> {
        let script = match self.dialect {
            "mysql" => format!(
                "SET SESSION sql_mode = 'ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,\
                 ANSI_QUOTES,PIPES_AS_CONCAT,NO_BACKSLASH_ESCAPES';\n{sql}\n"
            ),
            "mssql" => format!("SET NOCOUNT ON;\n{sql}\nGO\n"),
            _ => format!("{sql}\n"),
        };
        let mut child = Command::new(&self.command[0])
            .args(&self.command[1..])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|error| panic!("{}: {error}", self.command[0]));
        let mut input = child.stdin.take().unwrap();
        input.write_all(script.as_bytes()).unwrap();
        drop(input);
        let output = child.wait_with_output().unwrap();
        let text = String::from_utf8(output.stdout).unwrap();
        assert!(
            output.status.success(),
            "{}: {}\n{text}\n{sql}",
            self.dialect,
            String::from_utf8_lossy(&output.stderr)
        );
        let separator = if self.dialect == "mysql" { '\t' } else { '|' };
        text.lines()
            .map(str::trim_end)
            .filter(|line| !line.is_empty())
            .map(|line| {
                line.split(separator)
                    .map(|cell| (cell != "NULL").then(|| cell.to_owned()))
                    .collect()
            })
            .collect()
    }

    fn table(&self, name: &str) -> Table {
        table(self.dialect, self.schema, name)
    }

    fn rows(&self, plan: &SelectPlan) -> Vec<Cells> {
        self.run(&format!("{};", inline(plan)))
    }
}

/// The CLI clients have no common bind syntax. The test values are numbers and simple text.
fn inline(plan: &SelectPlan) -> String {
    let parameter = Regex::new(r":([A-Za-z_]\w*)").unwrap();
    parameter
        .replace_all(&plan.sql, |found: &regex::Captures<'_>| {
            match &plan.params[&found[1]] {
                Value::Number(number) => number.to_string(),
                Value::String(text) => format!("'{}'", text.replace('\'', "''")),
                other => panic!("no literal for {other}"),
            }
        })
        .into_owned()
}

fn composed_relation(client: &Client) {
    let mut model = ModelBuilder::new();
    let mut db = model
        .db("grouping", kw! {implementation: client.dialect})
        .unwrap();
    let mut sales = db
        .package("sales", kw! { sqlschema: client.schema, sqlprefix: false })
        .unwrap();
    let mut invoice = sales.table("invoice", kw! {pkey:"id"}).unwrap();
    invoice.column("id", kw! {dtype:"I"}).unwrap();
    invoice.column("customer", kw! {dtype:"I"}).unwrap();
    let crm = asqueel::asqueel!(db {name:"grouping"}[packages[
        package {name:"crm",sqlschema:client.schema,sqlprefix:false}[
            table {name:"customer",pkey:"id"}[column {name:"id",dtype:"I"}, column {name:"region",dtype:"T"}]
        ],
        package {name:"sales"}[table {name:"invoice"}[
            column {name:"customer"}[relation {related_column:"crm.customer.id"}]
        ]]
    ]]).unwrap();
    model.contribute("crm", &crm).unwrap();
    let source = model.finish().unwrap();
    let table = QueryEnvironment::default()
        .table(&source, "sales.invoice")
        .unwrap();
    let plan = table
        .plan_query(vec![
            ("columns", "$id, @customer.region".into()),
            ("order_by", "$id".into()),
        ])
        .unwrap();
    let expected: Vec<Cells> = [
        ("10", Some("East")),
        ("11", None),
        ("12", Some("West")),
        ("13", None),
        ("14", Some("East")),
    ]
    .into_iter()
    .map(|(id, region)| vec![Some(id.to_owned()), region.map(str::to_owned)])
    .collect();
    assert_eq!(client.rows(&plan), expected);
}

fn reopened_invoice(client: &Client) -> Result<(), String> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("grouping", kw! {implementation:client.dialect})?;
    let mut pkg = db.package("sales", kw! {sqlschema:client.schema,sqlprefix:false})?;
    let mut invoice = pkg.table("invoice", kw! {pkey:"id"})?;
    invoice.column("id::I", kw! {indexed:"yes"})?;
    let mut pkg = db.package("sales", kw! {name_long:"Sales"})?;
    let mut invoice = pkg.table("invoice", kw! {name_long:"Invoices"})?;
    invoice.column("id", kw! {indexed:true})?;
    invoice
        .column("customer::I", kw! {indexed:"no"})?
        .relation("crm.customer.id", kw! {relation_name:"invoices"})?;
    let mut crm = db.package("crm", kw! {sqlschema:client.schema,sqlprefix:false})?;
    let mut customer = crm.table("customer", kw! {pkey:"id"})?;
    customer.column("id::I", kw! {})?;
    customer
        .colgroup("geo", kw! {col_dtype:"T"})?
        .column("region", kw! {})?;
    let source = model.finish()?;
    // Exercise the same wire boundary used by a remote model provider.
    use genro_bag::{genro_tytx::Transport, Bag};
    let registry = asqueel::declaration::registry();
    let wire = source.to_tytx(&registry, Transport::Json).unwrap();
    let source = Bag::from_tytx(&registry, &wire, Transport::Json, true).unwrap();
    asqueel::declaration::validate_source(&source)?;
    let table = Table::from_source(&source, "sales.invoice").map_err(|e| e.to_string())?;
    let plan = table
        .plan_query(kw! {columns:"@customer.region, COUNT(*) AS n",group_by:"@customer.region"})
        .map_err(|e| e.to_string())?;
    let mut rows = client.rows(&plan);
    rows.sort();
    let catalog = SqlModelCatalog::new(&source)?;
    let invoice = catalog.table("sales.invoice").unwrap();
    assert_eq!(invoice.sql_name(), (client.schema, "invoice".into()));
    let crm = invoice
        .follow("@customer")
        .map_err(|e| e.to_string())?
        .target;
    assert_eq!(crm.key(), "crm.customer");
    assert_eq!(
        crm.follow("invoices")
            .map_err(|e| e.to_string())?
            .target
            .key(),
        invoice.key()
    );
    let from_catalog = invoice
        .query_table()
        .and_then(|t| {
            t.plan_query(
                kw! {columns:"@customer.region, COUNT(*) AS n",group_by:"@customer.region"},
            )
        })
        .map_err(|e| e.to_string())?;
    assert_eq!(from_catalog.sql, plan.sql);
    let mut via_catalog = client.rows(&from_catalog);
    via_catalog.sort();
    assert_eq!(rows, via_catalog);
    assert_eq!(
        rows,
        vec![
            vec![None, Some("2".into())],
            vec![Some("East".into()), Some("2".into())],
            vec![Some("West".into()), Some("1".into())]
        ]
    );
    Ok(())
}

fn shared_cases(client: &Client) {
    client.run(&support::script());
    composed_relation(client);
    reopened_invoice(client).unwrap();
    for raw in [false, true] {
        let sale = client.table("sale");
        let sale = if raw { sale.into_raw_sql() } else { sale };
        for case in support::cases() {
            let plan = (case.build)(&sale).unwrap().plan().unwrap();
            support::check(&case, client.dialect, client.rows(&plan));
        }
    }
}

/// The builder and the grouping syntax of the backend return the same rows.
fn standard_sql(client: &Client) {
    let sale = client.table("sale");
    let columns = "$region, $product, GROUPING($region) AS a, GROUPING($product) AS b, \
         SUM($amount) AS total";
    let pairs: &[(&'static str, &str)] = match client.dialect {
        "sqlite" => &[],
        "mysql" => &[("rollup", "$region, $product WITH ROLLUP")],
        _ => &[
            ("rollup", "ROLLUP ($region, $product)"),
            ("cube", "CUBE ($region, $product)"),
        ],
    };
    for &(option, authored) in pairs {
        let run = |option: &'static str, value: &str| {
            let plan = sale
                .plan_query(vec![("columns", columns.into()), (option, value.into())])
                .unwrap();
            let mut rows = client.rows(&plan);
            rows.sort();
            rows
        };
        let declared = run(option, "$region, $product");
        assert_eq!(declared, run("group_by", authored), "{}", client.dialect);
    }
}

/// https://pgexercises.com/questions/aggregates/fachoursbymonth3.html
fn pgexercises(client: &Client) {
    let path = std::env::var("ASQUEEL_PGEXERCISES").expect("ASQUEEL_PGEXERCISES is not set");
    let source = std::fs::read_to_string(path).unwrap();
    // The download is data only. Keep the booking tuples and ignore all other text.
    let tuple =
        Regex::new(r"\((\d+),\s*(\d+),\s*\d+,\s*'(\d{4}-\d\d-\d\d \d\d:\d\d:\d\d)',\s*(\d+)\)")
            .unwrap();
    let rows: Vec<_> = tuple
        .captures_iter(&source)
        .map(|m| format!("({}, {}, '{}', {})", &m[1], &m[2], &m[3], &m[4]))
        .collect();
    assert!(!rows.is_empty(), "the download has no booking");
    let moment = match client.dialect {
        "mssql" | "mysql" => "datetime",
        "sqlite" => "text",
        _ => "timestamp",
    };
    let mut script = format!(
        "CREATE TABLE booking(id integer, facid integer, starttime {moment}, slots integer);\n"
    );
    // SQL Server accepts at most 1000 rows in one VALUES list.
    for batch in rows.chunks(500) {
        script.push_str(&format!(
            "INSERT INTO booking VALUES\n{};\n",
            batch.join(",\n")
        ));
    }
    client.run(&script);

    let month = match client.dialect {
        "postgres" => "CAST(DATE_PART('month', $starttime) AS INTEGER)",
        "sqlite" => "CAST(strftime('%m', $starttime) AS INTEGER)",
        _ => "MONTH($starttime)",
    };
    let booking = client.table("booking");
    let columns = format!("$facid, {month} AS month, SUM($slots) AS slots");
    let dimensions = format!("$facid, {month}");
    for (option, expected) in [("group_by", 27), ("rollup", 37), ("cube", 40)] {
        let plan = booking
            .plan_query(vec![
                ("columns", columns.as_str().into()),
                (option, dimensions.as_str().into()),
                (
                    "where",
                    "$starttime >= '2012-01-01' AND $starttime < '2013-01-01'".into(),
                ),
            ])
            .unwrap();
        let rows = client.rows(&plan);
        assert_eq!(rows.len(), expected, "{}: {option}", client.dialect);
        let total = vec![None, None, Some("9191".to_owned())];
        assert_eq!(rows.contains(&total), option != "group_by");
    }
}

fn backend(dialect: &'static str, schema: &'static str) {
    let client = Client::new(dialect, schema);
    shared_cases(&client);
    standard_sql(&client);
    pgexercises(&client);
}

#[test]
#[ignore = "needs ASQUEEL_GROUPING_POSTGRES"]
fn postgres() {
    backend("postgres", "public");
}

#[test]
#[ignore = "needs ASQUEEL_GROUPING_MYSQL"]
fn mysql() {
    backend("mysql", "grouping_test");
}

#[test]
#[ignore = "needs ASQUEEL_GROUPING_SQLITE"]
fn sqlite() {
    backend("sqlite", "main");
}

#[test]
#[ignore = "needs ASQUEEL_GROUPING_DUCKDB"]
fn duckdb() {
    backend("duckdb", "main");
}

#[test]
#[ignore = "needs ASQUEEL_GROUPING_MSSQL"]
fn mssql() {
    backend("mssql", "dbo");
}
