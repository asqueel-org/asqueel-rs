# Inline filters, aggregates and their order

`@(...)` after a relation restricts its rows for each parent. The query keeps
one output row for each parent. The operator immediately after `@(...)` decides
what it reads.

| Next operator | Input |
| --- | --- |
| A field, or another relation | One selected row |
| `sum`, `avg`, `min`, `max`, `count` | All the matching rows |
| `aggregate(...)` | All the matching rows |

```text
@invoices.@($balance>0).number
@invoices.@($balance>0).sum($balance)
@invoices.@($balance>0).count()
@invoices.@($balance>0, order_by=$date DESC, limit=3).sum($balance)
@descendants.@($memid IN :ids, order_by=$memid).aggregate(sum($memid, ', ') AS members)
```

The first query reads the number of one invoice, as before. `@min` and `@max`
always select one row.

## Options

- The condition can use fields of the relation, query parameters and nested
  collections. `#THIS` is the row that owns the collection.
- `order_by` puts NULL last. The primary key resolves ties. The order applies to
  `limit`. Without an `order_by=` in `aggregate`, it also sorts the items of a
  text `sum`, `to_json` and `to_xml`.
- `limit` is a positive integer literal. It applies to each parent. Without
  `limit`, the aggregate reads all the matching rows.
- `limit=1` aggregates the row that a field would read with the same options.

An empty `@()` keeps all the rows of the relation.

## Sequence

1. Apply the condition, order and limit of the model relation.
2. Apply the inline condition.
3. Apply the inline order and limit.
4. Apply the `order_by=` of `aggregate`.
5. Compute the measures.

An inline limit cannot give more rows than the model limit. Without an inline
order, an inline limit uses the order of the relation.

If no row matches, `count` gives 0 and the numeric measures give NULL. A text
`sum` gives an empty string and `to_json` gives an empty list.

A filter on the parent query does not restrict the aggregate. For example,
`where: "@descendants.exists($memid IN :ids)"` selects the ancestors. Without the
inline filter, their aggregate also contains the other descendants.

## Measures

Each measure gives one column. Its optional `AS` follows the call.

```text
@invoices.aggregate(sum($net) AS net, sum($tax) AS tax, count() AS n)
@products.aggregate(sum($name, ', ') AS products)
```

- `sum`, `avg`, `min` and `max` with one argument are numeric or native
  aggregates. `sum($name)` does not concatenate texts.
- `sum(expression, separator)` gives a text. It is available only in
  `aggregate`. The separator can be a literal, a parameter or a text expression.
- NULL gives an empty text at its position. Use standard expressions for
  another text: `COALESCE($name, '-')` for NULL only, or
  `COALESCE(NULLIF($name, ''), '-')` for NULL and the empty string.

## Order in aggregate

`order_by=` sorts the rows that the measures receive. It can be at any position
between the measures, one time only.

```text
@products.@(order_by=$units DESC, limit=5)
    .aggregate(sum($name, ', ') AS products, order_by=$name)
```

The inline filter first selects the five products with the most units for each
parent. Then `aggregate` sorts only these five products by name. The sequence is
the same if the relation has a grouped query.

- The value is a list of sort terms, or the same list in one quoted string:
  `order_by=$name`, `order_by=LENGTH($name) DESC, $name`,
  `order_by='$date DESC, $id'`.
- A comma before `count(`, `sum(`, `avg(`, `min(`, `max(`, `to_json(`,
  `to_xml(`, `pivot=` or `order_by=` starts the next item. Use a quoted string
  if a later sort term starts with one of these functions.
- Without `order_by=`, the items keep the inline order, or the order of the
  relation or of the table.
- The order has no effect on a scalar measure or a pivot. The compiler still
  resolves its fields.
- This order does not add NULLS LAST or the primary key. Add them if necessary.

## Former syntax

There are no compatibility aliases. The compiler rejects the former syntax and
names the replacement.

| Former syntax | Present syntax |
| --- | --- |
| `@r.order_by('$id').aggregate(...)` | `@r.aggregate(..., order_by=$id)` |
| `join($name, ', ')` | `sum($name, ', ')` |
| `join($name, ', ', '-')` | `sum(COALESCE(NULLIF($name, ''), '-'), ', ')` |
| `sum($net AS net, $tax AS tax)` | `sum($net) AS net, sum($tax) AS tax` |

`COALESCE` needs one type for its arguments. For a numeric field, write
`COALESCE(CAST($units AS text), '-')`. The default name of a text `sum` ends
with `_sum`, not `_join`.

## Names

The default column name contains the fields, the order and the limit of the
filter. It does not contain literal values. Use `AS` if two filters differ only
in their values.

## Limits

- A model relation with `limit=1` or `one_one` is already one row. An aggregate
  on that row is an error, with or without an inline filter.
- `exists` cannot follow `@(...)`. Put the condition in `exists(...)`.
- `#THIS` is not available in the inline `order_by`.
- An inline `order_by` or `limit` needs the primary key of the relation. In a
  relation with a projected query, project the key or use `group_by`.
- MySQL text sums are subject to the session limit `group_concat_max_len`.
- `to_json` needs PostgreSQL, SQLite or DuckDB. `to_xml` needs
  PostgreSQL. On the other engines, the compiler gives an error before the
  execution. The other measures and all the orders are available on the five
  engines.
- The compiler rejects a separator with a numeric, date or boolean dtype. It
  accepts a separator without a proven dtype. A physical column without a
  declared dtype has the dtype `T`.

## Tests

`cargo test --test inline_rows` runs the cases in memory on SQLite. The ignored
tests run the same cases on PostgreSQL, SQLite, DuckDB, MySQL and SQL Server.
They use the client commands of `tests/grouping_backends.rs`:

    cargo test --test inline_rows -- --ignored --test-threads=1

Each test drops and creates only the tables with the prefix `inline_`.
