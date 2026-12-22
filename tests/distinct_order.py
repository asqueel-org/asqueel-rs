"""NULL placement on a projected value, before and after DISTINCT and paging."""

import json
import os
import sys
import tempfile
import uuid
from contextlib import closing
from itertools import product
from pathlib import Path

from asqueel import AsqueelDb
from asqueel.compiler import _TreeContext
from option_parity import compile_plans, database, read
from query_clause_parity import node_config, populate
from support.option_reads import query


def specs():
    for distinct, page in product(
        (False, True), ({}, {"limit": 2}, {"limit": 2, "offset": 1})
    ):
        ascending = [(7,), (8,), (9,), (None,)] + ([] if distinct else [(None,)])
        for columns, sort, rows in [
            ("$amount AS cost", "$amount ASC NULLS LAST", ascending),
            ("$amount AS cost", "1 ASC NULLS LAST", ascending),
            ("$amount AS cost", "cost ASC NULLS LAST", ascending),
            ("$amount AS cost", '"cost" DESC NULLS FIRST', ascending[::-1]),
            ("$amount AS bucket", "bucket ASC NULLS LAST", ascending),
            (
                "$amount AS cost,$bucket AS grp",
                "cost ASC NULLS LAST,$bucket DESC",
                [(7, 1), (8, 2), (9, 2), (None, 3), (None, 1)],
            ),
            (
                "$amount+:step AS adjusted",
                "adjusted ASC NULLS LAST",
                [(v + 1 if v is not None else None,) for (v,) in ascending],
            ),
        ]:
            opts = dict(order_by=sort, distinct=distinct, **page)
            if ":step" in columns:
                opts["sqlparams"] = {"step": 1}
            yield columns, opts, rows[page.get("offset", 0) :][: page.get("limit")]


def fixture(dialect, schema):
    cfg = node_config(dialect, schema)
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = [query(db, "node", columns, **opts) for columns, opts, _ in specs()]
        if dialect in ("postgres", "mssql"):
            cases.append(
                query(db, "node", "$amount AS cost", order_by="$id DESC", distinct=True)
            )
        return {"source": cfg.source.to_tytx(), "cases": cases}
    finally:
        db.close()


def run(dialect):
    if dialect == "mssql":
        from pymssql import Error as driver_error
    elif dialect == "mysql":
        from pymysql import MySQLError as driver_error
    else:
        from psycopg import Error as driver_error
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "queries.json"
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        path.with_name("schema").write_text(schema)
        path.write_text(json.dumps([fixture(dialect, schema)]))
        cases = compile_plans(path)[0]["cases"]
        results = []
        with database(dialect, tmp) as db, closing(db.cursor()) as cur:
            populate(dialect, cur)
            if dialect in ("postgres", "mssql"):
                hidden = cases.pop()
                assert "ORDER BY" in hidden["rust"]["error"], hidden
                if dialect == "postgres":
                    cur.execute("SAVEPOINT hidden")
                try:
                    read(cur, hidden["python"], dialect)
                except driver_error as exc:
                    code = exc.sqlstate if dialect == "postgres" else exc.args[0]
                    assert code == ("42P10" if dialect == "postgres" else 145), exc
                    results.append(
                        {"rejected": hidden["rust"]["error"], "reference_error": code}
                    )
                else:
                    raise AssertionError("hidden DISTINCT order unexpectedly accepted")
                if dialect == "postgres":
                    cur.execute("ROLLBACK TO SAVEPOINT hidden")
            for case, (columns, opts, expected) in zip(cases, specs(), strict=True):
                rust, ref = case["rust"], case["python"]
                for key in ("params", "inputs", "metadata"):
                    assert rust[key] == ref[key], (columns, opts, key, rust, ref)
                data = read(cur, rust, dialect)
                assert data[1] == expected, (
                    dialect,
                    columns,
                    opts,
                    data,
                    expected,
                    rust["sql"],
                )
                types = {
                    "postgres": 23,
                    "sqlite": None,
                    "duckdb": "INTEGER",
                    "mysql": "3",
                    "mssql": "3",
                }
                assert data[0] == [
                    (
                        c["name"],
                        "8"
                        if dialect == "mysql" and c["name"] == "adjusted"
                        else types[dialect],
                    )
                    for c in rust["metadata"]
                ], (dialect, data[0], rust["metadata"])
                entry = {
                    "columns": columns,
                    "options": opts,
                    "sql": rust["sql"],
                    "python": ref["sql"],
                    "rows": data[1],
                    "cursor": data[0],
                    "params": rust["params"],
                }
                try:
                    other = read(cur, ref, dialect)
                except driver_error as exc:
                    assert (
                        dialect in ("mysql", "mssql")
                        and exc.args[0] in (1064, 102)
                        and "NULLS" in ref["sql"]
                    ), (dialect, exc)
                    entry["reference_error"] = exc.args[0]
                else:
                    assert data == other, (dialect, columns, opts, data, other)
                results.append(entry)
        return results


if __name__ == "__main__":
    report = {}
    for engine in ("postgres", "sqlite", *sys.argv[1:]):
        report[engine] = run(engine)
        print(
            engine,
            sum("rows" in r for r in report[engine]),
            "reads",
            sum("reference_error" not in r for r in report[engine]),
            "paired",
            flush=True,
        )
        if path := os.getenv("ASQUEEL_DISTINCT_ORDER"):
            Path(path).write_text(json.dumps(report, indent=2, default=str))
