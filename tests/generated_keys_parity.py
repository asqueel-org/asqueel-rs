"""Compare each real prepared statement, its bindings, hooks, returned record and saved rows."""

import argparse
import json
import math
import os
import re
import sqlite3
import subprocess
import time
from contextlib import ExitStack, closing, contextmanager
from pathlib import Path
from tempfile import TemporaryDirectory
from types import MethodType, SimpleNamespace
from unittest.mock import patch
from uuid import UUID, uuid4

import psycopg
from asqueel import AsqueelDb, SqlDatabaseConfig
from genro_toolbox import uid
from psycopg._queries import PostgresQuery
from psycopg.adapt import Transformer

PROJECT = Path(__file__).resolve().parents[1]
ALPHABET = "0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz"


def step(record, **kwargs):
    return {"record": record, **kwargs}


def cases(backend):
    def case(dtype, ddl, steps, **kwargs):
        return {"dtype": dtype, "ddl": ddl, "steps": steps, **kwargs}

    serial = (
        "SERIAL PRIMARY KEY"
        if backend == "postgres"
        else "INTEGER PRIMARY KEY AUTOINCREMENT"
    )
    text = "TEXT PRIMARY KEY NOT NULL"
    integer_steps = [
        step({"name": "first"}),
        step({"id": 9, "name": "explicit"}),
        step({"id": None, "name": "rollback"}, rollback=True),
        step({"id": "", "name": "reuse"}),
        step({"id": 0, "name": "zero"}),
        step({"id": 9, "name": "duplicate"}),
    ]
    groups = {
        "custom": case(
            "T",
            text,
            [step({"name": "Ada"}), step({"name": "no key"}), step({"id": "explicit"})],
            custom=True,
        ),
        "integer": case("I", "INTEGER PRIMARY KEY", integer_steps),
        "long": case(
            "L",
            "BIGINT PRIMARY KEY",
            [step({"id": -7}), step({"name": "negative maximum"})],
        ),
        "real": case(
            "R", "REAL PRIMARY KEY", [step({"id": 2.5}), step({"name": "next"})]
        ),
        "serial": case(
            "serial4",
            serial,
            [
                step({}),
                step({"id": None, "name": "automatic"}, rollback=True),
                step({"name": "after rollback"}),
                step({"id": 99}),
                step({"id": ""}),
            ],
            custom=True,
        ),
        "model_default": case(
            "I",
            "INT PRIMARY KEY DEFAULT 42",
            [step({}), step({"id": None}), step({"id": 0})],
            key_options={"default": 7, "sql_default": "42"},
        ),
        "default": case(
            "I",
            "INTEGER PRIMARY KEY DEFAULT 42"
            if backend == "postgres"
            else "INT PRIMARY KEY DEFAULT 42",
            [step({"id": None, "name": "generated"}), step({"id": 5}), step({})],
            key_options={"sql_default": "42"},
        ),
        "uid": case(
            "T",
            text,
            [
                step({"name": "a"}),
                step({"id": "", "name": "b"}),
                step({}),
                step({"id": "keep", "name": "explicit"}),
            ],
        ),
        "syscode": case(
            "A",
            text,
            [
                step({"__syscode": "Ø", "name": "code"}),
                step({}),
                step({"name": "unsupported size"}),
            ],
            key_options={"size": "8"},
        ),
        "joined": case(
            "T",
            text,
            [
                step({"name": "Ada", "__syscode": "ignored", "region": None}),
                step({"name": "A", "region": "B"}),
            ],
            table_options={"pkey_columns": "name,region", "pkey_columns_joiner": "-"},
        ),
        "other_values": case(
            "T",
            text + " DEFAULT 'customer-1'",
            [step({"name": "Ada"}), step({"id": "manual", "status": "given"})],
            key_options={"sql_default": "'customer-1'"},
            extra=True,
        ),
        "partition": case(
            "I",
            "INTEGER PRIMARY KEY",
            [
                step({"id": 90, "tenant": "B"}),
                step({"name": "next in A"}, env={"current_tenant": "A"}),
            ],
            table_options={"partition_tenant": "tenant"},
            tenant=True,
        ),
    }
    if backend == "postgres":
        groups["long"]["steps"] += [step({"id": 2**63 - 1}), step({"name": "overflow"})]
        groups["native_uuid"] = case(
            "T",
            "UUID PRIMARY KEY DEFAULT '00000000-0000-4000-b000-000000000001'::uuid",
            [
                step({"name": "database UUID"}),
                step({"id": "00000000-0000-4000-b000-000000000005"}),
            ],
            key_options={
                "sql_pg_default": "'00000000-0000-4000-b000-000000000001'::uuid"
            },
        )
    return groups


