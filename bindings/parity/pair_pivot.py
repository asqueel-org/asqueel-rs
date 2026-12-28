"""C14 composed reads on the disposable parity database."""

import json
import os
import subprocess
from pathlib import Path

import psycopg
from asqueel import AsqueelDb, SqlDatabaseConfig
from check import BIN, ROOT, call

LAYERS = [
    dict(
        columns="$product_id, $buyer, @purchases.aggregate(sum($amount) AS sales, pivot=($year,[2024,2025]))",
        where="$product_id IS NOT NULL AND $buyer IS NOT NULL AND $year IN (2024,2025)",
        distinct=True,
    ),
    dict(
        columns="$product_id, $buyer, $sales_2024, $sales_2025",
        order_by="$product_id, $buyer",
    ),
]


def recipe():
    cfg = SqlDatabaseConfig()
    db = cfg.source.db(
        "sales", implementation="postgres", conninfo=os.environ["PARITY_DSN"]
    )
    pkg = db.packages().package("pairs", sqlschema="pairs", sqlprefix=False)
    invoice = pkg.table("invoice", pkey="id")
    invoice.column("id", dtype="I")
    invoice.column("customer_id", dtype="I")
    invoice.column("date", dtype="D")
    invoice.formulaColumn("year", sql_formula="EXTRACT(YEAR FROM $date)", dtype="I")
    row = pkg.table("line", pkey="id")
    for field in ("id", "product_id", "tot_price"):
        row.column(field, dtype="I")
    row.column("invoice_id", dtype="I").relation(
        "pairs.invoice.id", relation_name="lines"
    )
    row.aliasColumn("buyer", "@invoice_id.customer_id")
    row.aliasColumn("year", "@invoice_id.year")
    row.formulaColumn("amount", sql_formula="COALESCE($tot_price,0)", dtype="N")
    row.virtualRelation(
        "purchases",
        table="pairs.line",
        condition="$product_id=:var_product AND $buyer=:var_buyer",
        var_product="$product_id",
        var_buyer="$buyer",
    )
    return cfg


def read(engine):
    owner = AsqueelDb(recipe(), read_compiler=engine)
    try:
        with owner.open() as db:
            q = db.table("pairs.line")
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
        cx.execute("""CREATE SCHEMA pairs;
          CREATE TABLE pairs.invoice(id int primary key,customer_id int,date date);
          CREATE TABLE pairs.line(id int primary key,product_id int,invoice_id int,tot_price int);
          INSERT INTO pairs.invoice VALUES
          (1,1,'2024-12-31'),(2,1,'2025-01-01'),(3,2,'2024-02-29'),
          (4,1,'2026-01-01'),(5,1,'2023-12-31'),(6,NULL,'2025-06-01'),(7,1,NULL);
          INSERT INTO pairs.line VALUES
          (1,1,1,4),(2,1,1,6),(3,1,2,7),(4,1,3,NULL),(5,2,2,0),
          (6,NULL,1,100),(7,1,4,100),(8,1,5,100),(9,1,6,100),(10,1,7,100),(11,3,NULL,100)""")
    expected = [[1, 1, 10, 7], [1, 2, 0, None], [2, 1, None, 0]]
    raw, rows, names = read("rust_raw")
    sql, optimized, labels = read("rust")
    assert rows == optimized == expected and names == labels, (rows, optimized)
    assert (
        raw.count('FROM "pairs"."line"') == 3 and sql.count('FROM "pairs"."line"') == 1
    ), sql
    assert "EXTRACT(" not in sql and sql.count("FILTER (WHERE") == 2
    steps = [dict(kind="table", table="pairs.line", options=LAYERS[0])]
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
        env={**os.environ, "PAIR_PIVOT": json.dumps([LAYERS])},
    )
    js = json.loads(output)
    assert js["sql"] == sql, (js["optimization"], js["sql"], sql)
    assert js["names"] == names and js["rows"] == expected, js
    print(
        "C14 PostgreSQL: 3 product/customer pairs, optimized SQL and results agree in Python, JS and Rust"
    )


if __name__ == "__main__":
    main()
