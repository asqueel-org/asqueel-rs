"""Cross-check page, grouping, filters and count projections on disposable tables."""

import itertools
import json
import operator
import os
import sys
import tempfile
import uuid
from contextlib import closing
from pathlib import Path
from unittest.mock import patch

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import _TreeContext
from asqueel.contracts import UnsupportedFeatureError
from option_parity import compile_plans, database, read
from support.result_metadata import plan_column

ROWS = [
    (4, 2, 8, None),
    (2, 1, None, "b"),
    (1, 1, 7, "a"),
    (5, 3, None, "c"),
    (3, 2, 9, "a"),
]


def probes():
    for limit, offset, distinct, filtered in itertools.product(
        (None, 0, 2), (None, 0, 1, 7), (None, False, True), (False, True)
    ):
        args = {
            "columns": "$bucket",
            "order_by": "$bucket DESC",
            "limit": limit,
            "offset": offset,
            "distinct": distinct,
            "where": "$id > :cut" if filtered else None,
            "sqlparams": {"cut": 2} if filtered else None,
            "group_by": None,
            "having": None,
        }
        values = [r[1] for r in ROWS if not filtered or r[0] > 2]
        if distinct:
            values = set(values)
        ordered = sorted(values, reverse=True)[offset or 0 :][: limit or None]
        yield args, False, [[n] for n in ordered]
    for bags, pkey in itertools.product((False, True), repeat=2):
        args = {
            "columns": "*",
            "bagFields": bags,
            "addPkeyColumn": pkey,
            "order_by": None,
        }
        yield (
            args,
            False,
            [
                list(r[: 4 if bags else 3]) + ([r[0]] if pkey else [])
                for r in sorted(ROWS, reverse=True)
            ],
        )
    for grouped, distinct, filtered, pkey, count in itertools.product(
        (False, True), repeat=5
    ):
        args = {
            "columns": "$bucket",
            "order_by": "$bucket",
            "distinct": distinct,
            "addPkeyColumn": pkey,
        }
        rows = sorted(
            (r for r in ROWS if not filtered or r[0] > 1), key=lambda r: (r[1], r[0])
        )
        if filtered:
            args.update(where="$id > :cut", sqlparams={"cut": 1})
        values = [[r[1]] for r in rows]
        if grouped:
            args.update(
                columns="$bucket, SUM($amount) AS subtotal",
                group_by="$bucket",
                having="COUNT(*) >= :least",
            )
            args.setdefault("sqlparams", {})["least"] = 2
            values = []
            for key, group in itertools.groupby(rows, key=lambda r: r[1]):
                members = list(group)
                if len(members) >= 2:
                    total = sum(r[2] for r in members if r[2] is not None)
                    values.append([key] if count else [key, total])
        elif distinct:
            values = [[v] for v in sorted({r[1] for r in rows})]
        elif count:
            values = [[len(rows)]]
        elif pkey:
            args["order_by"] = "$bucket,$id"
            values = [[r[1], r[0]] for r in rows]
        yield args, count, values
    for key, bad in (
        ("limit", -1),
        ("offset", -1),
        ("limit", True),
        ("offset", 1.25),
        ("distinct", "yes"),
        ("bagFields", None),
        ("addPkeyColumn", 1),
    ):
        yield {"columns": "$id", key: bad}, False, None


def named_plan(db, query):
    # Observe the final named SQL including WITH, before driver adaptation.
    with patch.object(
        db.adapter, "prepare_sql", wraps=db.adapter.prepare_sql
    ) as observe:
        plan = query.compiled
    assert observe.call_count == 1
    sql, params = observe.call_args.args[:2]
    return {
        "sql": sql,
        "metadata": [plan_column(c) for c in plan.columns],
        "inputs": list(plan.input_parameters),
        "params": params,
    }


