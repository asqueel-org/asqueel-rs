"""Cross-check raw JSON keyword inputs against both application compilers."""

import json
import os
import sys
from contextlib import closing
from pathlib import Path

from page_bridge import servers, session
from result_metadata import application_column


def execute(db, statement):
    with closing(db.execute(statement)) as cursor:
        return {
            "names": [c[0] for c in cursor.description],
            "types": [str(c[1]) for c in cursor.description],
            "columns": [application_column(c) for c in statement.columns],
            "rows": [list(r) for r in cursor.fetchall()],
        }


def exercise(engine, schema, server, native):
    results = []
    with session(engine, schema, server, native) as db:
        table = db.table("app.items")
        for low, high in [(0, 4), (1, 5), (2, 2)]:
            for sequence in [False, True]:

                def projection(*parts, sequence=sequence):
                    return list(parts) if sequence else ",".join(parts)

                first = {
                    "columns": projection("$id", "$id+:inc AS shifted"),
                    "where": "$id>:cut",
                    "cut": low,
                    "sqlparams": {"inc": 10},
                }
                second = {
                    "columns": projection(
                        "$id",
                        "COALESCE($shifted,:fallback) AS amount",
                        "'a,b' AS label",
                    ),
                    "where": "$id<:cut",
                    "cut": high,
                    "fallback": -1,
                    "order_by": "$id DESC",
                }
                q = table.query(**first).query(**second)
                actual = execute(db, q.compiled)
                assert actual["rows"] == [
                    [i, i + 10, "a,b"] for i in [4, 3, 2, 1] if low < i < high
                ]
                assert actual["names"] == ["id", "amount", "label"]
                assert q.count() == len(actual["rows"])
                if native:
                    steps = [
                        {"kind": "table", "table": "app.items", "options": first},
                        {"kind": "derived", "parent": 0, "options": second},
                    ]
                    for operation in ("select", "count"):
                        plan = db.compiler._request(operation, steps=steps)
                        assert plan.params == {
                            "read1_inc": 10,
                            "read1_cut": low,
                            "read2_cut": high,
                            "read2_fallback": -1,
                        }, plan.params
                        observed = execute(db, db.compiler.compile_plan(plan))
                        if operation == "select":
                            assert observed == actual
                        else:
                            assert observed["rows"] == [[len(actual["rows"])]]
                results.append(actual)
        if native:
            assert db.compiler.native_calls == 24, db.compiler.native_calls
    return results


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Enable assertions for parity checks")
    report = {}
    for engine in sys.argv[1:] or ("postgres", "sqlite"):
        with servers(engine) as (schema, server):
            expected = exercise(engine, schema, server, False)
            actual = exercise(engine, schema, server, True)
            assert expected == actual and actual[::2] == actual[1::2]
            report[engine] = actual
            print(engine, len(actual), "binding cases passed", flush=True)
    if path := os.getenv("ASQUEEL_BINDING_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2, default=str))
