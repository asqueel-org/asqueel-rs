"""Compare composed reads with Python Asqueel on SQLite and PostgreSQL.

The cases are those of Python tests/test_composed_reads_backends.py: the four
set operators, nested set operations, a query on a grouped query, relations
after a set operation, an ambiguous projected relation, branch order and
limit, written names, shared aggregates and the order of the parts. Both ports read the same rows.
The script compares the SQL text, the parameters, the rows in database order,
the counts and the error messages.

Run from the Rust checkout, with the Python reference on the path:
PYTHONPATH=<checkout at 74c8f55>/src ../asqueel/venv/bin/python tests/composed_reads_parity.py
Set ASQUEEL_TEST_DSN to select the PostgreSQL database. The script creates a
schema there and drops it at the end.
"""
import json
import os
from pathlib import Path
import re
import sqlite3
import subprocess
from tempfile import TemporaryDirectory
from typing import LiteralString
from uuid import uuid4

import psycopg
from psycopg import sql
from psycopg.conninfo import make_conninfo

from asqueel import AsqueelDb, SqlDatabaseConfig

PROJECT = Path(__file__).resolve().parents[1]
TABLES: dict[str, LiteralString] = {
    "region": "id integer, name text",
    "customer": "id integer, region_id integer, name text",
    "supplier": "id integer, name text",
    "invoice": "id integer, who integer, vendor integer, total integer",
    "line": "id integer, invoice_id integer, qty integer",
}
ROWS: dict[str, LiteralString] = {
    "region": "(1,'West'),(2,'East')",
    "customer": "(1,1,'Ada'),(2,2,'Bea'),(3,1,'Cal'),(4,NULL,'Dan')",
    "supplier": "(1,'Vendor'),(2,'Firm')",
    "invoice": "(10,1,1,100),(11,1,2,50),(12,2,1,70),(13,NULL,2,30),(14,3,NULL,20)",
    "line": "(100,10,5),(101,10,1),(102,12,7),(103,13,2),(104,NULL,9),(105,14,4)",
}


def model(dialect, target, schema):
    config = SqlDatabaseConfig()
    root = config.source.db("composed", implementation=dialect)
    if dialect == "postgres":
        root.connection("main", dsn=target)
        pkg = root.packages().package("app", sqlschema=schema, sqlprefix=False)
    else:
        root.connection("main", database=target)
        pkg = root.packages().package("app", sqlprefix=False)
    region = pkg.table("region", pkey="id")
    region.column("id", dtype="I")
    region.column("name", dtype="T")
    customer = pkg.table("customer", pkey="id")
    customer.column("id", dtype="I")
    customer.column("region_id", dtype="I").relation("app.region.id")
    customer.column("name", dtype="T")
    for name, expr in (("n_invoices", "count(*)"), ("invoiced", "sum($total)")):
        customer.formulaColumn(
            name, dtype="L", select=dict(table="app.invoice", columns=expr, where="$who=#THIS.id")
        )
    supplier = pkg.table("supplier", pkey="id")
    supplier.column("id", dtype="I")
    supplier.column("name", dtype="T")
    invoice = pkg.table("invoice", pkey="id")
    invoice.column("id", dtype="I")
    invoice.column("who", dtype="I").relation("app.customer.id")
    invoice.column("vendor", dtype="I").relation("app.supplier.id")
    invoice.column("total", dtype="I")
    line = pkg.table("line", pkey="id")
    line.column("id", dtype="I")
    line.column("invoice_id", dtype="I").relation("app.invoice.id")
    line.column("qty", dtype="I")
    return config


def read(query, dialect, count=False):
    try:
        compiled = query.compiled
    except ValueError as error:
        return {"error": str(error)}
    sql = compiled.sql
    if dialect == "postgres":
        sql = re.sub(r"%\((\w+)\)s", r":\1", sql)
    result = {
        "sql": sql,
        "params": dict(compiled.params),
        "rows": [[[name, value] for name, value in dict(row).items()] for row in query.fetch()],
    }
    if count:
        result["count"] = query.count()
    return result


