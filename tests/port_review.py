"""Differential audit of supported ORM paths. --check makes remaining differences fail."""

import argparse
import json
import os
import sqlite3
import subprocess
from datetime import datetime
from pathlib import Path
from tempfile import TemporaryDirectory
from types import MethodType

import psycopg
from asqueel import SqlDatabaseConfig
from asqueel.errors import TransactionStateError
from multihop_parity import PROJECT, migrated_db
from psycopg.conninfo import make_conninfo


def declare(pkg):
    entry = pkg.table("entry", pkey="id", order_by="$id DESC")
    entry.column("id", dtype="I")
    entry.column("label", dtype="T")
    entry.formulaColumn("plus", "$id+1", dtype="I")
    note = pkg.table(
        "note",
        pkey="id",
        partition_tenant="tenant",
        draftField="draft",
        logicalDeletionField="removed",
    )
    for name, dtype in [
        ("id", "I"),
        ("tenant", "T"),
        ("draft", "B"),
        ("removed", "DH"),
    ]:
        note.column(name, dtype=dtype)
    line = pkg.table("line", pkey="id")
    line.column("id", dtype="I")
    line.column("entry_id", dtype="I").relation(
        "app.entry.id",
        relation_name="lines",
        join_on="$entry_id=@entry_id.id AND $id>1",
    )

    line.column("_plain_id_id", dtype="I")
    line.column("plain_id", dtype="I").relation("app.entry.id", relation_name="items")
    line.aliasColumn("link", "$plain_id")
    guarded = pkg.table("guarded", pkey="id")
    guarded.column("id", dtype="I")
    guarded.column("code", dtype="T", unmodifiable=True)

    scoped = pkg.table("scoped", pkey="id", partition_tenant="tenant")
    scoped.column("id", dtype="I")
    scoped.column("tenant", dtype="A", size=":10")
    scoped.column("label", dtype="T")


def policy_writes():
    current = {"current_tenant": "A"}
    allowed = {"allowed_tenant": ["A", "B"]}
    empty = {"allowed_tenant": []}
    return [
        ("insert", {"id": 1, "label": "default"}, current, False),
        ("insert", {"id": 2, "tenant": "B"}, current, False),
        ("insert", {"id": 2, "tenant": "B"}, allowed, False),
        ("insert", {"id": 3, "tenant": None}, allowed, False),
        ("insert", {"id": 4}, allowed, False),
        ("insert", {"id": 4, "tenant": None}, empty, False),
        ("insert", {"id": 4, "tenant": "A "}, current, False),
        ("update", {"id": 2, "label": "wrong"}, current, False),
        ("update", {"id": 1, "tenant": "B"}, current, False),
        ("update", {"id": 2, "label": "stale"}, current, False),
        ("update", {"id": 1, "label": "hook"}, current, False),
        ("update", {"id": 2, "label": "valid"}, allowed, False),
        ("update", {"id": 2, "label": "bypass"}, current, True),
        ("delete", {"id": 2, "tenant": "A"}, current, False),
        ("delete", {"id": 3}, allowed, False),
        ("delete", {"id": 1}, empty, False),
        ("delete", {"id": 2}, current, True),
    ]


def python_policy_writes(db, path):
    results = []
    table = db.table("app.scoped")

    def on_updating(self, record, old_record=None):
        if record.get("label") == "hook":
            record["tenant"] = "B"

    table.trigger_onUpdating = MethodType(on_updating, table)
    for operation, record, env, ignore in policy_writes():
        with db.tempEnv(**env):
            error = None
            try:
                options = (
                    {"old_record": {"id": 2, "tenant": "A"}}
                    if record.get("label") == "stale"
                    else {}
                )
                getattr(table, operation)(
                    record.copy(), ignore_partition=ignore, **options
                )
                db.commit()
            except ValueError as exc:
                error = str(exc)
                db.rollback()
        with sqlite3.connect(path) as reader:
            rows = [
                list(row)
                for row in reader.execute(
                    "SELECT id,tenant,label FROM scoped ORDER BY id"
                )
            ]
        results.append({"error": error, "rows": rows})
    return results


