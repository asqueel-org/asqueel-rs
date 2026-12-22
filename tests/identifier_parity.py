"""Verify literal result names independently of Python template replacement."""

import json
import os
import sys
import tempfile
import uuid
from collections import Counter
from contextlib import closing, nullcontext
from pathlib import Path

from subquery_measures import compile_plans, database, fixtures, populate, read

IDS = [1, 2, 3]
CASES = {
    "field": ('$id AS "price $id"', "price $id", IDS),
    "missing": ('$id AS "$missing"', "$missing", IDS),
    "relation": (
        '@sales.aggregate(count() AS "from @ghost.field")',
        "from @ghost.field",
        [3, 1, 0],
    ),
    "escaped": (
        '@sales.aggregate(sum($amount AS "€ ""$id"" AS x, n"))',
        '€ "$id" AS x, n',
        [18, None, None],
    ),
    "param": ('$id AS "with :missing"', "with :missing", IDS),
    "comment": ('$id AS "tag -- /* $id"', "tag -- /* $id", IDS),
    "ordinary": ('$id AS "Order ""Count"""', 'Order "Count"', IDS),
}


def syntax_error(dialect):
    if dialect == "postgres":
        from psycopg.errors import SyntaxError as PostgresSyntaxError

        return PostgresSyntaxError
    if dialect == "sqlite":
        from sqlite3 import OperationalError

        return OperationalError
    if dialect == "duckdb":
        from duckdb import ParserException

        return ParserException
    if dialect == "mysql":
        import pymysql

        return pymysql.err.ProgrammingError
    import pymssql

    return pymssql.ProgrammingError


def run(dialect):
    expected_error = syntax_error(dialect)
    with tempfile.TemporaryDirectory() as tmp:
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        path = Path(tmp) / "plans.json"
        path.with_name("schema").write_text(schema)
        path.write_text(
            json.dumps(
                fixtures(
                    dialect, schema, {name: case[0] for name, case in CASES.items()}
                )
            )
        )
        plans = compile_plans(path)
        results = []
        with database(dialect, tmp) as db, closing(db.cursor()) as cursor:
            populate(cursor, dialect)
            for item in plans:
                for case in item["cases"]:
                    label, rust, ref = case["label"], case["rust"], case["python"]
                    _, name, expected = CASES[label]
                    assert "error" not in rust and not rust["params"], (label, rust)
                    data = read(cursor, rust, dialect)
                    assert (
                        [col[0] for col in data[0]]
                        == [col["name"] for col in rust["metadata"]]
                        == [name]
                    ), (label, data, rust)
                    assert data[1] == [(v,) for v in expected], (label, data)
                    record = {
                        "case": label,
                        "prepared": item["prepared"],
                        "columns": data[0],
                        "rows": data[1],
                        "sql": rust["sql"],
                    }
                    if "error" in ref:
                        assert (
                            ref["error"]
                            == {
                                "missing": "Unknown column app.items.missing",
                                "relation": "Relation @ghost not found",
                            }[label]
                        ), (label, ref)
                        record.update(status="python_rejected", error=ref["error"])
                    else:
                        assert (
                            ref["params"] == rust["params"]
                            and ref["inputs"] == rust["inputs"]
                        ), (label, ref, rust)
                        try:
                            with (
                                db.transaction()
                                if dialect == "postgres"
                                else nullcontext()
                            ):
                                peer = read(cursor, ref, dialect)
                        except expected_error as exc:
                            if dialect in ("mysql", "mssql"):
                                assert (
                                    exc.args[0]
                                    == {"mysql": 1064, "mssql": 102}[dialect]
                                )
                            if dialect == "sqlite":
                                assert 'near "t0": syntax error' in str(exc)
                            marker = {
                                "field": 'price "',
                                "comment": 'tag -- /* "',
                                "escaped": '€ """""',
                            }[label]
                            assert marker + 't0"."id"' in ref["sql"]
                            record.update(
                                status="reference_error",
                                error=str(exc),
                                reference_sql=ref["sql"],
                            )
                        else:
                            assert (
                                data == peer and ref["metadata"] == rust["metadata"]
                            ), (label, data, peer, ref)
                            record.update(status="equal")
                    results.append(record)
        assert len(results) == 2 * len(CASES)
        print(dialect, Counter(row["status"] for row in results), flush=True)
        return results


if __name__ == "__main__":
    report = {d: run(d) for d in ("postgres", "sqlite", *sys.argv[1:])}
    if path := os.getenv("ASQUEEL_IDENTIFIER_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2, default=str))
