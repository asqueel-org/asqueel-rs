"""Exercise unquoted Asqueel WORD labels, including Bag result handling."""

import json
import os
import sys
from pathlib import Path

from binding_bridge import execute
from page_bridge import servers, session

IDS = [1, 2, 3, 4]
XML = "<GenRoBag><value>hello</value></GenRoBag>"
CASES = {
    "field": ("$id AS {}", IDS),
    "outer": ("@children.aggregate(count() AS {})", [2, 0, 0, 0]),
    "inner": ("@children.aggregate(sum($id AS {}))", [4, None, None, None]),
    "bag": ("#BAG($payload) AS {}", [XML, None, XML, None]),
    "leaves": ("#BAGCOLS($payload) AS {}", [XML, None, XML, None]),
}


def read(db, kind, alias):
    expression, values = CASES[kind]
    query = db.table("app.items").query(
        columns="$id," + expression.format(alias), order_by="$id"
    )
    plan = query.compiled
    data = execute(db, plan)
    data["bags"] = list(plan.evaluateBagColumns)
    assert data["names"] == ["id", alias], data
    assert data["rows"] == [[i, v] for i, v in zip(IDS, values)], data
    if kind in ("bag", "leaves"):
        assert data["bags"] == [(alias, kind == "leaves")], data
        for row in query.fetch():
            if kind == "bag":
                if row["id"] in (1, 3):
                    assert row[alias]["value"] == "hello"
                else:
                    assert not row[alias]
            else:
                assert row[alias] is None
                if row["id"] in (1, 3):
                    assert row[alias + "_value"] == "hello"
    return data


def reference_error(engine):
    if engine == "postgres":
        from psycopg.errors import SyntaxError as error
    elif engine == "mysql":
        from pymysql.err import ProgrammingError as error
    elif engine == "sqlite":
        from sqlite3 import OperationalError as error
    elif engine == "duckdb":
        from duckdb import ParserException as error
    else:
        from pymssql import ProgrammingError as error
    return error


def run(engine):
    syntax_error = reference_error(engine)
    result = []
    with servers(engine) as (schema, server):
        for kind in CASES:
            for alias in ("2nd", "123", "città"):
                with session(engine, schema, server, True, with_payload=True) as db:
                    rust = read(db, kind, alias)
                fields = rust["columns"]
                assert [c["name"] for c in fields] == rust["names"]
                if kind in ("bag", "leaves", "field"):
                    dtype, source = (
                        ("L", "app.items.id")
                        if kind == "field"
                        else ("X", "app.items.payload")
                    )
                    assert (fields[1]["dtype"], fields[1]["source"]) == (dtype, source)
                reference = None
                with session(engine, schema, server, False, with_payload=True) as db:
                    try:
                        reference = read(db, kind, alias)
                    except syntax_error as error:
                        assert kind in ("field", "bag", "leaves")
                        assert alias == "123" or (alias == "2nd" and engine != "mysql")
                        assert any(
                            fragment in str(error).lower()
                            for fragment in (
                                "syntax",
                                "trailing junk",
                                "unrecognized token",
                            )
                        ), error
                        status = type(error).__name__
                    else:
                        status = "match"
                        if reference != rust:
                            assert kind in ("field", "bag", "leaves")
                            assert reference == dict(rust, columns=[]), (
                                reference,
                                rust,
                            )
                            status = "missing_columns"
                result.append(
                    {
                        "kind": kind,
                        "alias": alias,
                        "rust": rust,
                        "python": status,
                        "reference": reference,
                    }
                )
                print(engine, kind, alias, status, flush=True)
    return result


if __name__ == "__main__":
    report = {engine: run(engine) for engine in sys.argv[1:]}
    Path(os.environ["ASQUEEL_WORD_REPORT"]).write_text(json.dumps(report, default=str))
