"""Execute the Rust regular expression cases on one real engine.

Usage: python tests/regexp_dialects.py [duckdb] [mysql] [mssql]

Rust compiles the SQL. The expected rows are constants in tests/regexp.rs.
A requested engine that is not available is a failure.
"""

import json
import os
import re
import subprocess
import sys
import tempfile
import uuid
from pathlib import Path

from support.isolated_backend import connection

ROOT = Path(__file__).resolve().parents[1]
ENGINES = ("duckdb", "mysql", "mssql")
TOKEN = re.compile(r"""'(?:''|[^'])*'|"(?:""|[^"])*"|(?<!:):(\w+)""")


def execute(cursor, engine, query):
    """Bind the named parameters outside string literals and quoted names."""
    used = {}

    def replace(match):
        name = match[1]
        if name is None:
            return match[0]
        used[name] = query["params"][name]
        return f"${name}" if engine == "duckdb" else f"%({name})s"

    assert "%" not in query["sql"], query["name"]
    sql = TOKEN.sub(replace, query["sql"])
    if used:
        cursor.execute(sql, used)
    else:
        cursor.execute(sql)
    return [
        [int(value) if isinstance(value, bool) else value for value in row]
        for row in cursor.fetchall()
    ]


def check(cursor, engine, queries):
    for query in queries:
        rows = execute(cursor, engine, query)
        assert rows == query["rows"], (engine, query["name"], rows, query["sql"])
        print(engine, query["name"], len(rows))


def refuse(cursor, engine, queries, error):
    for query in queries:
        try:
            rows = execute(cursor, engine, query)
        except error as exc:
            print(engine, query["name"], "refused:", str(exc)[:160])
        else:
            raise AssertionError((engine, query["name"], rows, query["sql"]))


def run(engine, db, fixture):
    if engine == "duckdb":
        import duckdb as driver
    elif engine == "mysql":
        import pymysql as driver
    else:
        import pymssql as driver
    cursor = db.cursor()
    for statement in fixture["ddl"]:
        cursor.execute(statement)
    queries = {query["name"]: query for query in fixture["queries"]}
    check(cursor, engine, queries.values())
    refuse(cursor, engine, fixture["errors"], driver.Error)
    if engine == "mysql":
        # The escaped replacement must not depend on NO_BACKSLASH_ESCAPES.
        cursor.execute("SET SESSION sql_mode='ANSI_QUOTES,PIPES_AS_CONCAT'")
        check(
            cursor,
            engine,
            [
                queries["bound_replacement_is_literal"],
                queries["replace_dollar_is_literal"],
            ],
        )
    if engine == "mssql":
        cursor.execute("ALTER DATABASE CURRENT SET COMPATIBILITY_LEVEL = 160")
        check(cursor, engine, [queries["extract_first"], queries["phone"]])
        refuse(cursor, engine, [queries["match_middle"]], driver.Error)


def main():
    engines = sys.argv[1:] or ENGINES
    assert set(engines) <= set(ENGINES), engines
    schema = "asq_" + uuid.uuid4().hex
    with tempfile.TemporaryDirectory() as tmp:
        root = Path(tmp)
        (root / "schema").write_text(schema)
        path = root / "cases.json"
        subprocess.run(
            [
                "cargo",
                "test",
                "--locked",
                "--test",
                "regexp",
                "export_regexp_cases",
                "--",
                "--ignored",
            ],
            cwd=ROOT,
            env=dict(
                os.environ, ASQUEEL_REGEXP_CASES=str(path), ASQUEEL_MYSQL_SCHEMA=schema
            ),
            check=True,
        )
        fixture = json.loads(path.read_text())
        for engine in engines:
            with connection(engine, root) as db:
                run(engine, db, fixture[engine])


if __name__ == "__main__":
    main()
