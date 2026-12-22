"""Resolve keys from expanded relation columns and grouped Parol projections."""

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
from option_parity import database, read
from support.entry_fixture import entry_config, populate
from support.option_reads import query
from support.traced_plans import compile_traced, encode

COLUMNS = {
    "all_rows": "*",
    "renamed": "$id AS row_key,$client_id AS buyer,$amount AS value",
    "missing": "$client_id AS buyer,$amount",
    "fake": "$id+0 AS id,$client_id",
    "foreign_key": "@client_id.id AS id,$amount",
    "mixed": "*, $id + 1 AS successor",
    "qualified": "$id AS entry_id,@client_id.id AS client_key",
    "grouped": "$client_id as buyer, SUM($amount) as subtotal",
    "split": "$client_id AS buyer, $qty AS q, SUM($amount) AS subtotal",
    "bad_group": "$client_id, $qty",
    "no_group": "SUM($amount) AS subtotal",
    "open_rows": "*",
}
GROUPS = {
    "grouped": "$client_id",
    "split": "$client_id,$qty",
    "bad_group": "$client_id",
    "no_group": "$client_id",
}
CASES = {
    "wildcard": ("@all_rows.id", [11, 21, None]),
    "edge": ("@all_rows.@client_id.minimum", [0, 3, None]),
    "alias": ("@renamed.row_key", [11, 21, None]),
    "renamed_edge": ("@renamed.@buyer.minimum", [0, 3, None]),
    "computed": ("@mixed.successor", [12, 22, None]),
    "qualified": ("@qualified.client_key", [1, 2, None]),
    "group_key": ("@grouped.buyer", [1, 2, None]),
    "group_edge": ("@grouped.@buyer.minimum", [0, 3, None]),
    "measure": ("@grouped.subtotal", [17, None, None]),
    "two_keys": ("@split.q", [-1, 0, None]),
    "explicit": ("@all_rows.@($id>:cut).id", [12, 21, None]),
    "collection": ("@open_rows.@max($id).id", [14, 21, None]),
    "hidden_edge": ("@renamed.@client_id.minimum", None),
    "hidden_column": ("@renamed.id", None),
    "missing": ("@missing.amount", None),
    "synthetic": ("@fake.id", None),
    "other_table": ("@foreign_key.amount", None),
    "raw_column": ("@grouped.amount", None),
    "not_key": ("@bad_group.qty", None),
    "no_key": ("@no_group.subtotal", None),
    "nonterminal": ("@all_rows.@client_id.@items.count()", None),
    "nested": ("@all_rows.@client_id.@items.@min($id).id", None),
}


def fixtures(dialect, schema):
    projections = []
    for name, columns in COLUMNS.items():
        spec = {"columns": columns}
        if name in GROUPS:
            spec["group_by"] = GROUPS[name]
        opts = {"query": spec}
        if name != "open_rows":
            opts["limit"] = 1
        projections.append((name, opts))
    cfg = entry_config(dialect, schema, projections=projections)
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = []
        for name, (expr, expected) in CASES.items():
            columns = "$id," + expr + " AS chosen"
            opts = {
                "order_by": "$id",
                "sqlparams": {"cut": 11} if name == "explicit" else {},
            }
            try:
                case = query(db, "clients", columns, **opts)
            except (ValueError, NotImplementedError) as err:
                if expected is not None:
                    raise
                case = dict(
                    table="app.clients",
                    columns=columns,
                    python={"error": str(err)},
                    **opts,
                )
            cases.append({**case, "trace_label": name})
        return [
            {
                "source": m.source.to_tytx(),
                "dialect": dialect,
                "prepared": bool(i),
                "cases": cases,
            }
            for i, m in enumerate((cfg, prepare_source(cfg)))
        ]
    finally:
        db.close()


