"""Member selection across bounded, projected, singleton and physical sources."""

import json
import os
import sys
import tempfile
import uuid
from contextlib import closing
from pathlib import Path

from asqueel import AsqueelDb
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from option_parity import database, read
from support.entry_fixture import entry_config, populate
from support.option_reads import query
from support.traced_plans import compile_traced, encode

ORDER = {"order_by": "$qty DESC"}
PROJECT = {"query": {"columns": "*"}}
RELATIONS = {
    "board": dict(ORDER, limit=2),
    "projected": dict(ORDER, **PROJECT, limit=2),
    "rows": PROJECT,
    "single": dict(ORDER, **PROJECT, limit=1),
}
# Candidate id with inherited order, with filter, with explicit order.
CHOICES = {
    "board": (13, 13, 13),
    "projected": (13, 13, 12),
    "rows": (11, 12, 12),
    "single": (12, 12, 12),
    "items": (11, 12, 13),
}


def cases():
    for name, (first, filtered, explicit) in CHOICES.items():
        for selector, field, expected in [
            ("@()", "id", [first, 21]),
            ("@($id>:cut)", "id", [filtered, 21]),
            ("@(order_by=$qty DESC)", "id", [explicit, 21]),
            ("@()", "qty", [-1 if first == 11 else 2, 0]),
            ("@()", "amount", [5 if first == 11 else 6, None]),
            ("@()", "tag", ["B" if first == 11 else "A", "B"]),
            ("@()", "@client_id.minimum", [0, 3]),
        ]:
            yield (
                f"@{name}.{selector}.{field}",
                [*expected, None],
                name in ("board", "projected", "rows")
                and field in ("id", "qty", "amount"),
            )


def fixtures(dialect, schema):
    cfg = entry_config(
        dialect, schema, projections=RELATIONS.items(), quantity_type="I"
    )
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        queries = []
        for i, (expr, _, _) in enumerate(cases()):
            case = query(
                db,
                "clients",
                "$id," + expr + " AS chosen",
                order_by="$id",
                sqlparams={"cut": 11} if ":cut" in expr else {},
            )
            queries.append({**case, "trace_label": f"member_{i}"})
        return [
            {
                "source": m.source.to_tytx(),
                "dialect": dialect,
                "prepared": bool(i),
                "cases": queries,
            }
            for i, m in enumerate((cfg, prepare_source(cfg)))
        ]
    finally:
        db.close()


def run(dialect):
    results = []
    with tempfile.TemporaryDirectory() as tmp:
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        path = Path(tmp) / "plans.json"
        path.with_name("schema").write_text(schema)
        models, traces = compile_traced(path, fixtures(dialect, schema))
        with database(dialect, tmp) as db, closing(db.cursor()) as cur:
            populate(cur, dialect)
            for model in models:
                for case, (expr, expected, picked_integer) in zip(
                    model["cases"], cases(), strict=True
                ):
                    trace = next(traces)
                    assert trace.count("branch Choice:") == 1
                    rust, ref = case["rust"], case["python"]
                    for key in ("params", "inputs", "metadata"):
                        assert rust.get(key) == ref[key], (
                            expr,
                            key,
                            rust.get(key),
                            ref[key],
                            rust.get("error"),
                        )
                    data = read(cur, rust, dialect)
                    reference = read(cur, ref, dialect)
                    assert data == reference and data[1] == list(
                        enumerate(expected, 1)
                    ), (expr, data, reference)
                    if dialect == "mysql":
                        target = (
                            "8"
                            if picked_integer
                            else ("253" if expr.endswith(".tag") else "3")
                        )
                        assert data[0][1] == ("chosen", target), (expr, data[0])
                    results.append(
                        {
                            "case": expr,
                            "prepared": model["prepared"],
                            "sql": rust["sql"],
                            "reference_sql": ref["sql"],
                            "metadata": rust["metadata"],
                            "params": rust["params"],
                            "inputs": rust["inputs"],
                            "rows": data[1],
                            "columns": data[0],
                            "picked_integer": picked_integer,
                        }
                    )
    assert len(results) == 70
    print(dialect, len(results), "matching reads and cursor descriptions", flush=True)
    return results


if __name__ == "__main__":
    report = {d: run(d) for d in ("postgres", "sqlite", *sys.argv[1:])}
    if path := os.getenv("ASQUEEL_MEMBER_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2, default=encode))
