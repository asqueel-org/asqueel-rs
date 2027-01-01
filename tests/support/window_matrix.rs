//! Window cases for the compiler tests, the native runs and the SQL generator.
//! Rust predicates over the input rows calculate each expected value. No SQL
//! engine takes part in that calculation.
#![allow(dead_code)]
use asqueel::{prelude::*, CompiledQuery, Error};

pub type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub type Rows = Vec<Vec<Option<f64>>>;
pub const DIALECTS: [&str; 5] = ["postgres", "sqlite", "mysql", "duckdb", "mssql"];

pub fn backend(dialect: &str) -> &'static str {
    match dialect {
        "postgres" => "PostgreSQL",
        "sqlite" => "SQLite",
        "mysql" => "MySQL",
        "duckdb" => "DuckDB",
        "mssql" => "SQL Server",
        other => panic!("unknown dialect {other}"),
    }
}

/// The baseline schemas. The generator and the runner use them too.
pub fn schema(dialect: &str) -> &'static str {
    match dialect {
        "sqlite" | "duckdb" => "main",
        "postgres" => "public",
        "mssql" => "dbo",
        _ => "win",
    }
}

/// The baseline model with one more window formula.
pub fn table(dialect: &str, schema: &str) -> Test<Table> {
    let mut m = ModelBuilder::new();
    let mut db = m.db("win", kw! {implementation:dialect})?;
    let mut p = db.package("app", kw! {sqlschema:schema,sqlprefix:false})?;
    let mut region = p.table("region", kw! {pkey:"id"})?;
    region.column("id", kw! {dtype:"I"})?;
    region.column("area", kw! {dtype:"I"})?;
    let mut customer = p.table("customer", kw! {pkey:"id"})?;
    customer.column("id", kw! {dtype:"I"})?;
    customer
        .column("rid", kw! {dtype:"I"})?
        .relation("app.region.id", kw! {})?;
    customer.column("bonus", kw! {dtype:"I"})?;
    customer.formula_column("boost", "$bonus * 2", kw! {dtype:"I"})?;
    let mut invoice = p.table("invoice", kw! {pkey:"id"})?;
    invoice.column("id", kw! {dtype:"I"})?;
    invoice
        .column("cid", kw! {dtype:"I"})?
        .relation("app.customer.id", kw! {})?;
    invoice.column("stamp", kw! {dtype:"D"})?;
    invoice.column("amount", kw! {dtype:"I"})?;
    invoice.formula_column("net", "$amount * 2", kw! {dtype:"I"})?;
    invoice.formula_column("adjusted", "$net + @cid.boost", kw! {dtype:"I"})?;
    for (name, expression) in [
        (
            "pos",
            "ROW_NUMBER() OVER (PARTITION BY $cid ORDER BY $stamp,$id)",
        ),
        (
            "running",
            "SUM($net) OVER (PARTITION BY @cid.@rid.area ORDER BY $stamp,$id ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW)",
        ),
        (
            "recent",
            "ROW_NUMBER() OVER (PARTITION BY $cid ORDER BY $stamp DESC,$id DESC)",
        ),
    ] {
        invoice.formula_column(name, expression, kw! {dtype:"L"})?;
    }
    Ok(QueryEnvironment::default().table(&m.finish()?, "app.invoice")?)
}

#[derive(Clone, Copy)]
pub struct Invoice {
    pub id: i64,
    pub cid: i64,
    /// A day of January 2025.
    pub day: i64,
    pub amount: Option<i64>,
}

/// The baseline rows. They contain ties, NULL amounts and customers without a region.
pub fn invoices() -> Vec<Invoice> {
    [
        (1, 1, 2, Some(20)),
        (2, 1, 1, Some(10)),
        (3, 1, 1, None),
        (4, 1, 3, Some(40)),
        (5, 2, 1, Some(10)),
        (6, 2, 3, None),
        (7, 2, 2, Some(30)),
        (8, 2, 2, Some(30)),
        (9, 3, 1, Some(20)),
        (10, 3, 2, Some(12)),
        (11, 4, 2, Some(25)),
        (12, 4, 1, Some(5)),
        (13, 5, 1, Some(4)),
        (14, 6, 1, Some(7)),
    ]
    .map(|(id, cid, day, amount)| Invoice {
        id,
        cid,
        day,
        amount,
    })
    .to_vec()
}

