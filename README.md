# asqueel-rs

[![crates.io](https://img.shields.io/crates/v/asqueel)](https://crates.io/crates/asqueel)
[![CI on develop](https://github.com/asqueel-org/asqueel-rs/actions/workflows/ci.yml/badge.svg?branch=develop)](https://github.com/asqueel-org/asqueel-rs/actions/workflows/ci.yml?query=branch%3Adevelop)
[![API documentation](https://docs.rs/asqueel/badge.svg)](https://docs.rs/asqueel/latest/asqueel/)

[Released Rust API](https://docs.rs/asqueel/latest/asqueel/) · [Python comparisons](#compare-with-python) · [Rust migration manual](https://github.com/asqueel-org/asqueel-migration-rs/blob/main/README.md#library)

The CI badge tracks `develop`. This checkout can include changes beyond the published crate. CI runs the Rust suite and the PostgreSQL cache test. Cross-language parity checks require separate fixtures.

[Types and #FORMAT](docs/expression-types.md) · [Grouping](docs/grouping.md) · [Windows](docs/window-functions.md) · [Text slices](docs/text-slices.md) · [Regular expressions](docs/regexp.md) · [Query descriptions](docs/query-descriptions.md)

[Syntax review on invoices and customers](docs/syntax-review.md) · [Comparison with Diesel and SeaORM](docs/orm-comparison.md)

Rust implementation of a first Asqueel read query, derived from the Python SQLite products example. The crate exposes a model-aware compiler. The query refers to logical columns such as `$name`. The compiler resolves physical names from a declaration or an explicit mapping. The compiler returns SQL and named parameters separately.

```sh
cargo test
cargo run --example products -- Drinks
```

The example selects product names and stock, filters on a bound category and orders by stock. The field `$name` maps to the physical SQLite column `"display name"`.

## Named arguments and the sales builder

The crate `genro-toolbox` (crates.io, source in `genro-toolbox/rs`) provides `genro_toolbox::{kw, Kwargs}`. A method
taking `Kwargs<V>` chooses the value type; the macro preserves argument order,
evaluates each expression once and rejects repeated keyword names at compile time.
The keyword API has no dependencies. Asqueel re-exports `kw!` in its prelude.

```rust
use asqueel::prelude::*;

let mut model = ModelBuilder::new();
let mut db = model.db("billing", kw! { implementation: "postgres" })?;
let mut sales = db.package("sales", kw! { sqlschema: "sales", sqlprefix: false })?;
let mut customer = sales.table("customer", kw! { pkey: "id" })?;
customer.column("id", kw! { dtype: "I" })?;
let mut cc = customer.colgroup("address", kw! { name_long: "Indirizzo", col_dtype: "T" })?;
cc.column("street", kw! {})?;
cc.column("city", kw! {})?;
customer.column("email", kw! { dtype: "T", unique: true })?;
let source = model.finish()?;

let customers = Table::from_source(&source, "sales.customer")?;
let query = customers.query(kw! {
    columns: "$id, $city", where: "$city = :city",
    sqlparams: kw! { city: "Roma" }, order_by: "$id ASC",
})?;
```

In a WHERE, `sqlparams: kw! { other: "$id" }` makes `$id=:other` compare
the physical ID column with itself. Pass `r"\$id"` to match the text `$id`.
The same escape works for a leading `@`. Python checks only the first segment
to recognize a relation expression. When a value is meant as literal user text,
escape the leading model marker. `plan_query()` exposes the named SQL, original
values and consumed input names. `query()` prepares the values for execution.
Use trusted SQL expressions for projections and ordering. The compiler resolves
model references and leaves SQL syntax validation to the database. Bind user
values through `sqlparams`. A formula inherits its calling scope, then adds
`var_*` bindings. Each nested SELECT inherits that scope and can shadow names
with its own `sqlparams` in all five clauses.

```rust
let page = customers.query(kw! {
    columns: "$id+1 AS next_id", order_by: "abs($id) DESC NULLS LAST",
    limit: 20, offset: 40
})?;
let cities = customers.sql_query(kw! {columns: "$city", distinct: true});
let count_query = cities.count()?;
```

`SqlQuery::count()` returns a compiled query. For a plain base query, read
`gnr_row_count`. For grouped or distinct base queries, count the returned rows.
A composition uses an outer count. `for_update: true` locks the base table rows
on PostgreSQL, where `"NOWAIT"` and `"SKIP LOCKED"` are also available. Execute
inside a transaction to retain the locks. SQLite takes a write reservation.
It starts `BEGIN IMMEDIATE` if needed and leaves commit or rollback to the caller.


The [sales model](examples/support/sales.rs) includes both tables, a foreign key,
an index, an alias and the invoice formulas. `finish()` validates forward
references. The query API uses the existing SELECT compiler and accepts an
explicit projection, a model-aware WHERE and ordering. The PostgreSQL
test compares the source and the named SQL plan with Python. With a DSN, each
implementation creates the same temporary tables in its own session and calls
its native `fetch()`. The comparison covers tied amounts, an invoice without
a customer, and an empty result.

`CompiledQuery::fetch` accepts a mutable `postgres::Client` or
`postgres::Transaction` and returns `Vec<postgres::Row>` in cursor order.
Read fields by name or position using `try_get`. The driver binds values separately and supplies the types
of numeric and boolean inputs. PostgreSQL infers the types of strings and NULL
from the SQL context.

```rust
let rows = query.fetch(&mut client)?;
for row in rows {
    let city: Option<String> = row.try_get("city")?;
}
```

```sh
cargo test --workspace --offline
ASQUEEL_PG_DSN="host=/tmp dbname=postgres" cargo run --example sales_query -- --fetch-pg 1
PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/sales_builder_parity.py --dsn "dbname=postgres"
```

## Logical names and selector searches

A package's `sqlschema` names its physical schema. A table can override that
schema and use `sqlname` for its physical name. Columns also accept `sqlname`.
For example, the selector declares `app.state` with `sqlname: "invc_state"`
and its `name` column with `sqlname: "state_label"`. The query uses the
logical path `@state.name` throughout. The compiler resolves both sides of the
left join and a customer without a state gets a null related name.

The query has no search option, as in Python. The consumer builds the search
predicate and passes it as `where`, as Gramlot's Python `AsqueelSelect` does:

```rust
let needle = ":selector_query";
let expr = "COALESCE(CAST($account_name AS TEXT),'')";
let prefix = format!("SUBSTR({expr},1,LENGTH({needle})) = {needle}");
let query = customer.query(kw! {
    columns: "$id, $account_name, $suburb, @state.name", where: format!("({prefix})"),
    sqlparams: kw! { selector_query: text }, order_by: "$account_name, $id", limit: 10,
})?;
```

A substring search uses `REPLACE({expr},{needle},'') <> {expr}`. Both forms bind
the text, including literal percent signs and underscores. A case-insensitive
search wraps the expression and the needle in `LOWER`. The SQL limit applies
after ordering. Like Python's query API, zero omits the limit.

The [Rust selector example](examples/db_select.rs) builds the same predicates
as `AsqueelSelect`. It tries the prefix first and uses the substring search when
the prefix returns no rows. The [PostgreSQL parity test](tests/db_select_parity.py)
invokes Gramlot's Python `AsqueelSelect` on the same fixture. Point
`GRAMLOT_PY_SERVER` at the Python server checkout if it is outside the usual
sibling project layout.

## Application values after fetch (0.13 candidate)

Add `computedColumn {name:"display",dtype:"T",depends_on:"$number"}` to the invoice declaration. With a text column named `number`, register the callback on the reading session.

```rust
session.register_computed("sales.invoice", "computedColumn_display", |_, row, field| {
    assert_eq!(field, "display");
    Ok(serde_json::json!(format!("Invoice {}", row["number"].as_str().unwrap_or_default())))
});
let rows = invoice.sql_query(kw! {columns:"$display AS label"}).fetch(&mut session)?;
```

Use `session.on_fetch` for batch work and `fetch_records` to read named snapshots with session callbacks.

The result exposes only `label`. The current session computes `display` before the batch hook runs. Select computed fields explicitly. Filters, sorting and grouping require SQL expressions. Use `formulaColumn` for calculations the database must perform. To migrate, replace `pyColumn` with `computedColumn`, `required_columns` with `depends_on`, and `py_method` with `method`.

## Fetch into a named PostgreSQL snapshot

Use a dedicated PostgreSQL client connected to the same database. The snapshot
sees committed source data and has its own transaction. For a Rust-only database,
run `asqueel::cached_fetch::install(&mut cache_db)?` once to create the catalog.
A Python database migrated with the `cachedFetch()` option already has it.

```rust
let total = item.fetch(&mut cache_db, kw! {
    columns: "$id, $grp", destinationName: "page1:all",
})?;
let page = item.cached("page1:all")?.fetch(&mut cache_db, kw! {
    start: 499_990, count: 30,
})?;
```

Re-run the installer (or Python migration) to upgrade the catalog. Refresh
old snapshots to populate the projection before using the read compiler.
The original window method also works without projection metadata.

```rust
let cached = item.cached("page1:all")?;
let groups = cached.query(&mut cache_db, kw! {
    columns: "$grp, COUNT(*) AS n", group_by: "$grp", order_by: "n DESC, $grp", limit: 30,
})?;
let group_count = cached.count(&mut cache_db, kw! {
    columns: "$grp, COUNT(*) AS n", group_by: "$grp",
})?;
```

Search restricts the rows before grouping. Count ignores outer pagination.
Projected foreign keys support navigation using the projected alias.
A related field is read live, whereas a saved field keeps its original value.

PostgreSQL creates an indexed, unlogged table in the reserved schema `_asql_`.
`total` is the number of materialized rows. The window starts at zero, uses
the requested sort and breaks ties with the declared primary key. The snapshot
survives closing the connection. Reusing the destination replaces it atomically.
Python and Rust can open each other's snapshots. Python's
`cleanup_cached_tables(owner=...)` also recognizes snapshots created here.

A cached selection also supports `sort(&mut cache_db, Some("id DESC"))` and
`search(&mut cache_db, Some("two words"))`. Search matches every word across text
columns, ignoring case; `%` and `_` are literal. Sorting accepts result-column
names, ASC/DESC and optional NULLS FIRST/LAST. Both retain the other operation;
pass `None` to clear one. Search returns the filtered row count. The materialized
result remains unchanged: an indexed ordering table supplies the current window.
`asqueel::cached_fetch::cleanup(&mut cache_db, owner)` drops that owner's snapshots
and returns their number. The connection must permit cache DDL in `_asql_`;
this does not require writes to business tables. Window reads hold a shared catalog
lock; replacement and sorting take an exclusive lock within their transaction.

The parity test uses the sibling Python test environment, an explicit
`ASQUEEL_TEST_DSN` with permission to create disposable databases, and isolated
fixtures. It compares complete rows and measures server-to-Rust bytes during
creation separately from the page read.

```sh
ASQUEEL_TEST_DSN="host=/tmp dbname=postgres" PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/cached_fetch_parity.py
```

## Row policies and query environments

A table can declare `partition_tenant: "tenant"`, `draftField: "draft"` and
`logicalDeletionField: "removed"`. The SELECT compiler applies the caller's
WHERE, partition, logical deletion and draft filters in Python order. To share
a live environment between queries:

```rust
let session = QueryEnvironment::default();
session.update(kw! { current_tenant: "A" });
let notes = session.table(&source, "app.note")?;
let query = notes.query(kw! { columns: "$id", order_by: "$id" })?;
let rows = query.fetch(&mut client)?;
```

`plan_query()` exposes `environment_keys`. The compiled SQL and its parameter
map remain available for inspection. Native fetch re-reads scalar bindings.
Partition decisions, expanded lists and symbolic periods can also change
the SQL itself. In those cases the compiled read
retains a copy of the input query and model. When a relevant value changes,
fetch rebuilds the read with one environment snapshot, preserving shared CTEs,
the translation mode and explicit rebindings. A SELECT keeps its original
`#ENV` literals during a refresh. A count re-evaluates them when their
inputs change. A refresh error fails the read.
The SQL and values inspected on the original object remain the initial plan.
For drivers executing exported SQL directly, compile again after session
changes.

SQLite writes read the environment of their `WriteHooks` handle. Its
`*_sqlite_with_options` methods accept `kw! { ignore_partition: true }` for an
explicit bypass. For raw named statements use `CompiledQuery::new(sql, params)`.
The [parity audit](docs/parity-audit.md) includes the comparison with Python.

## Formula macros and XML columns

`#THIS` resolves a field relative to the formula owner. In a correlated query
it refers to the outer row. `#ENV(user)` reads the compilation snapshot and
quotes the result. `#ENV(nick,user)` tries the second key if the first is absent.
A key absent from the snapshot is an error. The compiler runs no host method.

```rust
person.formula_column("parent_name", "#THIS.@parent_id.name", kw! {dtype: "T"})?;
person.formula_column("label", "#TEMPLATE('${n}: ${p}', $name AS n, $parent_name AS p)", kw! {dtype: "T"})?;
let child = serde_json::json!({"table": "app.person", "where": "$parent_id=#THIS.id"});
person.formula_column("has_children", serde_json::Value::Null, kw! {exists: child.clone(), dtype: "B"})?;
person.formula_column("status", "CASE WHEN #kids THEN 1 ELSE 0 END", kw! {exists_kids: child})?;
```

A named `select_total` inserts a scalar subquery at `#total`. An `exists_kids`
inserts a boolean test at `#kids`. Supply a mapping, or register a
`subquery_<name>` method and supply its name without the prefix.
`#TEMPLATE` supports named SQL expressions, repeated placeholders and
`$$` for a dollar sign. A NULL expression contributes empty text.

```rust
let query = table.query(kw! {
    columns: "$id,#BAG($payload) AS doc,#BAGCOLS($payload)", order_by: "$id"
})?;
let rows = query.fetch_bags(&connection)?;
```

The example uses SQLite. Pass `&mut client` on PostgreSQL. `fetch_bags()`
returns ordered maps of Genro values. `doc` contains a Bag. Its XML source
can be NULL (an empty Bag), a document or sibling elements. `#BAGCOLS`
sets the original field to NULL and adds fields such as `payload_sub_x`.
A missing leaf is NULL. PostgreSQL conversion supports the record scalar
types and bytea. The existing `fetch()` returns driver-native rows with raw
XML. A separate executor can use `evaluate_bag_columns` on the compiled plan.

Run `cargo test --test macros` and
`PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/macros_parity.py`.
For a live PostgreSQL test, set `ASQUEEL_TEST_DSN` to a disposable database
and run `cargo test --test macros postgres_macros -- --ignored`.

## Inclusive ranges in WHERE and formula columns

```rust
let plan = invoice.plan_query(kw! {
    columns: "$id", r#where: "#IN_RANGE($total,:low,:high)",
    sqlparams: kw! {low: 0, high: 9}
})?;
```

Both ends are inclusive. A NULL bound leaves that end open. With two NULL
bounds every row matches, including rows with a NULL value. Otherwise a NULL
value is excluded by WHERE. In a formula column, declare local parameters
with `var_low` and `var_high`. As in Python, use simple operands such as
fields, relation paths and parameters. Put casts outside the macro.

Run `cargo test --test in_range` for SQLite checks and
`PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/in_range_parity.py`
to compare compiled SQL, bindings and environment keys with Python.

## Regular expressions

```rust
let query = customer.query(kw! {
    columns: "$id,#REGEXP_REPLACE($telephone,'[-() ]','') AS phone,\
              #REGEXP_EXTRACT(@customer_id.code,'[0-9]+') AS number",
    r#where: "#REGEXP_MATCH($code,:pattern,'i')",
    sqlparams: kw! {pattern: "^inv"}
})?;
```

- `#REGEXP_MATCH(text, pattern)` searches at any position and returns a Boolean.
- `#REGEXP_REPLACE(text, pattern, replacement)` replaces all the matches.
- `#REGEXP_EXTRACT(text, pattern)` returns the first whole match, or NULL.

The macros are case-sensitive. The optional last argument `'i'` ignores case.
A NULL argument gives NULL. The replacement is literal text, not a template.
On SQLite, `SqliteSession::open` registers the necessary functions. Call
`asqueel::register_sqlite_regexp(&connection)` for a connection that you own.
SQL Server 2025 is necessary for the SQL Server dialect. The operators `REGEXP`
and `~*` do not change. Read [docs/regexp.md](docs/regexp.md) for the portable
patterns, the engine limits and the test commands.

## Shared civil calendar

On a date column, `invoice.column("issued::D", kw! {calendar:"issued_invoices"})?`
enables one shared `_asql_.days` table across packages. Use `@issued.week` on
the invoice and `@issued_invoices.count()` on the calendar. With
`calendar:true` the default inverse on `sales.invoice` is `sales_invoice_issued`.
A date formula can also opt in. Omitted or false flags leave a field unlinked.

The default interval is 1900 through 2200 inclusive. An explicit
`db.option("days", kw! {start_year:2020,end_year:2030})?` overrides these
bounds and also works without linked fields. Run migration to populate
the calendar. Out-of-range physical dates are rejected. Convert timestamps
to dates explicitly before linking them.

The calendar stores only nine fields, `date` (primary
key), `year`, `quarter`, `month`, `day`, `iso_year`, `week`, `weekday` (Monday
is 1) and `day_of_year`.

Seven formula columns are available directly or through a date relation.
For example, group by `@issued.year_week` to keep each ISO week together.
A NULL date produces NULL for all seven values. They require no schema change
or backfill on a populated calendar.

| Formula | Type | Meaning |
| --- | --- | --- |
| `semester` | I | 1 for January–June, 2 for July–December |
| `year_month` | I | `year * 100 + month` |
| `year_quarter` | I | `year * 10 + quarter` |
| `year_week` | I | `iso_year * 100 + week`. January 2, 2027 belongs to 202653. |
| `is_weekend` | B | Saturday or Sunday |
| `is_month_end` | B | Last date of the month |
| `is_leap_year` | B | True throughout a leap year, including 2000 and excluding 2100 |

## Symbolic dates in WHERE

The Rust compiler expands `#PERIOD` with the Genro Toolbox period parser.
Set the work date (ISO) and locale explicitly for reproducible results.

```rust
invoice.update_env([("workdate", serde_json::json!("2026-10-14")),
                    ("locale", serde_json::json!("it"))]);
let plan = invoice.plan_query(kw! {
    columns: "$id", r#where: "#PERIOD($issued,:period)",
    sqlparams: kw! {period: "mese scorso"}
})?;
```

This binds the inclusive dates 2026-09-01 and 2026-09-30 as ISO strings.
A single day uses equality. Open periods use one comparison, and an empty
period matches every row. Recompile to use a new work date. Standalone compilation requires both keys in the snapshot. For application
defaults, create tables with `QueryEnvironment::application().table(&source, name)`.
This resolves absent work dates to today and checks `GNR_LOCALE`, process
locale variables and finally `en_GB`. Set the locale explicitly to match Python
sessions that change their locale at runtime.

Run `cargo test --test period` for SQLite and compiler checks. With the sibling
Genro Toolbox checkout, run
`PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/period_parity.py`
to compare plans and the rows selected at and around each date boundary.

## Compare with Python

Run `PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/select_parity.py`
for both dialects. This executes the SQLite queries in memory. Set
`ASQUEEL_TEST_DSN` to a disposable PostgreSQL database to execute the PostgreSQL
queries as well. The two drivers use separate temporary tables with the same data.

Run [tests/virtual_parity.py](tests/virtual_parity.py) with the same environment
to compare virtual relations, SQL expressions and result metadata. Rust reads
both the authored TYTX recipe and the model prepared by Python. The table
builder accepts `table.sys_fields(kw!{draft:true})`. SELECT model preparation
expands the generated fields and infers foreign key types on an owned copy.
Both plans execute on one
connection per dialect so duplicate output names can be compared by position.
Without `ASQUEEL_TEST_DSN`, PostgreSQL checks cover compilation only.

From this directory, with the sibling Asqueel checkout and its Python environment installed:

```sh
PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/python_parity.py
```

The test compiles the same query in both languages, compares its SQL and parameter map, then executes both plans against an in-memory SQLite database. It covers ordered results, a quoted parameter and an empty result.

## Export a physical migration schema

Enable the native Cargo feature `migration` to export the prepared model.
The feature links Asqueel Migration and its database dependencies. It is
optional for applications that only compile queries.

```rust
use asqueel::{kw, declaration::ModelBuilder};
fn schema() -> Result<serde_json::Value, String> {
    let mut model = ModelBuilder::new();
    let mut db = model.db("shop", kw!{implementation:"postgres"})?;
    let mut pkg = db.package("sales", kw!{sqlprefix:false})?;
    let mut item = pkg.table("items", kw!{pkey:"id"})?;
    item.column("id::I", kw!{})?;
    item.column("name::T", kw!{indexed:true})?;
    model.finish_catalog()?.migration_structure(true)
}
```

The returned JSON is a validated Migration structure. Physical names and
column order come from the prepared model. Virtual fields stay out of storage.
Pass `false` to omit foreign key constraints while retaining automatic indexes.
Attachments require foreign keys. Export is repeatable and offline. It neither
inspects a live database nor plans or applies DDL.

## Declarative customer model

The `asqueel!` macro in [examples/customer_model.rs](examples/customer_model.rs)
constructs the customer recipe as a native Genro Bag with the TYTX class
`SqlSourceBag`. Named attributes accept Rust expressions. The macro returns
`Result<Bag, String>`; the builder checks the declaration against the exported
`SqlDatabaseConfig` grammar when constructing the source. Running the example
prints the model without opening a database.

Columns accept either `name: "amount::N"` or `name: "amount", dtype: "N"`.
Supplying both types is an error. Reopening a package, table or column in one
recipe adds compatible attributes and keeps the original declaration order.
Use separate contributions to override conflicting assignments.

```rust
use asqueel::prelude::*;
# fn main() -> Result<(), String> {
let mut model = ModelBuilder::new();
let mut db = model.db("shop", kw! {implementation:"postgres"})?;
let mut sales = db.package("sales", kw! {})?;
let mut invoice = sales.table("invoice", kw! {pkey:"id"})?;
invoice.column("id::I", kw! {})?;
invoice.column("amount::N", kw! {indexed:"no"})?;
let mut sales = db.package("sales", kw! {name_long:"Sales"})?;
let mut invoice = sales.table("invoice", kw! {})?;
invoice.column("amount", kw! {name_long:"Net amount"})?;
invoice.constraint("positive", "CHECK", kw! {check_clause:"amount >= 0"})?;
let source = model.finish()?;
# Ok(())
# }
```

Use `db.connection(...).driver(...)` after unwrapping the connection result,
`db.extension(...)` for extension metadata and `table.virtual_column(...)`
to attach a logical relation to a virtual field. A `py_column` declaration
describes application metadata only. Executing Python callbacks requires Python.

The table builder also
supports `alias_column`, `formula_column`, `composite_column`, `virtual_relation`,
[`recursive_relation`](docs/recursive-relations.md),
`sub_query_column` and `bag_item_column`. See the [executable example](tests/virtual_parity.rs).
The package builder accepts `pkg.column_type("money", "N", kw!{size:"14,2"})`.
Use `plan.columns` after a successful `table.plan_query(...)` to inspect the output
names, types, sources, labels and encryption modes. These modes participate
in projection and set operation checks. Fetching raw SQL results does not
decrypt them. XPath extraction requires PostgreSQL.

### Inspect a prepared model

Call `model.finish_catalog()?` to consume a builder or use
`SqlModelCatalog::new(&source)?` for a Bag. Both validate the complete model
and expand options before exposing an immutable snapshot. No connection is needed.

```rust
use asqueel::prelude::*;

let catalog = SqlModelCatalog::new(&source)?;
let invoice = catalog.table("sales.invoice").unwrap();
for field in invoice.fields() {
    println!("{} {:?}", field.path(), field.dtype());
}
let customer = invoice.follow("@customer")?.target;
let query = customer.query_table()?.plan_query(kw! {columns:"$id"})?;
```

Lookups use logical names. Iterators preserve declaration order.
`columns()`, `virtual_columns()` and `composites()` partition the fields.
`relations_for(field)` lists declarations, while `follow(name)` resolves
forward and reverse edges with the compiler's rules. Inspect virtual collections
with `virtual_relations()`. A snapshot is independent of later recipe edits.

### Read and export model metadata

A recipe stores instance-specific properties in `_meta`. Rust looks up shared
defaults using each node's `node_tag`. Use `field.meta("projects_column")`
on a catalog field or `declaration::metadata(node, "projects_column")`
on a raw node. An explicit value such as `false` takes precedence.

Existing TYTX recipes with inline defaults still load. To send a complete recipe
to readers that inspect `_meta` directly, call
`declaration::expanded_recipe(&source)?` before serializing. To export a
prepared snapshot including option-generated fields, use
`catalog.expanded_source()`. Both produce a separate Bag. The compact form
relies on the reader's grammar, so use the expanded form to carry the current
defaults across grammar versions.

### Validate an imported model

Call `declaration::validate_source(&source)?` to check a static Bag before
resolving references. The validator checks the root, node tags and placement,
labels, declaration attributes, option owners and composition metadata.
It does not open a database or run a provider. Run
`declaration::validate_references(&source)?` on the complete recipe to check
the expanded model and cross-package references. Table lookup and the TYTX
compiler boundary check the source automatically. Treat model SQL as trusted
application code even after validation.

### Compose a model from packages

Apply authored source Bags in order. Later contributions override only explicit
attributes. Existing columns keep their positions and new columns are appended.
Disabling and re-enabling a
system field preserves its custom settings.

```rust,ignore
let mut model = ModelBuilder::new();
model.contribute("sales", &sales.into_recipe())?;
model.contribute("crm", &crm.into_recipe())?;
let source = model.finish()?;
```

Use a distinct contribution name for each owner. Contradictory assignments by
the same owner fail atomically. Use `into_recipe()` on partial builders so a
foreign key can refer to a later package. Call `finish()` on the combined
builder to check references against the expanded model. For independent Bags
use `declaration::compose_recipe(&[&base, &overlay])` followed by
`declaration::validate_references(&source)`. Composition does not load Python
package files or modify input Bags.

The build reads [the Python grammar export](grammar/configuration-grammar.json).
Run `PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/python_grammar.py`
to check it against the Python checkout. Use `--update` to regenerate it.
[Rust extensions](grammar/rust-extensions.json) contains the elements that Python does not declare.
Set `ASQUEEL_CONFIG_GRAMMAR` to select another copy.
The [algorithm parity audit](docs/parity-audit.md) covers the ORM modules and their current limits.
This checkout uses `genro-bag` 0.2 and `genro-toolbox` from crates.io.
If your application passes a `Bag` to `Table::from_source`, use
`genro-bag = "0.2"` in your application too. When serializing models,
call `source.to_tytx(&registry, Transport::Json)` without the old
`compact` argument.

To build
against local checkouts, add a `[patch.crates-io]` table with `path` entries
to `.cargo/config.toml` in your user or project directory. Do not commit it.

```sh
cargo run --example customer_model -- customers.sqlite
PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/declarative_parity.py
```

The comparison constructs the recipe separately in all three languages, checks
node order, labels, values and attributes, and reopens the Rust TYTX in JavaScript.

## Declarative customers and invoices

The [invoice example](examples/invoice_model.rs) declares
`invoice.customer_id` with a relation to `app.customer.id`, followed by
an index on `customer_id,id`. The source records the relation as
`relation_0` with `foreign_key=true` and the index under
`indexes.invoice_customer_id_id_key`. The customer table can be declared last.

`declaration::validate_references(&source)` checks relation targets and
index columns after construction. The example prints the authored TYTX first,
then exits with an error identifying the node if a reference is invalid.
The parity test compares the entire ordered source with Python and JavaScript,
reopens it in JavaScript, and checks both a missing target column and a missing
index column.

```sh
cargo run --example invoice_model
PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/invoice_parity.py
```

## SQLite customer writes

In the [customer hooks example](examples/customer_hooks.rs), the package's
`config_attributes()` supplies defaults for `sqlschema` and `sqlprefix`.
The recipe explicitly selects `main`, so only the prefix default takes effect.
The portable source stores `onInserting="trimName"` on the name column.

### PostgreSQL writes

Create a session from a PostgreSQL DSN and obtain the table dispatcher from
the session. The model determines how an omitted customer ID is assigned.

```rust
let mut db = PostgresSession::connect(&dsn)?;
let mut hooks = db.write_hooks(&source);
let saved = hooks.insert(&mut db, "sales.customer", customer)?;
let id = &saved["id"];
db.defer_to_commit(move |db| {
    audit_insert.fetch(db)?;
    Ok(())
})?;
db.commit()?;
```

The same dispatcher exposes `update` and `delete`. An independent connection
sees the customer and the audit row together after commit. Use `db.rollback()?`
to discard pending work. A failed after-commit callback leaves the completed
transaction visible. The synchronous PostgreSQL adapter currently uses `NoTls`.
The [PostgreSQL write parity test](tests/postgres_writes_parity.py) uses
`ASQUEEL_TEST_DSN` and creates an isolated schema for its two-client comparison.

### Generated customer keys

Declare the key policy on the model. For example, a PostgreSQL customer table
with a sequence uses the following declaration.

```rust
let mut customer = sales.table("customer", kw! {pkey: "id"})?;
customer.column("id", kw! {dtype: "serial4", sqlname: "customer_key"})?;
customer.column("name", kw! {dtype: "T"})?;
```

With a missing ID, `insert` obtains the sequence value through
`RETURNING "customer_key" AS "id"`. The `onInserted` hook and the caller both
receive it. A column with `sql_default` follows the same path. With `dtype: "I"`
and no database default, the ORM runs `max($id) AS last` and assigns the next
integer before `onInserting`. With `dtype: "T", size: "22"`, it generates a
22-character Genro ID through the shared Rust Toolbox. An explicit ID,
including zero, takes precedence. The differential test runs against an
isolated schema in `ASQUEEL_TEST_DSN` and a temporary SQLite file.
[Python/Rust comparison](tests/generated_keys_parity.py)

### SQLite writes

Register native callbacks on `WriteHooks` using the qualified table name.
`before_insert` runs each declared `trigger_<name>` in column order, then
the optional `trigger_onInserting` table method on the same record. In this
example the field hook trims the name and the table method uppercases it or
rejects an empty name. Use `insert_sqlite` to run the hooks and insert the
transformed record through a native SQLite connection (`rusqlite`). The caller
supplies an existing physical table. This example supplies its own key. Values are
bound as parameters. Pass the same `SqliteSession` to each write and fetch that
belongs to one unit of work. Other connections see its writes after commit.

```rust
let mut session = SqliteSession::open("sales.sqlite");
hooks.insert_sqlite(&mut session, "sales.customer", customer)?;
session.commit()?;
```

Use `session.rollback()?` to discard all pending writes. A trigger or model
error makes the session rollback-only, even if the error precedes the first
statement. A SQLite statement error automatically rolls back pending writes.
Dropping the session also rolls back outstanding work. To adopt an already
configured rusqlite connection, use `SqliteSession::from_connection(conn)`.
The example creates its customer table in a fresh SQLite database.

Use `defer_to_commit` for work that must succeed in the current transaction
and `defer_after_commit` for work that requires the committed rows. Each
callback receives the session and returns a Rust `Result`.

```rust
session.defer_to_commit(move |db| {
    audit_insert.fetch(db)?;
    Ok(())
})?;
session.defer_after_commit(move |_| {
    notify_customer(customer_id)?;
    Ok(())
})?;
session.commit()?;
```

Here `audit_insert` is a compiled statement and `notify_customer` is an
application callback. A failed pre-commit callback requires a rollback. A
failed post-commit callback leaves the preceding commit visible. If it opened
a new transaction, roll back that new work. For named blocks, deduplication
and registrations inside write triggers, see the [callback parity audit](docs/parity-audit.md#callbacks-before-and-after-the-commit).

For updates, `update_sqlite` runs the name column's `onUpdating` callback,
then the table's `trigger_onUpdating`, and executes the parameterized SQL.
It calls the column's `onUpdated` callback followed by `trigger_onUpdated`
before returning control to the session.
For this physical table, callbacks receive the caller's optional `old_record`.
The original key selects the row even if a callback modifies that record.

For a physical delete, pass the customer record to `delete_sqlite`. It runs
`protect_delete`, the column's `onDeleting` callback and `trigger_onDeleting`,
then deletes the row using the original primary key. After exactly one row
is deleted, the column's `onDeleted` callback, `trigger_onDeleted` and
`trigger_releaseCounters` run in the same session transaction. A post-delete error
propagates to the caller. Rolling back the session restores the deleted row
and undoes any earlier pending changes.

```sh
cargo run --example customer_hooks
PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/hooks_parity.py
```

The parity test runs Python, JS and Rust against three temporary SQLite files.
It compares the portable source (excluding the Python package directory), the
field and table hook traces and the rows read after each attempt. A whitespace
name leaves an empty table, `"  Ada  "` stores `ADA`, and a second rejection
preserves that row. The test then updates the name with and without an old record,
compares all four callbacks and checks that a whitespace-only update preserves
the last committed name. Finally it deletes one of two customers and raises an
error in the other customer's `trigger_onDeleted`. Reopening all three files
confirms that only this second customer remains.
JS runs its hooks on the reopened Rust source.

## Temporary write context

Each `WriteHooks` instance owns its environment. Set the baseline values through
`current_env_mut()` and use `with_temp_env(values, |hooks| ...)` to override
keys for a block. Callbacks read the active values through
`TriggerContext::environment`. Nested blocks restore the enclosing values
on return, including when a write fails.

The [customer context example](examples/customer_context.rs) declares
`onInserting="setCurrentUser"` on `sales.customer.created_by`. The trigger
stores the active `user` on each insert. The Python parity test exercises
`db.tempEnv` with the same nested scopes and duplicate-key failure, then
reopens both SQLite files and compares the five committed customer rows.

```sh
cargo run --example customer_context
PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/context_parity.py
```

## Query customers by creator

The [customer query](examples/customer_query.rs) reads the same `sales.customer`
declaration as the write-context example. `Table::from_source` resolves the
physical table and columns. The query selects `id` and `name`, binds the creator
to `:creator`, and sorts by name ascending and then by ID descending.
`CompiledQuery::fetch(&connection)` executes the compiled query on every call.
It returns a vector of owned, mutable rows in cursor order. Each row exposes
SQLite values by column name or projection position. An empty result yields an
empty vector. For a custom row conversion, use `query_sqlite`.

The Python parity test creates a temporary database and runs both implementations
on the same committed rows. It compares the exact SQL text, named parameters and
ordered results including tied names, an apostrophe in the bound creator, a
NULL customer name and an unknown creator with no matches.

```sh
PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/customer_query_parity.py
```

## Multi-hop relation paths

From an invoice line, `@invoice_id.@customer_id.name` follows the invoice
and then its customer. Use the same path in the projection, a parameterized
filter and the ordering. The SELECT emits two LEFT JOINs. A missing invoice
or customer yields a null name in the unfiltered result.

For the supported field expressions, Rust follows Python's
`FieldReferences.discover`, `get_field_alias` and `_get_relation_alias`.
References are collected by clause (projection, filter, ordering), with direct
fields before explicit relation paths within a clause. Starting at the current
table and alias, each hop looks up the declared relation, extends the path with
its foreign-key table and column, then reuses or allocates an alias for that path and
base alias. Resolving an alias column starts from its owning table.
Each SELECT has its own join aliases. The model registers both directions of
each foreign key. Declare composite endpoints with
`table.composite_column("pair", "part_a,part_b", kw! {})?` and attach the
relation to the composite. A declared `join_on`, `cnd` or `between` predicate
replaces the default key comparison. For example, a profile can declare its owner
and give the customer a scalar inverse path:

```rust
profile.column("owner_id", kw! {dtype: "I"})?
    .relation("app.customer.id", kw! {name: "owner", one_one: true, relation_name: "contact"})?;
```

From customer, `@contact.nickname` joins the customer key to the profile's
`owner_id` with one LEFT JOIN shared by projection, filter and ordering.
Customers without a profile get a NULL nickname. With no explicit inverse name,
`one_one: "*"` uses the referencing table name and `one_one: true` uses
`package_table_column`. With `one_one` omitted or false, a scalar inverse path
raises `Error::ManyRelation` at compilation, even if the column is unique.

To count invoices and aggregate their amounts for each customer, use the Python
projection syntax:

```rust
let totals = customer.query(kw! {
    columns: "$id, @invoices.aggregate(count() AS n, sum($amount) AS total, avg($amount) AS mean, min($amount) AS low, max($amount) AS high)",
    order_by: "$id"
})?;
```

Each result column compiles to a scalar SELECT correlated by the invoice
foreign key and the customer key. `count()` compiles to `COUNT(*)` and counts
every matching invoice, including those with a NULL amount. SUM, AVG, MIN and
MAX operate on non-NULL values and accept a model field, a formula or a scalar
relation path. A customer without invoices gets one row with count zero and
NULL for the four amount aggregates. A scalar measure also accepts the direct
`@invoices.sum($amount)` spelling in projections, filters and ordering.

Each measure gives one column. Write `AS` after the call. For two totals, use
two calls, as in `sum($net) AS net, sum($tax) AS tax`.

Use `sum` with a separator to return invoice codes as a string. `order_by=`
in `aggregate` sorts the invoices of each customer. The query `order_by` sorts
the customers.

```rust
let codes = customer.query(kw! {
    columns: "$id, @invoices.aggregate(sum(COALESCE(NULLIF($code, ''), :missing), :sep) AS codes, order_by=$id)",
    sqlparams: kw! { sep: " | ", missing: "(empty)" },
    order_by: "$id DESC"
})?;
```

Without `order_by=`, the text uses the `order_by` of the invoice table when
present. A NULL or empty code gives an empty text at its position. Use
`COALESCE` and `NULLIF` for another text. A customer without invoices gets an
empty string. See [inline filters and order](docs/inline-filters.md) for the
sequence of the two orders and the limits.

Use `to_json` to return one object per invoice in an ordered array:

```rust
let query = customer.query(kw! {
    columns: "$id, @invoices.aggregate(to_json($id, $code, $amount AS net) AS invoices, order_by=$id)",
    order_by: "$id DESC"
})?;
for row in query.fetch(&mut client)? {
    let invoices: serde_json::Value = row.try_get("invoices")?;
}
```

PostgreSQL builds the JSONB array from the correlated invoice SELECT. A NULL
amount produces `"net": null`; a customer without invoices gets `[]`.
`to_json()` and `to_json(*)` select the physical fields other than Bag fields
(dtype X), followed by the static virtual fields in declaration order.

The [PostgreSQL parity test](tests/multihop_parity.py) gives both compilers the
same declaration and compares the named SQL, bindings and join counts before
PostgreSQL-specific optimizations. By default it checks Rust's ordered rows
against the optimized Python query on the same committed data. Set
`ASQUEEL_RAW_SQL=1` to execute both raw plans. It also checks branching paths,
a self-relation, alias expansion, inverse cardinality and compiler errors.

```sh
ASQUEEL_TEST_DSN="host=/tmp dbname=postgres" PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/multihop_parity.py
```

## Recursive relations

Declare a hierarchy or a bill of materials with two relation paths:

```rust
product.recursive_relation("components", kw! {relation:"@bom_rows", through:"@component_id"})?;
let found = product_table.query(kw! {
    where: "@components.exists(@component_id.code=:code AND $qty>:minimum)",
    code: "XYZ",
    minimum: 3,
})?;
```

See [Recursive relations](docs/recursive-relations.md) for the rules, the
dialects and the limits.

## Subtotals and grand totals

Use `rollup`, `cube` or `grouping_sets` in place of `group_by`:

```rust
let report = sale.query(kw! {
    columns: "$region, $product, SUM($amount) AS total, GROUPING($region) AS all_regions",
    rollup: "$region, $product"
})?;
```

See [ROLLUP, CUBE and GROUPING SETS](docs/grouping.md) for the rules, the
dialects and the limits.

## Query invoices by customer name

A declared foreign key exposes the related table's physical columns through
`@foreign_key.column`. In the [invoice query](examples/invoice_query.rs),
projection, filter and ordering all use `@customer_id.name` and share one
`LEFT JOIN`. With the name filter omitted, the query also returns invoices
whose `customer_id` is NULL. With `--customer-name`, the example selects
and orders by `$customer_name`, declared as a `formulaColumn` with
`sql_formula: "@customer_id.name"`. The formula and the optional name filter
use the same customer join.

With `--double-amount`, the same example selects `$double_amount` and orders
by `$double_amount DESC, $id ASC`. Its `formulaColumn` declares
`sql_formula: "$amount * 2"`. The compiler resolves the physical column
`net_amount` and expands the expression in both clauses. With `--quad-amount`, the example uses the chained formula
`$double_amount * 2` in both places. Each formula can multiply a physical
field or another formula on the same table by a nonnegative integer literal.

With `--adjusted-amount 3`, the example compiles `$adjusted_amount` in the
projection and ordering. Its declaration is `$amount * :env_multiplier`.
The example puts `multiplier` in the table environment with `update_env`.
Each fetch reads the value again from the environment.
A column declared with `sql_formula: true` is an error: the compiler runs no
`sql_formula_<name>` table method.

```sh
PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/invoice_query_parity.py
```

### Raw SQL for a downstream parser

Use `Table::from_source(&source, name)?.into_raw_sql()` once per table,
then call `plan_query` on that table for each request. The plan retains
named placeholders, bindings and column metadata. PostgreSQL correlated
aggregates remain independent. Apply the same mode to every set operand.
The normal compiler remains the default. Expression parsing runs through
[Parol generated from the canonical EBNF](docs/parol.md) in both modes.
See the [production and branch matrix](docs/parol-coverage.md). Use `@invoices.aggregate(count() AS n)` for collection projections.
An [inline filter](docs/inline-filters.md) such as `@invoices.@($balance>0).sum($balance)` restricts the rows of an aggregate.

With raw SQL, a valid unused keyword such as `limt=2` is a binding, so
the query runs without a limit. Check `SelectPlan::warnings` or
`CompiledQuery::warnings` before execution. Each warning names the
unused keyword and the inputs used by that SELECT. Direct JSON responses
include `warnings` only when nonempty. Use `sqlparams` to supply a shared
mapping whose unused entries should produce no warning. Duplicate
declarations, reserved options and invalid clause values still fail.

For the raw application API, `table.query(kw!{columns:"$id", where:"$id=:rowidx", rowidx:2})`
binds the value 2. This also applies to `sql_query` and direct JSON reads.
The lower-level `plan_query` and `plan_count` compiler calls reject
`rowidx` as an option. Pass `sqlparams:kw!{rowidx:2}` there instead.
Only a named snapshot requests the internal `_rowidx` column.

Run `ASQUEEL_RAW_SQL=1 python tests/virtual_parity.py` with the sibling
Python package on PYTHONPATH to compare unoptimized plans. Without a test
DSN, SQLite runs the queries and PostgreSQL checks compilation only.

See [raw SQL coverage](docs/raw-coverage.md) for the EBNF inventory and
positive and negative test families. Run `python tests/coverage_matrix.py`
to check that the inventory matches the sibling grammar. The inventory
distinguishes declaration checks from database execution.

`SqlQuery::cte("sales", Some(true))` creates a materialized CTE. Clone
the returned query to share a definition and its bindings in one statement.
`Some(false)` requests NOT MATERIALIZED and `None` leaves the choice to the engine.
The collection tests exercise per-owner limits, aggregate pivots, row
selection and projected groups with both SQLite and PostgreSQL.

    cargo test --test raw_collections
    cargo test --test raw_collections postgres_collections -- --ignored

Set ASQUEEL_TEST_DSN to an isolated PostgreSQL database for the ignored test.
Run `python tests/raw_dialects.py` for DuckDB. Set ASQUEEL_MYSQL_PORT
and ASQUEEL_MYSQL_PASSWORD only for a disposable MySQL server on loopback.
The script creates and drops a randomly named database as root. SQL Server
defaults to compilation only. For an authorized Developer edition run, set
`ASQUEEL_TEST_MSSQL=1` to run a disposable SQL Server 2022 container with
the locally installed Docker image and pymssql. See the [Parol runbook](docs/parol.md)
for the license setting, isolation, executed cases and remaining differences.

The optional pytest bridge builds the raw_fixture Rust example and routes
SqlQuery compilation and rebinding to it. Run from the sibling Python
checkout with its virtual environment active and ASQUEEL_TEST_DSN pointing
to a disposable PostgreSQL cluster. For example

    PYTHONPATH=../asqueel-rs/tests/support:src python -m pytest -o addopts= -p raw_plugin tests/many_aggregations tests/test_virtual_relation_grammar.py

The summary separates tests that never reached Rust. Some tests assert
specific optimized SQL shapes such as a single LEFT JOIN LATERAL. Keep
those failures visible when comparing the unoptimized translator.

### Application model inputs

To compile columns provided by an application, construct an
`ApplicationInputs` for one model and environment snapshot and call
`table.with_application_inputs(inputs)?.into_raw_sql()`. The columns map
holds dynamic formula declarations per fully qualified table. The methods
map uses the same table keys and stores named model inputs.

- `sql_formula_*` takes the updated attribute map, including the returned
  expression, local variables and any named subqueries.
- `subquery_*` takes an Asqueel query mapping on the current SELECT root.
  Correlated references still use the owner of the column.
- `env_*` takes a model expression. Environment keys take precedence.

These inputs have the same trust requirements as the model itself. Bind
caller values separately. Build a fresh snapshot after application methods
change their results. An absent input in this mode yields
`Error::MissingModelInput` with the table, method and original diagnostic.
The Rust compiler does not execute application code. The optional pytest
bridge obtains the model declarations from the fixture's application
methods and sends them to Rust. It never uses the Python SQL compiler to
resolve a missing declaration.

    cargo test --test application_inputs
    cargo test --test application_inputs scoped_inputs_postgres -- --ignored

Use a disposable ASQUEEL_TEST_DSN for the second command.

### Raw SELECT probes for generated columns and search

Use a fresh disposable PostgreSQL database for each test. Set
`ASQUEEL_TEST_DSN` accordingly. The first test creates a private fixture
inside a transaction, including the `_asql_` schema, and rolls it back.
It checks reads of generated columns and relations, including attachment
ordering and optional files. It does not test the production DDL generator.

    cargo test --locked --test grammar_matrix postgres_catalog -- --ignored

The second test requires the vector extension in the test database.
It uses temporary tables and checks native PostgreSQL types as well as
NULL handling, stale embeddings and hybrid ranking.

    cargo test --locked --test search_options postgres_search -- --ignored

For Python integration, point `GNR_TEST_PG_HOST`, `GNR_TEST_PG_PORT` and
`GNR_TEST_PG_USER` at a disposable cluster with database creation rights
and pgvector available. The fixtures create and drop databases. From the
Python checkout with its virtual environment active, run

    PYTHONPATH=../asqueel-rs/tests/support:src python -m pytest -o addopts= -p raw_plugin tests/test_postgres_embeddings.py tests/test_postgres_fulltext.py


### Row policies and locks

    cargo test --locked --test policy_lock
    cargo test --locked --test policy_lock postgres_ -- --ignored
    python tests/raw_dialects.py

Use a disposable `ASQUEEL_TEST_DSN` with permission to create schemas for
the second command. It uses two connections and checks NOWAIT, SKIP LOCKED
and the count before and after releasing a row. PostgreSQL rejects locking
an aggregate directly. The raw count therefore locks the matching base rows
in a subquery and counts them in the outer query. SQLite tests cover both
a new transaction and a pre-existing deferred transaction.

The Python driver checks policy results on DuckDB. Set `ASQUEEL_MYSQL_PORT`
and `ASQUEEL_MYSQL_PASSWORD` for the additional loopback MySQL 8 probes
using two connections and an isolated random database.

For syntax checks, set `ASQUEEL_RAW_SYNTAX` to an output JSON file when
running `tests/raw_dialects.py`. Use that file as standard input to
`cargo run --locked --example dialect_syntax` in the sibling
`asqueel-optimizer-rs` directory. The example uses sqlparser only.
This checks SQL Server syntax without opening a SQL Server connection.

### PostgreSQL primary keys and relations

**Never use `citext` in a primary key or at either end of a relation.**
The rule applies to every component of a composite key, nullable references,
logical relations without an SQL foreign key and virtual relations.
Use `text` for identity. Keep case-insensitive search on a separate descriptive
column. In particular, `ABC` and `abc` must not collapse into one group.

Asqueel's `T` does not prove that the physical column is `text`. Run the
Migration preflight against existing PostgreSQL databases before deploying.
A physical `citext` key must be reviewed and corrected explicitly. A descriptive
`citext` field that is not a key may still be read as `T`.
