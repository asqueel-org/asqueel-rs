"""One row choice followed by each of the four ChoiceResult alternatives."""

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
from nested_policy_parity import populate, source
from option_parity import compile_plans, database, read
from support.option_reads import query

COLUMNS = (
    "$id,@sales.@max($id).amount AS latest,"
    "@sales.@max($id).@owner_id.id AS parent_key,"
    "@sales.@max($id).@owner_id.@sales.@(order_by='CASE WHEN $amount=:pick THEN 0 ELSE 1 END,$id DESC').amount AS chosen,"
    "@sales.@max($id).@owner_id.@sales.sum($amount) AS total"
)


def fixtures(dialect, schema):
    cfg = source(dialect, schema)
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = [
            query(
                db,
                "owners",
                COLUMNS,
                order_by="$id",
                exclude_draft=False,
                exclude_logical_deleted=False,
                sqlparams={"pick": pick},
            )
            for pick in (1, 4, 0)
        ]
        for prepared, model in enumerate((cfg, prepare_source(cfg))):
            yield {
                "source": model.source.to_tytx(),
                "dialect": dialect,
                "prepared": bool(prepared),
                "cases": cases,
            }
    finally:
        db.close()


def run(dialect):
    with tempfile.TemporaryDirectory() as tmp:
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        path = Path(tmp) / "queries.json"
        path.with_name("schema").write_text(schema)
        path.write_text(json.dumps(list(fixtures(dialect, schema))))
        plans = compile_plans(path)
        results = []
        with database(dialect, tmp) as db, closing(db.cursor()) as cur:
            populate(cur, dialect)
            for f in plans:
                for q, pick in zip(f["cases"], (1, 4, 0), strict=True):
                    rust, ref = q["rust"], q["python"]
                    for key in ("params", "metadata", "inputs"):
                        assert rust.get(key) == ref[key], (
                            key,
                            rust.get(key),
                            ref[key],
                            rust.get("error"),
                        )
                    actual = read(cur, rust, dialect)
                    expected = [
                        (k, 16, k, pick or 16, 31)
                        if k != 5
                        else (5, None, None, None, None)
                        for k in range(1, 9)
                    ]
                    assert actual[1] == expected, (
                        dialect,
                        pick,
                        actual,
                        expected,
                        rust["sql"],
                    )
                    paired = read(cur, ref, dialect)
                    assert actual == paired, (dialect, pick, actual, paired)
                    results.append(
                        {
                            "prepared": f["prepared"],
                            "params": rust["params"],
                            "rows": actual[1],
                            "columns": actual[0],
                            "metadata": rust["metadata"],
                        }
                    )
            if dialect == "postgres":
                db.rollback()
        assert len(results) == 6
        return results


if __name__ == "__main__":
    report = {}
    for engine in ("postgres", "sqlite", *sys.argv[1:]):
        report[engine] = run(engine)
        print(engine, len(report[engine]), "paired choice results", flush=True)
    if path := os.environ.get("ASQUEEL_RESULT_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2, default=str))
