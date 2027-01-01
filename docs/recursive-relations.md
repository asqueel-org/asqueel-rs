# Recursive relations

A recursive relation collects the rows that one or more steps of a relation path reach.
Declare it on the starting table with `recursive_relation(name, relation, through)`.
Asqueel builds the recursive CTE from the model. The model contains no SQL and the database needs no view.

## Declare the relation

An organization chart uses one table. `relation` leads back to that table:

```rust
let mut employee = app.table("employee", kw! {pkey:"id"})?;
employee.column("id", kw! {dtype:"I"})?;
employee.column("salary", kw! {dtype:"I"})?;
employee.column("manager_id", kw! {dtype:"I"})?
    .relation("employee.id", kw! {relation_name:"subordinates"})?;
employee.recursive_relation("ancestors", kw! {relation:"@manager_id"})?;
employee.recursive_relation("descendants", kw! {relation:"@subordinates"})?;
```

A bill of materials uses two tables. `relation` collects the rows of one level.
`through` goes from a collected row to the next product:

```rust
product.recursive_relation(
    "components",
    kw! {relation:"@bom_rows", through:"@component_id"},
)?;
```

The `asqueel!` macro accepts the same declaration as `recursiveRelation {name:"components",relation:"@bom_rows",through:"@component_id"}`.

| Option | Meaning |
| --- | --- |
| `relation` | Required. The path to the rows of each level. Only its last step can reach many rows. |
| `through` | The path from a collected row to the next record of the starting table. Each step must reach one record. Omit it when `relation` leads to the starting table. |
| `name_long`, `name_short`, `comment` | Labels and description. |

## Read the collection

Use `exists`, `count`, `sum` and the other collection operations:

```rust
let products = product.query(kw! {
    columns: "$code,@components.count() AS parts,@components.sum($qty) AS total",
    where: "@components.exists(@component_id.code=:code AND $qty>:minimum)",
    code: "XYZ",
    minimum: 3,
})?;
```

All the conditions of one call apply to the same collected row.
They apply after the traversal: a row with `qty` 2 does not stop the search below its component.

The relation can be the base of a virtual relation, which adds a condition, an order or a limit:

```rust
product.virtual_relation("largest", kw! {relation:"@components",order_by:"$qty DESC,$id",limit:2})?;
```

A direct projection such as `@components.qty` gives an error. There is no implicit list of the collected rows.

## Rules

These rules are provisional. Issue #25 does not define them.

- **Root.** The owner row is not in the collection. A cycle that leads back to it adds it.
- **Depth.** The first level has depth 1. There is no maximum depth and no depth field.
- **Repeated rows.** Each collected row occurs once for an owner, for any number of paths. `count` and `sum` read it once.
- **Quantities.** `sum($qty)` adds the quantities of the rows. It does not multiply them along the path.
- **Cycles.** A row that the traversal already collected stops that path.
- **Empty chains.** `count` gives 0, `sum` gives NULL and `exists` gives false.
- **Policies.** Partition, draft and logical deletion policies filter the rows of the main query. They do not filter the collected rows or the traversal, as in the other collections. Add a condition to exclude collected rows.

## Errors

`ModelBuilder::finish()` checks each recursive relation. These declarations give an error:

- An unknown relation, a virtual relation or a field in a path.
- A step that reaches many rows, except the last step of `relation`.
- A complete step that does not return to the starting table.
- A collected table without a primary key.
- A relation with `cnd`, `join_on` or `between`, or in another database store.
- The name of a different relation of the same table.

`Table::from_source` does not run this check. A query that uses an invalid relation gives the same error.

## SQL by dialect

MySQL uses a top-level recursive CTE with owner keys and UNION DISTINCT to keep roots separate and stop cycles.

PostgreSQL, SQLite and DuckDB receive a `WITH RECURSIVE` inside the predicate.
It starts from one owner row and uses `UNION`, which removes repeated rows and ends a cycle.

SQL Server accepts `WITH` only at the start of the statement, and only `UNION ALL` in the recursive part.
Asqueel puts one CTE for each recursive relation before the user CTEs.
The CTE keeps the path of the visited keys to stop a cycle.
The statement ends with `OPTION (MAXRECURSION 0)`.

Limits:

- **SQL Server cost.** The CTE starts from all the owners and enumerates each path. A graph with many alternative paths can produce many intermediate rows.
- **SQL Server statement.** Do not put the generated SQL inside a subquery or a view: `WITH` and `OPTION` belong to the complete statement.
- **MySQL depth.** The server stops at `cte_max_recursion_depth`, 1000 by default. Asqueel does not change this setting.
- **Python and JavaScript.** They do not have this declaration. The element is in [rust-extensions.json](../grammar/rust-extensions.json), so the [Python export](../grammar/configuration-grammar.json) stays equal to its source.

## Checks

`cargo test --test recursive_relations` checks the declaration, the SQL form for five dialects and the rows on SQLite.
`cargo run --example recursive_matrix` writes the same cases as JSON. `tests/seven_native.py` runs them on five engines in CI.
The expected rows come from a traversal in Rust or from literal values, not from an engine.
