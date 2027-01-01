//! Aggregates on the rows that an inline `@(...)` selects for each parent.
//!
//! The SQLite tests run in memory. Each ignored test runs the same cases on one
//! engine. It reads the client command from ASQUEEL_GROUPING_<DIALECT>, as
//! tests/grouping_backends.rs does. All the tables have the prefix `inline_`.
use asqueel::prelude::*;
use asqueel::{CompiledQuery, Error};
use regex::{Captures, Regex};
use rusqlite::{types::ValueRef, Connection};
use serde_json::{json, Value};
use std::io::Write;
use std::process::{Command, Stdio};

const DIALECTS: [&str; 5] = ["postgres", "sqlite", "duckdb", "mysql", "mssql"];

/// Bills 12 and 13 have the same step. Bills 15 and 16 differ only in the key.
/// Products 6 and 8 have the same units. Some codes are missing.
const DATA: &str = "
DROP TABLE IF EXISTS inline_account;
DROP TABLE IF EXISTS inline_bill;
DROP TABLE IF EXISTS inline_line;
DROP TABLE IF EXISTS inline_lineage;
DROP TABLE IF EXISTS inline_product;
CREATE TABLE inline_account(id integer, threshold integer);
CREATE TABLE inline_bill(id integer, account integer, balance integer, step integer, label varchar(20));
CREATE TABLE inline_line(id integer, bill integer, qty integer);
CREATE TABLE inline_lineage(id integer, ancestor integer, memid integer);
CREATE TABLE inline_product(id integer, account integer, units integer, name varchar(20), code varchar(20));
INSERT INTO inline_product VALUES
 (1, 1, 10, 'pear', 'p'), (2, 1, 70, 'apple', NULL), (3, 1, 60, 'fig', 'f'), (4, 1, 50, 'date', ''),
 (5, 1, 40, 'kiwi', 'k'), (6, 1, 30, 'banana', 'b'), (7, 1, 5, 'almond', 'a'), (8, 1, 30, 'cherry', 'c'),
 (9, 2, 3, 'plum', NULL), (10, 2, 8, 'fig', 'g'), (11, 4, 2, 'zest', '');
INSERT INTO inline_account VALUES (1, 10), (2, 0), (3, NULL), (4, 5);
INSERT INTO inline_bill VALUES
 (10, 1, 50, 1, 'a'), (11, 1, 0, 2, 'b'), (12, 1, 30, 3, 'c'), (13, 1, 20, 3, 'd'), (14, 1, -5, 4, 'e'),
 (15, 2, 40, 1, 'f'), (16, 2, 40, 1, 'g'), (17, 2, NULL, 2, 'h'),
 (18, 4, NULL, 1, 'i'), (19, 4, 0, NULL, 'j');
INSERT INTO inline_line VALUES (1, 10, 2), (2, 10, 3), (3, 12, 1), (4, 14, 4), (5, 16, NULL);
INSERT INTO inline_lineage VALUES (1, 3, 9), (2, 3, 12), (3, 3, 14), (4, 1, 3), (5, 1, 14), (6, 2, 14)";

fn table(dialect: &str, schema: &str, name: &str, raw: bool) -> Table {
    let table = declare(dialect, schema, name).unwrap();
    if raw {
        table.into_raw_sql()
    } else {
        table
    }
}

