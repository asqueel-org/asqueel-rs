//! Fixture for text slices on the five backends. The expected values come from
//! literals or from `python_slice`. No expected value comes from generated SQL.
#![allow(dead_code)]
use asqueel::prelude::*;
use serde_json::{json, Value};

pub type Res<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub const DIALECTS: [&str; 5] = ["postgres", "sqlite", "mysql", "duckdb", "mssql"];

/// The second row is empty. The fourth row has an accent, a supplementary
/// character and a trailing space.
pub const NAMES: [(i32, Option<&str>); 5] = [
    (1, Some("Anna")),
    (2, Some("")),
    (3, None),
    (4, Some("Zoë😀x ")),
    (5, Some("Abc")),
];
const ITEMS: [(Option<&str>, i32, i32); 5] = [
    (Some("AB-001"), 10, 1),
    (Some("X"), 20, 1),
    (None, 30, 2),
    (Some("CD-0042"), 40, 2),
    (Some("AB-777"), 50, 2),
];
/// The surnames in the member table of the PGExercises data set.
const SURNAMES: [&str; 31] = [
    "GUEST",
    "Smith",
    "Smith",
    "Rownam",
    "Joplette",
    "Butters",
    "Tracy",
    "Dare",
    "Boothe",
    "Stibbons",
    "Owen",
    "Jones",
    "Baker",
    "Smith",
    "Bader",
    "Baker",
    "Pinker",
    "Genting",
    "Mackenzie",
    "Coplin",
    "Sarwin",
    "Jones",
    "Rumney",
    "Farrell",
    "Worthington-Smyth",
    "Purview",
    "Tupperware",
    "Hunt",
    "Crumpet",
    "Smith",
    "Farrell",
];

pub fn table(dialect: &str, schema: &str, name: &str) -> Res<Table> {
    let mut m = ModelBuilder::new();
    let mut db = m.db("slices", kw! {implementation:dialect})?;
    let mut pkg = db.package("app", kw! {sqlschema:schema,sqlprefix:false})?;
    let mut customer = pkg.table("customer", kw! {pkey:"id"})?;
    customer.column("id", kw! {dtype:"I"})?;
    customer.column("surname", kw! {dtype:"T"})?;
    let mut member = pkg.table("member", kw! {pkey:"id"})?;
    member.column("id", kw! {dtype:"I"})?;
    member.column("surname", kw! {dtype:"T"})?;
    let mut item = pkg.table("item", kw! {pkey:"id"})?;
    item.column("id", kw! {dtype:"I"})?;
    item.column("name", kw! {dtype:"T"})?;
    item.column("code", kw! {dtype:"T"})?;
    item.column("amount", kw! {dtype:"I"})?;
    item.column("customer_id", kw! {dtype:"I"})?
        .relation("app.customer.id", kw! {relation_name:"items"})?;
    item.formula_column("area", json!("$code[:2]"), kw! {dtype:"T"})?;
    Ok(Table::from_source(&m.finish()?, name)?.into_raw_sql())
}

pub fn setup(dialect: &str, schema: &str) -> Vec<String> {
    let text = match dialect {
        "mysql" => "varchar(60) CHARACTER SET utf8mb4",
        "mssql" => "nvarchar(60)",
        "duckdb" => "varchar",
        _ => "text",
    };
    let (create, prefix) = if schema == "pg_temp" {
        ("CREATE TEMP TABLE", String::new())
    } else {
        ("CREATE TABLE", format!("{schema}."))
    };
    let literal = |value: Option<&str>| match value {
        None => "NULL".to_owned(),
        Some(value) if dialect == "mssql" => format!("N'{value}'"),
        Some(value) => format!("'{value}'"),
    };
    let mut result = Vec::new();
    if dialect == "mysql" {
        result.push("SET SESSION sql_mode=CONCAT(@@sql_mode,',ANSI_QUOTES')".to_owned());
    }
    result.push(format!("{create} {prefix}customer(id int, surname {text})"));
    result.push(format!("{create} {prefix}member(id int, surname {text})"));
    result.push(format!(
        "{create} {prefix}item(id int, name {text}, code {text}, amount int, customer_id int)"
    ));
    for (id, surname) in [(1, "Rossi"), (2, "Ñandú")] {
        result.push(format!(
            "INSERT INTO {prefix}customer VALUES ({id}, {})",
            literal(Some(surname))
        ));
    }
    for (id, surname) in SURNAMES.iter().enumerate() {
        result.push(format!(
            "INSERT INTO {prefix}member VALUES ({id}, {})",
            literal(Some(surname))
        ));
    }
    for ((id, name), (code, amount, customer)) in NAMES.into_iter().zip(ITEMS) {
        result.push(format!(
            "INSERT INTO {prefix}item VALUES ({id}, {}, {}, {amount}, {customer})",
            literal(name),
            literal(code)
        ));
    }
    result
}

