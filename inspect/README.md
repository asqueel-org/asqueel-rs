# Local Asqueel grammar inspector

Build on the target architecture from the asqueel-rs checkout.

    cargo build --locked --release --manifest-path inspect/Cargo.toml

The independent binary shares src/asql_grammar.rs, its lexer and the generated
expression grammar with the compiler. It uses genro-bag 0.2 for native TYTXL.
No database driver, schema or SQL execution is needed. Ship the executable
with the app and set ASQUEEL_INSPECT to its absolute path. For a signed app,
include the binary in the signing process.

## Python integration

Use a Python checkout with the inspection and test dependencies installed.
From asqueel-rs with the Python repository alongside it, run

    export ASQUEEL_INSPECT="$PWD/inspect/target/release/asqueel-inspect"
    cd ../asqueel
    python -m pytest --no-cov -q tests/test_grammar_inspection.py

The app can call these functions directly.

    from asqueel.grammar import inspect_clause, inspect_query
    tree = inspect_clause("@invoices.exists($total > :minimum)", role="where")
    print(tree.get_node("where.n0").attr)
    query = inspect_query('db.table("app.customer").query(columns="$id, $name, @invoices.sum($total) AS revenue", where="@invoices.exists($total > :minimum)", minimum=100, order_by="$name")')
    print(query.get_node("query.arg1.where.n0").attr)

## Contract

- inspect_clause(text: str, role: str = "columns") -> Bag. Roles are columns,
  where, group_by, having, order_by and formula. Invalid roles raise ValueError.
  A role node holds an ordered Bag with local labels n0, n1, ... . Leaves hold
  empty Bags. Attributes include kind, text, start, end, body_start, body_end,
  optional order_start, order_end and rule for mapped grammar kinds.
  order_start and order_end are on the Bundle. They cover the value of the
  order_by= item in aggregate(), including the quotes of a literal.
- inspect_query(source: str) -> Bag. The root is query. Its first child is
  table or source, followed by arg0, arg1, ... in source order. The attribute
  argument holds the parameter name. Clause arguments hold a role Bag. Literal
  values remain values. Binary compositions have left and right children.
  Python spans use absolute UTF-8 bytes [start,end), including literal quotes.
  Clause spans refer to decoded clause bytes. Add content_start if present to
  obtain source bytes. Escapes and concatenation can require a separate mapping.
  Convert UTF-8 offsets to editor offsets before highlighting.
- Diagnostics use label error, kind Diagnostic, code, message, start and end.
  A clause error stays inside its argument. Delimiter errors can be located
  precisely. precision=clause identifies a whole-clause fallback. Missing
  dependencies and subprocess failures are integration errors, not syntax errors.
- Static subset of query.ebnf, including chained queries, set operations, CTEs
  and search constructors. This is inspection, not full grammar validation.
  Names remain symbolic. No evaluation, imports from input, assignments, dynamic
  calls, f-strings or keyword expansion. Native SQL fragments are opaque.
- CLI input is one UTF-8 clause on stdin ending at EOF, role as argv[1].
  Output is one native TYTXL block, no JSON envelope. Python calls one process
  per clause. No persistent server. Limit 64 KiB, 64 calls per Python expression.
  For an interactive editor debounce changes and run off the UI thread.
