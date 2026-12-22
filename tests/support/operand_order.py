"""Check order validation, scope isolation and actual pagination through the raw library."""

import json
import os
import sys
from contextlib import closing
from pathlib import Path

from page_bridge import servers, session


def branch(table, form, limit, offset, preferred):
    order = "CASE WHEN $id=:preferred THEN 0 ELSE 1 END,$id DESC"
    options = {
        "order_by": order,
        "sqlparams": {"preferred": preferred},
        "limit": limit,
        "offset": offset,
    }
    if form == "alias":
        return table.query("$id").query(
            "$id AS label",
            **{
                **options,
                "order_by": "$label DESC",
                "sqlparams": {},
            },
        )
    return table.query("$id", **options)


def expected_ids(form, limit, offset, key):
    values = [4, 3, 2, 1]
    ids = sorted(values, key=lambda i: i != key) if form != "alias" else values
    return ids[offset or 0 :][: limit or None]


def run(engine, schema, server, native):
    reads = []
    invalid = []
    with session(engine, schema, server, native) as db:
        table = db.table("app.items")
        for form in ("derived", "cte", "union", "alias"):
            for limit, offset in ((None, None), (0, 0), (2, None), (2, 1)):
                for priority in (1, 3):
                    source = branch(table, form, limit, offset, priority)
                    result = expected_ids(form, limit, offset, priority)
                    if form == "cte":
                        hit = source.cte("chosen")
                        source = hit.unionAll(hit)
                        result *= 2
                    elif form == "union":
                        source = source.unionAll(branch(table, form, limit, offset, 2))
                        result += expected_ids(form, limit, offset, 2)
                    field = "$label" if form == "alias" else "$id"
                    outer = source.query(
                        field + " AS result_id",
                        order_by=f"CASE WHEN {field}=:preferred THEN 0 ELSE 1 END,{field}",
                        sqlparams={"preferred": 4},
                    )
                    plan = outer.compiled
                    with closing(db.execute(plan)) as cursor:
                        rows = [r[0] for r in cursor.fetchall()]
                        meta = [(d[0], str(d[1])) for d in cursor.description]
                    count = outer.count()
                    assert rows == sorted(
                        result, key=lambda i: (i != 4, i)
                    ) and count == len(result), (
                        engine,
                        form,
                        limit,
                        offset,
                        priority,
                        rows,
                        count,
                    )
                    assert [m[0] for m in meta] == ["result_id"]
                    bound = sorted(
                        v
                        for name, v in plan.params.items()
                        if name.endswith("_preferred")
                    )
                    wanted = [4]
                    if (limit or offset) and form != "alias":
                        wanted.append(priority)
                        if form == "union":
                            wanted.append(2)
                    assert bound == sorted(wanted), (
                        engine,
                        form,
                        limit,
                        offset,
                        plan.params,
                    )
                    reads.append(
                        {
                            "form": form,
                            "limit": limit,
                            "offset": offset,
                            "priority": priority,
                            "rows": rows,
                            "count": count,
                            "cursor": meta,
                            "inputs": list(plan.input_parameters),
                            "values": bound,
                        }
                    )
        for order in ("$missing", "@ghost.id", "$id DESC,", "@ghost.aggr(count())"):
            for form in ("derived", "cte", "union", "count"):
                q = table.query("$id", order_by=order)
                try:
                    if form == "count":
                        n = q.count()
                    else:
                        if form == "cte":
                            q = q.cte("invalid_sort")
                        if form == "union":
                            q = q.unionAll(table.query("$id"))
                        n = len(q.query("$id").fetch(row_factory=tuple))
                except (ValueError, NotImplementedError, KeyError) as err:
                    invalid.append({"form": form, "order": order, "error": str(err)})
                else:
                    invalid.append({"form": form, "order": order, "rows": n})
        if native:
            assert all("error" in r for r in invalid), invalid
    return reads, invalid


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Enable assertions for order validation")
    report = {}
    for engine in sys.argv[1:] or ("postgres", "sqlite"):
        with servers(engine) as (schema, server):
            expected, ref = run(engine, schema, server, False)
            actual, rust = run(engine, schema, server, True)
            assert len(actual) == 32 and actual == expected, next(
                ((a, b) for a, b in zip(actual, expected) if a != b), None
            )
            report[engine] = {"reads": actual, "negative": rust, "python": ref}
            print(
                engine,
                len(actual),
                "paired reads and counts",
                len(rust),
                "Rust rejections",
                sum("error" in r for r in ref),
                "Python rejections",
                flush=True,
            )
    if target := os.getenv("ASQUEEL_OPERAND_ORDER_REPORT"):
        Path(target).write_text(json.dumps(report, indent=2))
