"""Measure syntax on a model column versus a projection collection."""

import json
import os
import sys
import tempfile
import uuid
from contextlib import closing
from pathlib import Path

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from field_semantics import populate
from option_parity import compile_plans, database, read
from support.option_reads import query

GOOD = {
    "computed": (
        "$id,$scaled,$nullable,$distinct_sum",
        [(1, 54, 18, 11), (2, None, 0, None), (3, None, None, None)],
    ),
    "formula": ("$id,$copy", [(1, 55), (2, None), (3, None)]),
    "projection": (
        "$id,@sales.aggregate(sum($amount * 3) AS scaled)",
        [(1, 54), (2, None), (3, None)],
    ),
    "modifiers": (
        "$id,@sales.aggregate(sum(ALL $amount) AS total, sum(DISTINCT $amount) AS unique_sum, sum($amount * 2) AS doubled),@sales.count(DISTINCT $amount) AS n",
        [(1, 18, 11, 36, 2), (2, None, None, None, 0), (3, None, None, None, 0)],
    ),
    "pivot": (
        "$id,@sales.aggregate(count() AS n,pivot=($amount,[7]))",
        [(1, 2), (2, 0), (3, 0)],
    ),
    "text": ("$id,'aggr(count())' AS txt", [(i, "aggr(count())") for i in [1, 2, 3]]),
}
BAD = {
    "one_bucket": "$bucket",
    "many_buckets": "$buckets",
    "multiple": "$several",
    "missing_alias": "@sales.aggregate(sum($amount*3))",
    "old": "@sales.aggr(count())",
    "ordered_old": "@sales.order_by('$id').aggr(count())",
    "nested_old": "COALESCE(@sales.aggr(count()),0) AS n",
    "old_formula": "$removed",
}


def fixtures(dialect, schema, invalid=None):
    cfg = SqlDatabaseConfig()
    root = cfg.source.db("measures", implementation=dialect)
    root.connection(
        "main",
        **(
            {"dsn": "application_name=measures"}
            if dialect == "postgres"
            else {"database": ":memory:"}
        ),
    )
    pkg = root.packages().package("app", sqlschema=schema, sqlprefix=False)
    t = pkg.table("items", pkey="id")
    t.column("id", dtype="L")
    for name, spec in {
        "scaled": "sum($amount * :factor)",
        "nullable": "sum(COALESCE($amount,0))",
        "distinct_sum": "sum(DISTINCT $amount)",
        "bucket": "count(),pivot=($amount,[7])",
        "buckets": "count(),pivot=($amount,[4,7])",
        "several": "count(),sum($amount)",
    }.items():
        t.subQueryColumn(
            name,
            query={"table": "app.sale", "where": "$owner=#THIS.id"},
            aggr=spec,
            dtype="L",
            **({"var_factor": 3} if name == "scaled" else {}),
        )
    t.formulaColumn("copy", "$scaled+1", dtype="L")
    t.formulaColumn("removed", "@sales.aggr(count())", dtype="L")
    child = pkg.table("sale", pkey="id")
    child.column("id", dtype="L")
    child.column("owner", dtype="L").relation("app.items.id", relation_name="sales")
    child.column("amount", dtype="L")
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = []
        inputs = invalid or {**{k: v[0] for k, v in GOOD.items()}, **BAD}
        for label, columns in inputs.items():
            try:
                case = query(db, "items", columns, order_by="$id")
            except (ValueError, NotImplementedError) as exc:
                assert invalid or label in BAD, (label, exc)
                case = {
                    "table": "app.items",
                    "columns": columns,
                    "order_by": "$id",
                    "python": {"error": str(exc)},
                }
            cases.append({**case, "label": label})
        return [
            {
                "source": model.source.to_tytx(),
                "dialect": dialect,
                "prepared": bool(i),
                "cases": cases,
            }
            for i, model in enumerate((cfg, prepare_source(cfg)))
        ]
    finally:
        db.close()


def run(dialect):
    with tempfile.TemporaryDirectory() as tmp:
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        path = Path(tmp) / "plans.json"
        path.with_name("schema").write_text(schema)
        path.write_text(json.dumps(fixtures(dialect, schema)))
        plans = compile_plans(path)
        results = []
        with database(dialect, tmp) as db, closing(db.cursor()) as cursor:
            populate(cursor, dialect)
            for item in plans:
                for case in item["cases"]:
                    label = case["label"]
                    rust, ref = case["rust"], case["python"]
                    record = {"case": label, "prepared": item["prepared"]}
                    if label in BAD:
                        assert rust.get("error") and ref.get("error"), (
                            label,
                            rust,
                            ref,
                        )
                        if not label.startswith("old") and not label.endswith("_old"):
                            assert rust == ref, (label, rust, ref)
                        record.update(error=rust["error"], reference_error=ref["error"])
                    else:
                        for key in ("params", "inputs", "metadata"):
                            assert rust.get(key) == ref[key], (label, key, rust, ref)
                        data = read(cursor, rust, dialect)
                        assert (
                            data == read(cursor, ref, dialect)
                            and data[1] == GOOD[label][1]
                        ), (label, data)
                        record.update(
                            columns=data[0],
                            rows=data[1],
                            params=rust["params"],
                            sql=rust["sql"],
                        )
                    results.append(record)
        assert len(results) == 2 * (len(GOOD) + len(BAD))
        print(
            dialect,
            2 * len(GOOD),
            "paired reads",
            2 * len(BAD),
            "paired rejections",
            flush=True,
        )
        return results


if __name__ == "__main__":
    report = {d: run(d) for d in ("postgres", "sqlite", *sys.argv[1:])}
    if path := os.getenv("ASQUEEL_MEASURE_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2, default=str))