fn declare(dialect: &str, schema: &str, name: &str) -> Result<Table, Box<dyn std::error::Error>> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("inline", kw! {implementation: dialect})?;
    let mut package = db.package("app", kw! {sqlschema: schema, sqlprefix: false})?;
    let mut account = package.table("inline_account", kw! {pkey: "id"})?;
    account.column("id", kw! {dtype: "I"})?;
    account.column("threshold", kw! {dtype: "I"})?;
    let mut relation = |name: &str, options| account.virtual_relation(name, options);
    // The named equivalents of the inline filters.
    relation("open", kw! {relation: "@bills", condition: "$balance>0"})?;
    relation(
        "latest_open",
        kw! {relation: "@bills", condition: "$balance>0", order_by: "$step DESC", limit: 2},
    )?;
    relation(
        "above_threshold",
        kw! {relation: "@bills", condition: "$balance>:var_minimum", var_minimum: "$threshold"},
    )?;
    relation(
        "open_sorted",
        kw! {relation: "@bills", condition: "$balance>0", order_by: "$step DESC,$id DESC"},
    )?;
    // The relations that an inline filter restricts further.
    relation(
        "recent",
        kw! {relation: "@bills", order_by: "$step DESC", limit: 2},
    )?;
    relation("sorted", kw! {relation: "@bills", order_by: "$step,$id"})?;
    relation(
        "standalone",
        kw! {table: "app.inline_bill", condition: "$account=#THIS.id"},
    )?;
    relation(
        "last_bill",
        kw! {relation: "@bills", order_by: "$id DESC", limit: 1},
    )?;
    let query = json!({"columns": "$id,$balance,$step,$label"});
    relation("ledger", kw! {relation: "@bills", query: query.clone()})?;
    relation(
        "open_ledger",
        kw! {relation: "@bills", query: query.clone(), condition: "$balance>0"},
    )?;
    relation(
        "latest_open_ledger",
        kw! {relation: "@bills", query: query.clone(), condition: "$balance>0", order_by: "$step DESC", limit: 2},
    )?;
    relation(
        "recent_ledger",
        kw! {relation: "@bills", query: query, order_by: "$step DESC", limit: 2},
    )?;
    relation(
        "by_step",
        kw! {relation: "@bills", query: json!({"columns": "$step,SUM($balance) AS total", "group_by": "$step"})},
    )?;
    relation(
        "by_name",
        kw! {relation: "@products", query: json!({"columns": "$name,SUM($units) AS total", "group_by": "$name"})},
    )?;
    relation(
        "keyless",
        kw! {relation: "@bills", query: json!({"columns": "$balance,$step"})},
    )?;
    account.formula_column(
        "open_total",
        json!("COALESCE(@bills.@($balance>#THIS.threshold).sum($balance),0)"),
        kw! {dtype: "I"},
    )?;

    let mut bill = package.table("inline_bill", kw! {pkey: "id"})?;
    for name in ["id", "balance", "step"] {
        bill.column(name, kw! {dtype: "I"})?;
    }
    bill.column("label", kw! {dtype: "T"})?;
    bill.column("account", kw! {dtype: "I"})?
        .relation("app.inline_account.id", kw! {relation_name: "bills"})?;

    let mut line = package.table("inline_line", kw! {pkey: "id"})?;
    line.column("id", kw! {dtype: "I"})?;
    line.column("qty", kw! {dtype: "I"})?;
    line.column("bill", kw! {dtype: "I"})?
        .relation("app.inline_bill.id", kw! {relation_name: "lines"})?;

    let mut product = package.table("inline_product", kw! {pkey: "id"})?;
    product.column("id", kw! {dtype: "I"})?;
    product.column("units", kw! {dtype: "I"})?;
    product.column("name", kw! {dtype: "T"})?;
    product.column("code", kw! {dtype: "T"})?;
    product
        .column("account", kw! {dtype: "I"})?
        .relation("app.inline_account.id", kw! {relation_name: "products"})?;

    let mut lineage = package.table("inline_lineage", kw! {pkey: "id"})?;
    lineage.column("id", kw! {dtype: "I"})?;
    lineage.column("memid", kw! {dtype: "I"})?;
    lineage
        .column("ancestor", kw! {dtype: "I"})?
        .relation("app.inline_account.id", kw! {relation_name: "descendants"})?;
    Ok(Table::from_source(
        &model.finish()?,
        &format!("app.{name}"),
    )?)
}

/// One row as text. A number has no trailing zeros. None is a SQL NULL.
type Cells = Vec<Option<String>>;

fn cell(text: Option<&str>) -> Option<String> {
    text.map(|text| match text.parse::<f64>() {
        Ok(number) => number.to_string(),
        Err(_) => text.to_owned(),
    })
}

/// Rows separated by `;` and cells separated by `|`. `-` is a SQL NULL.
fn rows(text: &str) -> Vec<Cells> {
    text.split(';')
        .map(|row| {
            row.split('|')
                .map(|value| cell((value != "-").then_some(value)))
                .collect()
        })
        .collect()
}

struct Case {
    columns: &'static str,
    /// The same measures on named relations, in the same order.
    named: Option<&'static str>,
    /// The values for accounts 1 to 4, in key order.
    expected: &'static str,
}

const fn case(columns: &'static str, named: Option<&'static str>, expected: &'static str) -> Case {
    Case {
        columns,
        named,
        expected,
    }
}

