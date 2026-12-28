"""Compile each query via three bindings and execute on the matching SQL engine."""

import ctypes
import json
import os
import re
import sqlite3
import sys
import time
from contextlib import closing

from asqueel import SqlDatabaseConfig
from asqueel.rust_raw import _library
from check import BIN, HERE, call


def model(dialect):
    cfg = SqlDatabaseConfig()
    source = cfg.source.db("sales", implementation=dialect)
    schema = {"mysql": "compiler_parity", "mssql": "dbo", "duckdb": "main"}[dialect]
    pkg = source.packages().package("app", sqlprefix=False, sqlschema=schema)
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


def python_plans(data):
    lib = _library()
    handle = lib.asql_v1_open(data["source"].encode())
    assert handle
    plans = []
    try:
        for request in data["cases"]:
            ptr = lib.asql_v1_compile(handle, json.dumps(request).encode())
            assert ptr
            try:
                plans.append(json.loads(ctypes.string_at(ptr)))
            finally:
                lib.asql_v1_free(ptr)
    finally:
        lib.asql_v1_close(handle)
    return plans


def connect(dialect):
    if dialect == "duckdb":
        import duckdb

        return duckdb.connect(":memory:")
    if os.getenv("GITHUB_ACTIONS") != "true":
        raise RuntimeError("Only create test databases on isolated GitHub runners")
    if dialect == "mysql":
        import pymysql

        cx = pymysql.connect(
            host="127.0.0.1",
            user="root",
            password=os.environ["GNR_TEST_MYSQL_PASSWORD"],
        )
        cur = cx.cursor()
        cur.execute("CREATE DATABASE compiler_parity CHARACTER SET utf8mb4")
        cur.execute("USE compiler_parity")
        cur.execute("SET SESSION sql_mode=CONCAT(@@sql_mode, ',ANSI_QUOTES')")
        return cx
    import pymssql

    for attempt in range(30):
        try:
            cx = pymssql.connect(
                server="127.0.0.1",
                user="sa",
                password=os.environ["GNR_TEST_MSSQL_PASSWORD"],
                autocommit=True,
                login_timeout=3,
            )
            break
        except pymssql.OperationalError:
            if attempt == 29:
                raise
            time.sleep(2)
    cur = cx.cursor()
    cur.execute("CREATE DATABASE compiler_parity")
    cur.execute("USE compiler_parity")
    cur.execute("SET QUOTED_IDENTIFIER ON")
    return cx


def execute(cur, dialect, plan):
    args = []

    def bind(match):
        args.append(plan["params"][match[1]])
        return "?" if dialect == "duckdb" else "%s"

    sql = re.sub(r"(?<!:):([A-Za-z_]\w*)", bind, plan["sql"])
    if args:
        cur.execute(sql, tuple(args))
    else:
        cur.execute(sql)
    return [d[0] for d in cur.description], [tuple(r) for r in cur.fetchall()]


def main(dialect):
    assert __debug__ and dialect in {"mysql", "duckdb", "mssql"}
    cases = json.loads((HERE / "cases.json").read_text())
    data = {
        "source": model(dialect).source.to_tytx(),
        "cases": [c["request"] for c in cases],
    }
    native = call([BIN / "asqueel-raw"], data)
    python = python_plans(data)
    node = call(["node", HERE / "dialects.mjs"], data)
    fixture = (HERE / "fixture.sql").read_text()
    with (
        closing(sqlite3.connect(":memory:")) as oracle,
        closing(connect(dialect)) as db,
    ):
        oracle.executescript(fixture)
        cur = db.cursor()
        if dialect == "mssql":
            fixture = fixture.replace("name text", "name nvarchar(64)").replace(
                "'Léo'", "N'Léo'"
            )
        for stmt in fixture.split(";"):
            if stmt.strip():
                cur.execute(stmt)
        for case, rs, py, js in zip(cases, native, python, node, strict=True):
            ref = oracle.execute(case["reference"])
            expected = [d[0] for d in ref.description], ref.fetchall()
            for lang, plan in [("Rust", rs), ("Python", py), ("JS", js)]:
                assert (
                    plan["dialect"] == dialect
                    and plan["compiler"] == "asqueel-rust-raw/1"
                )
                for key in ("sql", "params", "columns"):
                    assert plan[key] == rs[key], (lang, case["name"], key)
                actual = execute(cur, dialect, plan)
                assert actual == expected, (lang, case["name"], actual, expected)
    print(
        dialect,
        len(cases),
        "queries x 3 native entry points, SQL, metadata, bindings and rows OK",
    )


if __name__ == "__main__":
    main(sys.argv[1])
