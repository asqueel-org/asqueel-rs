"""Check the effect of every GROUP BY and ORDER BY list extension."""

import json
import os
import re
import sys
import tempfile
import uuid
from collections import Counter
from contextlib import closing
from pathlib import Path

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from option_parity import database, read
from support.list_expectations import cases, validate_lists
from support.option_reads import query
from support.traced_plans import compile_traced, encode


def fixtures(dialect, schema):
    cfg = SqlDatabaseConfig()
    root = cfg.source.db("lists", implementation=dialect)
    root.connection(
        "main",
        **(
            {"dsn": "application_name=list_variants"}
            if dialect == "postgres"
            else {"database": ":memory:"}
        ),
    )
    table = (
        root.packages()
        .package("app", sqlschema=schema, sqlprefix=False)
        .table("pieces", pkey="id")
    )
    for field in ("id", "bucket", "part", "amount"):
        table.column(field, dtype="L")
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        queries = []
        for label, group, order, expected in cases(dialect):
            spec = query(
                db,
                "pieces",
                "$bucket, COUNT(*) AS n, SUM($amount) AS subtotal",
                where="$id > :cut",
                sqlparams={"cut": 0},
                group_by=group,
                order_by=order,
            )
            queries.append({**spec, "trace_label": label})
        return [
            {
                "prepared": bool(i),
                "source": model.source.to_tytx(),
                "dialect": dialect,
                "cases": queries,
            }
            for i, model in enumerate((cfg, prepare_source(cfg)))
        ]
    finally:
        db.close()


def evidence(trace, kind, terms):
    visits = Counter(re.findall(rf"^branch ({kind}List: .*)$", trace, re.MULTILINE))
    inside = Counter(
        re.findall(rf"^semantic inside {kind} ({kind}List: .*)$", trace, re.MULTILINE)
    )
    assert re.search(rf"^semantic direct {kind} {kind}:", trace, re.MULTILINE)
    assert inside == visits and visits[f"{kind}List: ;"] == 1
    assert sum(visits.values()) == terms
    return visits


def run(dialect):
    report = []
    with tempfile.TemporaryDirectory() as tmp:
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        path = Path(tmp) / "plans.json"
        path.with_name("schema").write_text(schema)
        data, traces = compile_traced(path, fixtures(dialect, schema))
        with database(dialect, tmp) as db, closing(db.cursor()) as cursor:
            create = "CREATE TEMP TABLE" if dialect == "postgres" else "CREATE TABLE"
            cursor.execute(
                f"{create} pieces(id int PRIMARY KEY,bucket int,part int,amount int NULL)"
            )
            cursor.execute(
                "INSERT INTO pieces VALUES (5,2,1,NULL),(2,1,1,4),(1,1,1,4),(6,2,2,NULL),(4,1,2,6),(3,1,2,3),(0,1,2,100)"
            )
            for item in data:
                for case, (label, group, order, expected) in zip(
                    item["cases"], cases(dialect), strict=True
                ):
                    trace = next(traces)
                    assert label == case["trace_label"]
                    rust, ref = case["rust"], case["python"]
                    for key in ("params", "metadata", "inputs"):
                        assert rust.get(key) == ref[key], (label, key, rust, ref)
                    actual = read(cursor, rust, dialect)
                    assert actual == read(cursor, ref, dialect)
                    assert actual[1] == expected, (label, actual, expected)
                    reductions = {}
                    for kind, field in (("OrderBy", order), ("GroupBy", group)):
                        reductions.update(evidence(trace, kind, field.count(",") + 1))
                    for handler in ("Term", "Sort"):
                        rule = rf"({handler}Opt(?:Group)?: .*)$"
                        parsed = Counter(
                            re.findall("^branch " + rule, trace, re.MULTILINE)
                        )
                        acted = Counter(
                            re.findall(
                                f"^semantic inside {handler} " + rule,
                                trace,
                                re.MULTILINE,
                            )
                        )
                        assert parsed == acted and parsed, (label, parsed, acted)
                        reductions.update(acted)
                    report.append(
                        {
                            "case": label,
                            "prepared": item["prepared"],
                            "rows": actual[1],
                            "columns": actual[0],
                            "plan": rust,
                            "reductions": reductions,
                        }
                    )
            if dialect == "postgres":
                db.rollback()
    return report


if __name__ == "__main__":
    report = {}
    engines = sys.argv[1:] or ["sqlite"]
    if engines == ["--postgres-only"]:
        engines = []
    elif "sqlite" not in engines:
        engines.insert(0, "sqlite")
    for engine in ("postgres", *engines):
        report[engine] = run(engine)
        print(
            engine,
            len(report[engine]),
            "paired list reads",
            sum(len(r["rows"]) for r in report[engine]),
            "rows",
            flush=True,
        )
    validate_lists(report)
    if path := os.environ.get("ASQUEEL_LIST_VARIANTS"):
        Path(path).write_text(json.dumps(report, indent=2, default=encode))
