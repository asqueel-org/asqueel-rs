"""Compare native sales.customer transactions using an independent PostgreSQL observer."""

import json
import os
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory
from types import MethodType
from uuid import uuid4

import psycopg
from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.application_table import RecordNotFoundError
from asqueel.configuration import compose_recipe
from asqueel.errors import TransactionStateError
from psycopg import sql

PROJECT = Path(__file__).resolve().parents[1]


def scenarios():
    commit, rollback, read = ["commit"], ["rollback"], ["read"]
    return {
        "crud and visibility": [
            ["insert", 1, "  Ada "],
            read,
            commit,
            ["update", 1, "  Grace ", "ADA"],
            ["insert", 2, " Bob "],
            read,
            rollback,
            read,
            ["update", 1, " Grace ", "ADA"],
            ["insert", 2, " Bob "],
            commit,
            ["delete", 1, "GRACE"],
            read,
            rollback,
            ["delete", 1, "GRACE"],
            commit,
            read,
        ],
        "callback order and second transaction": [
            ["insert", 1, " from trigger "],
            ["before", "first", [["insert", 2, "  Eve "]]],
            ["before", "second", []],
            [
                "after",
                "published",
                [
                    ["update", 2, " after ", "EVE"],
                    ["before", "second transaction", []],
                    ["after", "same queue", []],
                ],
            ],
            commit,
            commit,
            read,
        ],
        "rollback clears callbacks": [
            ["insert", 1, "discard"],
            ["before", "discard before", []],
            ["after", "discard after", []],
            rollback,
            ["insert", 2, "keep"],
            commit,
        ],
        "validation and delete hook": [
            ["insert", 1, "fail_delete"],
            commit,
            ["insert", 2, "discard"],
            ["delete", 1, "FAIL_DELETE"],
            commit,
            rollback,
            read,
            ["update", 1, "   ", "FAIL_DELETE"],
            commit,
            rollback,
            read,
        ],
        "statement error rolls back whole transaction": [
            ["insert", 1, "first"],
            ["after", "discard", []],
            ["insert", 1, "duplicate key"],
            ["insert", 2, "fresh"],
            commit,
            read,
        ],
        "constraint checked at commit": [
            ["insert", 1, "same"],
            ["insert", 2, "same"],
            ["before", "before constraint", []],
            ["after", "must skip", []],
            commit,
            commit,
            rollback,
            ["insert", 3, "reuse"],
            commit,
            read,
        ],
        "domain error before commit": [
            ["insert", 1, "first"],
            ["before", "fail", [["insert", 2, "pending"], ["fail"]]],
            ["after", "must skip", []],
            commit,
            commit,
            rollback,
            read,
        ],
        "domain error after commit with work": [
            ["insert", 1, "kept"],
            ["after", "fail", [["insert", 2, "pending"], ["fail"]]],
            ["after", "discard", []],
            commit,
            commit,
            rollback,
            read,
        ],
        "domain error after commit without work": [
            ["insert", 1, "kept"],
            ["after", "fail", [["fail"]]],
            ["after", "retained", []],
            commit,
            commit,
            ["insert", 2, "fresh"],
            commit,
        ],
        "read-only work opened after commit": [
            ["insert", 1, "kept"],
            ["after", "fail", [["read"], ["fail"]]],
            commit,
            commit,
            rollback,
            read,
        ],
        "locked snapshot": [
            ["insert", 1, "first"],
            commit,
            ["update", 1, "other", "other"],
            ["probe lock"],
            commit,
            rollback,
            ["probe lock"],
            read,
        ],
        "missing update and delete": [
            ["update", 73, "absent"],
            commit,
            ["insert", 1, "pending"],
            ["delete", 73, "ABSENT"],
            commit,
            rollback,
            read,
        ],
        "caught driver error in callback": [
            ["insert", 1, "first"],
            ["before", "driver", [["caught duplicate"]]],
            ["before", "skip", []],
            commit,
            rollback,
            ["insert", 3, "fresh"],
            commit,
        ],
    }


def config(schema, dsn=None, protected=False):
    model = SqlDatabaseConfig()
    root = model.source.db(
        "writes", implementation="postgres", **({"conninfo": dsn} if dsn else {})
    )
    pkg = root.packages().package(
        "sales", path=str(PROJECT / "tests/fixtures/sales"), sqlschema=schema
    )
    if protected:
        pkg.table("customer", pkey="id").column("name", dtype="T", unmodifiable=True)
    return model


