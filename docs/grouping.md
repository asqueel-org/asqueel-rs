# ROLLUP, CUBE and GROUPING SETS

One query can return detail aggregates, subtotals and the grand total.
Use one of these four parameters. They are mutually exclusive.

| Parameter | Value | Sets |
| --- | --- | --- |
| `group_by` | string | One set. The ordinary behavior does not change. |
| `rollup` | string | Each prefix. `$a,$b,$c` gives ABC, AB, A and `()`. |
| `cube` | string | Each combination. N elements give 2^N sets. |
| `grouping_sets` | array of strings | Only the given sets. |

```rust
let report = sale.query(kw! {
    columns: "$region, $product, SUM($amount) AS total, GROUPING($region) AS all_regions",
    rollup: "$region, $product",
    order_by: "GROUPING($region), $region, GROUPING($product), $product"
})?;
```

`SqlQuery` has equivalent methods:

```rust
let base = sale.sql_query(kw! { columns: "$region, SUM($amount) AS total" });
let rollup = base.clone().rollup("$region, $product")?;
let cube = base.clone().cube("$region, $product")?;
let sets = base.grouping_sets(&["$region, $year", "$product", ""])?;
```

A set operation or a CTE has no projection. Call `query()` on it first.
The [example](../examples/grouping.rs) prints the SQL of each dialect.

## Rules

- An empty string in `grouping_sets` is the empty set `()`, the grand total.
  An empty array is an error.
- A repeated set returns its rows again.
- `($a, $b)` is one composite dimension in `rollup` and `cube`.
- A dimension is a `$field`, an `@relation` path or an expression on them.
  Positions, result aliases, comments and `*` are errors.
- A relation path has the same meaning as in `group_by`, with the same joins:
  `rollup: "@invoice.@customer.region, $product"`. A 1:N path follows the
  ordinary compiler rules and gives the same error.
- Rows have no order without `order_by`.
- `count()` counts the report rows. `query()` reads the report as a table.
- The names `rollup`, `cube` and `grouping_sets` are reserved. Put a binding
  with one of these names in `sqlparams`.

## Tell a NULL from a subtotal

An omitted dimension is NULL in the result. A real NULL value looks equal.
`GROUPING($region)` is 1 when the set omits the dimension. It is 0 for a real value.
`GROUPING($region, $product)` is a bit mask. The first argument has the highest bit.

## Dialects

| Dialect | ROLLUP | CUBE | GROUPING SETS |
| --- | --- | --- | --- |
| PostgreSQL, DuckDB, SQL Server | native | native | native |
| MySQL | `WITH ROLLUP`, or rewrite | rewrite | rewrite |
| SQLite | rewrite | rewrite | rewrite |

On SQLite and MySQL the rewrite reads the filtered joins once, in a CTE. One SELECT for
each set aggregates them. `UNION ALL` combines the results. ORDER BY, DISTINCT,
LIMIT and OFFSET apply to the combined rows.

MySQL uses `WITH ROLLUP` for dimensions without parentheses. A second SELECT
gives the grand total, also for an empty input. MySQL uses the rewrite for a
composite dimension, or when the projection or HAVING contains a subquery.

SQL Server gets `GROUPING_ID` for a mask of two or more dimensions.
A native rollup can return no grand total if its input is empty. When a
total is requested, a separate aggregate guarded by `COUNT_BIG(*) = 0`
supplies it. This can read the filtered input a second time. Queries with
no grand total stay native. Explicit SQL in `group_by` keeps native semantics.

## Limits

- `cube` accepts at most 12 elements. A query has at most 4096 sets.
- SQLite and MySQL accept at most 64 sets, because each set is one SELECT.
- `for_update` and numbered rows are not available.
- The standard SQL in `group_by` goes to the database without a rewrite.
  For example, `group_by: "ROLLUP ($a, $b)"` fails on SQLite.

The rewrite has these additional limits:

- A window function in the report is an error. Use `query()` on the report.
- HAVING and sort expressions cannot use a result alias. Repeat the expression.
  A sort key that is only an alias is correct.
- A column that is neither a dimension nor in an aggregate is an error.
  Ordinary SQLite queries accept such a column.
- Custom aggregates are not known. Their columns cause the same error.
  A custom aggregate on a dimension is not detected. Do not use this form.
- An aggregate in a subquery cannot use an outer column.
- A volatile function in a projection runs again in each set.
- SQLite can lose the declared collation of a column in the combined rows.
  Add `COLLATE` to the sort expression if the order depends on it.
- The rewrite needs SQLite 3.39 or later and MySQL 8.0.12 or later.
- With a database driver, a bound parameter in a dimension can fail on the
  native dialects. The ordinary `group_by` has the same limit.

## Tests

`tests/grouping.rs` checks the SQL of all dialects and executes SQLite in
process. `tests/grouping_backends.rs` executes the same cases on five databases.
The [workflow](../.github/workflows/grouping.yml) separates the compile job from
the execution jobs.

The reference case is
[PGExercises: hours booked per month](https://pgexercises.com/questions/aggregates/fachoursbymonth3.html).
The expected results for 2012 are 27 rows with `group_by`, 37 with `rollup` and
40 with `cube`. The grand total is 9,191 slots.
