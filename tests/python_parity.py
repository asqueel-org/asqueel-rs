"""Compare the products example with the sibling Python implementation and execute both plans."""
import json
from pathlib import Path
import sqlite3
import subprocess

from asqueel import AsqueelDb, SqlDatabaseConfig

PROJECT = Path(__file__).resolve().parents[1]


def check():
    recipe = SqlDatabaseConfig()
    root = recipe.source.db(implementation="sqlite")
    root.connection(name=":memory:", implementation="sqlite")
    product = root.packages().package("shop", sqlschema="main", sqlprefix=True).table("product", pkey="code")
    product.column("code")
    product.column("name", sqlname="display name")
    product.column("category")
    product.column("stock", dtype="I")
    db = AsqueelDb(recipe)
    connection = sqlite3.connect(":memory:")
    try:
        connection.execute('CREATE TABLE shop_product(code TEXT, "display name" TEXT, category TEXT, stock INTEGER)')
        connection.executemany("INSERT INTO shop_product VALUES(?,?,?,?)", [
            ("TEA", "Green tea", "Drinks", 8),
            ("COF", "Coffee", "Drinks", 24),
            ("BOK", "A book", "Reader's choice", 3),
        ])
        for category, expected in [
            ("Drinks", [("Coffee", 24), ("Green tea", 8)]),
            ("Reader's choice", [("A book", 3)]),
            ("Missing", []),
        ]:
            py = db.table("shop.product").query(columns="$name, $stock", where="$category = :category",
                                                category=category, order_by="$stock DESC").compiled
            raw = subprocess.check_output(["cargo", "run", "--quiet", "--offline", "--example", "products", "--", category],
                                          text=True, cwd=PROJECT)
            rs = json.loads(raw)
            assert rs == {"sql": py.sql, "params": dict(py.params)}
            assert connection.execute(py.sql, dict(py.params)).fetchall() == expected
            assert connection.execute(rs["sql"], rs["params"]).fetchall() == expected
    finally:
        connection.close()
        db.closeConnection()
    print("PASS: Python and Rust compiled identical SQL and parameters; SQLite returned the expected rows in all three cases.")


if __name__ == "__main__":
    check()
