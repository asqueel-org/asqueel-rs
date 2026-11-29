"""Python oracle for deferred commit queues, with a persistent independent SQLite reader."""

import json
import os
import sqlite3
import subprocess
from contextlib import closing
from pathlib import Path
from tempfile import TemporaryDirectory
from types import MethodType

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.errors import DeferredCommitError, TransactionStateError

PROJECT = Path(__file__).resolve().parents[1]
SCHEMA = "CREATE TABLE customer(id INTEGER PRIMARY KEY, parent INTEGER REFERENCES customer(id) DEFERRABLE INITIALLY DEFERRED)"
INSERT = "INSERT INTO customer(id) VALUES (:id)"
ROWS = "SELECT id FROM customer ORDER BY id"


def cb(stage, name, *actions, **kwargs):
    return ["defer", stage, {"name": name, "actions": list(actions), **kwargs}]


def cases():
    write = lambda n: ["write", n]
    commit, rollback = ["commit"], ["rollback"]
    before, after = "before", "after"
    cases = {
        "live queues and two transactions": [
            cb(before, "z", _deferredBlock="Z"),
            cb(
                before,
                "first",
                write(2),
                cb(before, "appended", _deferredBlock="a"),
                cb(before, "new earlier block", _deferredBlock="0"),
                _deferredBlock="a",
            ),
            cb(before, "second", _deferredBlock="a"),
            cb(before, "stable tie", _deferredBlock="A"),
            cb(
                after,
                "after publish",
                write(3),
                cb(before, "next transaction"),
                cb(after, "same after queue"),
            ),
            commit,
            write(1),
            commit,
            commit,
        ],
        "shared keyword arguments": [
            cb(before, "first", _deferredId=1),
            cb(before, "ignored", _deferredId="1"),
            ["rename", "merged"],
            cb("other before", "other callable", _deferredId="1"),
            *[
                cb(before, str(i), _deferredId=v)
                for i, v in enumerate([None, "", False, 0])
            ],
            write(1),
            commit,
        ],
        "compound identifier": [
            cb(before, "first", _deferredId=["x", True, None, {"y": 2}]),
            cb(before, "ignored", _deferredId="['x', True, None, {'y': 2}]"),
            ["rename", "shared"],
            write(1),
            commit,
        ],
        "recursion default": [
            cb(before, "repeat", ["repeat"], _deferredId="same"),
            write(1),
            commit,
        ],
        "recursion allowed": [
            cb("recursive", "repeat", ["repeat"], _deferredId="same"),
            write(1),
            commit,
        ],
        "clear while idle": [
            cb(before, "discard"),
            cb(after, "discard"),
            ["raise", "discard"],
            rollback,
            write(1),
            commit,
        ],
        "replace environment during drain": [
            cb(
                before,
                "clear",
                ["clear"],
                cb(before, "next commit"),
                cb(after, "new after"),
            ),
            cb(before, "old block tail"),
            cb(after, "discarded after"),
            write(1),
            commit,
            write(2),
            commit,
        ],
        "register from a deferred ORM write": [
            cb(after, "first", ["hook insert"]),
            write(2),
            commit,
        ],
        "clear environment": [cb(after, "discard"), write(1), ["clear"], commit],
        "deferred exceptions": [
            write(1),
            cb(before, "ran"),
            ["raise", "first"],
            ["raise", "second"],
            cb(after, "discard"),
            commit,
            commit,
            rollback,
            write(2),
            commit,
        ],
        "driver commit fails": [
            ["bad parent"],
            cb(before, "before"),
            cb(after, "discard"),
            commit,
            rollback,
            write(2),
            commit,
        ],
        "Bag path in block": [
            cb(before, "nested", _deferredBlock="a.b"),
            write(1),
            commit,
            rollback,
        ],
        "Bag path in deferred ID": [
            cb(before, "nested", _deferredId="one.two"),
            write(1),
            commit,
            rollback,
        ],
        "trigger registration": [["hook insert"], commit],
    }
    for stage in (before, after):
        for writes in (False, True):
            actions = ([write(2)] if writes else []) + [["fail"]]
            cases[f"{stage} failure, writes={writes}"] = [
                write(1),
                cb(stage, "failing", *actions),
                cb(stage, "remaining"),
                commit,
                commit,
                write(4),
                commit,
                rollback,
                write(3),
                cb(after, "fresh"),
                commit,
            ]
        for action in ("commit", "rollback", "caught SQL error"):
            cases[f"{stage} {action}"] = [
                write(1),
                cb(stage, "inside", [action]),
                cb(stage, "remaining"),
                commit,
                rollback,
                write(3),
                commit,
            ]
    return cases


