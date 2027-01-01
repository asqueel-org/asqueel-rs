# Query descriptions

`SqlQuery::describe` explains a query in English. It reads the Asqueel clauses
and the model, not the compiled SQL. The same query always gives the same text.

```rust
let query = customers.sql_query(kw! {
    columns: "$name",
    where: "@invoices.exists($total>:minimum)",
    minimum: 100
});
let description = query.describe("en")?;
```

```text
The query reads customer records.
It keeps only the rows for which this condition is true:
- there is at least one invoice record that refers to this record by who for which (total is greater than parameter "minimum")
Each result row describes one customer record.
Each result row contains:
- name
```

## Result

| Field of `QueryDescription` | Content |
| --- | --- |
| `text` | The description, with one fact in each line |
| `complete` | `false` if a part of the query has no explanation |
| `diagnostics` | One message for each part without an explanation |

The method compiles the query to validate it. An invalid query gives the same
error as `plan`. The method opens no connection and does not change the query.

The language is `"en"`. Each other language gives `Error::UnsupportedFeature`.

## Content

- The records that the query reads, the filters and the filters of the model.
- The meaning of one result row, the grouping and the HAVING condition.
- The result columns with their labels, DISTINCT, order, offset and limit.
- Inner queries, named queries and set operations, with indented lines.
- The definitions of the computed columns that the query uses.

`exists` gives "there is at least one ... record". A related aggregate gives, for
example, "the sum of ... over all the ... records". AND and OR keep their scope
in parentheses. In a list of conditions, all the lines must be true.

## Names

The text uses `name_long`, then `name_short`, then the technical name. A label
with `!![en]` or without a language is an English label. A label with a different
language is not used. If a label occurs more than one time, its technical name
follows it in parentheses.

## Values

The text and the diagnostics contain parameter names, never their values. A
structured filter gives "a supplied value". A parameter without a value gives
"(no value supplied)".

Literals of the authored SQL stay visible, also in the diagnostics. Use
parameters for private values.

## Parts without an explanation

`describe` does not guess and does not omit these parts. The text contains
`[SQL without explanation: ...]` or names the part. `complete` is `false`.

- `to_json`, `to_xml`, `pivot`, `#BAG` and `#BAGCOLS`.
- `#` named queries, text search,
  vector search and their scores.
- A SELECT that you write in a clause.
- `COLLATE`, `AT TIME ZONE`, `SIMILAR TO`, `WITHIN GROUP`, named windows and the
  operator `^`.
- `||` and `&&` on MySQL. `||` or `->` with arithmetic on SQLite.
- Functions that the module does not know. The text shows their name and
  arguments.
- Computed columns with an `exists` mapping, complex `select` mappings beyond table, columns and where, and virtual relations
  with a query.
- Join conditions that the model declares, search catalog filters and stored rows.

## Limits

- The logical deletion and partition filters of a related table are not in the
  text, because the compiler does not apply them to a collection.
- The partition filter depends on the environment. The text describes each case
  and does not read the environment values.
- `order_by` and `limit` in an inline filter put NULL last. The text does not
  repeat this rule.
- The text describes the query, not the business purpose of the query.

## Structure

- `src/composition/describe.rs` reads the clauses and the model.
- `src/composition/describe/expression.rs` reads the grammar nodes.
- `src/composition/describe/meaning.rs` contains the types between the analysis
  and the text. It contains no sentence.
- `src/composition/describe/english.rs` contains all the sentences.
