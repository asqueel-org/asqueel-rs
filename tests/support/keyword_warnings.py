"""Compare application keyword warnings to direct raw JSON responses."""

import ctypes
import json
import os
import sys
import warnings
from functools import wraps
from pathlib import Path
from unittest.mock import patch

from asqueel import UnusedQueryParameterWarning
from binding_bridge import execute
from page_bridge import servers, session


def cases(table):
    for extra in (
        {"limt": 1, "colour": "private", "sqlparams": {"extra": 2}},
        {"sqlparams": {"extra": 2}},
        {"unused": None},
    ):
        opts = dict(columns="$id", where="$id>:cut", cut=1, order_by="$id", **extra)
        yield table.query(**opts), dict(table="app.items", **opts), [2, 3, 4]
    for paged in (False, True):
        for shared in (False, True):
            base = {
                "columns": "$id",
                "where": "$id>:cut",
                "cut": 1,
                "order_by": "CASE WHEN $id=:preferred THEN 0 ELSE 1 END,$id",
                "preferred": 3,
                "lower_only": 12,
            }
            if paged:
                base["limit"] = 2
            top = {
                "columns": "$id",
                "where": "$id<:last",
                "last": 5,
                "order_by": "$id",
                "cut": 10,
            }
            q = table.query(**base)
            steps = [{"kind": "table", "table": "app.items", "options": base}]
            if shared:
                named = q.cte("chosen")
                q = named.unionAll(named)
                steps.extend(
                    [
                        {"kind": "cte", "parent": 0, "name": "chosen"},
                        {"kind": "set", "op": "UNION ALL", "left": 1, "right": 1},
                    ]
                )
            steps.append({"kind": "derived", "parent": len(steps) - 1, "options": top})
            expected = [2, 3] if paged else [2, 3, 4]
            yield (
                q.query(**top),
                {"steps": steps},
                sorted(expected * (2 if shared else 1)),
            )

    # The application accepts rowidx as a binding. Only the low-level
    # compiler option with that spelling is unavailable.
    for extra, expected in [
        ({"rowidx": True}, [1, 2, 3, 4]),
        ({"where": "$id=:rowidx", "rowidx": 2}, [2]),
        ({"where": "$id=:rowidx", "sqlparams": {"rowidx": 2}}, [2]),
        ({"where": "$id=:rowidx", "rowidx": None}, []),
    ]:
        opts = dict(columns="$id", order_by="$id", **extra)
        yield table.query(**opts), dict(table="app.items", **opts), expected
    leaf = {"columns": "$id", "where": "$id>:rowidx", "rowidx": 1}
    top = {"columns": "$id", "where": "$id<:rowidx", "rowidx": 4, "order_by": "$id"}
    named = table.query(**leaf).cte("chosen")
    steps = [
        {"kind": "table", "table": "app.items", "options": leaf},
        {"kind": "cte", "parent": 0, "name": "chosen"},
        {"kind": "set", "op": "UNION ALL", "left": 1, "right": 1},
        {"kind": "derived", "parent": 2, "options": top},
    ]
    yield named.unionAll(named).query(**top), {"steps": steps}, [2, 2, 3, 3]


def compile_and_check(db, query, options, operation, native):
    if native:
        # The Python application normally merges kwargs into sqlparams.
        # Preserve the original distinction via a direct JSON request.
        packets = []
        compile_request = db.compiler._compile

        @wraps(compile_request)
        def capture(handle, payload):
            pointer = compile_request(handle, payload)
            packets.append(json.loads(ctypes.string_at(pointer)))
            return pointer

        with patch.object(db.compiler, "_compile", capture):
            plan = db.compiler._request(operation, **options)
        (packet,) = packets
        assert packet["compiler"] == "asqueel-rust-raw/1"
        assert (
            all(column["name"] != "_rowidx" for column in packet["columns"])
            and "ROW_NUMBER(" not in packet["sql"].upper()
        )
        notices = packet.get("warnings", [])
        assert ("warnings" in packet) == bool(notices)
        assert "private" not in json.dumps(notices)
        messages = [
            f"query keyword {w['name']!r} is not used by the query; its parameters are: {', '.join(w['input_parameters'])}"
            for w in notices
        ]
        compiled = db.compiler.compile_plan(plan)
    else:
        with warnings.catch_warnings(record=True) as seen:
            warnings.simplefilter("always", UnusedQueryParameterWarning)
            compiled = (
                query.compiled
                if operation == "select"
                else query._compile(db.compiler.count)
            )
        messages = [
            str(w.message) for w in seen if w.category is UnusedQueryParameterWarning
        ]
    return compiled, messages


