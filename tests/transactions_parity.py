"""Compare SQLite session boundaries using two independent connections to each file."""

import json
import os
import sqlite3
import subprocess
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory
from types import MethodType

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.errors import TransactionStateError

PROJECT = Path(__file__).resolve().parents[1]
SCHEMA = """CREATE TABLE customer(id INTEGER PRIMARY KEY, name TEXT,
 parent_id INTEGER REFERENCES customer(id) DEFERRABLE INITIALLY DEFERRED)"""
ROWS = "SELECT id, name FROM customer ORDER BY id"
STEPS = [
    ("commit",),
    ("rollback",),
    ("insert", 1, "Ada"),
    ("insert", 2, "Eve"),
    ("commit",),
    ("update", 1, "Grace"),
    ("delete", 2),
    ("rollback",),
    ("update", 1, "Grace"),
    ("delete", 2),
    ("commit",),
    ("insert", 3, "pending"),
    ("delete", 1, "fail-after"),
    ("insert", 4, "blocked"),
    ("commit",),
    ("rollback",),
    ("insert", 4, "fail-before"),
    ("commit",),
    ("rollback",),
    ("insert", 3, "lost"),
    ("insert", 1, "duplicate"),
    ("insert", 4, "reused"),
    ("commit",),
    ("insert", 5, "before failed read"),
    ("bad select",),
    ("commit",),
    ("insert", 6, "bad parent", 999),
    ("commit",),
    ("commit",),
    ("rollback",),
    ("insert", 7, "after failed commit"),
    ("commit",),
    (
        "raw",
        "-- DB-API implicit begin\n/* DML */ INSERT INTO customer VALUES(8, 'raw', NULL) RETURNING id",
    ),
    ("rollback",),
    (
        "raw",
        "WITH seed AS (SELECT 9) INSERT INTO customer(id, name) SELECT *, 'cte' FROM seed",
    ),
    ("rollback",),
    ("insert", 8, "abandoned"),
    ("close",),
]


def python_trace(path):
    config = SqlDatabaseConfig()
    root = config.source.db("transactions", implementation="sqlite")
    root.connection("main", database=str(path))
    table = (
        root.packages()
        .package("sales", sqlschema="main", sqlprefix=False)
        .table("customer", pkey="id")
    )
    for col, dtype in [("id", "I"), ("name", "T"), ("parent_id", "I")]:
        table.column(col, dtype=dtype)
    shared = AsqueelDb(config)
    db = shared.open()
    customer = db.table("sales.customer")

    def before(self, record):
        if record.get("name") == "fail-before":
            raise ValueError("fail-before")

    def after(self, record):
        if record.get("name") == "fail-after":
            raise ValueError("fail-after")

    customer.trigger_onInserting = MethodType(before, customer)
    customer.trigger_onDeleted = MethodType(after, customer)

    def error_or_value(fn, *args):
        try:
            return fn(*args)
        except sqlite3.Error as exc:
            return {"sqlite": exc.sqlite_errorcode}
        except (ValueError, TransactionStateError) as exc:
            return {"error": str(exc)}

    def run(op, args):
        if op in ("commit", "rollback", "close"):
            getattr(db, op)()
        elif op == "raw":
            with closing(db.execute(args[0])) as cursor:
                if cursor.description:
                    cursor.fetchall()
        elif op == "bad select":
            db.execute("SELECT id FROM missing_table").close()
        else:
            row = dict(zip(("id", "name", "parent_id"), args))
            getattr(customer, op)(row)

    trace = []
    try:
        with closing(sqlite3.connect(path)) as reader:
            for op, *args in STEPS:
                status = error_or_value(run, op, args)
                writer = (
                    None
                    if op == "close" and status is None
                    else error_or_value(
                        lambda: [
                            [r["id"], r["name"]]
                            for r in customer.query(
                                columns="$id,$name", order_by="$id"
                            ).fetch()
                        ]
                    )
                )
                trace.append(
                    {
                        "step": [op, *args],
                        "status": status,
                        "writer": writer,
                        "reader": [list(r) for r in reader.execute(ROWS)],
                    }
                )
    finally:
        db.abort()
        shared.close()
    return config.source.to_tytx(), trace


def check():
    with TemporaryDirectory() as tmp:
        folder = Path(tmp)
        for name in ("python", "rust"):
            with closing(sqlite3.connect(folder / name)) as conn:
                conn.execute(SCHEMA)
        wire, expected = python_trace(folder / "python")
        (folder / "steps.json").write_text(json.dumps({"source": wire, "steps": STEPS}))
        subprocess.run(
            [
                "cargo",
                "test",
                "--offline",
                "--quiet",
                "--test",
                "transactions",
                "--",
                "--ignored",
            ],
            cwd=PROJECT,
            env={**os.environ, "ASQUEEL_TRANSACTIONS": tmp},
            check=True,
        )
        actual = json.loads((folder / "rust.json").read_text())
        assert len(expected) == len(actual) == len(STEPS)
        for py, rs in zip(expected, actual):
            assert py == rs, (py, rs)
        print(
            f"{len(STEPS)} SQLite session steps match Python for outcome, writer and independent reader."
        )


if __name__ == "__main__":
    check()