def python_case(schema, dsn, observer, target, steps, protected):
    shared = AsqueelDb(config(schema, dsn, protected))
    db = shared.session()
    customer = db.table("sales.customer")
    assert customer.model.sqlschema == schema
    customer.events = []
    trace = []

    def log(label, result=None):
        rows = observer.execute(
            sql.SQL("SELECT id,name FROM {} ORDER BY id").format(target)
        ).fetchall()
        trace.append(
            [
                label,
                result,
                customer.events,
                db.currentEnv.get("onCommittingStep"),
                rows,
            ]
        )
        customer.events = []

    def callback(label, actions):
        log("callback " + label)
        for action in actions:
            run(action)

    def inserted(self, record):
        if record["name"] == "FROM TRIGGER":
            db.deferToCommit(callback, "trigger before", [])
            db.deferAfterCommit(callback, "trigger after", [])

    customer.trigger_onInserted = MethodType(inserted, customer)

    def run(step):
        op, *args = step
        if op in ("commit", "rollback"):
            getattr(db, op)()
        elif op in ("before", "after"):
            register = db.deferToCommit if op == "before" else db.deferAfterCommit
            register(callback, *args)
        elif op in ("insert", "update", "delete"):
            record = {"id": args[0], "name": args[1]}
            params = (
                {"old_record": {"id": args[0], "name": args[2]}}
                if len(args) == 3
                else {}
            )
            result = getattr(customer, op)(record, **params)
            log(op, result)
        elif op == "probe lock":
            observer.execute(
                sql.SQL("SELECT id FROM {} WHERE id=1 FOR UPDATE NOWAIT").format(target)
            ).fetchall()
        elif op == "read":
            rows = customer.query(columns="$id,$name", order_by="$id").fetch()
            log("writer", [[r["id"], r["name"]] for r in rows])
        elif op == "fail":
            raise ValueError("callback failed")
        elif op == "caught duplicate":
            try:
                customer.insert({"id": 1, "name": "duplicate"})
            except psycopg.errors.UniqueViolation:
                pass
            else:
                raise AssertionError("expected unique violation")
        else:
            raise AssertionError(op)

    try:
        for step in steps:
            error = None
            try:
                run(step)
            except psycopg.Error as exc:
                error = exc.sqlstate
            except (ValueError, TransactionStateError, RecordNotFoundError) as exc:
                error = str(exc)
            log("step " + step[0], error)
    finally:
        db.rollback()
        db.close()
        shared.close()
    return trace


def check():
    dsn = os.environ["ASQUEEL_TEST_DSN"]
    schema = "write_" + uuid4().hex
    target = sql.Identifier(schema, "customer")
    cases = scenarios()
    with TemporaryDirectory() as tmp, psycopg.connect(dsn, autocommit=True) as observer:
        folder = Path(tmp)
        observer.execute(sql.SQL("CREATE SCHEMA {}").format(sql.Identifier(schema)))
        try:
            observer.execute(
                sql.SQL(
                    "CREATE TABLE {} (id INTEGER PRIMARY KEY,name TEXT UNIQUE DEFERRABLE INITIALLY DEFERRED)"
                ).format(target)
            )
            # current_query() records exactly the parameterized DML the server ran.
            # This audit table participates in the same transaction as customer.
            observer.execute(
                sql.SQL(
                    "CREATE TABLE {}.statements(n bigint GENERATED ALWAYS AS IDENTITY, stmt text, row_data jsonb)"
                ).format(sql.Identifier(schema))
            )
            observer.execute(
                sql.SQL("""CREATE FUNCTION {}.capture() RETURNS trigger LANGUAGE plpgsql AS $body$
                BEGIN
                    INSERT INTO {}.statements(stmt,row_data)
                    VALUES (current_query(), CASE WHEN TG_OP='DELETE' THEN to_jsonb(OLD) ELSE to_jsonb(NEW) END);
                    RETURN NULL;
                END $body$""").format(sql.Identifier(schema), sql.Identifier(schema))
            )
            observer.execute(
                sql.SQL(
                    "CREATE TRIGGER capture AFTER INSERT OR UPDATE OR DELETE ON {} FOR EACH ROW EXECUTE FUNCTION {}.capture()"
                ).format(target, sql.Identifier(schema))
            )
            expected = {}
            for label, steps in cases.items():
                observer.execute(
                    sql.SQL("TRUNCATE {}, {}.statements").format(
                        target, sql.Identifier(schema)
                    )
                )
                expected[label] = python_case(
                    schema, dsn, observer, target, steps, label == "locked snapshot"
                )
                expected[label].append(
                    [
                        "committed DML",
                        observer.execute(
                            sql.SQL(
                                "SELECT stmt,row_data FROM {}.statements ORDER BY n"
                            ).format(sql.Identifier(schema))
                        ).fetchall(),
                    ]
                )
            fixture = {
                "source": compose_recipe(config(schema)).source.to_tytx(),
                "guarded_source": compose_recipe(
                    config(schema, protected=True)
                ).source.to_tytx(),
                "schema": schema,
                "cases": cases,
            }
            (folder / "input.json").write_text(json.dumps(fixture))
            subprocess.run(
                [
                    "cargo",
                    "test",
                    "--offline",
                    "--quiet",
                    "--test",
                    "postgres_writes",
                    "--",
                    "--ignored",
                ],
                env={**os.environ, "ASQUEEL_WRITE_CASES": tmp},
                cwd=PROJECT,
                check=True,
            )
            actual = json.loads((folder / "rust.json").read_text())
            for label, trace in expected.items():
                assert len(trace) == len(actual[label]), (
                    label,
                    [x[0] for x in trace],
                    [x[0] for x in actual[label]],
                )
                for py, rs in zip(trace, actual[label]):
                    assert json.loads(json.dumps(py)) == rs, (label, py, rs)
            print(
                f"{len(cases)} PostgreSQL scenarios and {sum(map(len, expected.values()))} observations match Python (hooks, errors, session reads and independent observer)."
            )
        finally:
            observer.execute(
                sql.SQL("DROP SCHEMA {} CASCADE").format(sql.Identifier(schema))
            )


if __name__ == "__main__":
    check()
