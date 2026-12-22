"""Named optional rows followed by selector or scalar calls retain the suffix AST."""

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

PATH = "@latest.@client_id.@items."
ROWS = {
    "limit": (
        "@latest",
        [14, 21, None],
        [11, 21, None],
        [13, None, None],
        [12, 21, None],
    ),
    "unique": (
        "@unique_item",
        [11, None, None],
        [11, None, None],
        [11, None, None],
        [None, None, None],
    ),
    "joined": (
        "@peer_id.@latest",
        [21, 14, None],
        [21, 11, None],
        [None, 13, None],
        [21, 12, None],
    ),
    "projected": (
        "@latest_projected",
        [14, 21, None],
        [11, 21, None],
        [13, None, None],
        [12, 21, None],
    ),
}
FIELDS = {
    f"{prefix}_{name}": (path + "." + expr, values)
    for prefix, (path, default, first, under, both) in ROWS.items()
    for name, expr, values in [
        ("field", "id", default),
        ("empty", "@().id", default),
        ("sort", "@(order_by=$id).id", first),
        ("filter", "@($id<14).id", under),
        ("both", "@($id>11,order_by=$id).id", both),
    ]
}
CASES = {
    **FIELDS,
    "count": (PATH + "count()", [4, 1, None]),
    "total": (PATH + "sum($amount)", [17, None, None]),
    "minimum": (PATH + "@min($id).id", [11, 21, None]),
    "maximum": (PATH + "@max($qty).amount", [6, None, None]),
    "pick": (PATH + "@($id>:cut,order_by=$id).id", [12, 21, None]),
    "chain": (PATH + "@max($id).@client_id.@items.count() AS n", [4, 1, None]),
    "single": ("@unique_item.@client_id.@items.count()", [4, None, None]),
    **{
        f"{prefix}_{op}": (path + "." + expr, None)
        for prefix, (path, *_) in ROWS.items()
        for op, expr in [
            ("count", "count()"),
            ("sum", "sum($amount)"),
            ("exists", "exists()"),
            ("bundle", "aggregate(count() AS n)"),
            ("ordered", "order_by('$id').aggregate(count() AS n)"),
            ("minimum", "@min($id).id"),
            ("maximum", "@max($id).id"),
        ]
    },
    "missing": (PATH + "@min($id).missing", None),
    "bad_edge": ("@latest.@absent.count()", None),
    "exists": (PATH + "exists($id>10)", None),
    "repeated": ("@latest.@client_id.@latest.@client_id.@items.count()", None),
}


def fixtures(dialect, schema):
    cfg = entry_config(dialect, schema, named=True)
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = []
        for name, (expr, expected) in CASES.items():
            columns = "$id," + expr
            opts = {
                "order_by": "$id",
                "sqlparams": {"cut": 11} if name == "pick" else {},
            }
            try:
                case = query(db, "clients", columns, **opts)
            except (ValueError, NotImplementedError) as err:
                if expected is not None:
                    raise
                case = dict(
                    table="app.clients",
                    columns=columns,
                    python={"error": str(err)},
                    **opts,
                )
            cases.append({**case, "trace_label": name})
        return [
            {
                "source": m.source.to_tytx(),
                "dialect": dialect,
                "prepared": bool(i),
                "cases": cases,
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
                for case in model["cases"]:
                    trace = next(traces)
                    name = case["trace_label"]
                    rust, ref = case["rust"], case["python"]
                    expected = CASES[name][1]
                    item = {"case": name, "prepared": model["prepared"]}
                    if expected is None:
                        assert rust.get("error") and rust == ref, (name, rust, ref)
                        item.update(error=rust["error"], reference_error=ref["error"])
                    else:
                        assert "error" not in rust, (name, rust)
                        for key in ("params", "inputs", "metadata"):
                            assert rust[key] == ref[key], (
                                name,
                                key,
                                rust[key],
                                ref[key],
                            )
                        implicit = name not in FIELDS or name.endswith("_field")
                        assert (
                            trace.count("retain implicit")
                            == trace.count("reuse implicit begin")
                            == trace.count("reuse implicit end")
                            == int(implicit)
                        ), (name, trace[-500:])
                        if implicit:
                            reuse = trace.split("reuse implicit begin", 1)[1].split(
                                "reuse implicit end", 1
                            )[0]
                            assert "branch " not in reuse, (name, reuse[:300])
                        calls = (
                            2 if name == "chain" else int(not name.endswith("_field"))
                        )
                        assert (
                            trace.count("parol columns nodes=3 scalars=1 measures=0")
                            == 1
                            and trace.count("branch Scalar:")
                            + trace.count("branch Choice:")
                            == calls
                        ), (name, trace[-400:])
                        data = read(cur, rust, dialect)
                        reference = read(cur, ref, dialect)
                        assert data == reference and data[1] == list(
                            enumerate(expected, 1)
                        ), (name, data, reference)
                        item.update(
                            sql=rust["sql"],
                            reference_sql=ref["sql"],
                            metadata=rust["metadata"],
                            params=rust["params"],
                            inputs=rust["inputs"],
                            rows=data[1],
                            columns=data[0],
                            implicit_reuses=int(implicit),
                        )
                        if name == "pick":
                            rebound = read(
                                cur, {**rust, "params": {"cut": 13}}, dialect
                            )
                            assert rebound == read(
                                cur, {**ref, "params": {"cut": 13}}, dialect
                            )
                            assert rebound[1] == [(1, 14), (2, 21), (3, None)]
                            item.update(rebound=rebound[1])
                    results.append(item)
    print(
        dialect,
        sum("rows" in r for r in results),
        "paired reads,",
        sum("rebound" in r for r in results),
        "rebound,",
        sum("error" in r for r in results),
        "rejections",
        flush=True,
    )
    return results


if __name__ == "__main__":
    report = {d: run(d) for d in ("postgres", "sqlite", *sys.argv[1:])}
    if path := os.getenv("ASQUEEL_NAMED_CHOICE_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2, default=encode))
