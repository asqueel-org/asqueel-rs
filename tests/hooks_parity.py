"""Compare portable source, write callbacks and persisted SQLite rows in all three runtimes."""
from contextlib import chdir, closing
import json
from pathlib import Path
import sqlite3
import subprocess
from tempfile import TemporaryDirectory

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.configuration import compose_recipe
from declarative_parity import PROJECT, payload


DATABASE = "customers.sqlite"


def persisted_rows(path):
    with closing(sqlite3.connect(f"{path.resolve().as_uri()}?mode=ro", uri=True)) as reader:
        reader.row_factory = sqlite3.Row
        return [dict(row) for row in reader.execute("SELECT id, name FROM customer ORDER BY id")]


def python_case():
    layout = PROJECT / "tests/fixtures/sales"
    model = SqlDatabaseConfig()
    db = model.source.db("hooks", implementation="sqlite")
    db.connection("main", database=DATABASE)
    db.packages().package("sales", path=str(layout), sqlschema="main")

    source = payload(compose_recipe(model).source.to_tytx())
    package = next(row for row in source["rows"] if row[2] == "package")
    # Only the Python loader needs a filesystem path to the executable classes.
    assert package[4].pop("path") == str(layout)
    assert package[4]["sqlschema"] == "main" and package[4]["sqlprefix"] is False
    shared = AsqueelDb(model)
    session = shared.session()
    try:
        session.migrate()
        session.commit()
        customer = session.table("sales.customer")
        cases = []
        last_saved = None
        for op, key, name, with_old in [
            ("insert", 2, "   ", False), ("insert", 1, "  Ada  ", False), ("insert", 2, "   ", False),
            ("update", 1, "  Grace  ", True), ("update", 1, "  Eve  ", False), ("update", 1, "   ", True),
            ("insert", 2, "fail_delete", False), ("delete", 1, "EVE", False), ("delete", 2, "FAIL_DELETE", False),
        ]:
            customer.events = []
            try:
                args = {"old_record": last_saved.copy()} if with_old else {}
                record = getattr(customer, op)(dict(id=key, name=name), **args)
                session.commit()
                last_saved = record
                error = None
            except ValueError as exc:
                session.rollback()
                record, error = None, str(exc)
            cases.append(dict(record=record, error=error, events=customer.events, rows=persisted_rows(Path(DATABASE))))
        return source, cases
    finally:
        session.close()
        shared.close()


def check():
    ada = {"id": 1, "name": "ADA"}
    grace = {"id": 1, "name": "GRACE"}
    eve = {"id": 1, "name": "EVE"}
    retained = {"id": 2, "name": "FAIL_DELETE"}
    with TemporaryDirectory() as tmp:
        work = {lang: Path(tmp) / lang for lang in ("python", "rust", "js")}
        for folder in work.values():
            folder.mkdir()
        with chdir(work["python"]):
            source, cases = python_case()
        rust = json.loads(subprocess.check_output(
            ["cargo", "run", "--quiet", "--manifest-path", PROJECT / "Cargo.toml",
             "--example", "customer_hooks", "--", DATABASE], cwd=work["rust"], text=True))
        js = json.loads(subprocess.check_output(
            ["node", PROJECT / "tests/hooks_parity.mjs", rust["source"], DATABASE],
            cwd=work["js"], text=True))
        for lang, folder in work.items():
            assert persisted_rows(folder / DATABASE) == [retained], lang

    for wire in (rust["source"], js["source"], js["reopened"]):
        assert payload(wire) == source
    assert cases == rust["cases"] == js["cases"], (cases, rust["cases"], js["cases"])
    table = "sales.customer"
    for case, raw in zip(cases[:3], ("   ", "  Ada  ", "   "), strict=True):
        assert case["events"] == [["trimName", table, "name", raw, None],
                                  ["onInserting", table, None, raw.strip(), None]]
    for case, raw, old in zip(cases[3:6], ("  Grace  ", "  Eve  ", "   "), (ada, None, eve), strict=True):
        trimmed = raw.strip()
        expected = [["trimName", table, "name", raw, old], ["onUpdating", table, None, trimmed, old]]
        if trimmed:
            expected += [["nameUpdated", table, "name", trimmed.upper(), old],
                         ["onUpdated", table, None, trimmed.upper(), old]]
        assert case["events"] == expected, case
    for case, name, fail in zip(cases[7:], ("EVE", "FAIL_DELETE"), (False, True), strict=True):
        methods = [("protect_delete", None), ("nameDeleting", "name"), ("onDeleting", None),
                   ("nameDeleted", "name"), ("onDeleted", None)]
        if not fail:
            methods.append(("releaseCounters", None))
        assert case["events"] == [[method, table, field, name, None] for method, field in methods], case
    blank = "customer name is empty"
    assert [case["record"] for case in cases] == [None, ada, None, grace, eve, None, retained, None, None]
    assert [case["error"] for case in cases] == [blank, None, blank, None, None, blank, None, None, "post-delete hook failure"]
    assert [case["rows"] for case in cases] == [[], [ada], [ada], [grace], [eve], [eve], [eve, retained], [retained], [retained]]
    print("SQLite parity: insert, update and delete traces, committed rows and post-delete rollback.")


if __name__ == "__main__":
    check()
