"""Macro alternatives with independent prior expectations and live raw SELECTs."""

import json
import os
import re
import sys
import tempfile
import uuid
from collections import Counter
from contextlib import closing
from datetime import date
from pathlib import Path

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from option_parity import database, read
from support.macro_expectations import CASES, DATA, ENV, validate_macros
from support.option_reads import query
from support.traced_plans import compile_traced, encode


def fixtures(dialect, schema):
    cfg = SqlDatabaseConfig()
    root = cfg.source.db("macros", implementation=dialect)
    root.connection(
        "main",
        **(
            {"dsn": "application_name=macro_variants"}
            if dialect == "postgres"
            else {"database": ":memory:"}
        ),
    )
    table = (
        root.packages()
        .package("app", sqlschema=schema, sqlprefix=False)
        .table("people", pkey="id")
    )
    for name, dtype in (
        ("id", "I"),
        ("name", "T"),
        ("parent_id", "I"),
        ("issued", "D"),
        ("payload", "X"),
    ):
        table.column(name, dtype=dtype)
    table.formulaColumn("direct", "#ENV(region)", dtype="T")
    table.formulaColumn("fallback", "#ENV(missing,alternate)", dtype="T")
    table.formulaColumn("priority", "#ENV(region,alternate)", dtype="T")
    table.formulaColumn(
        "label", "#TEMPLATE('${n}: ${i}', $name AS n, $id AS i)", dtype="T"
    )
    table.formulaColumn(
        "child_sum",
        "COALESCE(#sum_ids,0)",
        dtype="L",
        select_sum_ids={
            "table": "app.people",
            "columns": "SUM($id)",
            "where": "$parent_id=#THIS.id",
        },
    )
    db = AsqueelDb(cfg)
    db.currentEnv.update(**{**ENV, "workdate": date.fromisoformat(ENV["workdate"])})
    db.compiler.context_class = _TreeContext
    try:
        queries = []
        for label, (columns, opts) in CASES.items():
            spec = query(db, "people", columns, order_by="$id", **opts)
            params = spec["python"]["params"]
            for key, value in params.items():
                if isinstance(value, date):
                    params[key] = value.isoformat()
            queries.append({**spec, "policy_env": ENV, "trace_label": label})
        return [
            {
                "source": model.source.to_tytx(),
                "dialect": dialect,
                "prepared": bool(i),
                "cases": queries,
            }
            for i, model in enumerate((cfg, prepare_source(cfg)))
        ]
    finally:
        db.close()


def populate(cursor, dialect):
    create = "CREATE TEMP TABLE" if dialect == "postgres" else "CREATE TABLE"
    cursor.execute(
        f"{create} people(id int primary key,name varchar(24) NULL,parent_id int NULL,issued date NULL,payload varchar(255) NULL)"
    )
    marker = "%s" if dialect in ("postgres", "mysql", "mssql") else "?"
    cursor.executemany(f"INSERT INTO people VALUES ({','.join([marker] * 5)})", DATA)


def actions(trace):
    rule = r"((?:TemplateList|EnvironmentOpt|BagGroup|BagOpt|FilterOpt): .*|Atom: (?:Template|Environment|NamedQuery|Filter);)$"
    visits = Counter(re.findall("^branch " + rule, trace, re.MULTILINE))
    inside = Counter()
    for handler, reduction in re.findall(
        r"^semantic inside (\w+) " + rule, trace, re.MULTILINE
    ):
        if reduction.startswith("Atom:"):
            if handler not in ("Formula", "Where"):
                continue
            child = reduction.split()[1][:-1]
            assert re.search(rf"^semantic direct \w+ {child}:", trace, re.MULTILINE)
        elif handler not in ("Template", "Bag", "Environment", "Macro"):
            continue
        inside[reduction] += 1
    assert inside and inside == visits, (inside, visits)
    return inside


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
            populate(cursor, dialect)
            for item in data:
                for case in item["cases"]:
                    name = case["trace_label"]
                    trace = next(traces)
                    rust, ref = case["rust"], case["python"]
                    for key in ("params", "inputs", "metadata"):
                        assert rust.get(key) == ref[key], (name, key, rust, ref)
                    actual = read(cursor, rust, dialect)
                    assert actual == read(cursor, ref, dialect), (name, actual, ref)
                    report.append(
                        {
                            "case": name,
                            "prepared": item["prepared"],
                            "columns": actual[0],
                            "rows": actual[1],
                            "plan": rust,
                            "reductions": actions(trace),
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
    for engine in ("postgres", *engines):
        report[engine] = run(engine)
        print(engine, len(report[engine]), "paired macro reads", flush=True)
    validate_macros(report)
    if path := os.environ.get("ASQUEEL_MACRO_VARIANTS"):
        Path(path).write_text(json.dumps(report, indent=2, default=encode))
