"""Run the same Base reads through three native SQLite or PostgreSQL drivers, without fallback."""

import json
import os
import re
import sqlite3
import subprocess
from pathlib import Path
from unittest.mock import patch

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import QueryCompiler

HERE = Path(__file__).resolve().parent
ROOT = HERE.parents[2]
BIN = Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "asqueel-rs/target")) / "release"


PG = os.getenv("PARITY_BACKEND", "sqlite") == "postgres"


def recipe():
    cfg = SqlDatabaseConfig()
    if PG:
        source = cfg.source.db("sales", implementation="postgres", conninfo=os.environ["PARITY_DSN"])
    else:
        source = cfg.source.db("sales", implementation="sqlite")
        source.connection("main", database=":memory:")
    pkg = source.packages().package("app", sqlprefix=False, sqlschema="public" if PG else "main")
    customer = pkg.table("customer", pkey="id")
    customer.column("id", dtype="L")
    customer.column("name", dtype="T")
    invoice = pkg.table("invoice", pkey="id")
    invoice.column("id", dtype="L")
    invoice.column("customer_id", dtype="L").relation(
        "app.customer.id", relation_name="invoices"
    )
    invoice.column("amount", dtype="L")
    invoice.formulaColumn("double_amount", "$amount * 2", dtype="L")
    customer.virtualRelation("large", relation="@invoices", condition="$amount>130")
    return cfg


def call(command, data):
    return json.loads(subprocess.check_output(command, input=json.dumps(data).encode()))


def python_plans(config, requests, fixture, **options):
    shared = AsqueelDb(config, **options)
    results = []
    try:
        with (
            shared.open() as db,
            patch.object(
                QueryCompiler, "_context", side_effect=AssertionError("fallback")
            ),
        ):
            for statement in fixture.split(";"):
                if statement.strip():
                    db.execute(statement).close()
            for request in requests:
                options = dict(request)
                table = options.pop("table")
                before = db.compiler.native_calls
                q = db.table(table).query(**options)
                rows = q.fetch(row_factory=tuple)
                assert db.compiler.native_calls == before + 1
                results.append(
                    {
                        "sql": q.sqltext,
                        "params": dict(q.sqlparams),
                        "columns": q.columns,
                        "names": [c["name"] for c in q.columns],
                        "rows": [list(r) for r in rows],
                    }
                )
            calls = db.compiler.native_calls
            assert db.table("app.customer").query("$id").count() == 3
            q = db.table("app.customer").query("$id", where="$id=:v")
            assert q.fetch(v=2, row_factory=tuple) == [(2,)]
            try:
                _ = db.table("app.customer").query("$missing").compiled
            except ValueError as exc:
                assert "missing" in str(exc)
            else:
                raise AssertionError("missing field accepted")
            base = db.table("app.customer").query("$id", where="$id>:cut", cut=1)
            recent = base.cte("recent")
            both = recent.unionAll(recent).query("$id", order_by="$id")
            assert both.fetch(row_factory=tuple) == [(2,), (2,), (3,), (3,)]
            assert both.count() == 4
            assert both.fetch(cut=2, row_factory=tuple) == [(3,), (3,)]
            db.abort()
            return calls, results
    finally:
        shared.close()


def reference_python(requests, fixture):
    shared = AsqueelDb(recipe(), read_compiler="python")
    try:
        with shared.open() as db:
            for statement in fixture.split(";"):
                if statement.strip():
                    db.execute(statement).close()
            results = []
            for request in requests:
                options = dict(request)
                q = db.table(options.pop("table")).query(**options)
                results.append(([list(r) for r in q.fetch(row_factory=tuple)], q.columns))
            db.abort()
            return results
    finally:
        shared.close()


def postgres_statement(plan, lang):
    if lang == "rust":
        return plan["sql"], plan["params"]
    if lang == "python":
        # psycopg uses named slots even when the query repeats a value.
        sql = re.sub(r"(?<!:):([A-Za-z_]\w*)", lambda m: f"%({m[1]})s",
                     plan["sql"].replace("%", "%%"))
        return sql, plan["params"]
    assert lang == "js"
    # This corpus uses simple named scalar placeholders, no SQL literals containing colons.
    slots = {}

    def bind(match):
        name = match[1]
        return f"${slots.setdefault(name, len(slots) + 1)}"

    sql = re.sub(r"(?<!:):([A-Za-z_]\w*)", bind, plan["sql"])
    return sql, [plan["params"][name] for name in slots]


def parity_cases():
    cases = json.loads((HERE / "cases.json").read_text())
    assert len(cases) == len({case["name"] for case in cases}) == 20
    # Repeat a projection and a predicate with different values on one handle.
    cases.append(cases[0])
    for key in (1, 3, 2):
        cases.append({"name": f"Rebind {key}", "request": {
            "table": "app.customer", "columns": "$id,$name",
            "where": "$id=:key", "sqlparams": {"key": key}},
            "reference": f"SELECT id,name FROM customer WHERE id={key}"})
    return cases


