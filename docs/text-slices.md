# Text slices

A text operand accepts a Python-style index or slice in each query clause and in a formula column.

```rust
let query = members.query(kw! {
    columns: "$surname[0:1] AS letter, COUNT(*) AS n",
    group_by: "$surname[0:1]",
    order_by: "letter",
})?;
```

| Expression | Result for `'Porcari'` |
| --- | --- |
| `$name[0]` | `P` |
| `$name[-1]` | `i` |
| `$name[:3]` | `Por` |
| `$name[-4:]` | `cari` |
| `$name[1:-1]` | `orcar` |
| `$name[5:2]` | empty string |

`@customer.surname[2:]`, `UPPER($name)[1:4]` and `$code[1:][0]` are also valid.

## Rules

- The first position is 0. The stop position is not included.
- A negative bound counts from the end. An omitted bound selects the start or the end.
- A slice clips a bound that is out of range.
- An empty interval gives an empty string.
- A NULL operand gives NULL.
- Positions are Unicode code points. Trailing spaces count.
- Write the bracket immediately after the operand.
- Use integer literals only. Steps, parameters and names are not supported.
- The slice applies to the nearest operand. Use `($a || $b)[0:1]` to slice a concatenation.

## Scalar index out of range (proposed)

Python raises `IndexError` for `''[0]`. A SQL query cannot stop for one row.
The proposed result is NULL. Thus `$name[0]` is NULL for an empty string, but `$name[0:1]` is an empty string.

## Operand type

The compiler uses the declared type of a field, an alias, a relation or a formula column. It also recognizes literals, casts and common SQL functions.

| Operand | PostgreSQL | DuckDB | SQLite, MySQL, SQL Server |
| --- | --- | --- | --- |
| Text | slice | slice | slice |
| Not text | native subscript | native subscript | error |
| Type not known | native subscript | error | error |

PostgreSQL rejects a native subscript on text. Thus an unknown type cannot give a different result without an error.

An error names the dialect, the clause and the expression. Use one of these corrections:

- Put a cast around the operand: `CAST(my_function($name) AS varchar(60))[0:1]`.
- Put a cast with `::` in parentheses: `($id::text)[0:1]`.
- Put a space before a native index if the operand type is not known: `my_function($id) [1]`.

A column without a `dtype` is text. Declare the `dtype` of an array column. You can also use `($tags::text[])[1]`.
Native subscripts keep the rules of the backend. For example, PostgreSQL arrays start at 1.

## Column names

An unaliased slice of a field has the same name in each dialect. `$surname[0:1]` gives `surname_0_1`. The letter `m` replaces a minus sign, and an underscore replaces the colon. A name conflict requires an explicit `AS`.

## Limits

- Some forms use the operand more than once. The compiler rejects a visible volatile function in these forms.
- PostgreSQL `char(n)` and MySQL `CHAR` remove trailing spaces before the slice.
- A slice counts bytes if a column has a text `dtype` but a binary SQL type.
- SQL Server converts the operand to `nvarchar(max)`. The result has the default collation of the database.
- A bound larger than 1,000,000,000 has the effect of 1,000,000,000.
- The macros `#IN_RANGE` and `#PERIOD` do not accept a slice.