def oracle(path, steps):
    config = SqlDatabaseConfig()
    root = config.source.db("callbacks", implementation="sqlite")
    root.connection("main", database=str(path))
    model = (
        root.packages()
        .package("sales", sqlschema="main", sqlprefix=False)
        .table("customer", pkey="id")
    )
    model.column("id", dtype="I")
    shared = AsqueelDb(config)
    db = shared.session()
    db.currentEnv["onCommittingStep"] = False
    customer = db.table("sales.customer")
    trace = []
    last = None

    with closing(sqlite3.connect(path)) as reader:

        def event(point, error=None):
            trace.append(
                [
                    point,
                    error,
                    db.currentEnv.get("onCommittingStep"),
                    db.currentEnv.get("connectionName"),
                    [r[0] for r in reader.execute(ROWS)],
                ]
            )

        def callback(name, actions):
            event(name)
            for action in actions:
                run(action)

        def recursive(**kwargs):
            callback(**kwargs)

        def other(**kwargs):
            callback(**kwargs)

        recursive.deferredCommitRecursion = True

        def trigger(self, record):
            event("onInserted")
            db.deferToCommit(callback, name="from trigger before", actions=[])
            db.deferAfterCommit(callback, name="from trigger after", actions=[])

        customer.trigger_onInserted = MethodType(trigger, customer)

        def run(step):
            nonlocal last
            op, *args = step
            if op == "defer":
                stage, kwargs = args
                register = db.deferAfterCommit if stage == "after" else db.deferToCommit
                target = {"recursive": recursive, "other before": other}.get(
                    stage, callback
                )
                last = register(target, **kwargs)
            elif op == "repeat":
                if sum(e[0] == "repeat" for e in trace) < 3:
                    stage = steps[0][1]
                    run(cb(stage, "repeat", ["repeat"], _deferredId="same"))
            elif op == "rename":
                last["name"] = args[0]
            elif op == "write":
                db.execute(INSERT, {"id": args[0]}).close()
            elif op == "hook insert":
                customer.insert({"id": 1})
            elif op == "bad parent":
                db.execute("INSERT INTO customer VALUES (1,99)").close()
            elif op in ("commit", "rollback"):
                getattr(db, op)()
            elif op == "clear":
                db.clearCurrentEnv()
            elif op == "raise":
                db.deferredRaise(ValueError(args[0]))
            elif op == "fail":
                raise ValueError("callback failed")
            elif op == "caught SQL error":
                try:
                    db.execute("SELECT * FROM missing_table").close()
                except sqlite3.Error:
                    pass
            else:
                raise AssertionError(op)

        try:
            for step in steps:
                error = None
                try:
                    run(step)
                except (
                    DeferredCommitError,
                    TransactionStateError,
                    ValueError,
                    sqlite3.Error,
                ) as exc:
                    error = str(exc)
                event("step " + step[0], error)
        finally:
            db.rollback()
            db.close()
            shared.close()
    return trace


def check():
    scenarios = cases()
    with TemporaryDirectory() as tmp:
        folder = Path(tmp)
        expected = {}
        for i, (label, steps) in enumerate(scenarios.items()):
            for prefix in ("py", "rs"):
                with closing(sqlite3.connect(folder / f"{prefix}{i}")) as conn:
                    conn.execute(SCHEMA)
            expected[label] = oracle(folder / f"py{i}", steps)
        (folder / "cases.json").write_text(json.dumps(scenarios))
        subprocess.run(
            [
                "cargo",
                "test",
                "--quiet",
                "--offline",
                "--test",
                "deferred",
                "compare_traces",
                "--",
                "--ignored",
            ],
            env={**os.environ, "ASQUEEL_DEFERRED": tmp},
            cwd=PROJECT,
            check=True,
        )
        actual = json.loads((folder / "traces.json").read_text())
        for label, trace in expected.items():
            assert len(trace) == len(actual[label]), (label, trace, actual[label])
            for py, rs in zip(trace, actual[label]):
                assert py == rs, (label, py, rs)
        print(
            f"{len(expected)} SQLite callback scenarios and {sum(map(len, expected.values()))} observations match Python."
        )


if __name__ == "__main__":
    check()
