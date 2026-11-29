"""Compare the Rust customer context with Python tempEnv and trigger_setCurrentUser."""
from contextlib import closing
import json
from pathlib import Path
import sqlite3
import subprocess
from tempfile import TemporaryDirectory

from asqueel import AsqueelDb, SqlDatabaseConfig

PROJECT = Path(__file__).resolve().parents[1]


def python_case(path):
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
        db.commit()
        table = db.table("sales.customer")

        def insert(key):
            table.insert({"id": key, "name": f"Customer {key}"})
            db.commit()

        db.currentEnv = {"user": "ada"}
        insert(1)
        try:
            with db.tempEnv(user="bruno"):
                insert(2)
                with db.tempEnv(user="carla"):
                    insert(3)
                insert(4)
                insert(4)
        except sqlite3.IntegrityError as exc:
            assert exc.sqlite_errorcode == sqlite3.SQLITE_CONSTRAINT_PRIMARYKEY, exc
            db.rollback()
        else:
            raise AssertionError("expected duplicate customer key")
        insert(5)
        return db.currentUser
    finally:
        db.close()
        shared.close()


def rows(path):
    with closing(sqlite3.connect(f"{path.as_uri()}?mode=ro", uri=True)) as db:
        return db.execute("SELECT id, name, created_by FROM customer ORDER BY id").fetchall()


def check():
    with TemporaryDirectory() as tmp:
        python_path = Path(tmp).resolve() / "python.sqlite"
        rust_path = python_path.with_name("rust.sqlite")
        python_user = python_case(python_path)
        rust = json.loads(subprocess.check_output(
            ["cargo", "run", "--quiet", "--example", "customer_context", "--", rust_path],
            cwd=PROJECT, text=True))
        expected = ["ada", "bruno", "carla", "bruno", "ada"]
        assert rows(rust_path) == rows(python_path) == [
            (key, f"Customer {key}", user) for key, user in enumerate(expected, 1)]
        assert rust["created_by"] == expected
        assert rust["environment"]["user"] == python_user == "ada"
        print("Python and Rust agree on the five stored users and restore ada after the failed insert.")


if __name__ == "__main__":
    check()