const CASES: &[Case] = &[
    // Scalar measures, empty matches and NULL balances.
    case(
        "@bills.@($balance>0).sum($balance) AS s, @bills.@($balance>0).count() AS n",
        Some("@open.sum($balance) AS s, @open.count() AS n"),
        "100|3;80|2;-|0;-|0",
    ),
    case(
        "@bills.@($balance>30).avg($balance) AS a, @bills.@($balance IS NULL).count() AS n",
        None,
        "50|0;40|1;-|0;-|1",
    ),
    case("@bills.@().count() AS n", Some("@bills.count() AS n"), "5;3;0;2"),
    case(
        "@bills.@($balance>0).count(DISTINCT $balance) AS n",
        Some("@open.count(DISTINCT $balance) AS n"),
        "3;1;0;0",
    ),
    case(
        "@bills.@(condition='$balance>0', order_by='$step DESC', limit=2).sum($balance) AS s",
        Some("@latest_open.sum($balance) AS s"),
        "50;80;-;-",
    ),
    // Different filters in one query.
    case(
        "@bills.@($balance>0).count() AS a, @bills.@($balance<=0).count() AS b, @bills.count() AS c",
        Some("@open.count() AS a, @bills.@($balance<=0).count() AS b, @bills.count() AS c"),
        "3|2|5;2|0|3;0|0|0;0|1|2",
    ),
    // The limit applies to each owner. The key resolves a tie.
    case(
        "@bills.@($balance>0, order_by=$step DESC, limit=2).sum($balance) AS s",
        Some("@latest_open.sum($balance) AS s"),
        "50;80;-;-",
    ),
    case(
        "@bills.@($balance>0, order_by=$step DESC, limit=1).max($id) AS n",
        Some("@bills.@($balance>0, order_by=$step DESC).id AS n"),
        "13;16;-;-",
    ),
    case(
        "@bills.@(order_by=$step DESC, limit=1).max($id) AS a, @bills.@(order_by=$balance, limit=1).max($id) AS b",
        Some("@bills.@(order_by=$step DESC).id AS a, @bills.@(order_by=$balance).id AS b"),
        "14|14;17|15;-|-;18|19",
    ),
    // An order without a limit does not change a scalar measure.
    case(
        "@bills.@($balance>0, order_by=$step DESC).sum($balance) AS s",
        Some("@open.sum($balance) AS s"),
        "100;80;-;-",
    ),
    // References to the owner of the collection.
    case(
        "@bills.@($balance>#THIS.threshold).count() AS n, $open_total AS s",
        Some("@above_threshold.count() AS n, COALESCE(@above_threshold.sum($balance),0) AS s"),
        "3|100;2|80;0|0;0|0",
    ),
    case(
        "@bills.@($balance>#THIS.threshold, order_by=$balance, limit=2).sum($balance) AS s",
        None,
        "50;80;-;-",
    ),
    // The model bounds the rows first.
    case(
        "@recent.@($balance>0).sum($balance) AS s, @recent.@($balance>0).count() AS n",
        None,
        "20|1;40|1;-|0;-|0",
    ),
    case(
        "@recent.@(order_by=$step, limit=1).max($id) AS a, @recent.@(limit=1).max($id) AS b, @recent.@(limit=9).count() AS c",
        None,
        "13|14|2;16|17|2;-|-|0;18|18|2",
    ),
    case(
        "@standalone.@($balance>0).sum($balance) AS s",
        Some("@open.sum($balance) AS s"),
        "100;80;-;-",
    ),
    case(
        "@open.@($step>1).sum($balance) AS s",
        Some("@bills.@($balance>0 AND $step>1).sum($balance) AS s"),
        "50;-;-;-",
    ),
    // Many measures.
    case(
        "@bills.@($balance>0).aggregate(sum($balance) AS s, count() AS n, max($step) AS m)",
        Some("@open.aggregate(sum($balance) AS s, count() AS n, max($step) AS m)"),
        "100|3|3;80|2|1;-|0|-;-|0|-",
    ),
    case(
        "@bills.@($balance>0, order_by=$step DESC, limit=2).aggregate(sum($balance) AS s, count() AS n, max($step) AS m)",
        Some("@latest_open.aggregate(sum($balance) AS s, count() AS n, max($step) AS m)"),
        "50|2|3;80|2|1;-|0|-;-|0|-",
    ),
    case(
        "@bills.@($balance>0).aggregate(count() AS n, pivot=($step,[1,3]))",
        Some("@open.aggregate(count() AS n, pivot=($step,[1,3]))"),
        "1|2;2|0;0|0;0|0",
    ),
    // Relations with a projected query.
    case(
        "@ledger.@($balance>0).sum($balance) AS s, @ledger.@($balance>#THIS.threshold).count() AS n",
        Some("@open_ledger.sum($balance) AS s, @above_threshold.count() AS n"),
        "100|3;80|2;-|0;-|0",
    ),
    case(
        "@ledger.@($balance>0, order_by=$step DESC, limit=2).aggregate(sum($balance) AS s, count() AS n)",
        Some("@latest_open_ledger.aggregate(sum($balance) AS s, count() AS n)"),
        "50|2;80|2;-|0;-|0",
    ),
    case(
        "@ledger.@($balance>0, order_by=$step DESC, limit=1).max($id) AS n",
        Some("@ledger.@($balance>0, order_by=$step DESC).id AS n"),
        "12;15;-;-",
    ),
    case(
        "@recent_ledger.@($balance>0).sum($balance) AS s, @recent_ledger.@(order_by=$step, limit=1).max($step) AS n",
        None,
        "20|3;40|1;-|-;-|1",
    ),
    case(
        "@by_step.@($total>0).count() AS n, @by_step.@($total>0, order_by=$total DESC, limit=1).max($step) AS m",
        None,
        "2|1;1|1;0|-;0|-",
    ),
    case("@keyless.@($balance>0).count() AS n", None, "3;2;0;0"),
    // Nested collections and calls after a row selection.
    case(
        "@bills.@(@lines.count()>0).sum($balance) AS s, @bills.@(@lines.@($qty>2).count()>0).count() AS n",
        None,
        "75|2;40|0;-|0;-|0",
    ),
    case(
        "@bills.sum(@lines.@($qty>1).sum($qty)) AS s",
        None,
        "9;-;-;-",
    ),
    case(
        "@bills.@max($id).@lines.@($qty>1).sum($qty) AS s, @last_bill.@lines.@($qty>1).sum($qty) AS t",
        None,
        "4|4;-|-;-|-;-|-",
    ),
    // The limit selects the products before the bundle sorts them. Without
    // that sequence, almond and banana would replace fig and kiwi.
    case(
        "@products.@(order_by=$units DESC, limit=5).aggregate(sum($units) AS u, count() AS n, max($name) AS last, order_by=$name)",
        Some("@by_name.@(order_by=$total DESC, limit=5).aggregate(sum($total) AS u, count() AS n, max($name) AS last, order_by='$name')"),
        "250|5|kiwi;11|2|plum;-|0|-;2|1|zest",
    ),
    case(
        "@bills.@($balance>0).aggregate(count() AS n, order_by=$step DESC, $id, pivot=($step,[1,3]))",
        Some("@open.aggregate(count() AS n, pivot=($step,[1,3]))"),
        "1|2;2|0;0|0;0|0",
    ),
    // A string at the end of a condition is a literal, not a quoted option.
    case(
        "@bills.@($label='a').count() AS n, @bills.@($step>0 AND $label='a', limit=1).sum($balance) AS s",
        None,
        "1|50;0|-;0|-;0|-",
    ),
    // A field still reads one row.
    case(
        "@bills.@($balance>0).label AS a, @bills.@max($balance).label AS b, @bills.@min($id).label AS c",
        None,
        "a|a|a;f|g|f;-|-|-;-|j|i",
    ),
];