def selects():
    cases = []

    def add(name, table="entry", env=None, **options):
        cases.append(
            {
                "name": name,
                "table": "app." + table,
                "options": options,
                "env": env or {},
            }
        )

    add("explicit order", columns="$id", order_by="$id")
    add("table default order", columns="$id")
    add("draft and logical deletion", "note", columns="$id", order_by="$id")
    add(
        "active partition",
        "note",
        {"current_tenant": "A"},
        columns="$id",
        order_by="$id",
    )
    add(
        "session binding",
        env={"audit_id": 2},
        columns="$id",
        where="$id=:env_audit_id",
        order_by="$id",
    )
    add(
        "custom forward join",
        "line",
        columns="$id,@entry_id.id AS parent",
        order_by="$id",
    )
    add(
        "inverse with custom join",
        columns="$id,@lines.aggregate(count() AS cnt)",
        order_by="$id",
    )
    add(
        "field and flattened relation alias",
        "line",
        columns="$_plain_id_id AS local_value",
        where="@plain_id.id=1",
        order_by="$id",
    )
    add(
        "alias inherits relation",
        "line",
        columns="$id,@link.id AS parent",
        order_by="$id",
    )
    add(
        "plain inverse count", columns="$id,@items.aggregate(count() AS cnt)", order_by="$id"
    )
    add(
        "plain inverse JSON",
        columns="$id,@items.aggregate(to_json($id) AS items)",
        order_by="$id",
    )
    add(
        "inverse arithmetic",
        columns="$id,@items.aggregate(sum($id+1) AS total)",
        order_by="$id",
    )
    add(
        "field valued binding",
        columns="$id",
        where="$id=:other",
        sqlparams={"other": "$id"},
        order_by="$id",
    )
    add(
        "list binding",
        columns="$id",
        where="$id IN :ids",
        sqlparams={"ids": [1, 3]},
        order_by="$id",
    )
    add(
        "case insensitive operator",
        columns="$id",
        where="$label ILIKE :q",
        sqlparams={"q": "ada"},
        order_by="$id",
    )
    add(
        "escaped colon",
        columns="$id",
        where=r"'\:literal' = ':literal'",
        order_by="$id",
    )
    for label, env, options in [
        ("allowed tenants", {"allowed_tenant": ["B", "A"]}, {}),
        (
            "current precedes allowed",
            {"current_tenant": "B", "allowed_tenant": ["A"]},
            {},
        ),
        ("empty allowed", {"allowed_tenant": []}, {}),
        ("ignore partition", {"current_tenant": "B"}, {"ignore_partition": True}),
        ("include draft", {"current_tenant": "A"}, {"exclude_draft": False}),
        (
            "include deleted",
            {"current_tenant": "A"},
            {"exclude_logical_deleted": False},
        ),
        ("mark deleted", {}, {"exclude_logical_deleted": "mark", "where": "$id < 4"}),
        (
            "combined policies",
            {"current_tenant": "A"},
            {"where": "$id>:min", "sqlparams": {"min": 0}},
        ),
        (
            "explicit env binding",
            {"current_tenant": "A"},
            {"sqlparams": {"env_current_tenant": "B"}},
        ),
    ]:
        add(label, "note", env, columns="$id", order_by="$id", **options)
    add("virtual arithmetic", columns="$plus AS value", order_by="$id")
    add("function projection", columns="COALESCE($label, 'none') AS v", order_by="$id")
    add(
        "order by projection alias",
        columns="$id AS identifier",
        order_by="identifier DESC",
    )
    add("ordering with nulls", columns="$id", order_by="$label ASC NULLS LAST,$id")
    add("group by", columns="$label", group_by="$label", order_by="$label")
    add("pkey", columns="$pkey AS value", order_by="$id")
    add("add pkey", columns="$id", addPkeyColumn=True, order_by="$id")
    add("wildcard", columns="*", order_by="$id")
    add("default projection", order_by="$id")
    add(
        "environment rebound at fetch",
        "note",
        {"current_tenant": "A"},
        columns="$id",
        order_by="$id",
    )
    cases[-1]["execution_env"] = {"current_tenant": "B"}
    add(
        "empty list binding",
        columns="$id",
        where="$id IN :ids",
        sqlparams={"ids": []},
        order_by="$id",
    )
    return cases


