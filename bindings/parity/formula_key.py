"""C04 on the isolated three-language PostgreSQL fixture."""

import json
import os
import subprocess
from pathlib import Path

import psycopg
from asqueel import AsqueelDb, SqlDatabaseConfig
from check import BIN, ROOT, call

PICK = dict(
    table="shop.line",
    columns="$product_id",
    where="@invoice_id.customer_id=#THIS.id",
    group_by="$product_id",
    order_by="SUM($amount) DESC, $product_id",
    limit=1,
)
REQUEST = dict(
    table="shop.customer",
    columns="$id, $best_product_id, @best_product_id.description",
    order_by="$id",
)


def recipe():
    cfg = SqlDatabaseConfig()
    db = cfg.source.db(
        "sales", implementation="postgres", conninfo=os.environ["PARITY_DSN"]
    )
    pkg = db.packages().package("shop", sqlschema="shop", sqlprefix=False)
    customer = pkg.table("customer", pkey="id")
    customer.column("id", dtype="I")
    customer.formulaColumn("best_product_id", select=PICK.copy()).relation(
        "shop.product.id", relation_name="best_for"
    )
    invoice = pkg.table("invoice", pkey="id")
    invoice.column("id", dtype="I")
    invoice.column("customer_id", dtype="I").relation(
        "shop.customer.id", relation_name="invoices"
    )
    product = pkg.table("product", pkey="id")
    product.column("id", dtype="I")
    product.column("description", dtype="T")
    line = pkg.table("line", pkey="id")
    line.column("id", dtype="I")
    line.column("invoice_id", dtype="I").relation(
        "shop.invoice.id", relation_name="lines"
    )
    line.column("product_id", dtype="I").relation(
        "shop.product.id", relation_name="lines"
    )
    line.column("amount", dtype="I")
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
    with psycopg.connect(os.environ["PARITY_DSN"]) as cx:
        assert cx.info.dbname == "compiler_parity" and cx.info.host == "127.0.0.1"
        cx.execute("""CREATE SCHEMA shop;
          CREATE TABLE shop.customer(id int primary key);
          CREATE TABLE shop.invoice(id int primary key, customer_id int);
          CREATE TABLE shop.product(id int primary key, description text);
          CREATE TABLE shop.line(id int primary key, invoice_id int, product_id int, amount int);
          INSERT INTO shop.customer SELECT generate_series(1,6);
          INSERT INTO shop.invoice VALUES (1,1),(2,1),(3,2),(4,4),(5,5),(6,6);
          INSERT INTO shop.product VALUES (1,'Caffè'),(2,'Tè');
          INSERT INTO shop.line VALUES (1,1,1,50),(2,2,1,40),(3,1,2,90),
          (4,3,2,1),(5,4,99,10),(6,5,NULL,12),(7,6,2,NULL),(8,6,1,8)""")
    # PostgreSQL DESC places NULL first unless explicitly overridden.
    expected = [
        [1, 1, "Caffè"],
        [2, 2, "Tè"],
        [3, None, None],
        [4, 99, None],
        [5, None, None],
        [6, 2, "Tè"],
    ]
    raw, rows, names = read("rust_raw")
    sql, optimized, labels = read("rust")
    assert rows == optimized == expected and names == labels, (rows, optimized)
    assert (
        raw.count("LIMIT 1") == 2 and sql.count("LIMIT 1") == 1 and "LATERAL" in sql
    ), sql
    for optimize in (False, True):
        (result,) = call(
            [BIN / "examples/postgres"],
            dict(source=recipe().source.to_tytx(), cases=[REQUEST], optimize=optimize),
        )
        assert result["rows"] == expected and result["names"] == names
        if optimize:
            assert result["sql"] == sql, result["sql"]
    output = subprocess.check_output(
        ["node", "--input-type=module"],
        cwd=ROOT / "asqueel-js",
        input=Path(__file__).with_suffix(".mjs").read_bytes(),
        env={**os.environ, "FORMULA_KEY": json.dumps([PICK, REQUEST])},
    )
    js = json.loads(output)
    assert js["sql"] == sql, (js["optimization"], js["sql"], sql)
    assert js["names"] == names and js["rows"] == expected, js
    print(
        "C04 PostgreSQL: 6 owners, optimized SQL and results agree in Python, JS and Rust"
    )


if __name__ == "__main__":
    main()
