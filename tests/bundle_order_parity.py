"""One ordered relationship supplying two collections and an unordered count."""

import json
import os
import tempfile
from contextlib import closing
from pathlib import Path

from asqueel import AsqueelDb
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from field_semantics import populate, source
from option_parity import compile_plans, database, read
from support.option_reads import query

COLUMNS = (
    "$id,@sales.order_by('COALESCE($amount,:fallback) DESC,$id DESC')"
    ".aggregate(join($id,',') AS ids,to_json($id) AS entries,count() AS n)"
)


def fixtures(dialect, tmp):
    cfg = source(
        dialect,
        "pg_temp" if dialect == "postgres" else "main",
        (False, False, False),
        tmp,
    )
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = [
            query(db, "items", COLUMNS, order_by="$id", sqlparams={"fallback": v})
            for v in (9, 0)
        ]
        for model in (cfg, prepare_source(cfg)):
            yield {"source": model.source.to_tytx(), "dialect": dialect, "cases": cases}
    finally:
        db.close()


def run(dialect):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "queries.json"
        path.write_text(json.dumps(list(fixtures(dialect, tmp))))
        plans = compile_plans(path)
        results = []
        with database(dialect, tmp) as con, closing(con.cursor()) as cur:
            populate(cur, dialect)
            cur.execute("INSERT INTO sale VALUES (15,1,NULL)")
            for prepared, fixture in enumerate(plans):
                for case, fallback in zip(fixture["cases"], (9, 0), strict=True):
                    rust, ref = case["rust"], case["python"]
                    for key in ("params", "inputs", "metadata"):
                        assert rust[key] == ref[key], (key, rust, ref)
                    ids = [15, 12, 11, 10] if fallback else [12, 11, 10, 15]
                    expected = [
                        (1, ",".join(map(str, ids)), [{"id": i} for i in ids], 4),
                        (2, "13", [{"id": 13}], 1),
                        (3, "", [], 0),
                    ]
                    columns, rows = read(cur, rust, dialect)
                    refcols, refrows = read(cur, ref, dialect)
                    assert columns == refcols, (columns, refcols)
                    for data in (rows, refrows):
                        normalized = [
                            (i, j, json.loads(v) if isinstance(v, str) else v, n)
                            for i, j, v, n in data
                        ]
                        assert normalized == expected, (dialect, normalized, expected)
                    results.append(
                        {
                            "prepared": bool(prepared),
                            "fallback": fallback,
                            "columns": columns,
                            "rows": expected,
                            "params": rust["params"],
                        }
                    )
            if dialect == "postgres":
                con.rollback()
        assert len(results) == 4
        return results


if __name__ == "__main__":
    report = {}
    for engine in ("postgres", "sqlite", "duckdb"):
        report[engine] = run(engine)
        print(engine, len(report[engine]), "paired ordered bundles", flush=True)
    if path := os.environ.get("ASQUEEL_BUNDLE_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2))