def python_cases(db, dialect):
    invoices, lines, customers = (db.table(f"app.{name}") for name in ("invoice", "line", "customer"))

    def billed():
        return invoices.query("$who AS c")

    def buyers():
        return lines.query("@invoice_id.who AS b")

    def vendors():
        return invoices.query("$vendor AS v")

    output = {}
    for name, operator in (
        ("UNION", lambda a, b: a + b),
        ("UNION ALL", lambda a, b: a | b),
        ("INTERSECT", lambda a, b: a & b),
        ("EXCEPT", lambda a, b: a - b),
    ):
        output[f"set {name}"] = read(operator(billed(), buyers()), dialect, count=True)
    small = invoices.query("$who AS c", where="$total<:t", t=60)
    output["nested"] = read(((billed() | buyers()) + small) & billed(), dialect)
    totals = invoices.query("$who, SUM($total) AS total", group_by="$who")
    output["grouped"] = read(
        totals.query(
            "@who.name AS name, $total", where="$total >= :minimum", minimum=50,
            order_by="$total DESC, $who", limit=2,
        ),
        dialect,
    )
    output["relation"] = read(
        (billed() + buyers()).query(
            "$c, @c.name AS name, @c.@region_id.name AS region", order_by="$c"
        ),
        dialect,
    )
    mixed = billed() | vendors()
    output["ambiguous"] = read(mixed.query("$c"), dialect)
    output["ambiguous navigation"] = read(mixed.query("@c.name AS name"), dialect)
    output["ambiguous navigation of three"] = read(
        (billed() + buyers() + vendors()).query("@c.name AS name"), dialect
    )
    top = invoices.query("$who AS c", where="$total>:t", t=40, order_by="$total DESC", limit=2)
    heavy = lines.query(
        "@invoice_id.who AS b", where="$qty>:t", t=3, order_by="$qty DESC", limit=1
    )
    output["branches"] = read((top | heavy).query("$c", where="$c IS NOT NULL"), dialect, count=True)
    named = invoices.query("$who AS Contact", where="$id=:i", i=10)
    output["written names"] = read(named, dialect)
    output["written names on a query"] = read(named.query("$Contact"), dialect)
    quoted = invoices.query('$who AS "Contact"', where="$id=10")
    output["quoted names"] = read(quoted.query("$Contact"), dialect)
    shared = customers.query(
        "$id, $n_invoices AS n, $invoiced AS total",
        where="$n_invoices >= :k", k=1, order_by="$invoiced DESC, $id",
    )
    output["shared aggregates"] = read(shared, dialect)
    ordered = invoices.query("$who AS c", order_by="$total DESC")
    top = invoices.query("$who AS c", order_by="$total DESC", limit=2)
    output["ordered part alone"] = read(ordered, dialect)
    output["parts lose their order"] = read((ordered | top).query("$c", order_by="$c"), dialect)
    return output


def compare(dialect, target, schema, rust_args):
    owner = AsqueelDb(model(dialect, target, schema))
    session = owner.open()
    if os.getenv("ASQUEEL_RAW_SQL") == "1":
        from asqueel.compiler import _TreeContext
        session.compiler.context_class = _TreeContext
    try:
        python = python_cases(session, dialect)
    finally:
        session.rollback()
        owner.close()
    command = ["cargo", "run", "--offline", "--quiet", "--example", "composed_reads", "--", *rust_args]
    rust = json.loads(subprocess.check_output(command, cwd=PROJECT, text=True))
    assert list(rust) == list(python), (list(rust), list(python))
    differences = [name for name in python if rust[name] != python[name]]
    for name in differences:
        print(f"{dialect} {name}:\n  python {python[name]}\n  rust   {rust[name]}")
    lateral = "LEFT JOIN LATERAL" in python["shared aggregates"]["sql"]
    assert lateral == (dialect == "postgres" and os.getenv("ASQUEEL_RAW_SQL") != "1"), python["shared aggregates"]["sql"]
    assert python["written names"]["rows"] == [[["Contact", 1]]], python["written names"]
    assert python["parts lose their order"]["sql"].count("ORDER BY") == 2
    assert all("error" in python[name] for name in ("ambiguous navigation", "ambiguous navigation of three"))
    print(f"{dialect}: {len(python) - len(differences)} of {len(python)} cases match")
    return not differences


def dsn():
    if os.environ.get("ASQUEEL_TEST_DSN"):
        return os.environ["ASQUEEL_TEST_DSN"]
    return make_conninfo(host="127.0.0.1", port="5432", user="postgres", dbname="postgres")


def main():
    results = []
    with TemporaryDirectory() as directory:
        database = str(Path(directory, "composed.sqlite"))
        connection = sqlite3.connect(database)
        for name, columns in TABLES.items():
            connection.execute(f"CREATE TABLE {name}({columns})")
            connection.execute(f"INSERT INTO {name} VALUES {ROWS[name]}")
        connection.commit()
        connection.close()
        results.append(compare("sqlite", database, None, ["sqlite", database]))
    target = dsn()
    schema = f"asqueel_composed_{uuid4().hex[:12]}"
    with psycopg.connect(target, autocommit=True) as connection:
        connection.execute(sql.SQL("CREATE SCHEMA {}").format(sql.Identifier(schema)))
        try:
            for name, columns in TABLES.items():
                table = sql.Identifier(schema, name)
                connection.execute(sql.SQL("CREATE TABLE {} ({})").format(table, sql.SQL(columns)))
                connection.execute(sql.SQL("INSERT INTO {} VALUES {}").format(table, sql.SQL(ROWS[name])))
            results.append(compare("postgres", target, schema, ["postgres", target, schema]))
        finally:
            connection.execute(sql.SQL("DROP SCHEMA {} CASCADE").format(sql.Identifier(schema)))
    if not all(results):
        raise SystemExit(1)


if __name__ == "__main__":
    main()