/// Sums with a separator, with the other measures of the same bundle.
const TEXTS: &[Case] = &[
    case(
        "@products.@(order_by=$units DESC, limit=5).aggregate(sum($name, ', ') AS products, order_by=$name)",
        Some("@by_name.@(order_by=$total DESC, limit=5).aggregate(sum($name, ', ') AS products, order_by=$name)"),
        "apple, cherry, date, fig, kiwi;fig, plum;;zest",
    ),
    case(
        "@products.@(order_by=$units DESC, limit=5).aggregate(order_by=LENGTH($name) DESC, $name, sum($name, ', ') AS a, count() AS n)",
        Some("@products.@(order_by=$units DESC, limit=5).aggregate(sum($name, ', ') AS a, count() AS n, order_by='LENGTH($name) DESC, $name')"),
        "cherry, apple, date, kiwi, fig|5;plum, fig|2;|0;zest|1",
    ),
    // Without a second order, the rows keep the order of the selection.
    case(
        "@products.@(order_by=$units DESC, limit=5).aggregate(sum($name, ', ') AS products)",
        Some("@by_name.@(order_by=$total DESC, limit=5).aggregate(sum($name, ', ') AS products)"),
        "apple, fig, date, kiwi, cherry;fig, plum;;zest",
    ),
    case(
        "@products.@($units>=40, order_by=$units DESC).aggregate(sum($name, ',') AS a, count() AS n, order_by=$name)",
        Some("@by_name.@($total>=40, order_by=$total DESC).aggregate(sum($name, ',') AS a, count() AS n, order_by=$name)"),
        "apple,date,fig,kiwi|4;|0;|0;|0",
    ),
    // A numeric sum and a text in one bundle.
    case(
        "@products.@(order_by=$units DESC, limit=2).aggregate(sum($units) AS u, sum($units, '+') AS parts, max($units) AS m, order_by=$units)",
        None,
        "130|60+70|70;11|3+8|8;-||-;2|2|2",
    ),
    // NULL and the empty string give an empty text. Standard expressions
    // replace both of them, or NULL only.
    case(
        "@products.@($id<=4).aggregate(sum($code, ',') AS a, sum(COALESCE(NULLIF($code, ''), '-'), ',') AS b, sum(COALESCE($code, '-'), ',') AS c, order_by=$id)",
        None,
        "p,,f,|p,-,f,-|p,-,f,;||;||;||",
    ),
    case(
        "@bills.@($balance>0, order_by=$step DESC).aggregate(sum($label, ', ') AS items)",
        Some("@open_sorted.aggregate(sum($label, ', ') AS items)"),
        "d, c, a;g, f;;",
    ),
    case(
        "@bills.@($balance>0, order_by=$step DESC, limit=2).aggregate(sum($label, ', ') AS items)",
        Some("@latest_open.aggregate(sum($label, ', ') AS items)"),
        "d, c;g, f;;",
    ),
    case(
        "@sorted.@($balance>0).aggregate(sum($label, ', ') AS items)",
        None,
        "a, c, d;f, g;;",
    ),
    case(
        "@recent.@($step>0).aggregate(sum($label, ', ') AS items)",
        None,
        "e, d;h, g;;i",
    ),
    case(
        "@ledger.@($balance>0, order_by=$step DESC, limit=2).aggregate(sum($label, ', ') AS items)",
        Some("@latest_open_ledger.aggregate(sum($label, ', ') AS items)"),
        "d, c;g, f;;",
    ),
];

/// Row collections. MySQL and SQL Server have no equivalent backend support.
const COLLECTIONS: &[Case] = &[
    case(
        "@bills.@($balance>0, order_by=$id, limit=2).aggregate(to_json($id,$label) AS items)",
        None,
        r#"[{"id":10,"label":"a"},{"id":12,"label":"c"}];[{"id":15,"label":"f"},{"id":16,"label":"g"}];[];[]"#,
    ),
    case(
        "@bills.@($balance>0, order_by=$step DESC).aggregate(to_json($id) AS items)",
        Some("@open_sorted.aggregate(to_json($id) AS items)"),
        r#"[{"id":13},{"id":12},{"id":10}];[{"id":16},{"id":15}];[];[]"#,
    ),
    case(
        "@ledger.@($balance>0, order_by=$step DESC, limit=2).aggregate(to_json($id) AS items)",
        Some("@latest_open_ledger.aggregate(to_json($id) AS items)"),
        r#"[{"id":13},{"id":12}];[{"id":16},{"id":15}];[];[]"#,
    ),
    case(
        "@products.@(order_by=$units DESC, limit=5).aggregate(to_json($id) AS items, order_by='$name')",
        None,
        r#"[{"id":2},{"id":8},{"id":4},{"id":3},{"id":5}];[{"id":10},{"id":9}];[];[{"id":11}]"#,
    ),
];