def rejected(db, native):
    # application_table._UNSUPPORTED excluding the supported addPkeyColumn.
    reserved = (
        "aggregateRows",
        "_aggregateRows",
        "relationDict",
        "joinConditions",
        "sqlContextName",
        "ignoreTableOrderBy",
        "subtable",
        "_storename",
        "storename",
        "locale",
        "mode",
        "checkPermissions",
        "aliasPrefix",
        "lazy",
        "eager",
        "virtual_columns",
        "ignoreMissing",
        "ignoreDuplicate",
        "jc_key",
    )
    probes = [{"where": f"$id=:{name}", name: 1} for name in reserved]
    probes.extend(
        [
            {"where": "$id=:x", "sqlparams": {"x": 1}, "x": 2},
            {
                "where": "$id=:x OR $id=:y",
                "sqlparams": {"y": 2, "x": 1},
                "y": 2,
                "x": 1,
            },
            {"where": {"id": 1}, "sqlparams": {"__filter_0": 2}},
            {"limit": -1},
            {"offset": -1},
            {"distinct": "wrong"},
            {"for_update": "BAD"},
            {"ignore_partition": 1},
            {"excludeDraft": True, "exclude_draft": False},
        ]
    )
    outcome = []
    for opts in probes:
        with warnings.catch_warnings():
            warnings.simplefilter("error", UnusedQueryParameterWarning)
            try:
                if native:
                    db.compiler._request(
                        "select", table="app.items", columns="$id", **opts
                    )
                else:
                    _ = db.table("app.items").query("$id", **opts).compiled
            except (ValueError, NotImplementedError) as error:
                outcome.append({"options": opts, "message": str(error)})
            else:
                raise AssertionError(("accepted invalid option", opts))
    return outcome


def exercise(engine, schema, server, native):
    checks = []
    with session(engine, schema, server, native) as db:
        for query, options, expected in cases(db.table("app.items")):
            for operation in ("select", "count"):
                compiled, messages = compile_and_check(
                    db, query, options, operation, native
                )
                actual = execute(db, compiled)
                if operation == "select":
                    assert actual["rows"] == [[v] for v in expected] and actual[
                        "names"
                    ] == ["id"], actual
                else:
                    assert actual["rows"] == [[len(expected)]] and actual["names"] == [
                        "gnr_row_count"
                    ], actual
                checks.append(
                    dict(
                        actual,
                        operation=operation,
                        warnings=messages,
                        params=dict(compiled.params),
                    )
                )
        errors = rejected(db, native)
        if native:
            assert db.compiler.native_calls == len(checks)
    return checks, errors


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Enable assertions for parity checks")
    report = {}
    for engine in sys.argv[1:] or ("postgres", "sqlite"):
        with servers(engine) as (schema, server):
            expected, python_errors = exercise(engine, schema, server, False)
            actual, rust_errors = exercise(engine, schema, server, True)
            for i, (ref, rust) in enumerate(zip(expected, actual, strict=True)):
                assert ref == rust, (engine, i, ref, rust)
            assert len(actual) == 24 and [
                len(item["warnings"]) for item in actual[::2]
            ] == [
                2,
                0,
                1,
                3,
                3,
                2,
                2,
                1,
                0,
                0,
                0,
                0,
            ]
            for step in actual[-2:]:
                assert step["params"] == {"read1_rowidx": 1, "read2_rowidx": 4}

            assert len(python_errors) == len(rust_errors) == 28
            assert [r["options"] for r in rust_errors] == [
                r["options"] for r in python_errors
            ]
            for rust, ref in zip(rust_errors, python_errors, strict=True):
                assert rust["message"].removeprefix("query: ") == ref["message"], (
                    engine,
                    rust,
                    ref,
                )
            report[engine] = {
                "paired": actual,
                "rust_errors": rust_errors,
                "python_errors": python_errors,
            }
            print(
                engine,
                len(actual),
                "paired statements",
                sum(len(item["warnings"]) for item in actual),
                "warnings",
                len(rust_errors),
                "paired rejections",
            )
    if path := os.getenv("ASQUEEL_KEYWORD_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2, default=str))