def shared_ctes(db, dialect):
    node = db.table("app.node")
    names = ["chosen", "bad-name"]
    if dialect == "postgres":
        names.extend(["x" * 63, "x" * 64])
    for name, hint, paged in itertools.product(
        names, (None, True, False), (False, True)
    ):
        first = {
            "columns": "$id,$bucket",
            "where": "$id>:cut",
            "sqlparams": {"cut": 1},
            "order_by": "$id",
            "limit": 3 if paged else None,
        }
        args = {
            "columns": "$id,$bucket",
            "where": "$id>:cut",
            "sqlparams": {"cut": 2},
            "order_by": "$id DESC",
        }
        unsupported = hint is not None and dialect in ("mysql", "mssql")
        expected_error = (
            "Invalid CTE name"
            if name == "bad-name"
            else "CTE names must be at most 63 bytes"
            if len(name) > 63
            else "This adapter does not support CTE materialization hints"
            if unsupported
            else None
        )
        try:
            q = node.query(**first).cte(name, materialized=hint)
            reference = named_plan(db, (q | q).query(**args))
        except (ValueError, UnsupportedFeatureError) as error:
            assert str(error) == expected_error
            reference = {"error": str(error)}
            expected = None
        else:
            assert expected_error is None
            values = sorted(ROWS)[1 : 4 if paged else None]
            expected = [
                list(row[:2])
                for row in reversed(values)
                if row[0] > 2
                for _ in range(2)
            ]
        yield {
            **args,
            "table": "app.node",
            "count_plan": False,
            "first": first,
            "operator": "shared_cte",
            "cte": name,
            "materialized": hint,
            "python": reference,
            "expected": expected,
        }


def compositions(db):
    node = db.table("app.node")
    operations = {
        "source": None,
        "union": operator.add,
        "union_all": operator.or_,
        "intersect": operator.and_,
        "except": operator.sub,
    }
    for op, paged, grouped, distinct, offset in itertools.product(
        operations, (False, True), (False, True), (False, True), (0, 1)
    ):

        def branch(cut, paged=paged):
            return {
                "columns": "$id,$bucket,$amount",
                "where": "$id > :cut",
                "order_by": "$id",
                "limit": 3 if paged else None,
                "sqlparams": {"cut": cut},
            }

        first, second = branch(0), branch(2)
        left, right = sorted(ROWS)[: 3 if paged else None], sorted(ROWS)[2:]
        values = {
            "source": left,
            "union": set(left) | set(right),
            "union_all": left + right,
            "except": set(left) - set(right),
            "intersect": set(left) & set(right),
        }[op]
        values = sorted([r for r in values if r[0] > 1], key=lambda r: r[1])
        args = {
            "columns": "$bucket",
            "where": "$id > :cut",
            "sqlparams": {"cut": 1},
            "distinct": distinct,
            "order_by": "$bucket DESC",
            "limit": 3,
            "offset": offset,
        }
        if grouped:
            args.update(
                columns="$bucket,COUNT(*) AS n",
                group_by="$bucket",
                having="COUNT(*) >= :least",
            )
            args["sqlparams"]["least"] = 2
            expected = []
            for key, group in itertools.groupby(values, key=lambda r: r[1]):
                n = len(list(group))
                if n >= 2:
                    expected.append([key, n])
        else:
            keys = [r[1] for r in values]
            expected = [[k] for k in (sorted(set(keys)) if distinct else keys)]
        expected = expected[::-1][offset : offset + 3]
        q = node.query(**first)
        if op != "source":
            q = operations[op](q, node.query(**second))
        q = q.query(**args)
        reference = named_plan(db, q)
        yield {
            **args,
            "table": "app.node",
            "count_plan": False,
            "first": first,
            "second": second,
            "operator": op,
            "python": reference,
            "expected": expected,
        }


def node_config(dialect, schema):
    cfg = SqlDatabaseConfig()
    root = cfg.source.db("pages", implementation=dialect)
    root.connection(
        "main",
        **(
            {"dsn": "application_name=query_clause_parity"}
            if dialect == "postgres"
            else {"database": ":memory:"}
        ),
    )
    table = (
        root.packages()
        .package("app", sqlprefix=False, sqlschema=schema)
        .table("node", pkey="id", order_by="$id DESC")
    )
    for name in ("id", "bucket", "amount", "payload"):
        table.column(name, dtype="X" if name == "payload" else "I")
    return cfg