/// Python slice semantics over Unicode code points. An index out of range
/// gives None, where Python raises IndexError.
pub fn python_slice(value: Option<&str>, slice: &str) -> Option<String> {
    let chars: Vec<char> = value?.chars().collect();
    let length = chars.len() as i64;
    let content = slice.trim_start_matches('[').trim_end_matches(']');
    let Some((start, stop)) = content.split_once(':') else {
        let index: i64 = content.parse().unwrap();
        let index = if index < 0 { index + length } else { index };
        return usize::try_from(index)
            .ok()
            .and_then(|i| chars.get(i))
            .map(char::to_string);
    };
    let position = |text: &str, default: i64| {
        if text.is_empty() {
            return default;
        }
        let n: i64 = text.parse().unwrap();
        (if n < 0 { n + length } else { n }).clamp(0, length)
    };
    let (start, stop) = (position(start, 0), position(stop, length));
    Some(
        chars
            .iter()
            .skip(start as usize)
            .take((stop - start).max(0) as usize)
            .collect(),
    )
}

pub struct Case {
    pub name: String,
    pub table: &'static str,
    pub options: Vec<(&'static str, String)>,
    pub expected: Vec<Vec<Value>>,
}

impl Case {
    fn new(
        name: &str,
        table: &'static str,
        options: &[(&'static str, &str)],
        expected: Value,
    ) -> Self {
        Self {
            name: name.into(),
            table,
            options: options.iter().map(|(k, v)| (*k, (*v).into())).collect(),
            expected: serde_json::from_value(expected).unwrap(),
        }
    }

    pub fn compile(&self, dialect: &str, schema: &str) -> Res<asqueel::CompiledQuery> {
        let options = self
            .options
            .iter()
            .map(|(key, value)| (*key, value.clone().into()))
            .collect();
        Ok(table(dialect, schema, self.table)?.query(options)?)
    }
}

pub fn cases(dialect: &str) -> Vec<Case> {
    let (item, customer) = ("app.item", "app.customer");
    let char_type = if dialect == "mysql" {
        "char(10)"
    } else {
        "varchar(10)"
    };
    let cast = format!("$id,CAST($amount AS {char_type})[0] AS value");
    let mut cases = vec![
        Case::new(
            "relation",
            item,
            &[
                ("columns", "$id,@customer_id.surname[2:] AS value"),
                ("order_by", "$id"),
            ],
            json!([[1, "ssi"], [2, "ssi"], [3, "ndú"], [4, "ndú"], [5, "ndú"]]),
        ),
        Case::new(
            "function",
            item,
            &[
                ("columns", "$id,UPPER($code)[1:4] AS value"),
                ("order_by", "$id"),
            ],
            json!([[1, "B-0"], [2, ""], [3, null], [4, "D-0"], [5, "B-7"]]),
        ),
        Case::new(
            "formula",
            item,
            &[
                ("columns", "$id,$area,$area[0] AS value"),
                ("order_by", "$id"),
            ],
            json!([
                [1, "AB", "A"],
                [2, "X", "X"],
                [3, null, null],
                [4, "CD", "C"],
                [5, "AB", "A"]
            ]),
        ),
        Case::new(
            "filter",
            item,
            &[("columns", "$id"), ("where", "$code[-4:]='0042'")],
            json!([[4]]),
        ),
        Case::new(
            "ordering",
            item,
            &[
                ("columns", "$id"),
                ("where", "$code IS NOT NULL"),
                ("order_by", "$code[-1] DESC,$id"),
            ],
            json!([[2], [5], [4], [1]]),
        ),
        Case::new(
            "grouping",
            item,
            &[
                ("columns", "$code[:1] AS letter,COUNT(*) AS n"),
                ("where", "$code IS NOT NULL"),
                ("group_by", "$code[:1]"),
                ("order_by", "letter"),
            ],
            json!([["A", 2], ["C", 1], ["X", 1]]),
        ),
        Case::new(
            "having",
            item,
            &[
                ("columns", "$customer_id AS customer"),
                ("group_by", "$customer_id"),
                ("having", "MAX($code)[0]='C'"),
            ],
            json!([[2]]),
        ),
        Case::new(
            "cast",
            item,
            &[("columns", cast.as_str()), ("order_by", "$id")],
            json!([[1, "1"], [2, "2"], [3, "3"], [4, "4"], [5, "5"]]),
        ),
        Case::new(
            "chain",
            item,
            &[
                ("columns", "$id,$code[1:][0] AS value"),
                ("order_by", "$id"),
            ],
            json!([[1, "B"], [2, null], [3, null], [4, "D"], [5, "B"]]),
        ),
        Case::new(
            "literal",
            item,
            &[("columns", "'  a b '[1:-1] AS value"), ("where", "$id=1")],
            json!([[" a b"]]),
        ),
        Case::new(
            "aggregate result",
            customer,
            &[
                ("columns", "$id,@items.max($code)[:2] AS value"),
                ("order_by", "$id"),
            ],
            json!([[1, "X"], [2, "CD"]]),
        ),
        Case::new(
            "aggregate operand",
            customer,
            &[
                ("columns", "$id,@items.min($code[-1:]) AS value"),
                ("order_by", "$id"),
            ],
            json!([[1, "1"], [2, "2"]]),
        ),
        // https://pgexercises.com/questions/string/substr.html
        Case::new(
            "pgexercises substr",
            "app.member",
            &[
                ("columns", "$surname[0:1] AS letter, COUNT(*) AS n"),
                ("group_by", "$surname[0:1]"),
                ("order_by", "letter"),
            ],
            json!([
                ["B", 5],
                ["C", 2],
                ["D", 1],
                ["F", 2],
                ["G", 2],
                ["H", 1],
                ["J", 3],
                ["M", 1],
                ["O", 1],
                ["P", 2],
                ["R", 2],
                ["S", 6],
                ["T", 2],
                ["W", 1]
            ]),
        ),
    ];
    let mut slices: Vec<String> = (-8..=8).map(|i| format!("[{i}]")).collect();
    let bounds = ["", "-9", "-4", "-2", "-1", "0", "1", "2", "3", "9"];
    for start in bounds {
        slices.extend(bounds.iter().map(|stop| format!("[{start}:{stop}]")));
    }
    slices.push("[-99999999999999999999:99999999999999999999]".into());
    for slice in slices {
        let expected: Vec<Value> = NAMES
            .iter()
            .map(|(id, name)| {
                // The last case has bounds outside i64. It selects all the text.
                let value = if slice.len() > 20 {
                    name.map(str::to_owned)
                } else {
                    python_slice(*name, &slice)
                };
                json!([id, value])
            })
            .collect();
        cases.push(Case::new(
            &format!("name{slice}"),
            item,
            &[
                ("columns", format!("$id,$name{slice} AS value").as_str()),
                ("order_by", "$id"),
            ],
            json!(expected),
        ));
    }
    cases
}