/// The area of the region of a customer.
pub fn area(cid: i64) -> Option<i64> {
    match cid {
        1 | 2 | 4 => Some(100),
        3 => Some(200),
        _ => None,
    }
}

pub fn fixture(create: &str) -> Vec<String> {
    let rows = invoices()
        .iter()
        .map(|x| {
            let amount = x.amount.map_or("NULL".into(), |v| v.to_string());
            format!("({},{},'2025-01-{:02}',{amount})", x.id, x.cid, x.day)
        })
        .collect::<Vec<_>>()
        .join(",");
    vec![
        format!("{create} region(id int PRIMARY KEY, area int)"),
        format!("{create} customer(id int PRIMARY KEY, rid int NULL, bonus int)"),
        format!("{create} invoice(id int PRIMARY KEY, cid int, stamp date, amount int NULL)"),
        "INSERT INTO region VALUES (10,100),(20,100),(30,200)".into(),
        "INSERT INTO customer VALUES (1,10,3),(2,20,1),(3,30,4),(4,10,2),(5,NULL,8),(6,NULL,9)"
            .into(),
        format!("INSERT INTO invoice VALUES {rows}"),
    ]
}

pub struct Case {
    pub name: &'static str,
    pub columns: String,
    pub filter: Option<&'static str>,
    pub group: Option<&'static str>,
    /// WHERE of an outer query over the projected values.
    pub outer: Option<&'static str>,
    pub order: &'static str,
    pub expected: Rows,
    /// The exact feature that each dialect rejects.
    pub rejected: Vec<(&'static str, &'static str)>,
}

impl Case {
    fn metric(name: &'static str, expression: &str, value: impl Fn(&Invoice) -> Metric) -> Self {
        let expected = invoices()
            .iter()
            .map(|x| vec![Some(x.id as f64), value(x)])
            .collect();
        Self {
            name,
            columns: format!("$id,{expression} AS metric"),
            filter: None,
            group: None,
            outer: None,
            order: "$id",
            expected,
            rejected: Vec::new(),
        }
    }
    fn reject(mut self, rejected: &[(&'static str, &'static str)]) -> Self {
        self.rejected.extend_from_slice(rejected);
        self
    }

