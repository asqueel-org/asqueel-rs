//! The model, the rows and the cases of the grouping tests.
//!
//! `aggregate` computes each expected result in Rust, without SQL.
use asqueel::prelude::*;
use asqueel::{Error, SqlQuery};
use genro_bag::Bag;
use serde_json::json;
use std::collections::BTreeMap;

/// One result row as text. None is a SQL NULL.
pub type Cells = Vec<Option<String>>;

pub struct Sale {
    pub id: i64,
    pub region: Option<&'static str>,
    pub product: Option<&'static str>,
    pub year: i64,
    pub amount: Option<i64>,
    pub invoice: Option<i64>,
}

const fn sale(
    id: i64,
    region: Option<&'static str>,
    product: Option<&'static str>,
    year: i64,
    amount: Option<i64>,
    invoice: Option<i64>,
) -> Sale {
    Sale {
        id,
        region,
        product,
        year,
        amount,
        invoice,
    }
}

/// Rows 1 and 2 are equal except for the key. Row 6 has no invoice.
pub const SALES: &[Sale] = &[
    sale(1, Some("North"), Some("A"), 2024, Some(10), Some(10)),
    sale(2, Some("North"), Some("A"), 2024, Some(10), Some(10)),
    sale(3, Some("North"), Some("B"), 2025, Some(5), Some(11)),
    sale(4, Some("South"), Some("A"), 2024, Some(7), Some(12)),
    sale(5, None, Some("A"), 2025, Some(3), Some(13)),
    sale(6, None, None, 2025, None, None),
    sale(7, Some("South"), None, 2025, Some(20), Some(14)),
    sale(8, None, Some("B"), 2024, None, Some(12)),
];
/// The key and the customer of each invoice.
const INVOICES: &[(i64, Option<i64>)] = &[
    (10, Some(1)),
    (11, Some(2)),
    (12, Some(3)),
    (13, None),
    (14, Some(1)),
];
/// The key and the region of each customer.
const CUSTOMERS: &[(i64, Option<&str>)] = &[(1, Some("East")), (2, None), (3, Some("West"))];

pub fn model(dialect: &str, schema: &str) -> Result<Bag, String> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("grouping", kw! { implementation: dialect })?;
    let mut package = db.package("app", kw! { sqlschema: schema, sqlprefix: false })?;
    let mut customer = package.table("customer", kw! { pkey: "id" })?;
    customer.column("id", kw! { dtype: "I" })?;
    customer.column("region", kw! { dtype: "T" })?;
    let mut invoice = package.table("invoice", kw! { pkey: "id" })?;
    invoice.column("id", kw! { dtype: "I" })?;
    invoice
        .column("customer", kw! { dtype: "I" })?
        .relation("app.customer.id", kw! {})?;
    let mut sale = package.table("sale", kw! { pkey: "id" })?;
    sale.column("id", kw! { dtype: "I" })?;
    sale.column("region", kw! { dtype: "T" })?;
    sale.column("product", kw! { dtype: "T" })?;
    sale.column("year", kw! { dtype: "I" })?;
    sale.column("amount", kw! { dtype: "I" })?;
    sale.column("invoice", kw! { dtype: "I" })?
        .relation("app.invoice.id", kw! { relation_name: "sales" })?;
    let mut booking = package.table("booking", kw! { pkey: "id" })?;
    booking.column("id", kw! { dtype: "I" })?;
    booking.column("facid", kw! { dtype: "I" })?;
    booking.column("starttime", kw! { dtype: "DH" })?;
    booking.column("slots", kw! { dtype: "I" })?;
    model.finish()
}

pub fn table(dialect: &str, schema: &str, name: &str) -> Table {
    let source = model(dialect, schema).unwrap();
    QueryEnvironment::default()
        .table(&source, &format!("app.{name}"))
        .unwrap()
}

fn literal(value: Option<impl std::fmt::Display>) -> String {
    value.map_or("NULL".into(), |value| format!("'{value}'"))
}

