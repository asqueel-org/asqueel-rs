"""Exercise selector syntax and parameter reuse on the actual Parol path."""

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
from support.choice_expectations import INVALID, changes, inputs, validate_choices
from support.entry_fixture import entry_config, populate
from support.option_reads import query
from support.traced_plans import compile_traced, encode


def fixtures(dialect, schema):
    cfg = entry_config(dialect, schema)
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = []
        for name, columns, _ in inputs():
            opts = {
                "order_by": "$id",
                "sqlparams": {"cut": 1} if ":cut" in columns else {},
            }
            try:
                case = query(db, "clients", columns, **opts)
            except ValueError as exc:
                if name not in INVALID:
                    raise
                case = {
                    "table": "app.clients",
                    "columns": columns,
                    **opts,
                    "python": {"error": str(exc)},
                }
            cases.append({**case, "trace_label": name})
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


def actions(trace):
    rule = r"((?:SelectorOpt|ChoiceOption(?:Opt|Group0?)|TermsList|OptionsList|ExistsOpt|ScalarCallOpt|OperandOpt): .*)$"
    visits = Counter(re.findall("^branch " + rule, trace, re.MULTILINE))
    inside = Counter(
        re.findall(
            "^semantic inside (?:Choice|Scalar|Exists) " + rule, trace, re.MULTILINE
        )
    )
    if inside:
        assert re.search(
            r"^semantic direct (Choice|Scalar|Exists) \1:", trace, re.MULTILINE
        )
        assert not inside - visits, (inside, visits)
    return inside


def projection_actions(trace):
    # Only the authored column list. Native atoms are never witnesses.
    trace = trace.split("parol columns ", 1)[0]
    rule = r"((?:ColumnsList|ProjectionOpt|AliasGroup|Expression|ExpressionList|AtomOpt|Arguments|ArgumentsList|OwnerGroup): .*|Atom: (?:[A-Za-z]+;|.* AtomOpt .*;))$"
    visits = Counter(re.findall("^branch " + rule, trace, re.MULTILINE))
    inside = Counter(
        re.findall("^semantic inside Columns " + rule, trace, re.MULTILINE)
    )
    assert re.search("^semantic direct Columns Columns:", trace, re.MULTILINE)
    assert inside and not inside - visits, (inside, visits)
    return inside


def run(dialect):
    report = []
    expected = {name: values for name, _, values in inputs()}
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
                    rust, ref = case["rust"], case["python"]
                    name = case["trace_label"]
                    record = {
                        "case": name,
                        "prepared": item["prepared"],
                        "expr": case["columns"],
                    }
                    report.append(record)
                    if name in INVALID:
                        assert rust.get("error") and rust == ref, (name, rust, ref)
                        record.update(error=rust["error"], reference_error=ref["error"])
                        continue
                    assert "error" not in rust, (name, rust)
                    for key in ("params", "inputs", "metadata"):
                        assert rust[key] == ref[key], (name, key, rust, ref)
                    columns, rows = read(cursor, rust, dialect)
                    assert (columns, rows) == read(cursor, ref, dialect), (
                        name,
                        rows,
                        rust,
                        ref,
                    )
                    assert rows == expected[name], (
                        name,
                        rows,
                        expected[name],
                    )
                    record.update(
                        columns=columns,
                        rows=rows,
                        plan=rust,
                        reductions=actions(trace),
                        projection=projection_actions(trace),
                        changes=[],
                    )
                    for cut, values in changes(name):
                        params = {"cut": cut}
                        actual = read(cursor, {**rust, "params": params}, dialect)
                        assert actual == read(
                            cursor, {**ref, "params": params}, dialect
                        )
                        assert actual == (columns, list(enumerate(values, 1))), (
                            name,
                            cut,
                            actual,
                        )
                        record["changes"].append({"cut": cut, "rows": actual[1]})
            if dialect == "postgres":
                db.rollback()
    return report


if __name__ == "__main__":
    report = {}
    engines = sys.argv[1:] or ["sqlite"]
    if engines == ["--postgres-only"]:
        engines = []
    for engine in ("postgres", *engines):
        records = report[engine] = run(engine)
        print(
            engine,
            len(records),
            "choice cases",
            sum(len(r.get("changes", [])) for r in records),
            "rebindings",
            flush=True,
        )
    validate_choices(report)
    if path := os.environ.get("ASQUEEL_CHOICE_VARIANTS"):
        Path(path).write_text(json.dumps(report, indent=2, default=encode))
