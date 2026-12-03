# asqueel-rs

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
map remain available for inspection. Fetch re-reads those environment keys.
SQLite writes read the environment of their `WriteHooks` handle. Its
`*_sqlite_with_options` methods accept `kw! { ignore_partition: true }` for an
explicit bypass. For raw named statements use `CompiledQuery::new(sql, params)`.
The [parity audit](docs/parity-audit.md) includes the comparison with Python.

## Compare with Python

From this directory, with the sibling Asqueel checkout and its Python environment installed:

```sh
PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/python_parity.py
```

The test compiles the same query in both languages, compares its SQL and parameter map, then executes both plans against an in-memory SQLite database. It covers ordered results, a quoted parameter and an empty result.

This initial crate does not yet implement the full portable model loader, migrations or other SQL dialects. It does not require Gramlot or a Bag implementation to run the example.

## Declarative customer model

The `asqueel!` macro in [examples/customer_model.rs](examples/customer_model.rs)
constructs the customer recipe as a native Genro Bag with the TYTX class
`SqlSourceBag`. Named attributes accept Rust expressions. The macro returns
`Result<Bag, String>`; the builder checks the declaration against the exported
`SqlDatabaseConfig` grammar when constructing the source. Running the example
prints the model without opening a database.

This first slice covers `db`, `connection`, `packages`, `package`, `tables`,
`table`, `columns`, and `column`, with the scalar fields used by the customer
and products examples. The builder inserts the `tables` and `columns`
collections for the usual shorthand declarations. Recipe overlays, other virtual column types and full semantic model validation are future work.

The build reads [the Python grammar export](grammar/configuration-grammar.json).
Run `PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/python_grammar.py`
to check it against the Python checkout. Use `--update` to regenerate it.
Set `ASQUEEL_CONFIG_GRAMMAR` to select another copy.
The [algorithm parity audit](docs/parity-audit.md) covers the ORM modules and their current limits.
The crate uses `genro-bag` and `genro-toolbox` from crates.io. To build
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
each single-column foreign key. For example, a profile can declare its owner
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
    columns: "$id, @invoices.aggr(count() AS n, sum($amount) AS total, avg($amount) AS mean, min($amount) AS low, max($amount) AS high)",
    order_by: "$id"
})?;
```

Each result column compiles to a scalar SELECT correlated by the invoice
foreign key and the customer key. `count()` compiles to `COUNT(*)` and counts
every matching invoice, including those with a NULL amount. SUM, AVG, MIN and
MAX operate on non-NULL values and accept a model field, a formula or a scalar
relation path. A customer without invoices gets one row with count zero and
NULL for the four amount aggregates. Python and Rust both reject the direct
`@invoices.sum($amount)` spelling during compilation.

Use `join` to return invoice codes as a string. The inner ordering sorts
invoices within each customer. The outer ordering sorts the customers.

```rust
let codes = customer.query(kw! {
    columns: "$id, @invoices.order_by('$id ASC').aggr(join($code, :sep, :missing) AS codes)",
    sqlparams: kw! { sep: " | ", missing: "(empty)" },
    order_by: "$id DESC"
})?;
```

Without an explicit inner ordering, `join` uses the invoice table's
`order_by` when present. NULL and empty codes contribute the placeholder
at their position. The placeholder defaults to an empty string. A customer
without invoices gets an empty string regardless of the placeholder.

Use `to_json` to return one object per invoice in an ordered array:

```rust
let query = customer.query(kw! {
    columns: "$id, @invoices.order_by('$id ASC').aggr(to_json($id, $code, $amount AS net) AS invoices)",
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
same declaration, compares the named SQL and bindings, then fetches the same
committed rows through the native drivers. It also checks branching paths,
a self-relation, alias expansion, inverse cardinality and compiler errors.

```sh
ASQUEEL_TEST_DSN="host=/tmp dbname=postgres" PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/multihop_parity.py
```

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
projection and ordering. Its declaration sets `sql_formula: true`.
`Table::register_formula_method` attaches `sql_formula_adjusted_amount` to
the invoice table. The method sets `var_factor` on its local copy of the
column attributes and returns `$amount * :factor`. Each SELECT invokes the
method once and reuses the generated parameter in both clauses.

```sh
PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/invoice_query_parity.py
```
