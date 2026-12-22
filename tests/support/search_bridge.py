"""Run from the crate root with PYTHONPATH=tests:../asqueel/src and a temporary PostgreSQL database."""

import ctypes
import json
import os
import tempfile
from contextlib import closing, contextmanager
from pathlib import Path

from asqueel.rust_raw import _library
from search_parity import connection, execute, fixtures
from support.traced_plans import compile_traced

METHODS = {"text": "tsQuery", "nearest": "vectorQuery", "hybrid": "hybridQuery"}


@contextmanager
def bridge(source):
    lib = _library()
    handle = lib.asql_v1_open(source.encode())
    assert handle

    def compile_steps(steps, operation="select"):
        payload = json.dumps(
            {"steps": steps, "operation": operation, "dialect": "postgres"}
        )
        # Rust writes traces to the OS descriptor, not Python's sys.stderr.
        # This test runs sequentially in a dedicated process.
        with tempfile.TemporaryFile() as output:
            saved = os.dup(2)
            try:
                os.dup2(output.fileno(), 2)
                result = lib.asql_v1_compile(handle, payload.encode())
            finally:
                os.dup2(saved, 2)
                os.close(saved)
            output.seek(0)
            trace = output.read().decode()
        try:
            plan = json.loads(ctypes.string_at(result))
        finally:
            lib.asql_v1_free(result)
        if "error" not in plan:
            assert (
                plan["compiler"] == "asqueel-rust-raw/1" and "optimization" not in plan
            )
        proof = {
            "search": trace.count("semantic direct Search "),
            "fields": trace.count("semantic direct Field "),
            "predicates": trace.count("visit where Where\n"),
        }
        if "sql" in plan:
            method = steps[0]["method"]
            opts = steps[0]["options"]
            fusion = (
                method == "hybridQuery"
                and opts.get("vector") is not None
                and opts.get("mode", "fusion") == "fusion"
            )
            assert proof["fields"] > 0 and proof["search"] == int(
                method != "vectorQuery"
            ), (steps, proof)
            assert proof["predicates"] == 1 + fusion + (len(steps) > 1), (steps, proof)
        return plan, proof

    try:
        yield compile_steps
    finally:
        lib.asql_v1_close(handle)


def step(case):
    action = case["action"]
    opts = {
        k: v
        for k, v in case.items()
        if k
        not in ("action", "text", "vector", "table", "trace_label", "rust", "python")
    }
    if action != "nearest":
        opts["querystring"] = case["text"]
    if action != "text":
        opts.update(field="body", vector=case["vector"])
    return {
        "kind": "search",
        "method": METHODS[action],
        "table": case["table"],
        "options": opts,
    }


def check(fixture):
    records = []
    with closing(connection(fixture)) as db, bridge(fixture["source"]) as compile_steps:
        for case in fixture["cases"]:
            item = step(case)
            label = case["trace_label"]
            plan, proof = compile_steps([item])
            ref = case["python"]
            assert ref == case["rust"], (label, ref, case["rust"])
            row = {
                "label": label,
                "prepared": fixture["prepared"],
                "request": item,
                "trace": proof,
            }
            if "error" in ref:
                assert "error" in plan and ref["error"] in plan["error"], (
                    label,
                    ref,
                    plan,
                )
                records.append(dict(row, error=plan["error"]))
                continue
            assert "sql" in plan, (label, plan)
            comparable = {
                "sql": plan["sql"],
                "params": plan["params"],
                "inputs": plan["input_parameters"],
                "metadata": plan["columns"],
            }
            assert comparable == ref, (label, comparable, ref)
            cursor, rows = execute(db, plan, "postgres")
            assert (cursor, rows) == execute(db, ref, "postgres")
            records.append(dict(row, cursor=cursor, rows=rows, plan=comparable))
            if "min_id" in item["options"].get("sqlparams", {}):
                opts = item["options"].copy()
                opts.update(opts.pop("sqlparams"))
                request = {**item, "options": opts}
                keyword, proof = compile_steps([request])
                assert keyword == plan, (label, keyword, plan)
                assert execute(db, keyword, "postgres") == (cursor, rows)
                records.append(
                    dict(
                        row,
                        request=request,
                        trace=proof,
                        keyword=True,
                        rows=rows,
                        cursor=cursor,
                    )
                )
                steps = [
                    {**item, "options": opts},
                    {"kind": "cte", "name": "hits", "parent": 0},
                    {"kind": "set", "op": "UNION ALL", "left": 1, "right": 1},
                    {
                        "kind": "derived",
                        "parent": 2,
                        "options": {
                            "columns": "$id",
                            "where": "$id > :min_id",
                            "min_id": 2,
                            "order_by": "$id",
                        },
                    },
                ]
                expected = sorted([(r[0],) for r in rows if r[0] > 2] * 2)
                for operation in ("select", "count"):
                    nested, proof = compile_steps(steps, operation)
                    targets = sorted(
                        v for k, v in nested["params"].items() if k.endswith("_min_id")
                    )
                    assert targets == (
                        [1, 1, 2] if proof["predicates"] == 3 else [1, 2]
                    ), (label, targets)
                    assert "sql" in nested, (label, nested)
                    columns, values = execute(db, nested, "postgres")
                    if operation == "select":
                        assert columns == [("id", 23)] and values == expected, (
                            label,
                            columns,
                            values,
                        )
                    else:
                        assert (
                            len(columns) == 1
                            and columns[0][1] == 20
                            and values == [(len(expected),)]
                        ), (label, columns, values)
                    records.append(
                        {
                            "label": label,
                            "prepared": fixture["prepared"],
                            "steps": steps,
                            "trace": proof,
                            "operation": operation,
                            "rows": values,
                            "cursor": columns,
                            "sql": nested["sql"],
                            "params": nested["params"],
                        }
                    )
    return records


