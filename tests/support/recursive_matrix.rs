//! Recursive relation cases for the compiler tests and the native runs.
//! `reached` walks the input rows in Rust. No SQL engine takes part in the
//! calculation of an expected result.
#![allow(dead_code)]
use asqueel::{prelude::*, CompiledQuery, Error};
use genro_bag::Bag;
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub type Test<T = ()> = Result<T, Box<dyn std::error::Error>>;
pub type Rows = Vec<Vec<Value>>;
pub const DIALECTS: [&str; 5] = ["postgres", "sqlite", "mysql", "duckdb", "mssql"];

/// The runner creates this schema on the shared servers.
pub fn schema(dialect: &str) -> &'static str {
    match dialect {
        "sqlite" | "duckdb" => "main",
        _ => "recursive_25",
    }
}

pub fn model(dialect: &str) -> Result<Bag, String> {
    let mut m = ModelBuilder::new();
    let mut db = m.db("recursive", kw! {implementation:dialect})?;
    let mut p = db.package("app", kw! {sqlschema:schema(dialect),sqlprefix:false})?;

    let mut employee = p.table("employee", kw! {pkey:"id"})?;
    employee.column("id", kw! {dtype:"I"})?;
    employee.column("name", kw! {dtype:"T"})?;
    employee
        .column("manager_id", kw! {dtype:"I"})?
        .relation("app.employee.id", kw! {relation_name:"subordinates"})?;
    employee.column("salary", kw! {dtype:"I"})?;
    employee.recursive_relation("ancestors", kw! {relation:"@manager_id"})?;
    employee.recursive_relation("descendants", kw! {relation:"@subordinates"})?;

    let mut product = p.table(
        "product",
        kw! {pkey:"id",logicalDeletionField:"removed",partition_tenant:"tenant"},
    )?;
    product.column("id", kw! {dtype:"I"})?;
    product.column("code", kw! {dtype:"T"})?;
    product.column("tenant", kw! {dtype:"T"})?;
    product.column("removed", kw! {dtype:"T"})?;
    product.recursive_relation(
        "components",
        kw! {relation:"@bom_rows",through:"@component_id"},
    )?;
    product.virtual_relation(
        "visible_components",
        kw! {relation:"@components",condition:"$removed IS NULL"},
    )?;
    product.virtual_relation(
        "largest",
        kw! {relation:"@components",order_by:"$qty DESC,$id",limit:2},
    )?;
    product.formula_column("parts", "@components.count()", kw! {dtype:"L"})?;

    // The rows can be declared after the product that collects them.
    let mut row = p.table("bom_row", kw! {pkey:"id",logicalDeletionField:"removed"})?;
    row.column("id", kw! {dtype:"I",sqlname:"row_key"})?;
    row.column("parent_id", kw! {dtype:"I"})?
        .relation("app.product.id", kw! {relation_name:"bom_rows"})?;
    row.column("component_id", kw! {dtype:"I"})?
        .relation("app.product.id", kw! {relation_name:"used_in"})?;
    row.column("qty", kw! {dtype:"I"})?;
    row.column("removed", kw! {dtype:"T"})?;

    let mut part = p.table("part", kw! {pkey:"part_key"})?;
    part.column("plant", kw! {dtype:"I"})?;
    part.column("code", kw! {dtype:"A",size:"20"})?;
    part.composite_column("part_key", "plant,code", kw! {})?;
    part.recursive_relation("parts", kw! {relation:"@links",through:"@child_key"})?;
    let mut link = p.table("link", kw! {pkey:"link_key"})?;
    link.column("plant", kw! {dtype:"I"})?;
    link.column("parent", kw! {dtype:"A",size:"20"})?;
    link.column("child", kw! {dtype:"A",size:"20"})?;
    link.column("qty", kw! {dtype:"I"})?;
    link.composite_column("link_key", "plant,parent,child", kw! {})?;
    link.composite_column("parent_key", "plant,parent", kw! {})?
        .relation("app.part.part_key", kw! {relation_name:"links"})?;
    link.composite_column("child_key", "plant,child", kw! {})?
        .relation("app.part.part_key", kw! {relation_name:"used_in"})?;

    let mut node = p.table("node", kw! {pkey:"id"})?;
    node.column("id", kw! {dtype:"I"})?;
    node.column("next_id", kw! {dtype:"I"})?
        .relation("app.node.id", kw! {relation_name:"previous"})?;
    node.recursive_relation("following", kw! {relation:"@next_id"})?;

    let mut tag = p.table("tag", kw! {pkey:"code"})?;
    tag.column("code", kw! {dtype:"A",size:"20"})?;
    tag.column("parent", kw! {dtype:"A",size:"20"})?.relation(
        "app.tag.code",
        kw! {relation_name:"children",insensitive:true},
    )?;
    tag.recursive_relation("below", kw! {relation:"@children"})?;
    m.finish()
}