def fixture(dialect, schema):
    cfg = node_config(dialect, schema)
    source = cfg.source.to_tytx()
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    cases = []
    try:
        for args, count, expected in probes():
            compile_plan = db.compiler.plan_count if count else db.compiler.plan_select
            try:
                plan = compile_plan(table="app.node", **args)
                reference = {
                    "sql": plan.get_sqltext(db.adapter),
                    "metadata": [plan_column(c) for c in plan.result_columns],
                    "inputs": list(plan.input_parameters),
                    "params": dict(plan.params),
                }
            except ValueError as exc:
                if expected is not None:
                    raise
                reference = {"error": str(exc)}
            assert ("error" in reference) == (expected is None), args
            cases.append(
                {
                    **args,
                    "table": "app.node",
                    "count_plan": count,
                    "python": reference,
                    "expected": expected,
                }
            )
        cases.extend(compositions(db))
        cases.extend(shared_ctes(db, dialect))
    finally:
        db.close()
    return {"source": source, "cases": cases}


def populate(dialect, cursor):
    create = "CREATE TEMP TABLE" if dialect == "postgres" else "CREATE TABLE"
    cursor.execute(
        f"{create} node(id int PRIMARY KEY,bucket int,amount int,payload varchar(12))"
    )
    cursor.execute(
        "INSERT INTO node VALUES(4,2,8,NULL),(2,1,NULL,'b'),(1,1,7,'a'),(5,3,NULL,'c'),(3,2,9,'a')"
    )


def compare(dialect, cursor, cases):
    populate(dialect, cursor)
    results = []
    for i, case in enumerate(cases, 1):
        rust, ref, expected = case["rust"], case["python"], case["expected"]
        context = (dialect, i, case)
        options = {
            k: v for k, v in case.items() if k not in ("expected", "python", "rust")
        }
        if expected is None:
            assert rust == ref, context
            results.append({"options": options, **rust})
            continue
        for key in ("inputs", "metadata", "params"):
            assert rust.get(key) == ref[key], (key, context)
        if case.get("operator") == "shared_cte":
            assert rust["sql"].upper().count("WITH ") == 1, context
            hint = case["materialized"]
            assert ("MATERIALIZED" in rust["sql"]) == (hint is not None), context
            assert ("NOT MATERIALIZED" in rust["sql"]) == (hint is False), context
            assert sorted(rust["params"].values()) == [1, 2], context
        actual = read(cursor, rust, dialect)
        reference = read(cursor, ref, dialect)
        assert actual[0] == reference[0], (actual[0], reference[0], context)
        for data in (actual, reference):
            rows = [list(r) for r in data[1]]
            if case["count_plan"]:
                rows.sort()
            assert rows == expected, (rows, context)
        results.append(
            {
                "options": options,
                "columns": actual[0],
                "rows": rows,
                "inputs": rust["inputs"],
                "params": rust["params"],
            }
        )
    return results


def run(dialect):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "plans.json"
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        (path.parent / "schema").write_text(schema)
        path.write_text(json.dumps([fixture(dialect, schema)]))
        cases = compile_plans(path)[0]["cases"]
        with database(dialect, tmp) as db, closing(db.cursor()) as cursor:
            return compare(dialect, cursor, cases)


if __name__ == "__main__":
    report = {}
    for engine in ("postgres", "sqlite", *sys.argv[1:]):
        report[engine] = run(engine)
        errors = sum("error" in r for r in report[engine])
        print(
            engine,
            len(report[engine]) - errors,
            "paired reads,",
            errors,
            "matching rejections",
            flush=True,
        )
        if path := os.getenv("ASQUEEL_CLAUSE_REPORT"):
            Path(path).write_text(json.dumps(report, indent=2, default=str))
