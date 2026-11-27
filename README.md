# asqueel-rs

Rust implementation of a first Asqueel read query, derived from the Python SQLite products example. The crate exposes a model-aware compiler. The application supplies the physical table and column mapping, while the query refers to logical columns such as `$name`. The compiler returns SQL and named parameters separately.

```sh
cargo test
cargo run --example products -- Drinks
```

The example selects product names and stock, filters on a bound category and orders by stock. The field `$name` maps to the physical SQLite column `"display name"`. Supported expressions are physical column projections, one parameterized equality and column ordering. Unsupported expressions produce an error.

## Compare with Python

From this directory, with the sibling Asqueel checkout and its Python environment installed:

```sh
PYTHONPATH=../asqueel/src ../asqueel/venv/bin/python tests/python_parity.py
```

The test compiles the same query in both languages, compares its SQL and parameter map, then executes both plans against an in-memory SQLite database. It covers ordered results, a quoted parameter and an empty result.

This initial crate does not yet implement the portable model loader, relationships, formulas, row policies, a native database connection, writes, migrations or other SQL dialects. It does not require Gramlot or a Bag implementation to run the example.