pub fn table(dialect: &str, name: &str) -> Test<Table> {
    Ok(QueryEnvironment::default().table(&model(dialect)?, name)?)
}

type Employee = (i64, &'static str, Option<i64>, Option<i64>);
/// Two trees, one employee alone, a cycle of two (9, 10) and one of one (11).
pub const EMPLOYEES: &[Employee] = &[
    (1, "Ada", None, Some(100)),
    (2, "Bob", Some(1), Some(80)),
    (3, "Cid", Some(1), Some(70)),
    (4, "Dan", Some(2), Some(50)),
    (5, "Eve", Some(4), None),
    (6, "Fay", None, Some(90)),
    (7, "Gus", Some(6), Some(30)),
    (8, "Hal", None, Some(20)),
    (9, "Ivy", Some(10), Some(60)),
    (10, "Jon", Some(9), Some(65)),
    (11, "Kim", Some(11), Some(55)),
];

type Product = (i64, &'static str, &'static str, Option<&'static str>);
pub const PRODUCTS: &[Product] = &[
    (1, "A", "north", None),
    (2, "B", "south", None),
    (3, "XYZ", "south", None),
    (4, "D", "north", None),
    (5, "E", "south", None),
    (6, "ZZZ", "south", None),
    (7, "P", "south", None),
    (8, "Q", "south", None),
    (9, "M", "north", None),
    (10, "N", "south", None),
    (11, "O", "south", None),
    (12, "R", "south", None),
    (13, "S", "north", None),
    (14, "T", "south", Some("deleted")),
    (15, "U", "north", None),
];

type BomRow = (i64, i64, Option<i64>, i64, Option<&'static str>);
/// id, parent, component, quantity, deletion mark.
pub const BOM_ROWS: &[BomRow] = &[
    // The row to B fails qty>3. The row of B to XYZ passes it.
    (1, 1, Some(2), 2, None),
    (2, 2, Some(3), 5, None),
    // Quantity 4 and component XYZ occur on two different rows.
    (3, 4, Some(5), 4, None),
    (4, 5, Some(3), 2, None),
    (5, 5, Some(6), 10, None),
    // A cycle with an exit to XYZ.
    (6, 7, Some(8), 1, None),
    (7, 8, Some(7), 1, None),
    (8, 8, Some(3), 4, None),
    // A diamond. Row 13 has two paths from M.
    (9, 9, Some(10), 1, None),
    (10, 9, Some(11), 1, None),
    (11, 10, Some(12), 1, None),
    (12, 11, Some(12), 1, None),
    (13, 12, Some(3), 6, None),
    // A row without a component, and a second row for the same component.
    (14, 1, None, 9, None),
    (15, 1, Some(2), 7, None),
    // The path of S goes through a deleted product. One row is deleted.
    (16, 13, Some(14), 1, None),
    (17, 14, Some(3), 8, None),
    (18, 13, Some(6), 3, Some("deleted")),
];

type Link = (i64, &'static str, &'static str, i64);
/// The codes contain the separators of a path. The plants use equal codes.
pub const PARTS: &[(i64, &str)] = &[
    (1, "a/b"),
    (1, "a"),
    (1, "b.c"),
    (1, "it's"),
    (2, "a/b"),
    (2, "a"),
    (2, "b.c"),
];
pub const LINKS: &[Link] = &[
    (1, "a/b", "a", 2),
    (1, "a", "b.c", 3),
    (1, "b.c", "it's", 4),
    (2, "a/b", "a", 5),
    (2, "a", "b.c", 6),
    (2, "b.c", "a/b", 7),
];

/// More levels than the default limit of SQL Server.
pub const DEPTH: i64 = 150;

fn literal(value: Option<impl std::fmt::Display>) -> String {
    value.map_or("NULL".into(), |v| v.to_string())
}

fn text(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// CREATE and INSERT statements. The names need no quotes on any engine.
pub fn fixture(dialect: &str) -> Vec<String> {
    let s = schema(dialect);
    let insert =
        |name: &str, rows: Vec<String>| format!("INSERT INTO {s}.{name} VALUES {}", rows.join(","));
    vec![
        format!("CREATE TABLE {s}.employee(id int PRIMARY KEY, name varchar(20), manager_id int, salary int)"),
        format!("CREATE TABLE {s}.product(id int PRIMARY KEY, code varchar(20), tenant varchar(20), removed varchar(20))"),
        format!("CREATE TABLE {s}.bom_row(row_key int PRIMARY KEY, parent_id int, component_id int, qty int, removed varchar(20))"),
        format!("CREATE TABLE {s}.part(plant int, code varchar(20), PRIMARY KEY(plant,code))"),
        format!("CREATE TABLE {s}.link(plant int, parent varchar(20), child varchar(20), qty int, PRIMARY KEY(plant,parent,child))"),
        format!("CREATE TABLE {s}.node(id int PRIMARY KEY, next_id int)"),
        format!("CREATE TABLE {s}.tag(code varchar(20) PRIMARY KEY, parent varchar(20))"),
        insert("employee", EMPLOYEES.iter().map(|(id, name, manager, salary)| {
            format!("({id},{},{},{})", text(name), literal(*manager), literal(*salary))
        }).collect()),
        insert("product", PRODUCTS.iter().map(|(id, code, tenant, removed)| {
            format!("({id},{},{},{})", text(code), text(tenant), literal(removed.map(text)))
        }).collect()),
        insert("bom_row", BOM_ROWS.iter().map(|(id, parent, component, qty, removed)| {
            format!("({id},{parent},{},{qty},{})", literal(*component), literal(removed.map(text)))
        }).collect()),
        insert("part", PARTS.iter().map(|(plant, code)| format!("({plant},{})", text(code))).collect()),
        insert("link", LINKS.iter().map(|(plant, parent, child, qty)| {
            format!("({plant},{},{},{qty})", text(parent), text(child))
        }).collect()),
        insert("node", (1..=DEPTH).map(|id| {
            format!("({id},{})", literal((id < DEPTH).then_some(id + 1)))
        }).collect()),
        insert("tag", ["('Root',NULL)", "('Mid','ROOT')", "('Leaf','mid')"].map(String::from).to_vec()),
    ]
}

pub fn teardown(dialect: &str) -> Vec<String> {
    [
        "employee", "product", "bom_row", "part", "link", "node", "tag",
    ]
    .iter()
    .map(|name| format!("DROP TABLE {}.{name}", schema(dialect)))
    .collect()
}

/// The indexes of the rows that one or more steps reach, each one once.
fn reached(first: Vec<usize>, next: impl Fn(usize) -> Vec<usize>) -> BTreeSet<usize> {
    let mut found = BTreeSet::new();
    let mut pending = first;
    while let Some(row) = pending.pop() {
        if found.insert(row) {
            pending.extend(next(row));
        }
    }
    found
}

fn matching<T>(rows: &[T], test: impl Fn(&T) -> bool) -> Vec<usize> {
    (0..rows.len()).filter(|i| test(&rows[*i])).collect()
}

fn descendants(id: i64) -> Vec<&'static Employee> {
    let below = |id: i64| matching(EMPLOYEES, |e| e.2 == Some(id));
    reached(below(id), |i| below(EMPLOYEES[i].0))
        .into_iter()
        .map(|i| &EMPLOYEES[i])
        .collect()
}

fn ancestors(employee: &Employee) -> Vec<&'static Employee> {
    let above = |e: &Employee| matching(EMPLOYEES, |m| e.2 == Some(m.0));
    reached(above(employee), |i| above(&EMPLOYEES[i]))
        .into_iter()
        .map(|i| &EMPLOYEES[i])
        .collect()
}

pub fn components(product: i64) -> Vec<&'static BomRow> {
    let rows = |id: i64| matching(BOM_ROWS, |row| row.1 == id);
    reached(rows(product), |i| BOM_ROWS[i].2.map_or(vec![], rows))
        .into_iter()
        .map(|i| &BOM_ROWS[i])
        .collect()
}

fn parts(plant: i64, code: &str) -> Vec<&'static Link> {
    let rows = |code: &str| matching(LINKS, |l| l.0 == plant && l.1 == code);
    reached(rows(code), |i| rows(LINKS[i].2))
        .into_iter()
        .map(|i| &LINKS[i])
        .collect()
}

