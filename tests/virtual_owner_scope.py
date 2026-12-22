"""Bind each virtual relation on its declaring row across an intermediate join."""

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
from field_semantics import populate
from option_parity import database, read
from support.option_reads import query
from support.traced_plans import compile_traced, encode

PEERS = [2, 2, 2, 0, 0]
CASES = {
    "plain": PEERS,
    "projected": PEERS,
    "limited": None,
    "more": [2, 0, 0, 0, 0],
    "nested": [2, 1, 1, 0, 0],
    "direct_owner": PEERS,
    "input_owner": PEERS,
    "bounded_owner": PEERS,
    "layered_owner": [2, 1, 1, 0, 0],
    "consumer_owner": [False, True, True, False, False],
    "outer_owner": PEERS,
    "missing_owner": None,
    "missing": None,
}


def fixtures(dialect, schema):
    cfg = SqlDatabaseConfig()
    root = cfg.source.db("virtuals", implementation=dialect)
    root.connection(
        "main",
        **(
            {"dsn": "application_name=virtuals"}
            if dialect == "postgres"
            else {"database": ":memory:"}
        ),
    )
    pkg = root.packages().package("app", sqlschema=schema, sqlprefix=False)
    owner = pkg.table("items", pkey="id")
    owner.column("id", dtype="L")

    owner.virtualRelation(
        "after",
        relation="@sales",
        condition="$id > :var_current",
        var_current="$id + 9",
    )
    sale = pkg.table("sale", pkey="id")
    sale.column("id", dtype="L")
    sale.column("owner", dtype="L").relation("app.items.id", relation_name="sales")
    sale.column("amount", dtype="L")

    for name in CASES:
        opts = {"condition": "$id<>:var_current", "var_current": "$id"}
        if name != "plain":
            opts.update(query={"columns": "$id,$amount"})
        if name == "limited":
            opts.update(order_by="$id", limit=1)
        if name == "more":
            opts.update(condition="$amount>:var_current", var_current="$amount")
        if name == "missing":
            opts.update(var_current="$absent")
        if name in ("direct_owner", "bounded_owner", "consumer_owner"):
            opts = {"condition": "$id<>#THIS.id"}
            if name == "bounded_owner":
                opts.update(limit=2, order_by="$id")
        if name in ("input_owner", "layered_owner", "missing_owner"):
            where = "$id<>#THIS.absent" if name == "missing_owner" else "$id<>#THIS.id"
            opts = {"query": {"columns": "$id,$amount", "where": where}}
        if name == "outer_owner":
            opts = {"query": {"columns": "$id,$amount"}, "condition": "$id<>#THIS.id"}
        sale.virtualRelation(
            name,
            relation="@owner.@after"
            if name in ("nested", "layered_owner")
            else "@owner.@sales",
            **opts,
        )
    # Separate Python controls express the same owner predicates on a
    # single level without projecting the target or using #THIS.
    for name in ("layer", "before", "higher", "bounded"):
        opts = {"condition": "$id<>:var_current", "var_current": "$id"}
        if name == "layer":
            opts.update(
                condition="$id<>:var_current AND $id>:var_floor", var_floor="$owner + 9"
            )
        if name == "before":
            opts.update(condition="$id<:var_current")
        if name == "higher":
            opts.update(condition="$amount>:var_current", var_current="$amount")
        if name == "bounded":
            opts.update(
                limit=2,
                order_by="$id",
                table="app.sale",
                condition="$owner=:var_group AND $id<>:var_current",
                var_group="$owner",
            )
        else:
            opts.update(relation="@owner.@sales")
        sale.virtualRelation("check_" + name, **opts)
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = []
        for name, expected in CASES.items():
            params = {"var_current": 9}
            columns = f"$id,@{name}.count() AS n"
            if name == "consumer_owner":
                columns = "$id,@consumer_owner.exists($id<#THIS.id) AS n"
            opts = {
                "order_by": "$id",
                "sqlparams": params,
                "where": "$id > :var_current",
            }
            try:
                case = query(db, "sale", columns, **opts)
            except (ValueError, NotImplementedError) as err:
                case = dict(
                    table="app.sale",
                    columns=columns,
                    python={"error": str(err)},
                    **opts,
                )
            if expected is not None and name != "plain":
                control = {
                    "nested": "check_layer",
                    "layered_owner": "check_layer",
                    "more": "check_higher",
                    "bounded_owner": "check_bounded",
                    "consumer_owner": "check_before",
                }.get(name, "plain")
                op = "exists" if name == "consumer_owner" else "count"
                case["control"] = query(
                    db, "sale", f"$id,@{control}.{op}() AS n", **opts
                )["python"]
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

                    expected = CASES[name]
                    item = {"case": name, "prepared": model["prepared"]}
                    if expected is None:
                        if name == "limited":
                            assert (
                                rust
                                == ref
                                == {"error": "@ requires a result field after the call"}
                            )
                        else:
                            assert "absent" in rust.get("error", ""), rust
                        item.update(
                            status="rejected",
                            rust_error=rust["error"],
                            reference_error=ref.get("error"),
                        )
                    else:
                        assert "error" not in rust, (name, rust)
                        assert (
                            rust["params"] == {"var_current": 9}
                            and rust["inputs"] == ["var_current"]
                            and "__asq_v" not in rust["sql"]
                        )
                        slots = re.findall(
                            r"^parol virtual_input nodes=(\d+)", trace, re.MULTILINE
                        )
                        assert len(slots) == (
                            2
                            if name == "nested"
                            else int(
                                not name.endswith("_owner") or name == "layered_owner"
                            )
                        ), (
                            name,
                            slots,
                        )
                        data = read(cur, rust, dialect)
                        assert data[1] == list(enumerate(expected, 10)), (
                            name,
                            data,
                            rust,
                        )
                        assert (
                            [c[0] for c in data[0]]
                            == [c["name"] for c in rust["metadata"]]
                            == ["id", "n"]
                        )
                        item.update(
                            rows=data[1],
                            columns=data[0],
                            sql=rust["sql"],
                            slots=slots,
                            params=rust["params"],
                            inputs=rust["inputs"],
                        )
                        if "control" in case:
                            control = case["control"]
                            for key in ("params", "metadata", "inputs"):
                                assert rust[key] == control[key], (
                                    name,
                                    key,
                                    rust,
                                    control,
                                )
                            assert data == read(cur, control, dialect), (
                                name,
                                data,
                                control,
                            )
                            item.update(control_sql=control["sql"])
                        if "error" in ref:
                            known = {
                                "more": "Unknown column app.items.amount",
                            }
                            assert ref["error"] == known.get(name), (name, ref)
                            item.update(
                                status="python_rejected", reference_error=ref["error"]
                            )
                        else:
                            for key in ("params", "metadata", "inputs"):
                                assert rust[key] == ref[key], (name, key, rust, ref)
                            reference = read(cur, ref, dialect)
                            assert data[0] == reference[0]
                            if data != reference:
                                known = {
                                    **{
                                        n: [3, 3, 3, 1, 0]
                                        for n in (
                                            "direct_owner",
                                            "input_owner",
                                            "outer_owner",
                                        )
                                    },
                                    "bounded_owner": [2, 2, 2, 1, 0],
                                    "layered_owner": [2, 2, 2, 1, 0],
                                    "consumer_owner": [False] * 5,
                                    "projected": [3, 3, 3, 1, 0],
                                    "nested": [2, 2, 2, 1, 0],
                                }
                                assert name in known and reference[1] == list(
                                    enumerate(known[name], 10)
                                ), (name, reference)
                            item.update(
                                status="equal" if data == reference else "different",
                                reference_rows=reference[1],
                                reference_sql=ref["sql"],
                            )
                    results.append(item)
    assert len(results) == 2 * len(CASES)
    print(dialect, Counter(r["status"] for r in results), flush=True)
    return results


if __name__ == "__main__":
    report = {d: run(d) for d in ("postgres", "sqlite", *sys.argv[1:])}
    if path := os.getenv("ASQUEEL_OWNER_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2, default=encode))
