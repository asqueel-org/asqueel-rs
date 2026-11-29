# Syntax review · invoices and customers

You must show the invoices of a customer with the customer name and the amount, from the highest amount to the lowest. Two invoices with the same amount must be in ID sequence. This is the Asqueel call of the executable example.

```rust
invoice.query(kw! {
    columns: "$id, $client, $amount",
    where: "$customer_id = :customer",
    sqlparams: kw! { customer: customer_id },
    order_by: "$amount DESC, $id ASC",
})
```

Before you continue, try to answer two questions. From which table does `$client` come? If only the requested value changes from customer 1 to customer 2, which part of the call do you change? Write down where you had to read the code. [Full function](../examples/sales_query.rs)

## Where the customer name comes from

```rust
invoice
    .column("customer_id", kw! { dtype: "I", sqlname: "customer_ref" })?
    .relation("sales.customer.id", kw! {})?;
invoice.alias_column("client", "@customer_id.name", kw! {})?;
```

`customer_id` is a logical field of the invoice. `@customer_id.name` follows the relation to the customer name. The alias exposes that value with the name `client`. In the query, `$` starts a field of the model and `:customer` identifies the parameter that receives the Rust value `customer_id`. The compiler resolves the physical names and generates one `LEFT JOIN`. [Full sales model](../examples/support/sales.rs)

## Where a column goes

```rust
let mut cc = customer.colgroup("address", kw! { name_long: "Indirizzo", col_dtype: "T" })?;
cc.column("street", kw! {})?;
cc.column("city", kw! {})?;
cc.column("postal_code", kw! { dtype: "A", size: "10" })?;
customer.column("email", kw! { dtype: "T", unique: true })?;
```

All four columns are in `sales.customer`. The receiver `cc` adds the first three to the group `address`. The group gives the text type to `street` and `city`. The postal code declares its own type. The email is declared directly on the table. `kw!{}` keeps the defaults of the method, and `?` returns a possible error to the caller.

**Change test.** Add `province` to the group, with the same type as `city`. Then, in the invoice query, keep the amounts in decreasing sequence and reverse the sequence only of the invoices with equal amounts. Before you run it, write the IDs that you expect for Ada. For the review, give the two changed lines, the expected sequence and the first point where you were not sure.

## Run the test

You need Cargo with stable Rust (the test ran with 1.91.1) and the SQLite development libraries that `rusqlite` needs. The ZIP package also contains the local Genro Bag crate, the model grammar and `Cargo.lock`. Cargo can download the registry dependencies on the first run. Run the commands from the directory of the Asqueel `Cargo.toml`.

```sh
cargo run --quiet --example sales_query -- --sql 1
cargo test --workspace
```

The first command prints the SQL with the parameter `:customer` and the map of the values. Run it again with `2` to see what changes. The second command includes the test that checks the defaults and the column sequence of the group. [Builder test](../tests/keywords.rs)

To read the real rows, use a test PostgreSQL database where you can create temporary tables. With a connection that is already configured for `psql`, run this command.

```sh
cargo run --quiet --example sales_query -- --demo-pg 1 | psql -X
```

If necessary, add `-d database_name` to `psql`. The demo creates the tables in `pg_temp`, loads two customers and five invoices, and runs the SELECT before the `ROLLBACK`. One invoice has a null customer. [Test data](../tests/fixtures/sales-review.sql)

To run the same read from Rust with `query.fetch(&mut tx)?`, give the socket or the host of your local PostgreSQL. Omit the last ID to also read the invoice without a customer.

```sh
ASQUEEL_PG_DSN="host=/tmp dbname=postgres" cargo run --example sales_query -- --fetch-pg 1
```

<details>
<summary>Expected result and check of the change</summary>

With the original query, customer 1 returns these rows.

| id | client | amount |
|---:|---|---:|
| 4 | Ada | 18.75 |
| 1 | Ada | 12.50 |
| 2 | Ada | 12.50 |

With `$id DESC` as the second criterion, the sequence becomes `4, 2, 1`. Customer 2 gives only the invoice `3` of Bea, with `99.99`. In the model, `cc.column("province", kw! {})?;` inherits the type `T`. The Python parity test uses the original model as the reference.

</details>

## What to record in the review

| Question for the reviewer | Evidence to give |
|---|---|
| Did you find the correct method with the completion of `cc.` and `invoice.`? | The first name that you looked for and the name that you used. |
| Could you predict the join and the order? | Your prediction before you saw the SQL, and the difference, if any. |
| Where do you expect to find a typo in `$amunt`, in `order_by` or in a repeated key of `kw!`? | Try one error at a time and record the message and when it occurs. |
| What do you keep or change? | One specific line, the variant that you propose and the reason. |

Rust sees the builder methods and the types that the receiver accepts. The macro finds two equal keywords in the same call at compile time. An unknown query key or a wrong field name in a string gives an error when Asqueel builds the plan. To find how much this difference is important for your application, compare the same read with the other two APIs. [Comparison with Diesel and SeaORM](orm-comparison.md)