def run(dialect):
    results = []
    with tempfile.TemporaryDirectory() as tmp:
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        path = Path(tmp) / "plans.json"
        path.with_name("schema").write_text(schema)
        models, traces = compile_traced(path, fixtures(dialect, schema))
        with database(dialect, tmp) as db, closing(db.cursor()) as cur:
            populate(cur, dialect)
            for model in models:
                for case in model["cases"]:
                    trace = next(traces)
                    name = case["trace_label"]
                    rust, ref = case["rust"], case["python"]
                    expr, expected = CASES[name]
                    item = {
                        "case": name,
                        "prepared": model["prepared"],
                        "expression": expr,
                    }
                    if expected is None:
                        assert rust.get("error") and rust == ref, (name, rust, ref)
                        item.update(error=rust["error"], reference_error=ref["error"])
                    else:
                        assert "error" not in rust, (name, rust)
                        for key in ("params", "inputs", "metadata"):
                            assert rust[key] == ref[key], (
                                name,
                                key,
                                rust[key],
                                ref[key],
                            )
                        grouped = expr.split(".")[0][1:] in GROUPS
                        assert (
                            trace.count("branch GroupBy:")
                            == trace.count("parol group_by ")
                            == int(grouped)
                        ), (name, trace[-430:])
                        assert trace.count("branch Columns:") == 2, (name, trace[-370:])
                        data = read(cur, rust, dialect)
                        reference = read(cur, ref, dialect)
                        assert (
                            data[1] == reference[1] == list(enumerate(expected, 1))
                        ), (name, data, reference)
                        assert data[0] == reference[0], (name, data, reference)
                        item.update(
                            sql=rust["sql"],
                            reference_sql=ref["sql"],
                            metadata=rust["metadata"],
                            params=rust["params"],
                            inputs=rust["inputs"],
                            rows=data[1],
                            columns=data[0],
                            reference_columns=reference[0],
                            group_parses=int(grouped),
                        )
                    results.append(item)
            if dialect == "mysql":
                # This schema and both tables belong to this temporary fixture.
                # Reuse the same plans with only the physical key width changed.
                cur.execute("ALTER TABLE entries MODIFY id BIGINT NOT NULL")
                for model in models:
                    for case in model["cases"]:
                        name = case["trace_label"]
                        if name not in ("wildcard", "collection"):
                            continue
                        entry = next(
                            r
                            for r in results
                            if r["case"] == name and r["prepared"] == model["prepared"]
                        )
                        wide = read(cur, case["rust"], dialect)
                        assert wide == read(cur, case["python"], dialect)
                        assert (
                            wide[0] == [("id", "3"), ("chosen", "8")]
                            and wide[1] == entry["rows"]
                        )
                        entry["wide_key"] = {"columns": wide[0], "rows": wide[1]}
                low, high = -(2**63), 2**63 - 1
                cur.execute("UPDATE entries SET id=%s WHERE id=14", (high,))
                cur.execute("UPDATE entries SET id=%s WHERE id=21", (low,))
                for model in models:
                    case = next(
                        c for c in model["cases"] if c["trace_label"] == "collection"
                    )
                    limits = read(cur, case["rust"], dialect)
                    assert limits == read(cur, case["python"], dialect)
                    assert limits == (
                        [("id", "3"), ("chosen", "8")],
                        [(1, high), (2, low), (3, None)],
                    )
                    entry = next(
                        r
                        for r in results
                        if r["case"] == "collection"
                        and r["prepared"] == model["prepared"]
                    )
                    entry["signed_limits"] = limits[1]
    print(
        dialect,
        sum("rows" in r for r in results),
        "paired reads,",
        sum("wide_key" in r for r in results),
        "wide-key controls,",
        sum("error" in r for r in results),
        "paired rejections",
        flush=True,
    )
    return results


if __name__ == "__main__":
    report = {d: run(d) for d in ("postgres", "sqlite", *sys.argv[1:])}
    if path := os.getenv("ASQUEEL_PROJECTED_KEY_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2, default=encode))
