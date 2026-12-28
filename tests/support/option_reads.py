"""Compile original and prepared models, then execute both compilers on one fixture."""

import json
import tempfile
import uuid
from contextlib import closing

if __package__:
    from .result_metadata import plan_column
else:
    from result_metadata import plan_column
from pathlib import Path

from option_parity import compile_plans, database, read


def query(db, table, columns, **opts):
    spec = {
        "table": table if "." in table else "app." + table,
        "columns": columns,
        **opts,
    }
    plan = db.compiler.plan_select(**spec)
    spec["python"] = {
        "sql": plan.get_sqltext(db.adapter),
        "metadata": [plan_column(c) for c in plan.result_columns],
        "params": dict(plan.params),
        "inputs": list(plan.input_parameters),
    }
    return spec


def compare(dialect, fixtures, invalid_models, populate, check, counts):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "plans.json"
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        (path.parent / "schema").write_text(schema)
        path.write_text(json.dumps(list(fixtures(dialect, schema))))
        invalid = list(invalid_models(dialect))
        path.with_suffix(".errors").write_text(json.dumps(invalid))
        plans = compile_plans(path)
        results = []
        with database(dialect, tmp) as db, closing(db.cursor()) as cursor:
            populate(cursor, dialect)
            for f in plans:
                profile = {k: v for k, v in f.items() if k not in ("source", "cases")}
                for i, case in enumerate(f["cases"]):
                    ref, rust = case["python"], case["rust"]
                    for k in ("metadata", "inputs", "params"):
                        assert ref[k] == rust.get(k), (profile, i, k, ref[k], rust)
                    expected = read(cursor, ref, dialect)
                    actual = read(cursor, rust, dialect)
                    assert actual == expected, (profile, i, actual, expected)
                    check(f, i, actual)
                    results.append(
                        dict(
                            profile,
                            case=i,
                            columns=actual[0],
                            rows=actual[1],
                            metadata=rust["metadata"],
                            inputs=rust["inputs"],
                            params=rust["params"],
                        )
                    )
            if dialect == "postgres":
                db.rollback()
        assert (len(results), len(invalid)) == counts
        return {"reads": results, "rejected": [e["errors"] for e in invalid]}
