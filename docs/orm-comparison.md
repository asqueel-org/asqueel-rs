# The same read with Asqueel, Diesel and SeaORM

The case is a list of invoices for one customer, sorted by decreasing amount and increasing ID. Each row contains the invoice ID, the customer name and the amount. All examples assume that the model and the invoice-customer relation are already declared. The three fragments stop at the construction of the query. The Asqueel code is part of the executable test. The Diesel and SeaORM fragments are illustrative adaptations of the official APIs.

### Asqueel

```rust
invoice.query(kw! {
    columns: "$id, $client, $amount",
    where: "$customer_id = :customer",
    sqlparams: kw! { customer: customer_id },
    order_by: "$amount DESC, $id ASC",
})?
```

`$client` is a name that the author of the model selected for `@customer_id.name`. The consumer can use it without knowledge of the physical names `customer_ref` and `full_name`. To know the cost of the read, the consumer must open the declaration of the alias or look at the SQL. A typo in the logical name gets to the query compiler when the program runs. [Model](../examples/support/sales.rs) · [Executable query](../examples/sales_query.rs)

### Diesel

```rust
use diesel::prelude::*;

let query = invoice::table
    .left_join(customer::table)
    .filter(invoice::customer_ref.eq(customer_id))
    .select((invoice::id, customer::full_name.nullable(), invoice::net_amount))
    .order((invoice::net_amount.desc(), invoice::id.asc()));
```

Here the modules come from the Diesel schema, with a join association between `customer_ref` and the customer key. The caller sees the join immediately. `.nullable()` makes it explicit that the right side of a left join can be missing. The DSL uses Rust types to find many mismatches among columns, expressions and results at compile time. You can read the result of this projection by position in a tuple. The project can keep frequent projections and queries in shared Rust code. [Diesel schema](https://diesel.rs/guides/schema-in-depth/) · [Joins and nullability](https://diesel.rs/guides/relations/)

### SeaORM

```rust
use sea_orm::{ColumnTrait, EntityTrait, JoinType, QueryFilter, QueryOrder,
              QuerySelect, RelationTrait};

let query = invoice::Entity::find()
    .select_only()
    .column(invoice::Column::Id)
    .column_as(customer::Column::FullName, "client")
    .column_as(invoice::Column::NetAmount, "amount")
    .join(JoinType::LeftJoin, invoice::Relation::Customer.def())
    .filter(invoice::Column::CustomerRef.eq(customer_id))
    .order_by_desc(invoice::Column::NetAmount)
    .order_by_asc(invoice::Column::Id);
```

The columns and the relation are variants that the entity declares, and the IDE can find them. You can load the projection into a tuple or into a partial model. SeaORM also has derived partial models. The fragment shows the three columns to make the comparison possible. For a service that reads and changes entities on PostgreSQL, async execution and writes through `ActiveModel` are already available. [Projections](https://www.sea-ql.org/SeaORM/docs/advanced-query/custom-select/) · [Joins](https://www.sea-ql.org/SeaORM/docs/advanced-query/advanced-joins/) · [Writes](https://www.sea-ql.org/SeaORM/docs/basic-crud/insert/)

## Where the work of the developer changes

| When… | Asqueel Rust | Diesel | SeaORM |
|---|---|---|---|
| The name of a field changes | The logical name can stay the same after a change of the SQL name. The strings that use a removed logical name must run in the tests. | References to a column removed from the Rust schema fail at compile time. | The same applies to a variant removed from the column enum of the entity. |
| More than one screen shows the same derived value | You declare the alias or the formula once, and you can select it by name. Groups, types and defaults are visible in the Bag of the model. | You can share the expression or the projection as typed Rust code. | You can share a projection or a partial model among queries. |
| You must deliver a PostgreSQL service today | The port covers queries with an explicit projection, model-aware WHERE, order, `group_by`, relations, the documented formula cases and composed reads. `PostgresSession` gives fetch, insert, update and delete with triggers on PostgreSQL through the synchronous client `postgres`. Cached fetch also runs on PostgreSQL. The Rust crate has no async API and no migrations. | PostgreSQL connection, result load, writes and migrations are part of the documented path. | Async PostgreSQL connection, read and write of entities, and migration tools are part of the documented path. |

The official guides describe the PostgreSQL paths. [Diesel, full application](https://diesel.rs/guides/getting-started/) · [SeaORM, database and runtime](https://www.sea-ql.org/SeaORM/docs/install-and-config/database-and-async-runtime/) · [SeaORM, migrations](https://www.sea-ql.org/SeaORM/docs/migration/setting-up-migration/).

**My assessment.** The most interesting advantage of Asqueel occurs when the person who writes the query is not the person who maintains the model. An author declares what “customer of the invoice” means. Reports and screens can ask for it by name. The Python/Rust Bag parity gives this idea a base that you can check. To generate interfaces or reports from that metadata is a possible future development. For a team with few static queries in one Rust service, the early checks of Diesel or the async entities of SeaORM can be more important than the short form `$client`.

The test compares readability and available features. To evaluate the performance, you need measurements of plan compilation, execution and row load on representative workloads. [Practical test](syntax-review.md)
