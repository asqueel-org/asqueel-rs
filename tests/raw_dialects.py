"""Execute Rust-generated SQL on an in-memory DuckDB and optional isolated MySQL."""

import json
import os
import re
import subprocess
import tempfile
import uuid
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


def execute(cursor, dialect, query):
    # The fixture contains simple named parameters and no literal colons.
    replacement = r"$\1" if dialect == "duckdb" else r"%(\1)s"
    sql = re.sub(r"(?<!:):(\w+)", replacement, query["sql"])
    cursor.execute(sql, query["params"])
    return [list(row) for row in cursor.fetchall()]


def create_fixture(cur, dialect, ddl):
    if dialect == "mssql":
        ddl = (
            ddl.replace("ADD COLUMN", "ADD")
            .replace("timestamp", "datetime2")
            .replace(" text", " varchar(80)")
            .replace("boolean", "bit")
            .replace("false", "0")
            .replace("true", "1")
        )
    for stmt in ddl.split(";"):
        if stmt.strip():
            cur.execute(stmt)


def policies(db, dialect, fixture):
    cur = db.cursor()
    create_fixture(cur, dialect, fixture["ddl"])
    for name, expected in {
        "allowed": [[1], [3], [4]],
        "current": [[1]],
        "allowed_peers": [[2]],
        "current_peers": [[0]],
        "marked": [[1, 1, None], [5, 5, None], [6, 6, "deleted"]],
        "all": [[1], [2], [3], [4]],
    }.items():
        result = execute(cur, dialect, fixture[dialect][name])
        assert result == expected, (dialect, name, result)
        print(dialect, "policy", name, len(result))
    if dialect == "mssql":
        assert execute(cur, dialect, fixture[dialect]["locked"]) == [[1]]
        print(dialect, "policy locked", 1)
        assert execute(cur, dialect, fixture[dialect]["bits"]) == [
            [1, False, 1, 0],
            [2, None, None, 0],
            [3, False, 1, 0],
            [4, False, 1, 0],
            [5, True, 0, 1],
        ]
        print(dialect, "policy bits", 5)
    cur.close()


def locks(db, second, queries):
    import pymysql

    db.commit()
    with db.cursor() as first, second.cursor() as other:
        try:
            other.execute("SET SESSION innodb_lock_wait_timeout=3")
            assert execute(first, "mysql", queries["first"]) == [[1]]
            try:
                execute(other, "mysql", queries["nowait"])
            except pymysql.err.OperationalError as error:
                assert error.args[0] == 3572, error
            else:
                raise AssertionError("NOWAIT did not detect the lock")
            assert execute(other, "mysql", queries["skip"]) == [[2], [3], [4]]
            assert execute(other, "mysql", queries["count"]) == [[3]]
            db.rollback()
            assert execute(other, "mysql", queries["nowait"]) == [[1]]
            assert execute(other, "mysql", queries["count"]) == [[4]]
            print("mysql NOWAIT and SKIP LOCKED passed")
        finally:
            second.rollback()
            db.rollback()


def run(db, dialect, fixture):
    cursor = db.cursor()
    create_fixture(cursor, dialect, fixture["ddl"])
    expected = {
        "rows": fixture["expected"],
        "flags": [[3, False, True], [1, True, False]],
        "rebound": [[3, False, True]],
        "nullable_flags": [[1, 0, None, 1], [1, 0, None, 1], [0, 1, 0, None]],
        "inputs": [[1, 4, "east", 6], [2, 8, "east", None], [3, 12, "east", None]],
        "nested": [[12, 4, 10], [14, 1, 14], [None, None, None]],
        "picked": [[12], [14], [None]],
        "measures": [[26, 26], [1, None], [None, None]],
        "adjusted": [[13], [1], [None]],
        "projected": [["A", 1], ["A", 2], [None, None]],
        "correlated": [[1, 1, 13], [0, None, 14], [0, None, None]],
        "implicit": [[13, 1, 1], [14, 2, 1], [None, None, None]],
        "winner": [[2, 2], [1, None], [None, None]],
        "page": [[2, 1]],
        "pivot": [[2, 0, 2, 0, 0, 2, 2, 1, 2, 1, 2, 1, 3, 0, 2, 1]],
        "clauses": [[2, 1, None, 0], [1, 2, 6, 6]],
        "grouped": [[1, 25], [2, None]],
    }
    for key, query in fixture[dialect].items():
        result = execute(cursor, dialect, query)
        assert result == expected[key], (dialect, key, result)
        print(dialect, key, len(result))
    if dialect == "duckdb":
        cursor.execute(fixture["json"]["sql"])
        assert [json.loads(r[0]) for r in cursor.fetchall()] == [
            [{"id": 12}, {"id": 11}],
            [{"id": 14}],
            [],
        ]
    cursor.close()


def main():
    import duckdb

    schema = "raw_test_" + uuid.uuid4().hex
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "queries.json"
        subprocess.run(
            [
                "cargo",
                "test",
                "--locked",
                "--test",
                "raw_collections",
                "export_dialects",
                "--",
                "--ignored",
            ],
            cwd=ROOT,
            env=dict(
                os.environ, ASQUEEL_DIALECT_CASES=str(path), ASQUEEL_MYSQL_SCHEMA=schema
            ),
            check=True,
        )
        fixture = json.loads(path.read_text())
        subprocess.run(
            [
                "cargo",
                "test",
                "--locked",
                "--test",
                "policy_lock",
                "export_policies",
                "--",
                "--ignored",
            ],
            cwd=ROOT,
            env=dict(
                os.environ, ASQUEEL_POLICY_CASES=str(path), ASQUEEL_MYSQL_SCHEMA=schema
            ),
            check=True,
        )
        policy = json.loads(path.read_text())
    if path := os.getenv("ASQUEEL_RAW_SYNTAX"):
        queries = {
            dialect: {**fixture[dialect], **policy[dialect]}
            for dialect in ("mysql", "duckdb", "mssql")
        }
        queries["mysql"].update(policy["locks"])
        Path(path).write_text(json.dumps(queries))
    with duckdb.connect() as db:
        run(db, "duckdb", fixture)
        policies(db, "duckdb", policy)
    if os.getenv("ASQUEEL_MYSQL_PORT"):
        import pymysql

        settings = {
            "host": "127.0.0.1",
            "port": int(os.environ["ASQUEEL_MYSQL_PORT"]),
            "user": "root",
            "password": os.environ["ASQUEEL_MYSQL_PASSWORD"],
            "sql_mode": "ANSI_QUOTES,PIPES_AS_CONCAT,NO_BACKSLASH_ESCAPES",
        }
        with pymysql.connect(**settings) as db, db.cursor() as cur:
            cur.execute(f"CREATE DATABASE {schema}")
            try:
                db.select_db(schema)
                run(db, "mysql", fixture)
                policies(db, "mysql", policy)
                with pymysql.connect(**settings, database=schema) as second:
                    locks(db, second, policy["locks"])
            finally:
                cur.execute(f"DROP DATABASE {schema}")
    else:
        print("MySQL skipped, ASQUEEL_MYSQL_PORT not set")
    if os.getenv("ASQUEEL_TEST_MSSQL") == "1":
        from support.temporary_mssql import temporary_mssql

        with temporary_mssql() as db:
            run(db, "mssql", fixture)
            policies(db, "mssql", policy)
    else:
        print("SQL Server compilation only")


if __name__ == "__main__":
    main()
