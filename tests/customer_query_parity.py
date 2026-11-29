"""Compare ordinary fetch() on the same committed SQLite rows in Python and Rust."""
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory

from asqueel import AsqueelDb, SqlDatabaseConfig

PROJECT = Path(__file__).resolve().parents[1]


def check():
    with TemporaryDirectory() as tmp:
        path = Path(tmp) / "customers.sqlite"
        config = SqlDatabaseConfig()
        root = config.source.db("contexts", implementation="sqlite")
        root.connection("main", database=str(path))
        sales = root.packages().package("sales", sqlschema="main", sqlprefix=False)
        customer = sales.table("customer", pkey="id")
        customer.column("id", dtype="I")
        customer.column("name", dtype="T")
        customer.column("created_by", dtype="T", onInserting="setCurrentUser")
        shared = AsqueelDb(config)
        db = shared.session()
        try:
            db.migrate()
            table = db.table("sales.customer")
            for key, name, creator in [(2, "Zoe", "ada"), (3, "Lea", "ada"),
                                       (4, "Bea", "O'Neil"), (7, "Lea", "ada"), (8, None, "bruno")]:
                with db.tempEnv(user=creator):
                    table.insert({"id": key, "name": name})
            db.commit()

            for creator, expected in [
                ("ada", [{"id": 7, "name": "Lea"}, {"id": 3, "name": "Lea"}, {"id": 2, "name": "Zoe"}]),
                ("O'Neil", [{"id": 4, "name": "Bea"}]),
                ("bruno", [{"id": 8, "name": None}]),
                ("missing", []),
            ]:
                query = table.query(columns="$id, $name", where="$created_by = :creator",
                                    sqlparams={"creator": creator}, order_by="$name ASC, $id DESC")
                python = {"sql": query.compiled.sql, "params": dict(query.compiled.params),
                          "rows": [dict(row) for row in query.fetch()]}
                assert python["rows"] == expected
                assert python["params"] == {"creator": creator}
                rust = json.loads(subprocess.check_output(
                    ["cargo", "run", "--quiet", "--example", "customer_query", "--", path, creator],
                    cwd=PROJECT, text=True))
                assert rust == python, (creator, rust, python)
        finally:
            db.close()
            shared.close()
    print("Python and Rust fetch agree on SQL, parameters, ordered rows, NULL and an empty list.")


if __name__ == "__main__":
    check()
