"""Paired execution and typed reductions for aggregate() branches."""

import json
import os
import re
import sys
import tempfile
import uuid
from collections import Counter
from contextlib import closing
from pathlib import Path

from asqueel import AsqueelDb
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from option_parity import database, read
from support.bundle_expectations import (
    QUOTED,
    check_rows,
    expressions,
    rejected,
    validate_bundles,
)
from support.entry_fixture import entry_config, populate
from support.option_reads import query
from support.traced_plans import compile_traced, encode


def fixtures(dialect, schema, variants=expressions):
    cfg = entry_config(dialect, schema)
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        queries = []
        for label, expr in variants():
            columns = "$id," + expr
            try:
                spec = query(db, "clients", columns, order_by="$id")
            except (ValueError, NotImplementedError) as err:
                spec = {
                    "table": "app.clients",
                    "columns": columns,
                    "order_by": "$id",
                    "python": {"error": str(err)},
                }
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


def reductions(trace):
    rule = r"((?:Bundle(?:List|Opt)|Measure(?:List|Group|Opt\d*)|SortsList|DomainGroup|IntegersList|IntegerOpt|LabelsList): .*)$"
    visits = Counter(re.findall("^branch " + rule, trace, re.MULTILINE))
    inside = Counter(re.findall("^semantic inside Bundle " + rule, trace, re.MULTILINE))
    assert re.search("^semantic direct Bundle Bundle:", trace, re.MULTILINE)
    assert inside == visits and visits, (inside, visits)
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
            populate(cursor, dialect)
            for item in data:
                for case in item["cases"]:
                    trace = next(traces)
                    label = case["trace_label"]
                    rust, ref = case["rust"], case["python"]
                    record = {
                        "case": label,
                        "prepared": item["prepared"],
                        "expr": case["columns"],
                    }
                    report.append(record)
                    if rejected(dialect, label):
                        assert rust.get("error") and ref.get("error"), (
                            label,
                            rust,
                            ref,
                        )
                        if label.startswith("invalid_"):
                            assert rust == ref, (label, rust, ref)
                        record.update(error=rust["error"], reference_error=ref["error"])
                        continue
                    assert "error" not in rust and "error" not in ref, (
                        label,
                        rust,
                        ref,
                    )
                    for key in ("params", "inputs"):
                        assert rust[key] == ref[key], (label, key, rust, ref)
                    actual = read(cursor, rust, dialect)
                    peer = read(cursor, ref, dialect)
                    assert actual[1] == peer[1], (label, actual, peer)
                    check_rows(label, actual[1])
                    if label in QUOTED:
                        assert (
                            actual[0][1][0]
                            == rust["metadata"][1]["name"]
                            == QUOTED[label]
                        )
                    if actual[0] != peer[0] or rust["metadata"] != ref["metadata"]:
                        assert label in QUOTED
                        literal = '"' + QUOTED[label].replace('"', '""') + '"'
                        assert peer[0] == [actual[0][0], (literal, actual[0][1][1])]
                        assert ref["metadata"] == [
                            rust["metadata"][0],
                            dict(rust["metadata"][1], name=literal),
                        ]
                        record.update(
                            difference="quoted_alias",
                            reference_columns=peer[0],
                            reference_plan=ref,
                        )
                    record.update(
                        rows=actual[1],
                        columns=actual[0],
                        plan=rust,
                        reductions=reductions(trace),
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
        print(
            engine,
            Counter(
                "rejected" if "error" in r else r.get("difference", "equal")
                for r in report[engine]
            ),
            flush=True,
        )
    validate_bundles(report)
    if path := os.environ.get("ASQUEEL_BUNDLE_VARIANTS"):
        Path(path).write_text(json.dumps(report, indent=2, default=encode))
