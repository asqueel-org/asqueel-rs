# Asqueel Base · native read compiler

Run `sh bindings/verify.sh` on a hosted builder from asqueel-rs with sibling checkouts asqueel and
asqueel-js. Requires Rust (tested with 1.95), a C compiler, Node with node:sqlite
and Node-API headers (override NODE_INCLUDE), JS dependencies and a configured
Python environment (defaults to ../asqueel/venv/bin/python, override PYTHON).
Set ASQUEEL_PARITY_REPORT to an absolute JSON output path to retain results.

The script builds one shared library and a Node-API bridge in
asqueel-js/native/build. Each language executes the same 20 reads and 4 repeated requests against
its own in-memory SQLite fixture. Handwritten SQL supplies expected column
names and ordered rows. The raw Rust CLI supplies SQL and parameters.
Python's default compiler independently checks rows and column metadata.
The source snapshot in asqueel/native must match this checkout before building.
Set JS_RUNTIME=bun to exercise the Bun adapter using the same binding.
No optimizer or fallback is enabled on this path.

The installed-package workflow in asqueel-js reuses these drivers. On
Linux it also runs the corpus against a disposable PostgreSQL 19.0
database named compiler_parity on 127.0.0.1. Set PARITY_BACKEND=postgres,
PARITY_DSN and PARITY_SEED=yes on the first run only. The first run creates
the fixture, the second checks it unchanged. Each driver owns its session.
The checker compares named placeholders in Rust with psycopg named
slots and pg positional slots, including repeated parameters. It verifies
that pg returns bigint as exact decimal strings before comparing them to
integers from the other drivers. This conversion is limited to the oracle.

For local use, point ASQUEEL_RAW_LIBRARY at the absolute path to the built
libasqueel_raw.dylib (macOS) or libasqueel_raw.so (Linux). Point
ASQUEEL_RAW_ADDON at raw.node in the same directory. Keep both files together.

Python (using the application's configuration):

```python
from asqueel import AsqueelDb
shared = AsqueelDb(cfg, read_compiler="rust_raw")
try:
    with shared.open() as db:
        rows = db.table("app.customer").query("$id,@invoices.count() AS n").fetch()
finally:
    shared.close()
```

Node (using the application's model and adapter):

```js
import {rustRaw} from '@asqueel/asqueel-js/rust';
const db = model.queries(adapter, {readCompiler: rustRaw});
const rows = await db.table('app.customer').query('$id,@invoices.count() AS n').fetch();
```

This opt-in path snapshots the TYTX model. Use JSON-compatible parameters
and JS-safe integers. The driver owns execution and transaction boundaries.
Application callbacks, browser builds, writes and extended features are outside
this parity test. Native binaries are platform specific and built separately.

### PostgreSQL search steps

A JSON request to `asql_v1_compile` can start a branch with a search.
Use the same model table and named arguments as the corresponding
Asqueel constructor. For example, on a model with a local full-text
index and a three-dimensional embedding on `body`:

```json
{
  "dialect": "postgres",
  "steps": [
    {
      "kind": "search",
      "method": "hybridQuery",
      "table": "app.doc",
      "options": {
        "field": "body",
        "querystring": "backup",
        "vector": [1, 0, 0],
        "columns": "$id,$body",
        "condition": "$id > :cut",
        "cut": 1,
        "limit": 10
      }
    },
    {"kind": "derived", "parent": 0, "options": {"columns": "$id,$score", "order_by": "$score DESC, $id"}}
  ]
}
```

- `tsQuery` accepts a nullable `querystring`, local `field`, `language`,
  `rank`, `snippet` and `order_by`. Omit the field for catalog searches.
- `vectorQuery` requires `field` and `vector`.
- `hybridQuery` requires `field` and `querystring`. Omit the vector for
  text-only results. With a vector the default mode is `fusion`.
  Use `mode: "rerank"` to rerank lexical hits instead.

Filter the search with `condition`. A named binding in a fusion condition
belongs to both candidate queries. Bindings on subsequent derived reads
are independent. Search steps work with the existing CTE, set, derived,
and count request formats. This is the native JSON interface. Python
and JavaScript clients can continue to send ordinary table steps.

## Automatic read plan reuse

Keep the same compiler handle for repeated reads on an immutable model.
The compiler checks the resolved select tree before admitting a template.
The key includes the query structure and binding names and scalar types.
Each call supplies fresh parameters and still executes against the database.
The handle keeps up to 128 templates, evicting the least recently used.
PostgreSQL can also reuse an optimizer rewrite for identical SQL without
constant slots. Neither cache stores result rows.

Direct Rust queries on the same Table have their own bounded cache.
A clone starts empty. Inspect Table::plan_hits() or RawCompiler::plan_hits()
for diagnostics. Counts and reads use distinct keys. Reads with live context
dependencies, locks, computed projections or collection bindings bypass
plan reuse. Recreate the handle when changing the model.
