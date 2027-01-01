# Window functions

Write a window with the standard SQL syntax in `columns`, in `order_by` or in a `formula_column`.
Asqueel resolves fields, formulas and relation paths inside it.
The backend receives the same functions, frames and clauses.

```rust
let ranked = invoices.sql_query(kw! {
    columns: "$id,$cid,RANK() OVER (PARTITION BY $cid ORDER BY $stamp DESC) AS place"
});
let latest = ranked
    .query(kw! {columns: "$id,$cid", r#where: "$place=1", order_by: "$id"})
    .compiled()?;
```

A window runs after GROUP BY, so `RANK() OVER (ORDER BY SUM($amount) DESC)` is valid in a grouped query.

## Invalid expressions

These expressions return `Error::Query` on each dialect:

- A window in WHERE, GROUP BY, HAVING or a JOIN condition. A formula that contains a window has the same limit.
- A window directly inside another window, or inside an aggregate.
- `OVER name` without a `WINDOW` definition in the same SELECT. Asqueel has no option for named windows.
- A frame with incorrect bounds, for example `ROWS UNBOUNDED FOLLOWING`.
- A `RANGE` offset without exactly one ORDER BY expression.
- The output name of a window in WHERE, GROUP BY or HAVING of the same query.

To filter a window, project it and use an outer query.
To nest windows, project the inner window and use it in an outer query.

## Support by dialect

"Native" means that Asqueel sends the clause without changes.
"Error" means `Error::UnsupportedFeature` before execution.
The message contains the backend and the feature, for example `SQL Server does not support GROUPS window frames`.
Asqueel does not emulate a window clause.

| Form | PostgreSQL | SQLite | MySQL | DuckDB | SQL Server |
| --- | --- | --- | --- | --- | --- |
| `NULLS FIRST/LAST` in OVER | Native | Native | Error | Native | Error |
| `RANGE` with a numeric offset | Native | Native | Native | Native | Error |
| `RANGE` with `INTERVAL '1' DAY` | Native | Error | Native | Native | Error |
| `GROUPS` | Native | Native | Error | Native | Error |
| `EXCLUDE` | Native | Native | Error | Native | Error |
| Aggregate `FILTER` with OVER | Native | Native | Error | Native | Error |
| `PERCENT_RANK`, `CUME_DIST` | Native | Native | Native | Native | Native |
| `NTH_VALUE` | Native | Native | Native | Native | Error |
| `IGNORE NULLS` after the arguments | Native (19) | Error | Error | Error | Native (2022) |
| `DISTINCT` in a window aggregate | Error | Error | Error | Native | Error |
| Frame without ORDER BY | Native | Native | Native | Native | Entire partition only |

PostgreSQL also requires ORDER BY for `GROUPS`.
It rejects `FILTER` on a function that is not an aggregate, and so does SQLite.
SQL Server also requires ORDER BY for ranking, `LAG`, `LEAD`, `FIRST_VALUE` and `LAST_VALUE`.
It rejects a frame on ranking functions, `LAG` and `LEAD`.

The table contains the compiler rules. `HANDOFF.md` lists the native runs that must confirm them.

## Semantics

- The default frame with ORDER BY includes the peers of the current row.
- With the default frame, `NTH_VALUE` cannot read a row after the current peers. Use a full frame to read the full partition.
- The offset of `LAG` and `LEAD` counts partition rows. It does not use the frame.
- In a `RANGE` frame with a numeric offset, rows with a NULL key have only NULL peers.
- Add a unique key to ORDER BY for a deterministic `ROW_NUMBER` or `ROWS` frame.

## Limits

- The compiler does not check argument types, or functions that it does not know.
- The compiler does not know the server version. It uses the rules of PostgreSQL 19, SQLite 3.46, MySQL 8.4, DuckDB 2.0 and SQL Server 2022.
- SQLite keeps dates as text. A numeric `RANGE` offset over such a column returns only the peers.
- `IGNORE NULLS` is not available directly in the top-level `order_by`. Project the window and sort by its name.
- The check of output names stops when the query has joins, because a joined table can supply the name.

## Native matrix

This command writes the SQL and the expected results for five engines:

```sh
cargo run --example window_matrix > window_matrix.json
```

Each dialect has `setup` statements and `cases`. The `expect` field selects the check:

| `expect` | Check |
| --- | --- |
| `rows` | Execute `sql`. Compare the ordered rows with `rows`, as numbers with a tolerance of 0.00005. |
| `rejected` | `error` is equal to `message`. The engine refuses `probe`, if it is not null. |
| `invalid` | `error` starts with `message`. The engine refuses `probe`. |

If an engine accepts a `probe`, the compiler rejects too much and its rule must change.