/// The CREATE and INSERT statements that all five databases accept.
pub fn script() -> String {
    let mut sql = String::from(
        "CREATE TABLE customer(id integer, region varchar(20));\n\
         CREATE TABLE invoice(id integer, customer integer);\n\
         CREATE TABLE sale(id integer, region varchar(20), product varchar(20), \
         year integer, amount integer, invoice integer);\n",
    );
    for (id, region) in CUSTOMERS {
        sql.push_str(&format!(
            "INSERT INTO customer VALUES ({id}, {});\n",
            literal(*region)
        ));
    }
    for (id, customer) in INVOICES {
        sql.push_str(&format!(
            "INSERT INTO invoice VALUES ({id}, {});\n",
            literal(*customer)
        ));
    }
    for s in SALES {
        sql.push_str(&format!(
            "INSERT INTO sale VALUES ({}, {}, {}, {}, {}, {});\n",
            s.id,
            literal(s.region),
            literal(s.product),
            s.year,
            literal(s.amount),
            literal(s.invoice)
        ));
    }
    sql
}

pub type Dimension = fn(&Sale) -> Option<String>;

pub fn region(s: &Sale) -> Option<String> {
    s.region.map(str::to_owned)
}
pub fn product(s: &Sale) -> Option<String> {
    s.product.map(str::to_owned)
}
pub fn year(s: &Sale) -> Option<String> {
    Some(s.year.to_string())
}
/// The value of `@invoice.@customer.region`.
fn customer_region(s: &Sale) -> Option<String> {
    let (_, customer) = INVOICES.iter().find(|(id, _)| Some(*id) == s.invoice)?;
    let (_, region) = CUSTOMERS.iter().find(|(id, _)| Some(*id) == *customer)?;
    region.map(str::to_owned)
}

/// Each row: the dimensions, one GROUPING flag for each, SUM(amount), COUNT(*).
pub fn aggregate(
    keep: impl Fn(&Sale) -> bool,
    dimensions: &[Dimension],
    sets: &[&[usize]],
) -> Vec<Cells> {
    let rows: Vec<_> = SALES.iter().filter(|s| keep(s)).collect();
    let mut result = Vec::new();
    for set in sets {
        let mut groups: BTreeMap<Cells, (Option<i64>, usize)> = BTreeMap::new();
        if set.is_empty() {
            groups.insert(vec![None; dimensions.len()], (None, 0));
        }
        for row in &rows {
            let key = dimensions
                .iter()
                .enumerate()
                .map(|(i, value)| set.contains(&i).then(|| value(row)).flatten())
                .collect();
            let (total, count) = groups.entry(key).or_insert((None, 0));
            if let Some(amount) = row.amount {
                *total = Some(total.unwrap_or(0) + amount);
            }
            *count += 1;
        }
        for (mut cells, (total, count)) in groups {
            for index in 0..dimensions.len() {
                cells.push(Some(i32::from(!set.contains(&index)).to_string()));
            }
            cells.push(total.map(|n| n.to_string()));
            cells.push(Some(count.to_string()));
            result.push(cells);
        }
    }
    result
}

/// Compile one query of a case.
pub type Build = for<'t> fn(&'t Table) -> Result<SqlQuery<'t>, Error>;

pub struct Case {
    pub name: &'static str,
    pub build: Build,
    pub expected: Vec<Cells>,
    /// True when ORDER BY fixes the complete row order.
    pub ordered: bool,
}

const REPORT: &str = "$region, $product, GROUPING($region) AS no_region, \
     GROUPING($product) AS no_product, SUM($amount) AS total, COUNT(*) AS n";
const RELATED: &str = "@invoice.@customer.region AS area, $product, \
     GROUPING(@invoice.@customer.region) AS no_area, GROUPING($product) AS no_product, \
     SUM($amount) AS total, COUNT(*) AS n";
const RELATED_ORDER: &str = "GROUPING(@invoice.@customer.region), \
     @invoice.@customer.region NULLS FIRST, GROUPING($product), $product NULLS FIRST";

const ROLLUP: &[&[usize]] = &[&[0, 1], &[0], &[]];
const CUBE: &[&[usize]] = &[&[0, 1], &[0], &[1], &[]];