/// SUM of no value is NULL.
fn sum(values: impl Iterator<Item = Option<i64>>) -> Value {
    values
        .flatten()
        .fold(None, |total: Option<i64>, v| Some(total.unwrap_or(0) + v))
        .map_or(Value::Null, Value::from)
}

fn live() -> impl Iterator<Item = &'static Product> {
    PRODUCTS.iter().filter(|p| p.3.is_none())
}

fn codes(test: impl Fn(&Product) -> bool) -> Rows {
    let mut codes: Vec<_> = live().filter(|p| test(p)).map(|p| p.1).collect();
    codes.sort_unstable();
    codes.into_iter().map(|code| vec![json!(code)]).collect()
}

const XYZ: i64 = 3;

fn contains(product: i64, minimum: i64) -> bool {
    components(product)
        .iter()
        .any(|row| row.2 == Some(XYZ) && row.3 > minimum)
}

pub struct Case {
    pub name: &'static str,
    pub table: &'static str,
    pub build: fn(&Table) -> Result<CompiledQuery, Error>,
    pub expected: Rows,
}

const QUALIFIED: &str = "@components.exists(@component_id.code=:code AND $qty>:minimum)";

pub fn cases() -> Vec<Case> {
    let mut largest: Vec<Vec<Value>> = Vec::new();
    for product in live() {
        let mut rows = components(product.0);
        rows.sort_by_key(|row| (-row.3, row.0));
        rows.truncate(2);
        largest.push(vec![
            json!(product.1),
            json!(rows.len()),
            sum(rows.iter().map(|row| Some(row.3))),
        ]);
    }
    largest.sort_by_key(|row| row[0].as_str().unwrap().to_owned());
    let mut ranked: Vec<_> = EMPLOYEES
        .iter()
        .map(|e| (descendants(e.0).len(), e.0))
        .collect();
    ranked.sort_by_key(|(count, id)| (std::cmp::Reverse(*count), *id));
    vec![
        Case {
            name: "filtered_recursive_collection",
            table: "app.employee",
            build: |t| {
                t.query(kw! {
                    columns:"$id,@descendants.@($salary>:cut).aggregate(count() AS n, sum($salary) AS total)",
                    cut:60,order_by:"$id"
                })
            },
            expected: EMPLOYEES
                .iter()
                .map(|e| {
                    let team = descendants(e.0);
                    let salaries = team.iter().filter_map(|s| s.3).filter(|v| *v > 60);
                    vec![
                        json!(e.0),
                        json!(salaries.clone().count()),
                        sum(salaries.map(Some)),
                    ]
                })
                .collect(),
        },
        Case {
            name: "organization_chart",
            table: "app.employee",
            build: |t| {
                t.query(kw! {
                    columns:"$name,@subordinates.count() AS direct_reports,\
                             @descendants.count() AS team_size,\
                             @descendants.sum($salary) AS team_cost,\
                             @ancestors.count() AS levels",
                    order_by:"$id"
                })
            },
            expected: EMPLOYEES
                .iter()
                .map(|e| {
                    let team = descendants(e.0);
                    vec![
                        json!(e.1),
                        json!(matching(EMPLOYEES, |s| s.2 == Some(e.0)).len()),
                        json!(team.len()),
                        sum(team.iter().map(|s| s.3)),
                        json!(ancestors(e).len()),
                    ]
                })
                .collect(),
        },
        Case {
            name: "climb_to_a_name",
            table: "app.employee",
            build: |t| {
                t.query(kw! {
                    columns:"$name",where:"@ancestors.exists($name=:boss)",
                    boss:"Ada",order_by:"$id"
                })
            },
            expected: ["Bob", "Cid", "Dan", "Eve"]
                .map(|name| vec![json!(name)])
                .to_vec(),
        },
        Case {
            name: "largest_teams",
            table: "app.employee",
            build: |t| {
                t.query(kw! {
                    columns:"$id",order_by:"@descendants.count() DESC,$id",limit:3,offset:1
                })
            },
            expected: ranked[1..4].iter().map(|(_, id)| vec![json!(id)]).collect(),
        },
        Case {
            name: "one_row_above_three",
            table: "app.product",
            build: |t| {
                t.query(kw! {columns:"$code",where:QUALIFIED,code:"XYZ",minimum:3,order_by:"$code"})
            },
            // Literal answer: D and E have no single row for XYZ above 3.
            expected: ["A", "B", "M", "N", "O", "P", "Q", "R", "S"]
                .map(|code| vec![json!(code)])
                .to_vec(),
        },
        Case {
            name: "one_row_above_five",
            table: "app.product",
            build: |t| {
                t.query(kw! {columns:"$code",where:QUALIFIED,code:"XYZ",minimum:5,order_by:"$code"})
            },
            expected: codes(|p| contains(p.0, 5)),
        },
        Case {
            name: "one_row_above_one",
            table: "app.product",
            build: |t| {
                t.query(kw! {columns:"$code",where:QUALIFIED,code:"XYZ",minimum:1,order_by:"$code"})
            },
            expected: codes(|p| contains(p.0, 1)),
        },
        Case {
            name: "conditions_on_separate_rows",
            table: "app.product",
            build: |t| {
                t.query(kw! {
                    columns:"$code",
                    where:"@components.exists(@component_id.code='XYZ') AND @components.exists($qty>3) \
                           AND NOT @components.exists(@component_id.code='XYZ' AND $qty>3)",
                    order_by:"$code"
                })
            },
            expected: vec![vec![json!("D")], vec![json!("E")]],
        },
        Case {
            name: "distinct_rows_in_aggregates",
            table: "app.product",
            build: |t| {
                t.query(kw! {
                    columns:"$code,@components.count() AS n,@components.sum($qty) AS total,\
                             @components.exists($qty>5) AS large",
                    order_by:"$code"
                })
            },
            expected: codes(|_| true)
                .into_iter()
                .map(|mut row| {
                    let product = PRODUCTS.iter().find(|p| row[0] == p.1).unwrap();
                    let rows = components(product.0);
                    row.push(json!(rows.len()));
                    row.push(sum(rows.iter().map(|r| Some(r.3))));
                    row.push(json!(i32::from(rows.iter().any(|r| r.3 > 5))));
                    row
                })
                .collect(),
        },
        Case {
            name: "empty_chains",
            table: "app.product",
            build: |t| {
                t.query(kw! {columns:"$code",where:"NOT @components.exists()",order_by:"$code"})
            },
            expected: codes(|p| components(p.0).is_empty()),
        },
        Case {
            name: "deleted_owner_on_request",
            table: "app.product",
            build: |t| {
                t.query(kw! {
                    columns:"$code",where:QUALIFIED,code:"XYZ",minimum:7,
                    excludeLogicalDeleted:false,order_by:"$code"
                })
            },
            expected: vec![vec![json!("S")], vec![json!("T")]],
        },
        Case {
            name: "deleted_rows_as_in_a_direct_collection",
            table: "app.product",
            build: |t| {
                t.query(kw! {
                    columns:"@bom_rows.count() AS direct,@components.count() AS n,\
                             @visible_components.count() AS visible",
                    where:"$code='S'"
                })
            },
            expected: vec![vec![json!(2), json!(3), json!(2)]],
        },
        Case {
            name: "partition_of_the_owner",
            table: "app.product",
            build: |t| {
                t.update_env(kw! {current_tenant:"north"});
                t.query(kw! {columns:"$code",where:QUALIFIED,code:"XYZ",minimum:3,order_by:"$code"})
            },
            expected: codes(|p| p.2 == "north" && contains(p.0, 3)),
        },
        Case {
            name: "row_count",
            table: "app.product",
            build: |t| {
                t.sql_query(
                    kw! {columns:"$code",where:QUALIFIED,sqlparams:kw!{code:"XYZ",minimum:3}},
                )
                .count()
            },
            expected: vec![vec![json!(live().filter(|p| contains(p.0, 3)).count())]],
        },
        Case {
            name: "limited_virtual_collection",
            table: "app.product",
            build: |t| {
                t.query(kw! {
                    columns:"$code,@largest.count() AS n,@largest.sum($qty) AS total",
                    order_by:"$code"
                })
            },
            expected: largest,
        },
        Case {
            name: "selected_row",
            table: "app.product",
            build: |t| {
                t.query(kw! {
                    columns:"$code,@components.@max($qty).qty AS top",
                    where:"$id IN (1,9,15)",order_by:"$code"
                })
            },
            expected: vec![
                vec![json!("A"), json!(9)],
                vec![json!("M"), json!(6)],
                vec![json!("U"), Value::Null],
            ],
        },
        Case {
            name: "nested_recursion_from_a_row",
            table: "app.bom_row",
            build: |t| {
                t.query(kw! {
                    columns:"$id,@parent_id.@components.count() AS siblings,@component_id.parts AS below",
                    where:"@component_id.@components.exists(@component_id.@components.exists())",
                    order_by:"$id"
                })
            },
            expected: BOM_ROWS
                .iter()
                .filter(|row| row.4.is_none())
                .filter(|row| {
                    row.2.is_some_and(|id| {
                        components(id)
                            .iter()
                            .any(|r| r.2.is_some_and(|next| !components(next).is_empty()))
                    })
                })
                .map(|row| {
                    vec![
                        json!(row.0),
                        json!(components(row.1).len()),
                        json!(components(row.2.unwrap()).len()),
                    ]
                })
                .collect(),
        },
        Case {
            name: "window_over_the_owners",
            table: "app.employee",
            build: |t| {
                t.query(kw! {
                    columns:"$id,ROW_NUMBER() OVER (ORDER BY $id DESC) AS pos,@ancestors.count() AS levels",
                    where:"$id<=3",order_by:"$id"
                })
            },
            expected: vec![
                vec![json!(1), json!(3), json!(0)],
                vec![json!(2), json!(2), json!(1)],
                vec![json!(3), json!(1), json!(1)],
            ],
        },
        Case {
            name: "query_on_a_query",
            table: "app.product",
            build: |t| {
                t.sql_query(kw! {columns:"$id,$code,@components.count() AS n"})
                    .query(kw! {columns:"$code,$n,@components.sum($qty) AS total",where:"$n>3",order_by:"$code"})
                    .compiled()
            },
            expected: codes(|p| components(p.0).len() > 3)
                .into_iter()
                .map(|mut row| {
                    let product = PRODUCTS.iter().find(|p| row[0] == p.1).unwrap();
                    let rows = components(product.0);
                    row.push(json!(rows.len()));
                    row.push(sum(rows.iter().map(|r| Some(r.3))));
                    row
                })
                .collect(),
        },
        Case {
            name: "shared_cte_and_union",
            table: "app.product",
            build: |t| {
                let read = t
                    .sql_query(kw! {columns:"$code",where:"@components.exists($qty>=:low)",sqlparams:kw!{low:8}})
                    .cte("large", None)?;
                let empty = t.sql_query(kw! {columns:"$code",where:"NOT @components.exists()"});
                read.clone()
                    .union_all(read)?
                    .union_all(empty)?
                    .query(kw! {columns:"$code",order_by:"$code"})
                    .compiled()
            },
            expected: {
                let large = codes(|p| components(p.0).iter().any(|r| r.3 >= 8));
                let mut rows =
                    [large.clone(), large, codes(|p| components(p.0).is_empty())].concat();
                rows.sort_by_key(|row| row[0].as_str().unwrap().to_owned());
                rows
            },
        },
        Case {
            name: "composite_keys",
            table: "app.part",
            build: |t| {
                t.query(kw! {
                    columns:"$plant,$code,@parts.count() AS n,@parts.sum($qty) AS total,\
                             @parts.exists(@child_key.code=:last) AS found",
                    last:"it's",order_by:"$plant,@parts.count() DESC,$code"
                })
            },
            // Plant 1 is a chain. Plant 2 is a cycle: each part reaches all the links.
            expected: vec![
                vec![json!(1), json!("a/b"), json!(3), json!(9), json!(1)],
                vec![json!(1), json!("a"), json!(2), json!(7), json!(1)],
                vec![json!(1), json!("b.c"), json!(1), json!(4), json!(1)],
                vec![json!(1), json!("it's"), json!(0), Value::Null, json!(0)],
                vec![json!(2), json!("a"), json!(3), json!(18), json!(0)],
                vec![json!(2), json!("a/b"), json!(3), json!(18), json!(0)],
                vec![json!(2), json!("b.c"), json!(3), json!(18), json!(0)],
            ],
        },
        Case {
            name: "more_than_one_hundred_levels",
            table: "app.node",
            build: |t| {
                t.query(kw! {
                    columns:"$id,@following.count() AS n",where:"$id IN (1,2,150)",order_by:"$id"
                })
            },
            expected: vec![
                vec![json!(1), json!(DEPTH - 1)],
                vec![json!(2), json!(DEPTH - 2)],
                vec![json!(DEPTH), json!(0)],
            ],
        },
        Case {
            name: "insensitive_relation",
            table: "app.tag",
            build: |t| t.query(kw! {columns:"$code,@below.count() AS n",order_by:"$code"}),
            expected: vec![
                vec![json!("Leaf"), json!(0)],
                vec![json!("Mid"), json!(1)],
                vec![json!("Root"), json!(2)],
            ],
        },
    ]
}
