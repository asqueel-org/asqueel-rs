"""Compare the actual Gramlot Python AsqueelSelect with the Rust selector on PostgreSQL."""
import json
import os
from pathlib import Path
from types import SimpleNamespace
import subprocess
import sys
from tempfile import TemporaryDirectory

import psycopg
from psycopg.conninfo import make_conninfo

PROJECT = Path(__file__).resolve().parents[1]
GRAMLOT = Path(os.environ.get("GRAMLOT_PY_SERVER", PROJECT.parents[1] / "gramlot/gramlot-py-server"))
sys.path[:0] = [str(GRAMLOT / "src"), str(PROJECT.parent / "asqueel")]
from gramlot_py_server.db.asqueel import AsqueelSelect
from tests.option_tables_support import migrated_db


def declare(pkg):
    state = pkg.table("state", sqlname="invc_state", pkey="code")
    state.column("code", dtype="T", sqlname="state_code")
    state.column("name", dtype="T", sqlname="state_label")
    customer = pkg.table("customer", sqlname="invc_customer", pkey="id")
    customer.column("id", dtype="I", sqlname="customer_id")
    customer.column("account_name", dtype="T", sqlname="account_caption")
    customer.column("suburb", dtype="T", sqlname="locality")
    customer.column("state", dtype="T", sqlname="state_ref").relation("app.state.code")


def check(db):
    # Make the expected mixed-case ordering reproducible on different test clusters.
    schema = db.table("app.customer").model.sqlschema
    db.execute(f'ALTER TABLE "{schema}".invc_customer '
               'ALTER COLUMN account_caption TYPE text COLLATE "C"').close()
    db.table("app.state").insert(dict(code="IT", name="Italia"))
    names = [(2, "Alba"), (1, "Alba"), (3, "alBA"), (4, "Zeta Alba"), (0, "00 Sola"),
             (5, "100%_vero"), (6, "100XXvero"), (7, "O'Neil"), (8, "Via\\Nord")]
    table = db.table("app.customer")
    for key, name in names:
        table.insert(dict(id=key, account_name=name, suburb="Roma" if key else None,
                          state="IT" if key % 2 else None))
    db.commit()
    # Gramlot still names its session factory session(). Asqueel exposes open().
    provider = AsqueelSelect(SimpleNamespace(session=db.shared.open))
    provider.register("customers", "app.customer", identifier="id", caption="account_name",
                      columns=("suburb",))
    with psycopg.connect(db.conninfo) as connection:
        info = connection.info
        env = {**os.environ, "ASQUEEL_PG_DSN": make_conninfo(
            db.conninfo, host=info.host, port=info.port, user=info.user)}
    def compare(command, ids, **request):
        expected = provider.select(dbtable="customers", columns="suburb", auxColumns="@state.name", **request)["rows"]
        assert [row["id"] for row in expected] == ids, (request, expected)
        result = subprocess.check_output(["cargo", "run", "--offline", "--quiet", "--example",
            "db_select", "--", schema, *command], cwd=PROJECT, env=env, text=True)
        assert json.loads(result) == expected, (request, result, expected)
        return expected

    for key in (0, 1, 999):
        rows = compare(["lookup", str(key)], [] if key == 999 else [key], _id=key)
        if rows:
            assert rows[0]["_at_state_name"] == ("Italia" if key else None)

    cases = [
        ("", True, 2, [0, 5]), ("Al", True, 2, [1, 2]), ("al", False, 5, [3]),
        ("AL", True, 9, [1, 2, 3]), ("AL", False, 9, []), ("lba", True, 9, [1, 2, 4, 3]),
        ("lba", False, 9, [1, 2, 4]), ("%", True, 2, [5]), ("_", True, 2, [5]),
        ("100%_", True, 2, [5]), ("'Ne", True, 3, [7]), ("\\N", False, 2, [8]),
        ("nessuno", True, 2, []),
    ]
    for text, ignore, limit, ids in cases:
        compare(["search", text, str(ignore).lower(), str(limit)], ids,
                _querystring=text, ignoreCase=ignore, limit=limit)
    print(f"PostgreSQL dbSelect parity: 3 lookups and {len(cases)} searches, complete ordered rows.")


if __name__ == "__main__":
    with TemporaryDirectory() as tmp, migrated_db("postgres", Path(tmp), declare) as db:
        check(db)
