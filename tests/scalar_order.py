"""One checked ordering for a collection of order-independent measures."""

import json
import os
import sys
import tempfile
import uuid
from collections import Counter
from contextlib import closing
from pathlib import Path

from field_semantics import populate
from option_parity import database, read
from subquery_measures import fixtures
from support.traced_plans import compile_traced, encode

ORDERS = {
    "local": "$amount DESC,$id",
    "related": "@owner.id DESC",
    "nested": "@owner.@sales.max($amount) DESC",
    "expression": "COALESCE($amount,0) DESC NULLS LAST",
}
INVALID = {
    "empty": "",
    "unknown": "$missing",
    "broken": "MAX(",
    "obsolete": "@owner.@sales.aggr(count())",
    "reserved": ":__asq_p",
    "unbound": "$id + :missing",
}
DIAGNOSTICS = {
    "empty": "nonempty ordering",
    "unknown": "Unknown column app.sale.missing",
    "broken": "missing :)",
    "obsolete": ".aggr() is not a relation operation",
    "reserved": "reserved for the compiler",
    "unbound": "Missing query parameters: missing",
}
MEASURES = ".aggregate(count() AS n,sum($amount) AS total)"
BASE = "$id,@sales" + MEASURES


def run(dialect):
    with tempfile.TemporaryDirectory() as tmp:
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        path = Path(tmp) / "plans.json"
        path.with_name("schema").write_text(schema)
        cases = {"base": BASE}
        for name, value in {**ORDERS, **INVALID}.items():
            cases[name] = BASE.removesuffix(")") + f",order_by='{value}')"
        inputs = fixtures(dialect, schema, cases)
        for group in inputs:
            for case in group["cases"]:
                case["trace_label"] = case["label"]
        models, traces = compile_traced(path, inputs)
        results = []
        with database(dialect, tmp) as db, closing(db.cursor()) as cursor:
            populate(cursor, dialect)
            for model in models:
                base = model["cases"][0]["rust"]
                for case in model["cases"]:
                    trace = next(traces)
                    name = case["label"]
                    rust, ref = case["rust"], case["python"]
                    record = {
                        "case": name,
                        "prepared": model["prepared"],
                        "expression": case["columns"],
                    }
                    if name in INVALID:
                        assert DIAGNOSTICS[name] in rust.get("error", ""), (name, rust)
                        record.update(
                            status="rejected",
                            error=rust["error"],
                            python_error=ref.get("error"),
                        )
                    else:
                        assert "error" not in rust and "error" not in ref, (
                            name,
                            rust,
                            ref,
                        )
                        assert rust == base, (name, rust, base)
                        for key in ("params", "metadata", "inputs"):
                            assert rust[key] == ref[key], (name, key, rust, ref)
                        visits = trace.count("parol bundle_order ")
                        uses = trace.count("reuse collection begin")
                        assert (
                            visits
                            == uses
                            == trace.count("reuse collection end")
                            == int(name != "base")
                        ), (name, visits, uses)
                        data = read(cursor, rust, dialect)
                        assert data == read(cursor, ref, dialect) and data[1] == [
                            (1, 3, 18),
                            (2, 1, None),
                            (3, 0, None),
                        ], (name, data)
                        record.update(
                            status="equal",
                            rows=data[1],
                            columns=data[0],
                            sql=rust["sql"],
                            parsed=visits,
                            lowered=uses,
                        )
                    results.append(record)
        assert len(results) == 2 * len(cases)
        print(dialect, Counter(r["status"] for r in results), flush=True)
        return results


if __name__ == "__main__":
    report = {d: run(d) for d in ("postgres", "sqlite", *sys.argv[1:])}
    if path := os.getenv("ASQUEEL_SCALAR_ORDER"):
        Path(path).write_text(json.dumps(report, indent=2, default=encode))