def python_query(db, case):
    with db.tempEnv(**case["env"]):
        try:
            plan = db.compiler.plan_select(case["table"], **case["options"])
            query = db.table(case["table"]).query(**case["options"])
            result = {
                "sql": plan.get_sqltext(db.adapter),
                "environment_keys": list(plan.environment_keys),
                "params": dict(plan.params),
                "prepared": dict(query.compiled.params),
            }
            if db.implementation == "sqlite":
                result["prepared_sql"] = query.compiled.sql
        except (ValueError, KeyError, sqlite3.Error, psycopg.Error) as exc:
            return {"error": str(exc)}
        try:
            with db.tempEnv(**case.get("execution_env", {})):
                result["rows"] = [dict(row) for row in query.fetch()]
        except (ValueError, KeyError, sqlite3.Error, psycopg.Error) as exc:
            result["fetch_error"] = str(exc)
            db.rollback()
        return result


def python_writes(db, path):
    table = db.table("app.entry")
    table.insert({"id": 101, "label": r"\$id"})
    saved = table.query(columns="$label", where="$id=101").fetch()[0]["label"]
    with sqlite3.connect(path) as other:
        visible = other.execute("SELECT count(*) FROM entry WHERE id=101").fetchone()[0]
    db.rollback()

    def attempt(operation):
        try:
            operation()
            return True
        except ValueError:
            return False
        finally:
            db.rollback()

    generated = attempt(lambda: table.insert({"label": "auto"}))
    missing = attempt(lambda: table.update({"id": 999, "label": "missing"}))

    # Commit successes, roll back expected failures, then read the physical value.
    def update_and_read(table_name, values, field):
        try:
            db.table("app." + table_name).update(values)
            db.commit()
        except ValueError:
            db.rollback()
        with sqlite3.connect(path) as other:
            return other.execute(
                f"SELECT {field} FROM {table_name} WHERE id=?", (values["id"],)
            ).fetchone()[0]

    with db.tempEnv(current_tenant="A"):
        other_tenant = update_and_read("note", {"id": 2, "draft": True}, "draft")
    protected = update_and_read("guarded", {"id": 1, "code": "changed"}, "code")

    def after_delete(self, record):
        raise ValueError("audit after delete")

    table.trigger_onDeleted = MethodType(after_delete, table)
    table.insert({"id": 150, "label": "outer"})
    try:
        table.delete({"id": 150, "label": "outer"})
    except ValueError as exc:
        assert str(exc) == "audit after delete"
    try:
        db.commit()
        outer_commit = True
    except TransactionStateError:
        db.rollback()
        outer_commit = False
    with sqlite3.connect(path) as other:
        outer_rows = other.execute(
            "SELECT count(*) FROM entry WHERE id=150"
        ).fetchone()[0]

    def after_insert(self, record):
        raise ValueError("audit after insert")

    table.trigger_onInserted = MethodType(after_insert, table)
    accepted = attempt(lambda: table.insert({"id": 102, "label": "post"}))
    return {
        "outer_commit_after_failed_delete": outer_commit,
        "previous_insert_after_failed_delete": outer_rows,
        "escaped_value": saved,
        "visible_before_commit": visible,
        "generated_key": generated,
        "update_missing_accepted": missing,
        "other_partition_draft": other_tenant,
        "protected_code": protected,
        "after_insert_raised": not accepted,
        "after_insert_rows": len(table.query(columns="$id", where="$id=102").fetch()),
    }