const XML: &str =
    "@products.@(order_by=$units DESC, limit=5).aggregate(to_xml($name) AS items, order_by=$name)";

enum Engine {
    Memory(Box<Connection>),
    Client(Vec<String>),
}

struct Backend {
    dialect: &'static str,
    schema: &'static str,
    engine: Engine,
}

impl Backend {
    fn memory() -> Self {
        let db = Connection::open_in_memory().unwrap();
        db.execute_batch(DATA).unwrap();
        Self {
            dialect: "sqlite",
            schema: "main",
            engine: Engine::Memory(Box::new(db)),
        }
    }

    fn client(dialect: &'static str, schema: &'static str) -> Self {
        let name = format!("ASQUEEL_GROUPING_{}", dialect.to_uppercase());
        let command = std::env::var(&name).unwrap_or_else(|_| panic!("{name} is not set"));
        let backend = Self {
            dialect,
            schema,
            engine: Engine::Client(command.split_whitespace().map(str::to_owned).collect()),
        };
        backend.run(DATA);
        backend
    }

    fn table(&self, name: &str, raw: bool) -> Table {
        table(self.dialect, self.schema, name, raw)
    }

    fn run(&self, sql: &str) -> Vec<Cells> {
        match &self.engine {
            Engine::Memory(db) => {
                let mut statement = db.prepare(sql).unwrap_or_else(|e| panic!("{e}\n{sql}"));
                let width = statement.column_count();
                let found = statement.query_map([], |row| {
                    (0..width)
                        .map(|i| {
                            Ok(match row.get_ref(i)? {
                                ValueRef::Null => None,
                                ValueRef::Integer(n) => cell(Some(&n.to_string())),
                                ValueRef::Real(n) => cell(Some(&n.to_string())),
                                ValueRef::Text(s) | ValueRef::Blob(s) => {
                                    cell(Some(std::str::from_utf8(s).unwrap()))
                                }
                            })
                        })
                        .collect()
                });
                found
                    .unwrap()
                    .collect::<Result<_, _>>()
                    .unwrap_or_else(|e| panic!("{e}\n{sql}"))
            }
            Engine::Client(command) => {
                let mut child = Command::new(&command[0])
                    .args(&command[1..])
                    .stdin(Stdio::piped())
                    .stdout(Stdio::piped())
                    .stderr(Stdio::piped())
                    .spawn()
                    .unwrap_or_else(|error| panic!("{}: {error}", command[0]));
                let mut input = child.stdin.take().unwrap();
                input.write_all(sql.as_bytes()).unwrap();
                drop(input);
                let output = child.wait_with_output().unwrap();
                assert!(
                    output.status.success(),
                    "{}: {}\n{sql}",
                    self.dialect,
                    String::from_utf8_lossy(&output.stderr)
                );
                let separator = if self.dialect == "mysql" { '\t' } else { '|' };
                String::from_utf8(output.stdout)
                    .unwrap()
                    .lines()
                    .filter(|line| !line.is_empty())
                    .map(|line| {
                        line.split(separator)
                            .map(|value| cell((value != "NULL").then_some(value)))
                            .collect()
                    })
                    .collect()
            }
        }
    }

    fn query(&self, query: &CompiledQuery) -> Vec<Cells> {
        self.run(&literals(self.dialect, query))
    }

    /// The columns for each account, after the key. JSON becomes text.
    fn measures(&self, raw: bool, columns: &str, text: bool) -> Vec<Cells> {
        let query = self
            .table("inline_account", raw)
            .query(kw! {columns: format!("$id, {columns}"), order_by: "$id"})
            .unwrap_or_else(|e| panic!("{} raw={raw} {columns}: {e:?}", self.dialect));
        let mut sql = literals(self.dialect, &query);
        if text {
            sql = format!(
                "SELECT q.id, CAST(q.items AS text) AS items FROM ({sql}) AS q ORDER BY q.id"
            );
        }
        let mut found = self.run(&sql);
        for (row, id) in found.iter_mut().zip(1i64..) {
            assert_eq!(row.remove(0), Some(id.to_string()), "{columns}");
        }
        found
    }
}