def main():
    if not __debug__:
        raise RuntimeError("Parity checks require enabled Python assertions")
    cases = parity_cases()
    requests = [r["request"] for r in cases]
    fixture = (HERE / "fixture.sql").read_text()
    if PG:
        import psycopg

        cx = psycopg.connect(os.environ["PARITY_DSN"], autocommit=True)
        assert cx.info.dbname == "compiler_parity" and cx.info.host == "127.0.0.1"
        assert cx.info.server_version == 190000, cx.info.server_version
        print("PostgreSQL", cx.info.server_version, "psycopg", psycopg.__version__)
        # Seed once, then require the exact same fixture on the second runtime.
        if os.environ.get("PARITY_SEED") == "yes":
            with cx.transaction():
                for stmt in fixture.split(";"):
                    if stmt.strip():
                        cx.execute(stmt)
        fixture = ""
    else:
        cx = sqlite3.connect(":memory:")
        cx.executescript(fixture)
    cfg = recipe()
    data = {"source": cfg.source.to_tytx(), "cases": requests}
    rust = call([BIN / ("examples/postgres" if PG else "examples/sqlite")], data)
    optimized = call([BIN / "examples/postgres"], {**data, "optimize": True}) if PG else rust
    plans = call([BIN / "asqueel-raw"], data)
    python_calls, python = python_plans(cfg, requests, fixture, read_compiler="rust_raw")
    default_calls, default = python_plans(recipe(), requests, fixture)
    assert default_calls == len(cases)
    for case, raw, native in zip(cases, python, default, strict=True):
        for key in ("rows", "columns", "names"):
            assert native[key] == raw[key], (case["name"], key, native, raw)
    print(f"Rust default and raw agree on {default_calls} reads")
    reference = reference_python(requests, fixture)
    node = call([os.getenv("JS_RUNTIME", "node"), ROOT / "asqueel-js/test/rust-raw.mjs"], requests)
    assert python_calls == node["calls"] == len(cases)
    report = []
    for case, py, js, rs, plan, expected, auto, opt in zip(
        cases, python, node["results"], rust, plans, reference, default, optimized, strict=True
    ):
        cursor = cx.execute(case["reference"])
        names = [c[0] for c in cursor.description]
        rows = [list(r) for r in cursor.fetchall()]
        if PG:
            # pg returns int8 as exact decimal strings. Only normalize columns
            # independently identified as bigint by the PostgreSQL oracle.
            for i, col in enumerate(cursor.description):
                if col.type_code == 20:
                    for row in js["rows"]:
                        if row[i] is not None:
                            assert isinstance(row[i], str) and str(int(row[i])) == row[i]
                            row[i] = int(row[i])
        # Legacy Python leaves these expression types unspecified. Assert the
        # model and backend contracts independently of all three native readers.
        sum_type = "N" if PG else "L"
        inferred = {
            "Parametro": {"total": "L"},
            "Conteggio inverso": {"n": "L"},
            "Somma inversa": {"total": sum_type},
            "Aggregazione": {"n": "L", "total": sum_type},
            "Gruppi e HAVING": {"total": sum_type},
            "Relazione virtuale filtrata": {"n": "L"},
            "Pivot": {"n_10": "L", "n_11": "L"},
        }.get(case["name"], {})
        for col in expected[1]:
            if col["name"] in inferred:
                dtype = inferred[col["name"]]
                assert col["dtype"] in (None, dtype), col
                col["dtype"] = dtype
        assert expected == (rows, py["columns"]), (case["name"], expected, py)
        assert plan["compiler"] == "asqueel-rust-raw/1"
        # Keep the original raw compiler checks. Compare each automatic path
        # against a separate native Rust execution with optimization enabled.
        assert opt["names"] == names and json.dumps(opt["rows"]) == json.dumps(rows)
        assert opt["params"] == plan["params"]
        for lang, r, target in [
            ("python", py, plan), ("rust", rs, plan),
            ("python", auto, opt), ("js", js, opt),
        ]:
            assert r["names"] == names, (case["name"], lang, names, r["names"])
            assert json.dumps(r["rows"]) == json.dumps(rows), (case["name"], lang, rows, r["rows"])
            sql, params = (postgres_statement(target, lang) if PG
                           else (plan["sql"], plan["params"]))
            assert r["sql"] == sql, (case["name"], lang, r["sql"], sql)
            assert r["params"] == params, (
                case["name"],
                lang,
                r["params"],
                params,
            )
        assert py["columns"] == js["columns"], (
            case["name"],
            py["columns"],
            js["columns"],
        )
        for col, native in zip(py["columns"], plan["columns"], strict=True):
            for key in ("name", "dtype", "source"):
                assert col[key] == native[key], (case["name"], key, col, native)
        report.append(
            {
                "case": case,
                "reference": {"names": names, "rows": rows},
                "python": auto,
                "js": js,
                "rust": opt,
            }
        )
    cx.close()
    print(
        f"{len(report)}/{len(cases)} x 3 {'PostgreSQL' if PG else 'SQLite'}, native calls: Python {python_calls}, JS {node['calls']}"
    )
    if path := os.environ.get("ASQUEEL_PARITY_REPORT"):
        Path(path).write_text(json.dumps(report, ensure_ascii=False, indent=2))


if __name__ == "__main__":
    main()