def run(backend, directory):
    def enable(root):
        root.options().cachedFetch()

    with migrated_db(
        backend,
        directory,
        declare,
        declare_db=enable if backend == "postgres" else None,
    ) as db:
        schema = db.table("app.entry").model.sqlschema
        source = SqlDatabaseConfig()
        pkg = (
            source.source.db("review", implementation=backend)
            .packages()
            .package("app", sqlschema=schema, sqlprefix=False)
        )
        declare(pkg)
        for id_, label in [(1, "Ada"), (2, None), (3, "Eve")]:
            db.table("app.entry").insert({"id": id_, "label": label})
        for id_, tenant, draft, removed in [
            (1, "A", False, None),
            (2, "B", False, None),
            (3, "A", True, None),
            (4, "A", False, datetime.fromisoformat("2026-01-01T00:00:00")),
        ]:
            db.table("app.note").sql_insert(
                {"id": id_, "tenant": tenant, "draft": draft, "removed": removed}
            )
        for id_ in (1, 2):
            db.table("app.line").insert(
                {"id": id_, "entry_id": 1, "plain_id": 1, "_plain_id_id": 99}
            )
        db.table("app.guarded").insert({"id": 1, "code": "original"})
        db.commit()
        cases = selects()
        python = {case["name"]: python_query(db, case) for case in cases}
        if backend == "sqlite":
            with (
                sqlite3.connect(directory / "options.sqlite") as initial,
                sqlite3.connect(directory / "rust-writes.sqlite") as copy,
            ):
                initial.backup(copy)
            python["writes"] = python_writes(db, directory / "options.sqlite")
            python["partition writes"] = python_policy_writes(
                db, directory / "options.sqlite"
            )
        native_env = {**os.environ, "ASQUEEL_PORT_REVIEW": str(directory)}
        if backend == "postgres":
            with db.tempEnv(user="review-user"):
                table = db.table("app.entry")
                count = table.query(columns="$id").fetch(
                    destinationName="python:default"
                )
                page = [
                    r["id"]
                    for r in table.cached("python:default")
                    .query(start=0, count=2)
                    .fetch()
                ]
            with psycopg.connect(db.conninfo) as conn:
                info = conn.info
                native_env["ASQUEEL_TEST_DSN"] = make_conninfo(
                    db.conninfo, host=info.host, port=info.port, user=info.user
                )
                owner = conn.execute(
                    'SELECT "user" FROM _asql_._asql_cached_fetch WHERE id=%s',
                    ("python:default",),
                ).fetchone()[0]
            python["cache"] = {"count": count, "first_page": page, "user": owner}
        builder = SqlDatabaseConfig()
        package = builder.source.db("audit").packages().package("app")
        group = package.table("item").colgroup("address", col_dtype="T")
        first = group.column("city")
        python["redeclare group column"] = group.column("city") is first
        fixture = {
            "policy_writes": policy_writes(),
            "backend": backend,
            "source": source.source.to_tytx(),
            "cases": cases,
        }
        (directory / "input.json").write_text(json.dumps(fixture))
        subprocess.run(
            [
                "cargo",
                "test",
                "--offline",
                "--quiet",
                "--test",
                "port_review",
                "--",
                "--ignored",
            ],
            cwd=PROJECT,
            env=native_env,
            check=True,
        )
        rust = json.loads((directory / "rust.json").read_text())
        return {k: {"python": v, "rust": rust[k]} for k, v in python.items()}


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("backends", choices=("sqlite", "postgres"), nargs="+")
    parser.add_argument("--output", type=Path)
    parser.add_argument(
        "--check-policies",
        action="store_true",
        help="Require exact parity for policy reads, guarded writes and cache ordering",
    )
    parser.add_argument("--check", action="store_true")
    args = parser.parse_args()
    reports = {}
    different = 0
    for backend in args.backends:
        with TemporaryDirectory() as directory:
            reports[backend] = run(backend, Path(directory))
        if args.check_policies:
            required = {
                "draft and logical deletion",
                "active partition",
                "session binding",
                "allowed tenants",
                "current precedes allowed",
                "empty allowed",
                "ignore partition",
                "include draft",
                "include deleted",
                "mark deleted",
                "combined policies",
                "explicit env binding",
                "environment rebound at fetch",
                "list binding",
                "empty list binding",
                "case insensitive operator",
                "escaped colon",
                "table default order",
            }
            required.add("partition writes" if backend == "sqlite" else "cache")
            for case in sorted(required):
                pair = reports[backend][case]
                assert pair["python"] == pair["rust"], (backend, case, pair)
            if backend == "sqlite":
                writes = reports[backend]["writes"]
                for key in (
                    "visible_before_commit",
                    "outer_commit_after_failed_delete",
                    "previous_insert_after_failed_delete",
                    "other_partition_draft",
                    "protected_code",
                    "after_insert_raised",
                    "after_insert_rows",
                    "escaped_value",
                    "generated_key",
                ):
                    assert writes["python"][key] == writes["rust"][key], (key, writes)
        for name, pair in reports[backend].items():
            differs = pair["python"] != pair["rust"]
            different += differs
            print(backend, "DIFF" if differs else "MATCH", name)
    if args.output:
        args.output.write_text(json.dumps(reports, indent=2, ensure_ascii=False))
    if args.check and different:
        raise SystemExit(f"{different} comparisons differ")
