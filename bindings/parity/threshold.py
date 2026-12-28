"""C11, using the same disposable PostgreSQL service as check.py."""

import json
import os
import subprocess
from pathlib import Path

import psycopg
from asqueel import AsqueelDb, SqlDatabaseConfig
from check import BIN, ROOT, call

HERE = Path(__file__).parent
COND = "$date >= '2025-01-01' AND $date < '2026-01-01'"
REQUEST = dict(
    table="invc.customer",
    columns="$id, @large_invoices.count() AS n_large, @large_invoices.sum($total) AS total_large, "
    "@large_invoices_2025.count() AS n_large_2025, "
    "@large_invoices_2025.sum($total) AS total_large_2025",
    order_by="$id",
)


def recipe():
    cfg = SqlDatabaseConfig()
    db = cfg.source.db(
        "sales", implementation="postgres", conninfo=os.environ["PARITY_DSN"]
    )
    pkg = db.packages().package("invc", sqlschema="invc")
    customer = pkg.table("customer", pkey="id")
    customer.column("id", dtype="I")
    customer.formulaColumn("avg_total", sql_formula="@invoices.avg($total)")
    customer.virtualRelation(
        "large_invoices",
        relation="@invoices",
        condition="$total > :var_limit",
        var_limit="$avg_total",
    )
    customer.virtualRelation(
        "large_invoices_2025", relation="@large_invoices", condition=COND
    )
    invoice = pkg.table("invoice", pkey="id")
    invoice.column("id", dtype="I")
    invoice.column("customer_id", dtype="I").relation(
        "invc.customer.id", relation_name="invoices"
    )
    invoice.column("date", dtype="D")
    invoice.column("total", dtype="I")
    return cfg


def read(engine):
    owner = AsqueelDb(recipe(), read_compiler=engine)
    try:
        with owner.open() as db:
            args = REQUEST.copy()
            q = db.table(args.pop("table")).query(**args)
            rows = q.fetch(row_factory=tuple)
            return q.sqltext, [list(r) for r in rows], [c["name"] for c in q.columns]
    finally:
        owner.close()


def main():
    if not __debug__:
        raise RuntimeError("Enable assertions for the parity checks")
    with psycopg.connect(os.environ["PARITY_DSN"], autocommit=True) as cx:
        assert cx.info.dbname == "compiler_parity" and cx.info.host == "127.0.0.1"
        with cx.transaction():
            cx.execute("""CREATE SCHEMA invc;
              CREATE TABLE invc.invc_customer(id int primary key);
              CREATE TABLE invc.invc_invoice(id int primary key,customer_id int,date date,total int);
              INSERT INTO invc.invc_customer VALUES(1),(2),(3),(4),(5),(6);
              INSERT INTO invc.invc_invoice VALUES
              (1,1,'2024-12-31',0),(2,1,'2025-01-01',90),(3,1,'2026-01-01',120),
              (4,2,'2025-12-31',NULL),(5,4,'2025-01-01',-10),(6,4,'2025-12-31',0),
              (7,5,NULL,100),(8,5,'2025-02-01',10),(9,6,'2025-06-01',40),
              (10,NULL,'2025-06-01',1000)""")
        expected = [
            [1, 2, 210, 1, 90],
            [2, 0, None, 0, None],
            [3, 0, None, 0, None],
            [4, 1, 0, 1, 0],
            [5, 1, 100, 0, None],
            [6, 0, None, 0, None],
        ]
        raw, rows, names = read("rust_raw")
        sql, optimized, labels = read("rust")
        assert rows == optimized == expected and labels == names
        assert raw.count("AVG(") == 4 and sql.count("AVG(") == 1, (raw, sql)
        assert sql.count("FILTER (WHERE") == 2
        print("C11_SQL", json.dumps({"raw": raw, "optimized": sql}), flush=True)
        for optimize in (False, True):
            (result,) = call(
                [BIN / "examples/postgres"],
                {
                    "source": recipe().source.to_tytx(),
                    "cases": [REQUEST],
                    "optimize": optimize,
                },
            )
            assert result["rows"] == expected and result["names"] == names
            if optimize:
                assert result["sql"] == sql, result["sql"]
        output = subprocess.check_output(
            ["node", "--input-type=module"],
            cwd=ROOT / "asqueel-js",
            input=(HERE / "threshold.mjs").read_bytes(),
            env={**os.environ, "THRESHOLD": json.dumps([COND, REQUEST])},
        )
        js = json.loads(output)
        assert js["sql"] == sql, (js["optimization"], js["sql"], sql)
        assert js["names"] == names and js["rows"] == expected, js
        print(
            "C11 PostgreSQL: 6 owners, optimized SQL and results agree in Python, JS and Rust"
        )


if __name__ == "__main__":
    main()