fn all(_: &Sale) -> bool {
    true
}
fn none(_: &Sale) -> bool {
    false
}

/// Sort by GROUPING(first), first NULLS FIRST, GROUPING(second), second NULLS FIRST.
fn by_dimensions(mut rows: Vec<Cells>) -> Vec<Cells> {
    rows.sort_by_key(|r| (r[2].clone(), r[0].clone(), r[3].clone(), r[1].clone()));
    rows
}

fn pick(rows: Vec<Cells>, columns: &[usize]) -> Vec<Cells> {
    rows.into_iter()
        .map(|row| columns.iter().map(|i| row[*i].clone()).collect())
        .collect()
}

pub fn cases() -> Vec<Case> {
    let two: &[Dimension] = &[region, product];
    let related: &[Dimension] = &[customer_region, product];
    let mut found = Vec::new();
    let mut case = |name, build: Build, expected, ordered| {
        found.push(Case {
            name,
            build,
            expected,
            ordered,
        })
    };
    case(
        "rollup",
        |t| Ok(t.sql_query(kw! { columns: REPORT, rollup: "$region, $product" })),
        aggregate(all, two, ROLLUP),
        false,
    );
    case(
        "cube",
        |t| {
            t.sql_query(kw! { columns: REPORT })
                .cube("$region, $product")
        },
        aggregate(all, two, CUBE),
        false,
    );
    case(
        "grouping sets keep repeated sets",
        |t| {
            t.sql_query(kw! {
                columns: "$region, $product, $year, GROUPING($region) AS a, \
                    GROUPING($product) AS b, GROUPING($year) AS c, \
                    SUM($amount) AS total, COUNT(*) AS n"
            })
            .grouping_sets(&["$region, $year", "$product", "", "$product"])
        },
        aggregate(all, &[region, product, year], &[&[0, 2], &[1], &[], &[1]]),
        false,
    );
    case(
        "composite dimension",
        |t| {
            t.sql_query(kw! {
                columns: "$region, $product, $year, GROUPING($region) AS a, \
                    GROUPING($product) AS b, GROUPING($year) AS c, \
                    SUM($amount) AS total, COUNT(*) AS n"
            })
            .rollup("($region, $product), $year")
        },
        aggregate(all, &[region, product, year], &[&[0, 1, 2], &[0, 1], &[]]),
        false,
    );
    case(
        "rollup on a relation path",
        |t| {
            t.sql_query(kw! { columns: RELATED, order_by: RELATED_ORDER })
                .rollup("@invoice.@customer.region, $product")
        },
        by_dimensions(aggregate(all, related, ROLLUP)),
        true,
    );
    case(
        "cube on a relation path",
        |t| {
            t.sql_query(kw! { columns: RELATED, order_by: RELATED_ORDER })
                .cube("@invoice.@customer.region, $product")
        },
        by_dimensions(aggregate(all, related, CUBE)),
        true,
    );
    case(
        "grouping sets on a relation path",
        |t| {
            Ok(t.sql_query(kw! {
                columns: RELATED,
                order_by: RELATED_ORDER,
                grouping_sets: [
                    "@invoice.@customer.region, $product",
                    "@invoice.@customer.region",
                    ""
                ]
            }))
        },
        by_dimensions(aggregate(all, related, ROLLUP)),
        true,
    );
    case(
        "filter, parameters and HAVING",
        |t| {
            t.sql_query(kw! {
                columns: REPORT, where: "$year = :year", having: "COUNT(*) >= :least",
                sqlparams: json!({"year": 2024, "least": 2})
            })
            .cube("$region, $product")
        },
        aggregate(|s| s.year == 2024, two, CUBE)
            .into_iter()
            .filter(|row| row[5].as_deref() >= Some("2"))
            .collect(),
        false,
    );
    case(
        "HAVING on a flag",
        |t| {
            t.sql_query(kw! { columns: REPORT, having: "GROUPING($product) = 1" })
                .rollup("$region, $product")
        },
        aggregate(all, two, &[&[0], &[]]),
        false,
    );
    case(
        "global order and page",
        |t| {
            t.sql_query(kw! {
                columns: REPORT, limit: 4, offset: 2,
                order_by: "GROUPING($region), $region NULLS FIRST, \
                    GROUPING($product), $product NULLS FIRST"
            })
            .rollup("$region, $product")
        },
        by_dimensions(aggregate(all, two, ROLLUP))
            .into_iter()
            .skip(2)
            .take(4)
            .collect(),
        true,
    );
    let mut by_count = aggregate(all, two, &[&[0], &[]]);
    by_count.sort_by_key(|row| (std::cmp::Reverse(row[5].clone()), row[0].clone()));
    case(
        "order by an aggregate that is not projected",
        |t| {
            t.sql_query(kw! {
                columns: "$region", order_by: "COUNT(*) DESC, $region NULLS FIRST"
            })
            .rollup("$region")
        },
        pick(by_count, &[0]),
        true,
    );
    let mut subtotals = pick(aggregate(all, two, &[&[0]]), &[0, 4]);
    subtotals.sort();
    case(
        "query on the report",
        |t| {
            Ok(t.sql_query(kw! { columns: REPORT })
                .cube("$region, $product")?
                .query(kw! {
                    columns: "$region, $total",
                    where: "$no_region = 0 AND $no_product = 1",
                    order_by: "$region NULLS FIRST"
                }))
        },
        subtotals,
        true,
    );
    case(
        "report on a query",
        |t| {
            t.sql_query(kw! {
                columns: "$region, $product, $amount", where: "$year = :year",
                sqlparams: json!({"year": 2025})
            })
            .query(kw! { columns: REPORT })
            .rollup("$region, $product")
        },
        aggregate(|s| s.year == 2025, two, ROLLUP),
        false,
    );
    case(
        "empty input keeps the grand total",
        |t| {
            t.sql_query(kw! { columns: REPORT, where: "$id < 0" })
                .rollup("$region, $product")
        },
        aggregate(none, two, ROLLUP),
        false,
    );
    case(
        "empty input without a grand total",
        |t| {
            t.sql_query(kw! { columns: REPORT, where: "$id < 0" })
                .grouping_sets(&["$region, $product", "$region"])
        },
        Vec::new(),
        false,
    );
    case(
        "grand total without an aggregate",
        |t| {
            t.sql_query(kw! { columns: "'all' AS label" })
                .grouping_sets(&[""])
        },
        vec![vec![Some("all".into())]],
        false,
    );
    case(
        "distinct",
        |t| {
            t.sql_query(kw! { columns: "$region", distinct: true })
                .cube("$region, $product")
        },
        vec![
            vec![None],
            vec![Some("North".into())],
            vec![Some("South".into())],
        ],
        false,
    );
    case(
        "expression as a dimension",
        |t| {
            t.sql_query(kw! {
                columns: "COALESCE($region, '-') AS name, SUM($amount) AS total"
            })
            .rollup("COALESCE($region, '-')")
        },
        pick(
            aggregate(
                all,
                &[|s| Some(s.region.unwrap_or("-").to_owned())],
                &[&[0], &[]],
            ),
            &[0, 2],
        ),
        false,
    );
    case(
        "bit mask of two dimensions",
        |t| {
            t.sql_query(kw! {
                columns: "GROUPING($region, $product) AS mask, SUM($amount) AS total"
            })
            .grouping_sets(&["$region", "$product", ""])
        },
        aggregate(all, two, &[&[0], &[1], &[]])
            .into_iter()
            .map(|row| {
                let mask = match (row[2].as_deref(), row[3].as_deref()) {
                    (Some("0"), _) => "1",
                    (_, Some("0")) => "2",
                    _ => "3",
                };
                vec![Some(mask.into()), row[4].clone()]
            })
            .collect(),
        false,
    );
    found
}

/// Compare the rows. Use multisets when the query does not fix the order.
pub fn check(case: &Case, dialect: &str, mut actual: Vec<Cells>) {
    let mut expected = case.expected.clone();
    if !case.ordered {
        actual.sort();
        expected.sort();
    }
    assert_eq!(actual, expected, "{dialect}: {}", case.name);
}