/// The clients have no common bind syntax. The test values are integers,
/// lists and strings without quotes.
fn literals(dialect: &str, query: &CompiledQuery) -> String {
    let token = Regex::new(r"'(?:''|[^'])*'|::\w+|:([A-Za-z_]\w*)").unwrap();
    token
        .replace_all(&query.sql, |found: &Captures<'_>| {
            let Some(name) = found.get(1) else {
                return found[0].to_owned();
            };
            match &query.params[name.as_str()] {
                Value::Number(number) => number.to_string(),
                Value::String(text) => format!("'{text}'"),
                list @ Value::Array(_) if dialect == "postgres" => format!("ARRAY{list}"),
                list @ Value::Array(_) => list.to_string(),
                other => panic!("no literal for {other}"),
            }
        })
        .into_owned()
}

/// Object keys and spaces in JSON text depend on the engine.
fn normalized(rows: Vec<Cells>) -> Vec<Cells> {
    let value = |text: String| match serde_json::from_str::<Value>(&text) {
        Ok(json) if json.is_array() => json.to_string(),
        _ => text,
    };
    rows.into_iter()
        .map(|row| row.into_iter().map(|cell| cell.map(value)).collect())
        .collect()
}

fn close(left: &[Cells], right: &[Cells]) -> bool {
    let same = |a: &Option<String>, b: &Option<String>| {
        let number = |v: &Option<String>| v.as_ref().and_then(|v| v.parse::<f64>().ok());
        match (number(a), number(b)) {
            // The engines give different scales to an average.
            (Some(a), Some(b)) => (a - b).abs() < 0.001,
            _ => a == b,
        }
    };
    left.len() == right.len()
        && left
            .iter()
            .zip(right)
            .all(|(a, b)| a.len() == b.len() && a.iter().zip(b).all(|(a, b)| same(a, b)))
}

fn check(backend: &Backend, cases: &[Case], text: bool) {
    for raw in [true, false] {
        for case in cases {
            let expected = normalized(rows(case.expected));
            for columns in std::iter::once(case.columns).chain(case.named) {
                let expression = if backend.dialect == "mssql" {
                    columns.replace("LENGTH(", "LEN(")
                } else {
                    columns.to_string()
                };
                let found = normalized(backend.measures(raw, &expression, text));
                assert!(
                    close(&found, &expected),
                    "{} raw={raw} {columns}\nfound {found:?}\nexpected {expected:?}",
                    backend.dialect
                );
            }
        }
    }
}

/// Parameters, lists, other clauses and other owners.
fn scoped_queries(backend: &Backend) {
    for raw in [true, false] {
        let account = backend.table("inline_account", raw);
        let read = |options| {
            let query = account.query(options).unwrap();
            assert!(query.missing_parameters.is_empty(), "{query:?}");
            backend.query(&query)
        };
        let found = read(kw! {
            columns: "$id, @bills.@($balance>:min).sum($balance) AS s, @bills.@($balance<:max).count() AS n",
            order_by: "$id", sqlparams: json!({"min": 25, "max": 1})
        });
        assert_eq!(found, rows("1|80|2;2|80|0;3|-|0;4|-|1"));
        let found = read(kw! {
            columns: "$id", where: "@bills.@($balance>:min).count()>=:n",
            order_by: "@bills.@($balance>:min).sum($step) DESC,$id",
            sqlparams: json!({"min": 25, "n": 2})
        });
        assert_eq!(found, rows("1;2"));

        // Two selected members have one common ancestor. Member 14 also
        // descends from it, but the list does not contain that member.
        let ids = json!({"ids": [9, 12]});
        let found = read(kw! {
            columns: "$id, @descendants.@($memid IN :ids, order_by=$memid).aggregate(count() AS n, sum($memid) AS s)",
            where: "@descendants.exists($memid IN :ids)", order_by: "$id", sqlparams: ids.clone()
        });
        assert_eq!(found, rows("3|2|21"));
        let join = kw! {
            columns: "$id, @descendants.@($memid IN :ids, order_by=$memid).aggregate(sum($memid, ', ') AS members)",
            where: "@descendants.exists($memid IN :ids)", order_by: "$id", sqlparams: ids
        };

        assert_eq!(read(join), rows("3|9, 12"));

        // A bound separator and a parameter in the order of the bundle.
        let bound = kw! {
            columns: "$id, @products.@(order_by=$units DESC, limit=:top).aggregate(count())"
        };
        assert!(account.query(bound).is_err());
        let texts = kw! {
            columns: "$id, @products.@(order_by=$units DESC, limit=5).aggregate(sum($name, :sep) AS names, order_by=CASE WHEN $name=:first THEN 0 ELSE 1 END, $name)",
            order_by: "$id", sqlparams: json!({"sep": " / ", "first": "kiwi"})
        };

        assert_eq!(
            read(texts),
            rows("1|kiwi / apple / cherry / date / fig;2|fig / plum;3|;4|zest")
        );

        // After a to-one path, #THIS is the row that owns the collection.
        let query = backend.table("inline_bill", raw).query(kw! {
            columns: "$id, @account.@bills.@($balance>#THIS.threshold).count() AS n", order_by: "$id"
        });
        assert_eq!(
            backend.query(&query.unwrap()),
            rows("10|3;11|3;12|3;13|3;14|3;15|2;16|2;17|2;18|0;19|0")
        );
    }
}