def rowidx_search():
    """Application bindings must not request the cached-fetch row number."""
    cases = []
    for action, opts in [
        ("text", {"rank": False, "snippet": False}),
        ("nearest", {}),
        ("hybrid", {}),
        ("hybrid", {"mode": "rerank"}),
    ]:
        for value in (2, 8, None):
            cases.append(
                dict(
                    action=action,
                    table="app.doc",
                    columns="$id",
                    condition="$id=:rowidx",
                    rowidx=value,
                    text="backup",
                    vector=[1, 0, 0],
                    **opts,
                )
            )
    records = []
    for f in fixtures("postgres", queries=cases):
        with closing(connection(f)) as db, bridge(f["source"]) as compile_steps:
            for case in f["cases"]:
                request = step(case)
                ref = case["python"]
                assert "sql" in ref, ref
                reference = execute(db, ref, "postgres")
                expected = [2] if case["rowidx"] == 2 else []
                assert [r[0] for r in reference[1]] == expected
                fusion = case["action"] == "hybrid" and "mode" not in case
                for operation in ("select", "count"):
                    plan, proof = compile_steps([request], operation)
                    assert "sql" in plan and "warnings" not in plan, plan
                    bindings = {
                        k: v
                        for k, v in plan["params"].items()
                        if k == "rowidx" or k.endswith("_rowidx")
                    }
                    names = ["read1_rowidx", "read2_rowidx"] if fusion else ["rowidx"]
                    assert bindings == dict.fromkeys(names, case["rowidx"]), bindings
                    cursor, rows = execute(db, plan, "postgres")
                    if operation == "select":
                        assert (cursor, rows) == reference
                        assert (
                            plan["columns"] == ref["metadata"]
                            and plan["params"] == ref["params"]
                            and plan["input_parameters"] == ref["inputs"]
                        )
                    else:
                        assert rows == [(len(expected),)] and cursor == [
                            ("gnr_row_count", 20)
                        ], (cursor, rows)
                    records.append(
                        {
                            "prepared": f["prepared"],
                            "operation": operation,
                            "step": request,
                            "trace": proof,
                            "params": bindings,
                            "cursor": cursor,
                            "rows": rows,
                        }
                    )
    assert len(records) == 48
    if target := os.getenv("ASQUEEL_ROWIDX_SEARCH_REPORT"):
        Path(target).write_text(json.dumps(records, indent=2, default=str))
    print("rowidx search", len(records) // 2, "paired reads and as many Rust counts")


def run():
    os.environ.update(ASQUEEL_PAROL_TRACE="1", ASQUEEL_RAW_SQL="1")
    rowidx_search()
    data = []
    for variant in (None, "hnsw", "ivfflat"):
        for fixture in fixtures("postgres", variant):
            data.append(dict(fixture, profile=variant or "default"))
    for f in data:
        f["cases"] = [
            dict(c, trace_label=f"search{i}")
            for i, c in enumerate(f["cases"])
            if "action" in c
        ]
    with tempfile.TemporaryDirectory() as tmp:
        plans, traces = compile_traced(Path(tmp) / "queries.json", data)
        records = [dict(item, profile=f["profile"]) for f in plans for item in check(f)]
        for f in plans:
            for case in f["cases"]:
                trace = next(traces)
                if "sql" in case["rust"]:
                    assert "branch Field:" in trace, case["trace_label"]
    for profile in ("default", "hnsw", "ivfflat"):
        for prepared in (False, True):
            subset = [
                r
                for r in records
                if r["profile"] == profile and r["prepared"] == prepared
            ]
            assert len(subset) == 41 and sum("error" in r for r in subset) == 18
            assert sum(len(r.get("rows", [])) for r in subset) == 67
    print(
        len(records),
        "cases",
        sum("rows" in r for r in records),
        "reads",
        sum("error" in r for r in records),
        "rejected",
    )
    if target := os.getenv("ASQUEEL_SEARCH_BRIDGE_REPORT"):
        Path(target).write_text(json.dumps(records, indent=2, default=str))


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Enable assertions for search parity checks")
    run()
