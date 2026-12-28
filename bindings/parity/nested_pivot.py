"""C08 composed reads on the disposable parity database."""

import json
import os
import subprocess
from pathlib import Path

import psycopg
from asqueel import AsqueelDb, SqlDatabaseConfig
from check import BIN, ROOT, call

LAYERS = [
    dict(
        columns="$state, $kind, @invoices.min($issued) AS first_date, "
        "@invoices.aggregate(count() AS n, sum($total) AS sales, pivot=($year, [2024,2025]))"
    ),
    dict(
        columns="$state, $kind, COALESCE($sales_2025,0) AS sales, "
        "CASE WHEN $n_2024 > 0 THEN 'returning' "
        "WHEN $first_date < DATE '2025-01-01' THEN 'reactivated' ELSE 'new' END AS segment",
        where="$n_2025 > 0",
    ),
    dict(
        columns="$state, $kind, $segment, COUNT(*) AS customers, "
        "CAST(SUM($sales) AS BIGINT) AS revenue",
        group_by="$state, $kind, $segment",
        order_by="$state, $kind, $segment",
    ),
]


def recipe():
    cfg = SqlDatabaseConfig()
    db = cfg.source.db(
        "sales", implementation="postgres", conninfo=os.environ["PARITY_DSN"]
    )
    pkg = db.packages().package("mix", sqlschema="mix", sqlprefix=False)
    customer = pkg.table("customer", pkey="id")
    customer.column("id", dtype="I")
    customer.column("state", dtype="T")
    customer.column("kind", dtype="T")
    invoice = pkg.table("invoice", pkey="id")
    invoice.column("id", dtype="I")
    invoice.column("customer_id", dtype="I").relation(
        "mix.customer.id", relation_name="invoices"
    )
    invoice.column("issued", dtype="D")
    invoice.column("total", dtype="I")
    invoice.formulaColumn("year", sql_formula="EXTRACT(YEAR FROM $issued)", dtype="I")
    return cfg


def read(engine):
    owner = AsqueelDb(recipe(), read_compiler=engine)
    try:
        with owner.open() as db:
            q = db.table("mix.customer")
            for opts in LAYERS:
                q = q.query(**opts)
            rows = q.fetch(row_factory=tuple)
            return q.sqltext, [list(r) for r in rows], [c["name"] for c in q.columns]
    finally:
        owner.close()


def main():
    if not __debug__:
        raise RuntimeError("Enable assertions for the parity checks")
    with psycopg.connect(os.environ["PARITY_DSN"]) as cx:
        assert cx.info.dbname == "compiler_parity" and cx.info.host == "127.0.0.1"
        cx.execute("""CREATE SCHEMA mix;
          CREATE TABLE mix.customer(id int primary key,state text,kind text);
          CREATE TABLE mix.invoice(id int primary key,customer_id int,issued date,total int);
          INSERT INTO mix.customer SELECT id, 'VIC', 'A' FROM generate_series(1,7) AS id;
          INSERT INTO mix.customer VALUES (8,NULL,NULL);
          INSERT INTO mix.invoice VALUES
          (1,1,'2024-12-31',90),(2,1,'2025-01-01',10),(3,1,'2025-12-31',20),
          (4,1,'2026-01-01',999),(5,2,'2023-12-31',100),(6,2,'2025-01-02',0),
          (7,3,'2025-04-04',NULL),(8,4,'2024-02-29',10),(9,5,'2026-01-01',30),
          (10,6,'2025-02-01',45),(11,8,'2025-03-01',NULL),(12,NULL,'2025-01-01',900),
          (13,3,NULL,88)""")
    expected = [
        ["VIC", "A", "new", 2, 45],
        ["VIC", "A", "reactivated", 1, 0],
        ["VIC", "A", "returning", 1, 30],
        [None, None, "new", 1, 0],
    ]
    raw, rows, names = read("rust_raw")
    sql, optimized, labels = read("rust")
    assert rows == optimized == expected and names == labels, (rows, optimized)
    assert (
        raw.count('FROM "mix"."invoice"') == 5
        and sql.count('FROM "mix"."invoice"') == 1
    ), sql
    assert "EXTRACT(" not in sql and sql.count("FILTER (WHERE") == 4
    steps = [dict(kind="table", table="mix.customer", options=LAYERS[0])]
    steps.extend(
        dict(kind="derived", parent=i, options=x) for i, x in enumerate(LAYERS[1:])
    )
    for optimize in (False, True):
        (result,) = call(
            [BIN / "examples/postgres"],
            dict(
                source=recipe().source.to_tytx(),
                cases=[dict(steps=steps)],
                optimize=optimize,
            ),
        )
        assert result["rows"] == expected and result["names"] == names
        if optimize:
            assert result["sql"] == sql, result["sql"]
    output = subprocess.check_output(
        ["node", "--input-type=module"],
        cwd=ROOT / "asqueel-js",
        input=Path(__file__).with_suffix(".mjs").read_bytes(),
        env={**os.environ, "NESTED_PIVOT": json.dumps([LAYERS])},
    )
    js = json.loads(output)
    assert js["sql"] == sql, (js["optimization"], js["sql"], sql)
    assert js["names"] == names and js["rows"] == expected, js
    print(
        "C08 PostgreSQL: 8 customers, optimized SQL and results agree in Python, JS and Rust"
    )


if __name__ == "__main__":
    main()
