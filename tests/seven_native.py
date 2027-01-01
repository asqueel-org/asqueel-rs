"""Integration runner for disposable GitHub service containers only."""

import json
import math
import os
import re
import sqlite3
import subprocess
import sys
import traceback
from contextlib import closing
from pathlib import Path

assert os.environ.get("GITHUB_ACTIONS") == "true"
DIALECTS = ["postgres", "sqlite", "mysql", "mssql", "duckdb"]
out = Path("result")


def connect(d, group=False):
    if d == "sqlite":
        return sqlite3.connect(
            "result/group.sqlite" if group else ":memory:", isolation_level=None
        )
    if d == "duckdb":
        import duckdb

        return duckdb.connect("result/group.duckdb" if group else ":memory:")
    if d == "postgres":
        import psycopg

        return psycopg.connect(os.environ["ASQUEEL_TEST_DSN"], autocommit=True)
    if d == "mysql":
        import pymysql

        return pymysql.connect(
            host="127.0.0.1",
            user="root",
            password=os.environ["ASQUEEL_MYSQL_PASSWORD"],
            database="grouping_test" if group else "win",
            autocommit=True,
            charset="utf8mb4",
            sql_mode="ANSI_QUOTES,ONLY_FULL_GROUP_BY,STRICT_TRANS_TABLES,PIPES_AS_CONCAT,NO_BACKSLASH_ESCAPES",
        )
    import pymssql

    return pymssql.connect(
        server="127.0.0.1",
        user="sa",
        password=os.environ["MSSQL_SA_PASSWORD"],
        database="tempdb",
        autocommit=True,
        timeout=45,
    )


if len(sys.argv) > 1:
    d = sys.argv[1]
    with closing(connect(d, True)) as db:
        c = db.cursor()
        for sql in sys.stdin.read().split(";"):
            if not sql.strip() or sql.strip() == "GO":
                continue
            c.execute(sql)
            if c.description and not (
                d == "duckdb"
                and c.description[0][0] == "Count"
                and sql.strip().upper().startswith(("INSERT", "CREATE"))
            ):
                for row in c.fetchall():
                    print(
                        ("\t" if d == "mysql" else "|").join(
                            "NULL" if x is None else str(x) for x in row
                        )
                    )
    sys.exit(0)


# A mask such as HH24:MI:SS is quoted text, not a pair of placeholders.
TOKEN = re.compile(r"""'(?:''|[^'])*'|"(?:""|[^"])*"|(?<!:):(\w+)""")


def bind(d, sql):
    """Write each :name placeholder in the style of the driver."""
    if d == "sqlite":
        return sql
    style = "${}" if d == "duckdb" else "%({})s"
    if d != "duckdb":
        sql = sql.replace("%", "%%")
    return TOKEN.sub(lambda m: style.format(m[1]) if m[1] else m[0], sql)


def check(d, c, x, family):
    if x.get("expect") in ("rejected", "invalid"):
        assert x.get("error", "").startswith(x["message"]), (
            x.get("error"),
            x["message"],
        )
        if x.get("probe"):
            try:
                c.execute(x["probe"])
                c.fetchall()
            except Exception:
                return "rejected"
            raise AssertionError("engine accepted probe " + x["probe"])
        return "diagnostic"
    assert "sql" in x, x.get("error")
    if x.get("params") and family == "recursive":
        c.execute(bind(d, x["sql"]), x["params"])
    elif x.get("params"):
        assert d == "postgres" and x["name"] in ("base_bindings", "derived_bindings")
        assert len(x["params"]) == 2
        sql = TOKEN.sub(lambda m: "%(" + m[1] + ")s" if m[1] else m[0], x["sql"])
        c.execute(sql, x["params"])
    else:
        c.execute(x["sql"])
    rows = [list(r) for r in c.fetchall()]
    expected = x.get("expected", x.get("rows"))

    def eq(a, b):
        if isinstance(a, list) and isinstance(b, list):
            return len(a) == len(b) and all(eq(i, j) for i, j in zip(a, b))
        if isinstance(b, (float, int)) and a is not None:
            return math.isclose(float(a), b, abs_tol=0.00005, rel_tol=0)
        return a == b

    assert eq(rows, expected), (rows[:4], expected[:4])
    return "passed"


errors = []


def run(d, family, fixture):
    for sql in fixture["setup"]:
        cur.execute(sql)
    counts = {}
    for x in fixture["cases"]:
        try:
            status = check(d, cur, x, family)
        except Exception as exc:
            status = "failed"
            errors.append(
                [
                    d,
                    family,
                    x.get("case", x.get("name")),
                    str(exc)[:240],
                    x.get("sql", "")[:1400],
                ]
            )
        counts[status] = counts.get(status, 0) + 1
    print(d, family, counts, flush=True)


def generate(example, *args):
    data = subprocess.check_output(
        ["cargo", "run", "--quiet", "--example", example, "--", *args]
    )
    (out / (example + "-".join(args) + ".json")).write_bytes(data)
    return json.loads(data)


windows = generate("window_matrix")
formats = generate("format_matrix")
recursions = generate("recursive_matrix")
for d in DIALECTS:
    with closing(connect(d)) as db:
        cur = db.cursor()
        if d == "mysql":
            cur.execute("CREATE DATABASE grouping_test")
        if d == "mssql":
            cur.execute("SET QUOTED_IDENTIFIER ON")
        cur.execute(
            "SELECT "
            + {"mssql": "@@VERSION", "sqlite": "sqlite_version()"}.get(d, "version()")
        )
        print(d, cur.fetchone()[0].splitlines()[0])
        for family in ["window", "slice", "format", "recursive"]:
            try:
                fixture = (
                    windows[d]
                    if family == "window"
                    else formats[d]
                    if family == "format"
                    else recursions[d]
                    if family == "recursive"
                    else generate("text_slices", d, *(["win"] if d == "mysql" else []))
                )
                run(d, family, fixture)
                if family == "window":
                    for table in ("invoice", "customer", "region"):
                        cur.execute("DROP TABLE " + table)
                if family == "slice":
                    for table in ("item", "customer", "member"):
                        cur.execute("DROP TABLE " + table)
                for sql in fixture.get("teardown", []):
                    cur.execute(sql)
            except Exception as exc:
                errors.append([d, family, "setup", str(exc)[:350]])
                traceback.print_exc()
(out / "errors.json").write_text(json.dumps(errors, indent=2, default=str))
for e in errors[:20]:
    print(e[:4])
assert not errors, len(errors)
