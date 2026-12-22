"""Preserve non-ASCII text keys in sysFields record pointers."""

import json
import os
import sys
import tempfile
import uuid
from contextlib import closing
from itertools import islice
from pathlib import Path

from option_parity import compile_case, compile_plans, database, read
from support.system_fields import fixtures

KEYS = ["東京", "Θεός", "O'Brien", "e\u0301", "🍐", "尾  "]


def run(dialect):
    with tempfile.TemporaryDirectory() as tmp:
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        path = Path(tmp) / "plans.json"
        path.with_name("schema").write_text(schema)
        # First pair uses the text key with every optional system field off.
        models = list(islice(fixtures(dialect, schema, compile_case), 2))
        assert [m["prepared"] for m in models] == [False, True]
        for model in models:
            assert not any(model["options"].values())
            model["cases"] = [model["cases"][1]]
        path.write_text(json.dumps(models))
        plans = compile_plans(path)
        with database(dialect, tmp) as db, closing(db.cursor()) as cursor:
            create = "CREATE TEMP TABLE" if dialect == "postgres" else "CREATE TABLE"
            typ = "nvarchar(160)" if dialect == "mssql" else "varchar(160)"
            cursor.execute(f"{create} node(title {typ} PRIMARY KEY)")
            marker = "?" if dialect in ("sqlite", "duckdb") else "%s"
            for title in KEYS:
                cursor.execute(f"INSERT INTO node VALUES ({marker})", (title,))
            for model in plans:
                (case,) = model["cases"]
                rust, ref = case["rust"], case["python"]
                for key in ("params", "metadata", "inputs"):
                    assert rust[key] == ref[key]
                metadata, rows = read(cursor, rust, dialect)
                assert [c[0] for c in metadata] == ["title", "__record_pointer"]
                assert sorted(row[0] for row in rows) == sorted(KEYS), rows
                assert all(pointer == f"app.node.{key}" for key, pointer in rows), rows
                if dialect == "mssql":
                    assert "no || concatenation" in case["driver_error"]
                else:
                    assert (metadata, rows) == read(cursor, ref, dialect)
        return {
            "dialect": dialect,
            "models": len(plans),
            "keys": KEYS,
            "python_execution": dialect != "mssql",
        }


if __name__ == "__main__":
    results = [run(d) for d in (sys.argv[1:] or ["postgres", "sqlite"])]
    if report := os.environ.get("ASQUEEL_POINTER_REPORT"):
        Path(report).write_text(json.dumps(results, ensure_ascii=False))
    print(len(results), "engines passed original and prepared Unicode key checks")