fn run_all(backend: &Backend) {
    check(backend, CASES, false);
    check(backend, TEXTS, false);
    if matches!(backend.dialect, "mysql" | "mssql") {
        let account = backend.table("inline_account", true);
        for case in COLLECTIONS {
            let error = account.query(kw! {columns: case.columns}).unwrap_err();
            assert!(matches!(error, Error::UnsupportedFeature(_)), "{error:?}");
        }
    } else {
        check(backend, COLLECTIONS, true);
    }
    let name = Regex::new("<name[^>]*>([^<]*)</name>").unwrap();
    for raw in [true, false] {
        if backend.dialect != "postgres" {
            let error = backend
                .table("inline_account", raw)
                .query(kw! {columns: XML})
                .unwrap_err();
            assert!(matches!(error, Error::UnsupportedFeature(_)), "{error:?}");
            continue;
        }

        let names: Vec<String> = backend
            .measures(raw, XML, true)
            .into_iter()
            .map(|row| {
                let xml = row[0].clone().unwrap();
                let found = name.captures_iter(&xml).map(|c| c[1].to_owned());
                found.collect::<Vec<_>>().join(",")
            })
            .collect();
        assert_eq!(
            names,
            ["apple,cherry,date,fig,kiwi", "fig,plum", "", "zest"]
        );
    }
    scoped_queries(backend);
}

#[test]
fn sqlite_in_memory() {
    run_all(&Backend::memory());
}

#[test]
#[ignore = "needs ASQUEEL_GROUPING_POSTGRES"]
fn postgres() {
    run_all(&Backend::client("postgres", "public"));
}

#[test]
#[ignore = "needs ASQUEEL_GROUPING_SQLITE"]
fn sqlite() {
    run_all(&Backend::client("sqlite", "main"));
}

#[test]
#[ignore = "needs ASQUEEL_GROUPING_DUCKDB"]
fn duckdb() {
    run_all(&Backend::client("duckdb", "main"));
}

#[test]
#[ignore = "needs ASQUEEL_GROUPING_MYSQL"]
fn mysql() {
    run_all(&Backend::client("mysql", "grouping_test"));
}

#[test]
#[ignore = "needs ASQUEEL_GROUPING_MSSQL"]
fn mssql() {
    run_all(&Backend::client("mssql", "dbo"));
}

#[test]
fn filters_give_distinct_default_names() {
    for dialect in DIALECTS {
        let account = table(dialect, "main", "inline_account", true);
        let plan = account
            .plan_query(kw! {
                columns: "@bills.sum($balance), @bills.@($balance>0).sum($balance), @bills.@($balance>0, limit=2).sum($balance), @bills.@($step>0).aggregate(count())"
            })
            .unwrap();
        let names: Vec<_> = plan.columns.iter().map(|c| c.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "_at_bills_balance_sum",
                "_at_bills_at_balance_balance_sum",
                "_at_bills_at_balance_limit_2_balance_sum",
                "_at_bills_at_step_count",
            ]
        );
    }
}

#[test]
fn each_measure_gives_one_named_column() {
    let account = table("sqlite", "main", "inline_account", true);
    let plan = account
        .plan_query(kw! {
            columns: "@products.aggregate(sum($units), sum($name, ', '), avg($units), sum($units, $name) AS \"By name\", order_by=$id)"
        })
        .unwrap();
    let names: Vec<_> = plan.columns.iter().map(|c| c.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "_at_products_units_sum",
            "_at_products_name_sum",
            "_at_products_units_avg",
            "By name",
        ]
    );
    // One argument is always a numeric sum, also for a text column.
    let plan = account
        .plan_query(kw! {columns: "@products.aggregate(sum($name) AS n)"})
        .unwrap();
    assert!(plan.sql.contains("SUM("), "{}", plan.sql);
    assert!(!plan.sql.contains("group_concat"), "{}", plan.sql);
}

#[test]
fn former_aggregate_forms_give_a_reason() {
    let separator =
        "The second argument of sum is a text separator. Use one call for each numeric sum";
    for (columns, reason) in [
        (
            "@bills.order_by('$id').aggregate(count())",
            "Use .aggregate(..., order_by=...)",
        ),
        (
            "@bills.order_by($id).aggregate(count())",
            "Use .aggregate(..., order_by=...)",
        ),
        (
            "@bills.@($balance>0).order_by('$id').aggregate(count())",
            "Use .aggregate(..., order_by=...)",
        ),
        (
            "@bills.aggregate(join($label, ','))",
            "Use sum(expression, separator)",
        ),
        (
            "@bills.aggregate(count(), order_by=$id, join($label, ','))",
            "Use sum(expression, separator)",
        ),
        (
            "@bills.aggregate(sum($label, ',', '-'))",
            "COALESCE for missing values",
        ),
        (
            "@bills.aggregate(sum($balance AS b))",
            "write AS after the call",
        ),
        (
            "@bills.aggregate(sum($balance AS b, $step AS s))",
            "write AS after the call",
        ),
        (
            "@bills.aggregate(avg($balance, $step))",
            "avg takes one expression",
        ),
        ("@bills.aggregate(sum($balance, $step))", separator),
        ("@bills.aggregate(sum($balance, $step * 2) AS s)", separator),
        ("@bills.aggregate(sum($label, 2))", separator),
        ("@ledger.aggregate(sum($balance, $step))", separator),
        (
            "@bills.aggregate(sum(DISTINCT $label, ','))",
            "one expression",
        ),
        ("@bills.aggregate(count(), order_by=)", "nonempty ordering"),
        ("@bills.aggregate(order_by=, count())", "nonempty ordering"),
        (
            "@bills.aggregate(count(), order_by='')",
            "nonempty ordering",
        ),
        (
            "@bills.aggregate(count(), order_by=' ')",
            "nonempty ordering",
        ),
        (
            "@bills.aggregate(count(), order_by=$id, order_by=$step)",
            "one order_by=",
        ),
        (
            "@bills.aggregate(sum($label, ',') AS a, order_by=$id, pivot=($step,[1]))",
            "pivot requires scalar measures",
        ),
    ] {
        for dialect in DIALECTS {
            for raw in [true, false] {
                let account = table(dialect, "main", "inline_account", raw);
                match account.plan_query(kw! {columns: columns}) {
                    Ok(plan) => panic!("{dialect} raw={raw} accepts {columns}: {}", plan.sql),
                    Err(error) => {
                        let text = error.to_string();
                        assert!(
                            text.contains(reason),
                            "{dialect} raw={raw} {columns}: {text}"
                        );
                    }
                }
            }
        }
    }
}