def model(backend, schema, label, g, conninfo=None):
    config = SqlDatabaseConfig()
    root = config.source.db(
        "keys",
        implementation=backend,
        **({"conninfo": conninfo} if conninfo and backend == "postgres" else {}),
    )
    if backend == "sqlite" and conninfo:
        root.connection("main", database=conninfo)
    customer = (
        root.packages()
        .package("sales", sqlschema=schema, sqlprefix=False)
        .table(
            "customer",
            pkey="id",
            sqlname="customer_" + label,
            **g.get("table_options", {}),
        )
    )
    customer.column(
        "id", dtype=g["dtype"], sqlname="customer_key", **g.get("key_options", {})
    )
    customer.column("name", dtype="T", sqlname="display_name")
    if g.get("tenant"):
        customer.column("tenant", dtype="T")
    if g.get("extra"):
        customer.column(
            "status", dtype="T", sqlname="saved_status", sql_default="'new'"
        )
        customer.column(
            "derived", dtype="T", sql_generatedExpression="upper(display_name)"
        )
        customer.column("stamp", dtype="T", sql_value="'written'")
    return config


def table(schema, label):
    return f'"{schema}"."customer_{label}"'


def create(conn, schema, label, g):
    columns = ["customer_key " + g["ddl"], "display_name TEXT"]
    if g.get("tenant"):
        columns.append("tenant TEXT")
    if g.get("extra"):
        columns += [
            "saved_status TEXT DEFAULT 'new'",
            "derived TEXT GENERATED ALWAYS AS (upper(display_name)) STORED",
            "stamp TEXT",
        ]
    conn.execute(f"CREATE TABLE {table(schema, label)} ({','.join(columns)})")


@contextmanager
def replay_uuid(key, start_us, end_us):
    # Replay the Rust ID's clock and canonical entropy representative through the real Python generator.
    assert re.fullmatch(r"Z[0-9A-Za-z]{21}", key)

    def decode(s):
        n = 0
        for c in s:
            n = n * 62 + ALPHABET.index(c)
        return n

    micros = decode(key[1:10]) + 1735689600000000
    assert start_us <= micros <= end_us, (key, micros, start_us, end_us)
    seconds = micros / 1e6
    if int(seconds * 1e6) < micros:
        seconds = math.nextafter(seconds, math.inf)
    assert int(seconds * 1e6) == micros
    entropy = decode(key[10:]).to_bytes(9, "big")
    with (
        patch.object(uid, "time", SimpleNamespace(time=lambda: seconds)),
        patch.object(
            uid, "os", SimpleNamespace(urandom=lambda n: entropy if n == 9 else None)
        ),
    ):
        yield


