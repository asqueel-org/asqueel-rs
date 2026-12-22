"""Execute paged derived queries through the native and Python application APIs."""

import itertools
import json
import os
import sys
import tempfile
import uuid
from contextlib import contextmanager, nullcontext
from pathlib import Path
from unittest.mock import patch

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import QueryCompiler
from isolated_backend import connection
from temporary_mssql import temporary_mssql


@contextmanager
def servers(engine):
    if engine == "mssql":
        with temporary_mssql(pytest_env=True) as env:
            yield (
                "dbo",
                {
                    "name": "asqueel_fixture",
                    "host": env["GNR_TEST_MSSQL_HOST"],
                    "port": int(env["GNR_TEST_MSSQL_PORT"]),
                    "user": "sa",
                    "password": env["GNR_TEST_MSSQL_PASSWORD"],
                },
            )
    elif engine == "mysql":
        with tempfile.TemporaryDirectory() as tmp:
            schema = "asq_" + uuid.uuid4().hex
            (Path(tmp) / "schema").write_text(schema)
            with connection(engine, Path(tmp)):
                yield (
                    schema,
                    {
                        "name": schema,
                        "host": "127.0.0.1",
                        "port": int(os.environ["ASQUEEL_MYSQL_PORT"]),
                        "user": "root",
                        "password": os.environ["ASQUEEL_MYSQL_PASSWORD"],
                    },
                )
    elif engine == "postgres":
        yield "pg_temp", {"name": "main", "dsn": os.environ["ASQUEEL_TEST_DSN"]}
    elif engine == "duckdb":
        yield "main", {"name": ":memory:", "implementation": "duckdb"}
    else:
        assert engine == "sqlite"
        yield "main", {"name": "main", "database": ":memory:"}


def page(values, limit, offset):
    return values[offset or 0 :][: limit or None]


@contextmanager
def session(engine, schema, server, native, *, with_payload=False):
    cfg = SqlDatabaseConfig()
    source = cfg.source.db("pages", implementation=engine)
    source.connection(**server)
    physical = "page_" + uuid.uuid4().hex
    table = (
        source.packages()
        .package("app", sqlprefix=False, sqlschema=schema)
        .table("items", sqlname=physical, pkey="id")
    )
    table.column("id", dtype="L")
    extra = ""
    if with_payload:
        table.column("payload", dtype="X")
        table.column("parent_id", dtype="L").relation(
            "app.items.id", relation_name="children"
        )
        extra = ", payload varchar(200), parent_id integer"
    owner = AsqueelDb(cfg, **({"read_compiler": "rust_raw"} if native else {}))
    guard = (
        patch.object(QueryCompiler, "_context", side_effect=AssertionError("fallback"))
        if native
        else nullcontext()
    )
    try:
        with owner.open() as db, guard:
            create = "CREATE TEMP TABLE" if engine == "postgres" else "CREATE TABLE"
            db.execute(f"{create} {physical}(id integer primary key{extra})").close()
            db.execute(f"INSERT INTO {physical}(id) VALUES(4),(2),(3),(1)").close()
            if with_payload:
                db.execute(
                    f"UPDATE {physical} SET parent_id=1, "
                    "payload='<GenRoBag><value>hello</value></GenRoBag>' WHERE id IN (1,3)"
                ).close()
            yield db
            db.abort()
    finally:
        owner.close()


def exercise(engine, schema, server, native):
    results = []
    with session(engine, schema, server, native) as db:
        table = db.table("app.items")
        for shared, (inner, skip), (limit, offset) in itertools.product(
            (False, True),
            [(None, None), (0, 0), (2, 1), (0, 2)],
            [(None, None), (0, 0), (2, 0), (2, 1), (0, 1), (None, 9)],
        ):
            base = table.query("$id", order_by="$id DESC", limit=inner, offset=skip)
            if shared:
                named = base.cte("chosen")
                base = named.unionAll(named)
            q = base.query(
                "$id",
                order_by="CASE WHEN $id=:preferred THEN 0 ELSE 1 END,$id",
                limit=limit,
                offset=offset,
            )
            before = getattr(db.compiler, "native_calls", 0)
            for preferred in [4, 2]:
                subset = page([4, 3, 2, 1], inner, skip) * (2 if shared else 1)
                subset.sort(key=lambda i: (i != preferred, i))
                expected = [(i,) for i in page(subset, limit, offset)]
                case = [shared, inner, skip, limit, offset, preferred]
                try:
                    rows = q.fetch(row_factory=tuple, preferred=preferred)
                    count = q.count(preferred=preferred)
                except Exception:
                    print("failed", engine, native, case, flush=True)
                    raise
                assert rows == expected and count == len(expected), (
                    engine,
                    native,
                    case,
                    expected,
                    rows,
                    count,
                )
                results.append({"case": case, "rows": rows, "count": count})
            if native:
                assert db.compiler.native_calls == before + 2
    return results


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Enable assertions for parity checks")
    report = {}
    for engine in sys.argv[1:] or ("postgres", "sqlite"):
        with servers(engine) as (schema, server):
            expected = exercise(engine, schema, server, False)
            actual = exercise(engine, schema, server, True)
            assert actual == expected and len(actual) == 96
            report[engine] = actual
            print(engine, len(actual), "paired fetches and counts", flush=True)
    if path := os.getenv("ASQUEEL_PAGE_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2))
