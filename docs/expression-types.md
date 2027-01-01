# Expression types and #FORMAT

The Rust compiler tracks declared field types through references, aliases,
relations, formulas and derived projections. A declared formula type takes
precedence. Arithmetic and supported aggregates use dialect-specific rules.
An opaque expression can have no inferred type. Cast it explicitly if a
consumer needs a known type. An inferred type is a hint, including for
SQLite values, and does not change set-operation compatibility.

```rust
let months = bookings.query(kw! {
    columns: "#FORMAT($starttime, 'YYYY-MM') AS month_label, COUNT(*) AS n",
    group_by: "#FORMAT($starttime, 'YYYY-MM')",
    order_by: "month_label"
})?;
```

The result is text. Keep a month-start timestamp for subsequent date
arithmetic. The mask is a SQL string literal. Use calendar YYYY, MM, DD,
HH24, MI and SS with separators. A date without time only accepts date
fields. A NULL operand yields NULL.

For integers, use `#FORMAT($zipcode,'00000')`. A 0 requires a digit,
9 allows an optional leading digit and FM is implicit. PostgreSQL also
supports exact decimal masks such as `#FORMAT(SUM($amount),'9999990.00')`
with native rounding. Other dialects reject decimal masks. Signs precede
digits. An unsupported mask, duration or ambiguous operand raises a
compilation error.

## Time arithmetic

| Dialect | DATE minus DATE | Timestamp minus timestamp |
| --- | --- | --- |
| PostgreSQL | Signed days (I) | Interval |
| DuckDB | Signed days (L) | Interval for like timestamp types |
| MySQL | Use DATEDIFF | Use TIMESTAMPDIFF with a unit |
| SQLite | Use julianday on both operands | Choose an explicit unit and conversion |
| SQL Server | Use DATEDIFF with day | DATEDIFF counts boundaries of the chosen unit |

The compiler refuses known unsafe direct differences. Numeric date encodings
and numeric prefixes of strings can give plausible but incorrect answers.
PostgreSQL and DuckDB support date plus integer days. A duration has no
public Asqueel dtype. Use an explicit unit to get a number, for example
`EXTRACT(EPOCH FROM ($finished - $started))` on PostgreSQL. Midnight to
midnight in a named time zone can span 23 or 25 hours.

The Rust JSON interface accepts text bindings with explicit SQL casts, for
example `CAST(:stamp AS TIMESTAMP) + CAST(:duration AS INTERVAL)` on
PostgreSQL. This avoids inferring dates from arbitrary strings. Python
objects and JavaScript date serialization are separate adapter concerns.
The existing #PERIOD filter still selects rows.