def reference(config, backend, group, rust, start_us, end_us):
    shared = AsqueelDb(config)
    db = shared.session()
    customer = db.table("sales.customer")
    statements, events = [], []
    if group.get("custom"):

        def new_key(self, record):
            events.append(["newPkeyValue", record.copy()])
            return (
                None if record.get("name") == "no key" else "custom-" + record["name"]
            )

        customer.newPkeyValue = MethodType(new_key, customer)

    def before(self, record):
        events.append(["onInserting", record.copy()])

    def after(self, record):
        events.append(["onInserted", record.copy()])

    customer.trigger_onInserting = MethodType(before, customer)
    customer.trigger_onInserted = MethodType(after, customer)
    execute = db.adapter.execute

    def observe(conn, q, *args, **kw):
        entry = {"sql": q.sql, "params": dict(q.params)}
        if backend == "postgres":
            native = PostgresQuery(Transformer())
            native.convert(q.sql, q.params)
            entry.update(
                sql=re.sub(r"%\((\w+)\)s", r":\1", q.sql),
                native_sql=native.query.decode(),
                native_values=[q.params[k] for k in native._order or ()],
            )
        statements.append(entry)
        return execute(conn, q, *args, **kw)

    out = []
    try:
        with patch.object(db.adapter, "execute", observe):
            for spec, actual in zip(group["steps"], rust, strict=True):
                statements.clear()
                events.clear()
                result = error = None
                db.currentEnv.update(spec.get("env", {}))
                with ExitStack() as stack:
                    key = (actual["record"] or {}).get("id")
                    if (
                        isinstance(key, str)
                        and key.startswith("Z")
                        and key != spec["record"].get("id")
                    ):
                        stack.enter_context(replay_uuid(key, start_us, end_us))
                    try:
                        result = customer.insert(spec["record"].copy())
                        (db.rollback if spec.get("rollback") else db.commit)()
                    except (sqlite3.Error, psycopg.Error) as exc:
                        error = (
                            exc.sqlite_errorcode
                            if isinstance(exc, sqlite3.Error)
                            else exc.sqlstate
                        )
                        db.rollback()
                out.append(
                    {
                        "record": result,
                        "error": error,
                        "events": events.copy(),
                        "statements": statements.copy(),
                    }
                )
        return out
    finally:
        db.close()
        shared.close()


def portable(value):
    return json.loads(
        json.dumps(
            value, default=lambda obj: str(obj) if isinstance(obj, UUID) else float(obj)
        )
    )


def check(backend):
    groups = cases(backend)
    schema = "key_" + uuid4().hex if backend == "postgres" else "main"
    with TemporaryDirectory() as tmp, ExitStack() as stack:
        folder = Path(tmp)
        if backend == "postgres":
            dsn = os.environ["ASQUEEL_TEST_DSN"]
            conn = stack.enter_context(psycopg.connect(dsn, autocommit=True))
            conn.execute(f'CREATE SCHEMA "{schema}"')
            stack.callback(conn.execute, f'DROP SCHEMA "{schema}" CASCADE')
        else:
            dsn = str(folder / "sales.sqlite")
            conn = stack.enter_context(
                closing(sqlite3.connect(dsn, isolation_level=None))
            )
        for label, g in groups.items():
            create(conn, schema, label, g)
        wire = {
            k: {
                "source": model(backend, schema, k, g).source.to_tytx(),
                "steps": g["steps"],
                "custom": g.get("custom", False),
            }
            for k, g in groups.items()
        }
        (folder / "input.json").write_text(
            json.dumps({"backend": backend, "groups": wire})
        )
        start_us = int(time.time() * 1e6)
        subprocess.run(
            [
                "cargo",
                "test",
                "--offline",
                "--quiet",
                "--lib",
                "native_generated_keys",
                "--",
                "--ignored",
            ],
            cwd=PROJECT,
            env={**os.environ, "ASQUEEL_KEY_CASES": tmp},
            check=True,
        )
        end_us = int(time.time() * 1e6)
        rust = json.loads((folder / "rust.json").read_text())
        for label, g in groups.items():
            name = table(schema, label)
            statement = f"SELECT * FROM {name} ORDER BY customer_key"
            saved = conn.execute(statement).fetchall()
            conn.execute(f"DROP TABLE {name}")
            create(conn, schema, label, g)
            py = reference(
                model(backend, schema, label, g, dsn),
                backend,
                g,
                rust[label],
                start_us,
                end_us,
            )
            for i, (a, b) in enumerate(zip(portable(py), rust[label], strict=True)):
                assert a == b, (backend, label, i, a, b)
            assert saved == conn.execute(statement).fetchall(), (backend, label, saved)
        print(
            f"{backend}: {len(groups)} models, {sum(len(g['steps']) for g in groups.values())} inserts match Python for SQL, parameters, trigger records, results, errors and stored rows."
        )


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("backends", nargs="*", default=["postgres", "sqlite"])
    for b in parser.parse_args().backends:
        check(b)