#[test]
fn every_order_must_resolve() {
    for dialect in DIALECTS {
        for raw in [true, false] {
            let account = table(dialect, "main", "inline_account", raw);
            for columns in [
                "@bills.aggregate(count(), order_by=$missing)",
                "@bills.aggregate(count(), order_by='$missing')",
                "@bills.aggregate(count(), order_by=$id,)",
                "@bills.aggregate(count(), order_by='$id DESC ASC')",
                "@ledger.aggregate(count(), order_by=$account)",
                "@by_step.aggregate(count(), order_by=$balance)",
                "@bills.@(order_by=$missing).aggregate(count(), order_by=$id)",
                "@bills.@(order_by=$missing).aggregate(sum($label, ',') AS a, order_by=$id)",
                "@ledger.@(order_by=$account).aggregate(sum($label, ',') AS a, order_by=$id)",
                "@bills.aggregate(order_by=$id)",
            ] {
                let plan = account.plan_query(kw! {columns: columns});
                assert!(plan.is_err(), "{dialect} raw={raw} accepts {columns}");
            }
        }
    }
}

#[test]
fn dependencies_report_the_effective_limit() {
    let account = table("sqlite", "main", "inline_account", true);
    for (columns, limit) in [
        ("@bills.@($balance>0).count() AS n", None),
        ("@bills.@(limit=3).count() AS n", Some(3)),
        ("@recent.@(limit=1).count() AS n", Some(1)),
        ("@recent.@(limit=5).count() AS n", Some(2)),
        ("@recent_ledger.@(limit=1).count() AS n", Some(1)),
        ("@recent_ledger.@(limit=5).count() AS n", Some(2)),
    ] {
        let plan = account.plan_query(kw! {columns: columns}).unwrap();
        let many = &plan.dependencies.clauses[0].references[0].many[0];
        assert_eq!(many.limit_per_owner, limit, "{columns}");
    }
}

#[test]
fn invalid_filters_fail_before_execution() {
    for dialect in DIALECTS {
        let account = table(dialect, "main", "inline_account", true);
        let error = |columns: &str| match account.plan_query(kw! {columns: columns}) {
            Ok(plan) => panic!("{dialect} accepts {columns}: {}", plan.sql),
            Err(error) => error,
        };
        for columns in [
            "@bills.@(limit=2).id",
            "@bills.@(limit=:n).count()",
            "@bills.@($balance>0,condition=$step>0).count()",
            "@bills.@(order_by=$step,order_by=$id).count()",
            "@bills.@(order_by=1).count()",
            "@bills.@($missing>0).count()",
            "@bills.@(order_by=$missing).count()",
            "@bills.@(order_by=$missing,limit=1).count()",
            "@bills.@(order_by=$missing).aggregate(count() AS n)",
            "@ledger.@($account>0).count()",
            "@ledger.@(order_by=$account).count()",
            "@ledger.@(order_by=$account,limit=1).count()",
            "@bills.@($balance>0).exists()",
            "@bills.@max($id).sum($balance)",
            "@bills.@max($id).aggregate(count())",
            "@bills.@($balance>0).order_by('$id').aggregate(count())",
            "COALESCE(@bills.@($balance>0).aggregate(count()),0)",
            "@missing.@($balance>0).count()",
        ] {
            error(columns);
        }
        assert_eq!(
            error("@bills.@(limit=0).count()").to_string(),
            "@() limit requires a positive integer"
        );
        assert_eq!(
            error("@($balance>0).count()").to_string(),
            "Row selection requires a relation"
        );
        for columns in [
            "@last_bill.@($balance>0).sum($balance)",
            "@last_bill.@($balance>0).aggregate(count())",
        ] {
            assert_eq!(
                error(columns).to_string(),
                "@ requires a result field after the call"
            );
        }
        // A limit needs the keys of a projected query to resolve ties.
        assert!(error("@keyless.@(limit=1).count()")
            .to_string()
            .contains("Project the primary key"));
    }
}
