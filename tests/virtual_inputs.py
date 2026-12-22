"""Source expressions in virtualRelation parameters are evaluated on each owner."""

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

# name, condition, source expression, query parameters, independent counts
CASES = {
    "plain": ("$amount > :var_floor", "$id * :scale", {"scale": 5}, [2, 0, 0]),
    "mean": (
        "$amount > :var_floor AND :var_floor IS NOT NULL",
        "@sales.avg($amount)",
        {},
        [2, 0, 0],
    ),
    "pick": (
        "$amount > :var_floor",
        "COALESCE(@sales.@min($id).amount,0) + :extra",
        {"extra": 2},
        [2, 0, 0],
    ),
    "literal": (
        "':var_floor' = ':var_floor' /* :var_floor */",
        "$missing",
        {},
        [3, 1, 0],
    ),
    "projected": ("$amount > :var_floor", "@sales.avg($amount)", {}, [2, 0, 0]),
    "limited": ("$amount > :var_floor", "@sales.avg($amount)", {}, [2, 0, 0]),
    "absent": ("$amount > :var_floor", "$missing", {}, None),
    "malformed": ("$amount > :var_floor", "@sales.avg(", {}, None),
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
    for name, (condition, expression, _, _) in CASES.items():
        opts = {"condition": condition}
        if name == "projected":
            opts = {"query": {"columns": "$id,$amount", "where": condition}}
        if name == "limited":
            opts.update(limit=2, order_by="$id")
        owner.virtualRelation(name, relation="@sales", var_floor=expression, **opts)
        # Separate control model expressions. The actual Rust query always
        # uses the original declaration, even if Python rejects that input.
        if name in ("mean", "pick", "limited", "projected"):
            owner.formulaColumn("floor_" + name, expression, dtype="N")
            owner.virtualRelation(
                "check_" + name, relation="@sales", var_floor="$floor_" + name, **opts
            )
        elif name == "literal":
            owner.virtualRelation("check_" + name, relation="@sales", **opts)
    sale = pkg.table("sale", pkey="id")
    sale.column("id", dtype="L")
    sale.column("owner", dtype="L").relation("app.items.id", relation_name="sales")
    sale.column("amount", dtype="L")
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = []
        for name, (_, _, params, _) in CASES.items():
            columns = f"$id,@{name}.count() AS n"
            opts = {"order_by": "$id", "sqlparams": params}
            try:
                case = query(db, "items", columns, **opts)
            except (ValueError, NotImplementedError) as err:
                case = dict(
                    table="app.items",
                    columns=columns,
                    python={"error": str(err)},
                    **opts,
                )
            if name in ("mean", "pick", "limited", "projected", "literal"):
                case["control"] = query(
                    db, "items", f"$id,@check_{name}.count() AS n", **opts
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
                    _, _, params, expected = CASES[name]
                    item = {"case": name, "prepared": model["prepared"]}
                    if expected is None:
                        assert rust.get("error") and ref.get("error"), (name, rust, ref)
                        if name == "absent":
                            assert rust == ref
                        else:
                            assert "missing" in rust["error"]
                        item.update(
                            status="rejected",
                            rust_error=rust["error"],
                            reference_error=ref.get("error"),
                        )
                    else:
                        assert "error" not in rust, (name, rust)
                        assert rust["params"] == params and set(rust["inputs"]) == set(
                            params
                        ), (name, rust)
                        assert "__asq_v" not in rust["sql"]
                        slots = re.findall(
                            r"^parol virtual_input nodes=(\d+) scalars=(\d+)",
                            trace,
                            re.MULTILINE,
                        )
                        assert len(slots) == (0 if name == "literal" else 1), (
                            name,
                            slots,
                        )
                        if slots:
                            assert int(slots[0][0]) > 0 and int(slots[0][1]) == (
                                name != "plain"
                            ), (name, slots)
                        data = read(cur, rust, dialect)
                        assert data[1] == list(enumerate(expected, 1)), (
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
                            assert data == read(cur, control, dialect)
                            item.update(control_sql=control["sql"])
                        if "error" in ref:
                            assert name != "plain" and (
                                "Unknown column" in ref["error"]
                                or "path through the many relation" in ref["error"]
                            ), (name, ref)
                            item.update(
                                status="python_rejected", reference_error=ref["error"]
                            )
                        else:
                            for key in ("params", "metadata", "inputs"):
                                assert rust[key] == ref[key], (name, key, rust, ref)
                            assert data == read(cur, ref, dialect)
                            item.update(status="equal")
                    results.append(item)
    assert len(results) == 2 * len(CASES)
    print(dialect, Counter(r["status"] for r in results), flush=True)
    return results


if __name__ == "__main__":
    report = {d: run(d) for d in ("postgres", "sqlite", *sys.argv[1:])}
    if path := os.getenv("ASQUEEL_VIRTUAL_INPUTS"):
        Path(path).write_text(json.dumps(report, indent=2, default=encode))
