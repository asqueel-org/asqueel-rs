"""Field-valued WHERE inputs must not rename quoted physical columns."""

import json
import os
import sys
import tempfile
import uuid
from collections import Counter
from contextlib import closing, nullcontext
from pathlib import Path

from asqueel import AsqueelDb
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from field_semantics import source
from identifier_parity import syntax_error
from option_parity import compile_plans, database, read
from query_clause_parity import named_plan
from support.option_reads import query


def variants(dialect):
    yield "control", ":other=$id AND $id>=:minimum", [2, 3]
    yield "literal", "':other'=':other' AND $id>=:minimum", [2, 3]
    yield "block", ":other=$id AND $id>=:minimum /* :other */", [2, 3]
    yield "line", ":other=$id -- :other\n AND $id>=:minimum", [2, 3]
    yield "physical", ':other=$id AND ":other"=1 AND $id>=:minimum', [2]
    if dialect in ("postgres", "duckdb"):
        yield "cast", ":integer=$id AND $id::integer>=:minimum", [2, 3]


def fixtures(dialect, schema, tmp):
    cfg = source(dialect, schema, (False, False, False), tmp)
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = []
        for label, sql, expected in variants(dialect):
            params = {"minimum": 2, "integer" if label == "cast" else "other": "$id"}
            case = query(
                db, "items", "$id", where=sql, sqlparams=params, order_by="$id"
            )
            cases.append({**case, "label": label, "expected": expected})
            if label in ("control", "block", "line"):
                first = {"columns": "$id"}
                outer = {
                    "columns": "$id",
                    "where": sql,
                    "order_by": "$id",
                    "sqlparams": params,
                }
                q = db.table("app.items").query(**first).query(**outer)
                cases.append(
                    {
                        **outer,
                        "table": "app.items",
                        "first": first,
                        "operator": "source",
                        "python": named_plan(db, q),
                        "label": "derived_" + label,
                        "expected": expected,
                    }
                )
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
    results = []
    if dialect == "mssql":
        from pymssql import OperationalError

        expected_error = OperationalError
    else:
        expected_error = syntax_error(dialect)
    with tempfile.TemporaryDirectory() as tmp:
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        path = Path(tmp) / "plans.json"
        path.with_name("schema").write_text(schema)
        path.write_text(json.dumps(fixtures(dialect, schema, tmp)))
        plans = compile_plans(path)
        with database(dialect, tmp) as db, closing(db.cursor()) as cursor:
            create = "CREATE TEMP TABLE" if dialect == "postgres" else "CREATE TABLE"
            cursor.execute(create + ' items(id int primary key,":other" int,"$id" int)')
            cursor.execute("INSERT INTO items VALUES(1,1,1),(2,1,0),(3,0,1)")
            for model in plans:
                for case in model["cases"]:
                    label, actual, ref = case["label"], case["rust"], case["python"]
                    assert "error" not in actual, (label, actual)
                    expected_params = (
                        {"read2_minimum": 2} if "first" in case else case["sqlparams"]
                    )
                    assert actual["params"] == expected_params, (label, actual)
                    data = read(cursor, actual, dialect)
                    assert data[1] == [(i,) for i in case["expected"]], (
                        label,
                        data,
                        actual,
                    )
                    assert data[0][0][0] == actual["metadata"][0]["name"] == "id"
                    for key in ("params", "inputs", "metadata"):
                        assert actual[key] == ref[key], (label, key, actual, ref)
                    record = {
                        "case": label,
                        "prepared": model["prepared"],
                        "sql": actual["sql"],
                        "rows": data[1],
                        "params": actual["params"],
                        "inputs": actual["inputs"],
                        "columns": data[0],
                        "reference_sql": ref["sql"],
                    }
                    if label in ("block", "derived_block"):
                        assert "/* :other */" in actual["sql"]
                    if label in ("line", "derived_line"):
                        assert "-- :other" in actual["sql"]
                    try:
                        with (
                            db.transaction() if dialect == "postgres" else nullcontext()
                        ):
                            peer = read(cursor, ref, dialect)
                    except expected_error as exc:
                        assert (
                            label == "cast"
                            and "::integer" in actual["sql"]
                            and "::integer" not in ref["sql"]
                        ) or (
                            label == "physical"
                            and '":other"=1' in actual["sql"]
                            and '""t0"."id""=1' in ref["sql"]
                        ), (label, exc)
                        if dialect in ("mysql", "mssql"):
                            assert (
                                exc.args[0] == {"mysql": 1064, "mssql": 1038}[dialect]
                            )
                        record.update(status="reference_error", error=str(exc))
                    else:
                        assert data[0] == peer[0]
                        if data != peer:
                            assert (
                                label == "physical"
                                and peer[1] == [(3,)]
                                and '"$id"' in ref["sql"]
                            ), (label, data, peer)
                            record.update(
                                status="reference_column", reference_rows=peer[1]
                            )
                        else:
                            record.update(status="equal")
                    results.append(record)
    assert len(results) == 2 * (len(list(variants(dialect))) + 3)
    print(dialect, Counter(r["status"] for r in results), flush=True)
    return results


if __name__ == "__main__":
    report = {d: run(d) for d in ("postgres", "sqlite", *sys.argv[1:])}
    if path := os.getenv("ASQUEEL_FIELD_PARAMS_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2, default=str))