    pub fn compile(&self, table: &Table) -> Result<CompiledQuery, Error> {
        let columns = self.columns.as_str();
        if let Some(outer) = self.outer {
            return table
                .sql_query(kw! {columns:columns})
                .query(kw! {columns:"$id,$metric",r#where:outer,order_by:self.order})
                .compiled();
        }
        if let Some(group) = self.group {
            return table.query(kw! {columns:columns,group_by:group,order_by:self.order});
        }
        match self.filter {
            Some(filter) => table.query(kw! {columns:columns,r#where:filter,order_by:self.order}),
            None => table.query(kw! {columns:columns,order_by:self.order}),
        }
    }

    pub fn rejection(&self, dialect: &str) -> Option<String> {
        self.rejected
            .iter()
            .find(|(name, _)| *name == dialect)
            .map(|(_, feature)| unsupported(dialect, feature))
    }

    /// The same expression as native SQL. It confirms that the engine refuses
    /// the form. A relation path has no native equivalent here.
    pub fn probe(&self) -> Option<String> {
        probe(&self.columns)
    }
}

pub fn unsupported(dialect: &str, feature: &str) -> String {
    format!("{} does not support {feature}", backend(dialect))
}

pub fn probe(columns: &str) -> Option<String> {
    (!columns.contains('@')).then(|| format!("SELECT {} FROM invoice", columns.replace('$', "")))
}

type Metric = Option<f64>;

fn some(value: impl TryInto<i32>) -> Metric {
    value.try_into().ok().map(f64::from)
}
/// The rows of the partition of one customer that satisfy a predicate.
fn peers(x: &Invoice, keep: impl Fn(&Invoice) -> bool) -> Vec<Invoice> {
    let mut rows = invoices();
    rows.retain(|y| y.cid == x.cid && keep(y));
    rows.sort_by_key(time);
    rows
}
fn time(x: &Invoice) -> (i64, i64) {
    (x.day, x.id)
}
fn total(rows: Vec<Invoice>) -> Metric {
    let amounts: Vec<i64> = rows.iter().filter_map(|x| x.amount).collect();
    (!amounts.is_empty())
        .then(|| amounts.iter().sum::<i64>())
        .and_then(some)
}
fn count(rows: Vec<Invoice>) -> Metric {
    some(rows.len())
}
/// The zero-based position in the partition, by date and id.
fn position(x: &Invoice) -> usize {
    peers(x, |y| time(y) < time(x)).len()
}
/// The amount at a position of the partition. A missing row has no amount.
fn amount_at(x: &Invoice, index: usize) -> Metric {
    peers(x, |_| true)
        .get(index)
        .and_then(|y| y.amount)
        .and_then(some)
}
fn rank_by<K: PartialOrd>(x: &Invoice, key: impl Fn(&Invoice) -> K) -> Metric {
    some(1 + peers(x, |y| key(y) < key(x)).len())
}

const NULLS_FIRST: [(&str, &str); 2] = [
    ("mysql", "NULLS FIRST in a window ORDER BY"),
    ("mssql", "NULLS FIRST in a window ORDER BY"),
];
const NULLS_LAST: [(&str, &str); 2] = [
    ("mysql", "NULLS LAST in a window ORDER BY"),
    ("mssql", "NULLS LAST in a window ORDER BY"),
];
const RANGE_OFFSET: (&str, &str) = ("mssql", "RANGE window frames with an offset");
const INTERVAL: (&str, &str) = ("sqlite", "INTERVAL in a window frame");
const GROUPS: [(&str, &str); 2] = [
    ("mysql", "GROUPS window frames"),
    ("mssql", "GROUPS window frames"),
];
const EXCLUDE: [(&str, &str); 2] = [
    ("mysql", "EXCLUDE in a window frame"),
    ("mssql", "EXCLUDE in a window frame"),
];
const FILTER: [(&str, &str); 2] = [("mysql", "FILTER with OVER"), ("mssql", "FILTER with OVER")];

pub fn cases() -> Vec<Case> {
    let w = "PARTITION BY $cid ORDER BY $stamp,$id";
    let mut cases = vec![
        Case::metric(
            "nulls_first_asc",
            "RANK() OVER (PARTITION BY $cid ORDER BY $amount NULLS FIRST)",
            |x| rank_by(x, |y| (y.amount.is_some(), y.amount)),
        )
        .reject(&NULLS_FIRST),
        Case::metric(
            "nulls_last_asc",
            "RANK() OVER (PARTITION BY $cid ORDER BY $amount ASC NULLS LAST)",
            |x| rank_by(x, |y| (y.amount.is_none(), y.amount)),
        )
        .reject(&NULLS_LAST),
        Case::metric(
            "nulls_first_desc",
            "RANK() OVER (PARTITION BY $cid ORDER BY $amount DESC NULLS FIRST)",
            |x| rank_by(x, |y| (y.amount.is_some(), y.amount.map(|v| -v))),
        )
        .reject(&NULLS_FIRST),
        Case::metric(
            "nulls_last_desc",
            "RANK() OVER (PARTITION BY $cid ORDER BY $amount DESC NULLS LAST)",
            |x| rank_by(x, |y| (y.amount.is_none(), y.amount.map(|v| -v))),
        )
        .reject(&NULLS_LAST),
        // The baseline null_order case.
        Case::metric(
            "null_order",
            "ROW_NUMBER() OVER (PARTITION BY $cid ORDER BY $amount NULLS LAST,$id)",
            |x| rank_by(x, |y| (y.amount.is_none(), y.amount, y.id)),
        )
        .reject(&NULLS_LAST),
        // NULL amounts are peers and are not in the range of a number.
        Case::metric(
            "range_number",
            "COUNT(*) OVER (PARTITION BY $cid ORDER BY $amount RANGE BETWEEN 10 PRECEDING AND 10 FOLLOWING)",
            |x| {
                count(peers(x, |y| match (x.amount, y.amount) {
                    (Some(a), Some(b)) => (a - b).abs() <= 10,
                    (a, b) => a.is_none() && b.is_none(),
                }))
            },
        )
        .reject(&[RANGE_OFFSET]),
        Case::metric(
            "range_desc",
            "SUM($amount) OVER (PARTITION BY $cid ORDER BY $id DESC RANGE BETWEEN 1 PRECEDING AND CURRENT ROW)",
            |x| total(peers(x, |y| (x.id..=x.id + 1).contains(&y.id))),
        )
        .reject(&[RANGE_OFFSET]),
        Case::metric(
            "range_interval",
            "SUM($amount) OVER (PARTITION BY $cid ORDER BY $stamp RANGE BETWEEN INTERVAL '1' DAY PRECEDING AND CURRENT ROW)",
            |x| total(peers(x, |y| (x.day - 1..=x.day).contains(&y.day))),
        )
        .reject(&[RANGE_OFFSET, INTERVAL]),
        Case::metric(
            "range_interval_following",
            "SUM($amount) OVER (PARTITION BY $cid ORDER BY $stamp RANGE BETWEEN INTERVAL '1' DAY FOLLOWING AND INTERVAL '2' DAY FOLLOWING)",
            |x| total(peers(x, |y| (x.day + 1..=x.day + 2).contains(&y.day))),
        )
        .reject(&[RANGE_OFFSET, INTERVAL]),
        Case::metric(
            "groups",
            "SUM($amount) OVER (PARTITION BY $cid ORDER BY $stamp GROUPS BETWEEN 1 PRECEDING AND CURRENT ROW)",
            |x| {
                total(peers(x, |y| {
                    let mut days: Vec<_> = peers(x, |z| z.day > y.day && z.day <= x.day)
                        .iter()
                        .map(|z| z.day)
                        .collect();
                    days.dedup();
                    y.day <= x.day && days.len() <= 1
                }))
            },
        )
        .reject(&GROUPS),
        Case::metric("percent_rank", "PERCENT_RANK() OVER (PARTITION BY $cid ORDER BY $stamp)", |x| {
            let others = peers(x, |_| true).len() - 1;
            let before = peers(x, |y| y.day < x.day).len();
            Some(if others == 0 {
                0.0
            } else {
                before as f64 / others as f64
            })
        }),
        Case::metric("cume_dist", "CUME_DIST() OVER (PARTITION BY $cid ORDER BY $stamp)", |x| {
            let through = peers(x, |y| y.day <= x.day).len();
            Some(through as f64 / peers(x, |_| true).len() as f64)
        }),
        // The default frame ends at the current row.
        Case::metric("nth_default", &format!("NTH_VALUE($amount,2) OVER ({w})"), |x| {
            (position(x) >= 1).then(|| amount_at(x, 1)).flatten()
        })
        .reject(&[("mssql", "NTH_VALUE as a window function")]),
        Case::metric(
            "nth_full",
            &format!("NTH_VALUE($amount,2) OVER ({w} ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING)"),
            |x| amount_at(x, 1),
        )
        .reject(&[("mssql", "NTH_VALUE as a window function")]),
        Case::metric(
            "filter",
            &format!("SUM($amount) FILTER (WHERE $amount>=20) OVER ({w})"),
            |x| total(peers(x, |y| time(y) <= time(x) && y.amount >= Some(20))),
        )
        .reject(&FILTER),
        Case::metric(
            "filter_relation",
            "COUNT(*) FILTER (WHERE @cid.@rid.area=100) OVER (PARTITION BY @cid.@rid.area ORDER BY $id)",
            |x| {
                let mut rows = invoices();
                rows.retain(|y| {
                    area(y.cid) == area(x.cid) && area(y.cid) == Some(100) && y.id <= x.id
                });
                count(rows)
            },
        )
        .reject(&FILTER),
        // The frame is empty at the end of each partition.
        Case::metric(
            "rows_following",
            &format!("SUM($amount) OVER ({w} ROWS BETWEEN 1 FOLLOWING AND 2 FOLLOWING)"),
            |x| {
                total(peers(x, |y| {
                    (position(x) + 1..=position(x) + 2).contains(&position(y))
                }))
            },
        ),
        Case::metric("lag_offset", &format!("LAG($amount,2,-1) OVER ({w})"), |x| {
            match position(x).checked_sub(2) {
                Some(index) => amount_at(x, index),
                None => some(-1),
            }
        }),
        // The offset of LAG counts partition rows. It does not use the frame.
        Case::metric(
            "lag_frame",
            &format!("LAG($amount) OVER ({w} ROWS BETWEEN CURRENT ROW AND UNBOUNDED FOLLOWING)"),
            |x| {
                position(x)
                    .checked_sub(1)
                    .and_then(|index| amount_at(x, index))
            },
        )
        .reject(&[("mssql", "a window frame on LAG")]),
        Case::metric(
            "sum_peers",
            "SUM($amount) OVER (PARTITION BY $cid ORDER BY $stamp)",
            |x| total(peers(x, |y| y.day <= x.day)),
        ),
        Case::metric("count_distinct", "COUNT(DISTINCT $amount) OVER (PARTITION BY $cid)", |x| {
            let mut amounts: Vec<_> = peers(x, |_| true).iter().filter_map(|y| y.amount).collect();
            amounts.sort();
            amounts.dedup();
            some(amounts.len())
        })
        .reject(&[
            ("postgres", "DISTINCT in a window aggregate"),
            ("sqlite", "DISTINCT in a window aggregate"),
            ("mysql", "DISTINCT in a window aggregate"),
            ("mssql", "DISTINCT in a window aggregate"),
        ]),
        Case::metric("tile_all", "NTILE(1) OVER ()", |_| some(1))
            .reject(&[("mssql", "NTILE without ORDER BY in OVER")]),
        Case::metric(
            "frame_all",
            "COUNT(*) OVER (PARTITION BY $cid ROWS BETWEEN UNBOUNDED PRECEDING AND UNBOUNDED FOLLOWING)",
            |x| count(peers(x, |_| true)),
        ),
        Case::metric(
            "literal",
            "CASE WHEN MAX('SUM(x) OVER w') OVER ()='SUM(x) OVER w' /* RANK() OVER w */ THEN 1 ELSE 0 END",
            |_| some(1),
        ),
    ];
    type Keep = fn(&Invoice, &Invoice) -> bool;
    let exclusions: [(&'static str, &str, Keep); 4] = [
        ("exclude_row", "CURRENT ROW", |x, y| x.id != y.id),
        ("exclude_group", "GROUP", |x, y| x.day != y.day),
        ("exclude_ties", "TIES", |x, y| {
            x.id == y.id || x.day != y.day
        }),
        ("exclude_none", "NO OTHERS", |_, _| true),
    ];
    for (name, exclusion, keep) in exclusions {
        let expression = format!("SUM($amount) OVER (PARTITION BY $cid ORDER BY $stamp RANGE BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW EXCLUDE {exclusion})");
        cases.push(
            Case::metric(name, &expression, |x| {
                total(peers(x, |y| y.day <= x.day && keep(x, y)))
            })
            .reject(&EXCLUDE),
        );
    }

    let nulls = Case::metric(
        "ignore_nulls",
        &format!("LAST_VALUE($amount) IGNORE NULLS OVER ({w} ROWS BETWEEN UNBOUNDED PRECEDING AND CURRENT ROW)"),
        |x| {
            peers(x, |y| time(y) <= time(x))
                .iter()
                .rev()
                .find_map(|y| y.amount)
                .and_then(some)
        },
    )
    .reject(&[
        ("duckdb","IGNORE NULLS in a window function"),
        ("sqlite", "IGNORE NULLS in a window function"),
        ("mysql", "IGNORE NULLS in a window function"),
    ]);
    cases.push(nulls);

    let mut empty = Case::metric("empty", "COUNT(*) OVER (ORDER BY $id)", |_| None);
    empty.filter = Some("$id<0");
    empty.expected.clear();
    cases.push(empty);

    let mut order = Case::metric("top_level_order", "$amount", |x| x.amount.and_then(some));
    order.order = "RANK() OVER (ORDER BY $cid DESC),$id";
    // The sort is stable, so the rows of one customer stay in id order.
    order
        .expected
        .sort_by_key(|row| -invoices()[row[0].unwrap() as usize - 1].cid);
    cases.push(order);

    let mut formula = Case::metric("latest", "$recent", |_| some(1));
    formula.outer = Some("$metric=1");
    formula.expected.retain(|row| {
        let x = invoices()[row[0].unwrap() as usize - 1];
        peers(&x, |y| time(y) > time(&x)).is_empty()
    });
    cases.push(formula);

    let mut ranked = Case::metric(
        "rank_filter",
        "RANK() OVER (PARTITION BY $cid ORDER BY $stamp)",
        |x| rank_by(x, |y| y.day),
    );
    ranked.outer = Some("$metric<=2");
    ranked.expected.retain(|row| row[1] <= Some(2.0));
    cases.push(ranked);

    // Customer totals are 70, 70, 32, 30, 4 and 7.
    let mut grouped = Case::metric("grouped", "", |_| None);
    grouped.columns = "$cid,RANK() OVER (ORDER BY SUM($amount) DESC) AS metric".into();
    grouped.group = Some("$cid");
    grouped.order = "$cid";
    grouped.expected = [(1, 1), (2, 1), (3, 3), (4, 4), (5, 6), (6, 5)]
        .map(|(cid, rank)| vec![some(cid), some(rank)])
        .to_vec();
    cases.push(grouped);
    cases
}

/// The other forms that one backend refuses: dialect, expression, feature.
pub const REJECTIONS: &[(&str, &str, &str)] = &[
    (
        "postgres",
        "ROW_NUMBER() FILTER (WHERE $id>1) OVER (ORDER BY $id)",
        "FILTER on ROW_NUMBER",
    ),
    (
        "postgres",
        "ARRAY_AGG($id ORDER BY $id) OVER ()",
        "ORDER BY in the arguments of a window aggregate",
    ),
    (
        "postgres",
        "SUM($id) OVER (ORDER BY $stamp RANGE INTERVAL 1 DAY PRECEDING)",
        "INTERVAL with an unquoted value",
    ),
    (
        "postgres",
        "SUM($id) OVER (GROUPS UNBOUNDED PRECEDING)",
        "GROUPS without ORDER BY in OVER",
    ),
    (
        "postgres",
        "NTH_VALUE($id,1) FROM LAST OVER (ORDER BY $id)",
        "FROM LAST in a window function",
    ),
    (
        "sqlite",
        "ROW_NUMBER() FILTER (WHERE $id>1) OVER (ORDER BY $id)",
        "FILTER on ROW_NUMBER",
    ),
    (
        "mysql",
        "GROUP_CONCAT($id) OVER ()",
        "GROUP_CONCAT as a window function",
    ),
    (
        "mysql",
        "NTH_VALUE($id,1) FROM LAST OVER (ORDER BY $id)",
        "FROM LAST in a window function",
    ),
    (
        "mysql",
        "SUM($id) OVER (ORDER BY $stamp RANGE INTERVAL '1 day' PRECEDING)",
        "INTERVAL without a separate unit",
    ),
    (
        "mssql",
        "STRING_AGG('x',',') OVER (ORDER BY $id)",
        "STRING_AGG as a window function",
    ),
    (
        "mssql",
        "ROW_NUMBER() OVER (ORDER BY 1)",
        "an integer constant in a window ORDER BY",
    ),
    (
        "mssql",
        "ROW_NUMBER() OVER (ORDER BY $id ROWS UNBOUNDED PRECEDING)",
        "a window frame on ROW_NUMBER",
    ),
];

/// Invalid on each backend: name, expression, start of the Query message.
pub const INVALID: &[(&str, &str, &str)] = &[
    ("named", "SUM($amount) OVER w", "window w is not declared"),
    (
        "nested_argument",
        "SUM(ROW_NUMBER() OVER (PARTITION BY $cid ORDER BY $stamp,$id)) OVER ()",
        "window functions cannot be nested",
    ),
    (
        "nested_partition",
        "COUNT(*) OVER (PARTITION BY RANK() OVER (ORDER BY $id))",
        "window functions cannot be nested",
    ),
    (
        "nested_aggregate",
        "SUM(RANK() OVER (ORDER BY $id))",
        "window functions cannot be nested",
    ),
    (
        "frame_direction",
        "SUM($amount) OVER (ORDER BY $id ROWS BETWEEN CURRENT ROW AND 1 PRECEDING)",
        "invalid window frame",
    ),
    (
        "frame_start",
        "SUM($amount) OVER (ORDER BY $id ROWS UNBOUNDED FOLLOWING)",
        "invalid window frame",
    ),
    (
        "range_keys",
        "SUM($amount) OVER (ORDER BY $cid,$id RANGE BETWEEN 1 PRECEDING AND CURRENT ROW)",
        "invalid window frame",
    ),
];
