"""Outer row policies must not leak into independently filtered child aggregates."""

import itertools
import json
import os
import sys
import tempfile
import uuid
from contextlib import closing
from pathlib import Path

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from option_parity import compile_plans, database, read
from support.option_reads import query

FLAGS = list(itertools.product((False, True), repeat=3))
INVALID = [
    {"excludeDraft": True, "exclude_draft": False},
    {"excludeLogicalDeleted": False, "exclude_logical_deleted": True},
    {"ignorePartition": True, "ignore_partition": True},
    {"excludeDraft": "false"},
    {"exclude_logical_deleted": "bad"},
    {"ignorePartition": 1},
]
OUTER = list(itertools.product((False, True), (False, True, "mark"), (False, True)))
# id, draft, deleted. NULL draft must remain visible.
OWNERS = [
    (1, None, False),
    (2, True, False),
    (3, False, True),
    (4, True, True),
    (5, False, False),
    (6, False, False),
    (7, True, False),
    (8, False, True),
]
SALES = [
    (1, None, False),
    (2, True, False),
    (4, False, True),
    (8, True, True),
    (16, False, False),
]


def source(dialect, schema):
    cfg = SqlDatabaseConfig()
    root = cfg.source.db("policies", implementation=dialect)
    root.connection(
        "main",
        **(
            {"dsn": "application_name=nested"}
            if dialect == "postgres"
            else {"database": ":memory:"}
        ),
    )
    pkg = root.packages().package("app", sqlschema=schema, sqlprefix=False)

    def table(name):
        t = pkg.table(
            name,
            pkey="id",
            partition_tenant="tenant",
            draftField="draft",
            logicalDeletionField="removed",
        )
        for field, dtype in (
            ("id", "L"),
            ("draft", "B"),
            ("removed", "DH"),
            ("tenant", "T"),
        ):
            t.column(field, dtype=dtype)
        return t

    owner = table("owners")
    sale = table("sales")
    sale.column("owner_id", dtype="L").relation("app.owners.id", relation_name="sales")
    sale.column("amount", dtype="L")
    for i, (draft, deleted, ignore) in enumerate(FLAGS):
        child = {
            "table": "app.sales",
            "where": "$owner_id=#THIS.id AND $amount>=:floor",
            "exclude_draft": draft,
            "ignore_partition": ignore,
            "exclude_logical_deleted": deleted,
        }
        owner.subQueryColumn(
            f"total{i}", query=child, aggr="sum($amount)", var_floor=1, dtype="L"
        )
        owner.subQueryColumn(
            f"peak{i}",
            query={
                "table": child["table"],
                "where": child["where"],
                "columns": "MAX($amount)",
                "excludeDraft": draft,
                "ignorePartition": ignore,
                "excludeLogicalDeleted": deleted,
            },
            var_floor=2,
            dtype="L",
        )
    for i, opts in enumerate(INVALID):
        owner.subQueryColumn(
            f"invalid{i}",
            query={
                "table": "app.sales",
                "columns": "MAX($amount)",
                "where": "$owner_id=#THIS.id",
                **opts,
            },
            dtype="L",
        )
    return cfg


def fixtures(dialect, schema):
    cfg = source(dialect, schema)
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = []
        env = {"current_tenant": "A"}
        with db.tempEnv(**env):
            for draft, deleted, ignore in OUTER:
                for i in range(len(FLAGS)):
                    q = query(
                        db,
                        "owners",
                        f"$id,$total{i},$peak{i},@sales.sum($amount) AS unfiltered",
                        order_by="$id",
                        exclude_draft=draft,
                        ignore_partition=ignore,
                        exclude_logical_deleted=deleted,
                    )
                    if dialect == "mssql":
                        ref = q["python"]
                        q["driver"] = db.adapter.prepareSqlText(
                            ref["sql"], dict(ref["params"])
                        )
                    q["policy_env"] = env
                    cases.append(q)
        for i in range(len(INVALID)):
            col = f"$invalid{i}"
            try:
                query(db, "owners", col)
            except ValueError as exc:
                cases.append(
                    {
                        "table": "app.owners",
                        "columns": col,
                        "python": {"error": str(exc)},
                    }
                )
            else:
                raise AssertionError(INVALID[i])
        for prepared, model in enumerate((cfg, prepare_source(cfg))):
            yield {
                "source": model.source.to_tytx(),
                "dialect": dialect,
                "prepared": bool(prepared),
                "cases": cases,
            }
    finally:
        db.close()


def populate(cur, dialect):
    create = "CREATE TEMP TABLE" if dialect == "postgres" else "CREATE TABLE"
    boolean = "bit" if dialect == "mssql" else "boolean"
    stamp = {"mssql": "datetime2", "mysql": "datetime"}.get(dialect, "timestamp")
    for name, extra in (("owners", ""), ("sales", ", owner_id int, amount int")):
        cur.execute(
            f"{create} {name}(id int primary key,draft {boolean} NULL,removed {stamp} NULL, tenant varchar(10){extra})"
        )

    def fields(draft, deleted):
        flag = (
            "NULL"
            if draft is None
            else str(int(draft))
            if dialect == "mssql"
            else str(draft)
        )
        date = "'2024-01-01'" if deleted else "NULL"
        return f"{flag},{date}"

    for key, draft, deleted in OWNERS:
        tenant = "B" if key in (2, 3, 6) else "A"
        cur.execute(
            f"INSERT INTO owners VALUES ({key},{fields(draft, deleted)},'{tenant}')"
        )
        if key != 5:
            for amount, d, dels in SALES:
                tenant = "A" if amount <= 4 else "B"
                cur.execute(
                    f"INSERT INTO sales VALUES ({key * 100 + amount},{fields(d, dels)},'{tenant}',{key},{amount})"
                )


def visible(records, flags, other_tenant):
    return [
        v
        for v, d, x in records
        if (flags[2] or v not in other_tenant)
        and not (flags[0] and d or flags[1] is True and x)
    ]


def run(dialect):
    with tempfile.TemporaryDirectory() as tmp:
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        path = Path(tmp) / "queries.json"
        path.with_name("schema").write_text(schema)
        path.write_text(json.dumps(list(fixtures(dialect, schema))))
        plans = compile_plans(path)
        results = []
        errors = []
        with database(dialect, tmp) as db, closing(db.cursor()) as cur:
            populate(cur, dialect)
            for f in plans:
                for opts, q in zip(INVALID, f["cases"][-len(INVALID) :], strict=True):
                    assert q["rust"] == q["python"], (opts, q["rust"], q["python"])
                    errors.append(
                        {
                            "prepared": f["prepared"],
                            "options": opts,
                            "message": q["rust"]["error"],
                        }
                    )
                for q, (outer, inner) in zip(
                    f["cases"][: -len(INVALID)],
                    itertools.product(OUTER, FLAGS),
                    strict=True,
                ):
                    rust, ref = q["rust"], q["python"]
                    for key in ("params", "inputs", "metadata"):
                        assert rust.get(key) == ref[key], (key, rust, ref)
                    params = rust["params"]
                    assert sorted(
                        v for k, v in params.items() if k.endswith("_floor")
                    ) == [1, 2]
                    assert params.get("env_current_tenant") == (
                        "A" if not outer[2] or not inner[2] else None
                    )
                    actual = read(cur, rust, dialect)
                    vals = visible(SALES, inner, {8, 16})
                    expected = [
                        (
                            k,
                            sum(vals),
                            max((v for v in vals if v >= 2), default=None),
                            31,
                        )
                        if k != 5
                        else (5, None, None, None)
                        for k in visible(OWNERS, outer, {2, 3, 6})
                    ]
                    if outer[1] == "mark":
                        assert actual[0][-1][0] == "_isdeleted", actual[0]
                        deleted = {k for k, _, removed in OWNERS if removed}
                        assert [(r[0], r[-1] is not None) for r in actual[1]] == [
                            (r[0], r[0] in deleted) for r in expected
                        ]
                        assert all(
                            str(r[-1]).startswith("2024-01-01")
                            for r in actual[1]
                            if r[0] in deleted
                        )
                        values = [r[:-1] for r in actual[1]]
                    else:
                        values = actual[1]
                    assert values == expected, (outer, inner, actual, expected, rust)
                    driver = dialect == "mssql" and "IS NOT TRUE" in ref["sql"].upper()
                    if driver:
                        sql, bindings = q["driver"]
                        assert bindings == rust["params"]
                        cur.execute(sql, bindings)
                        paired = (
                            [(d[0], str(d[1])) for d in cur.description],
                            list(cur.fetchall()),
                        )
                    else:
                        paired = read(cur, ref, dialect)
                    assert actual == paired, (outer, inner, actual, paired, ref)
                    results.append(
                        {
                            "prepared": f["prepared"],
                            "outer": outer,
                            "inner": inner,
                            "driver": driver,
                            "columns": actual[0],
                            "rows": actual[1],
                            "params": rust["params"],
                        }
                    )
            if dialect == "postgres":
                db.rollback()
        # Each policy combination must change an observable result. A mark
        # adds a column even when it leaves the set of parent keys unchanged.
        for prepared in (False, True):
            group = [r for r in results if r["prepared"] == prepared]
            assert len(
                {(tuple(row[0] for row in r["rows"]), len(r["columns"])) for r in group}
            ) == len(OUTER)
            assert len({r["rows"][0][1] for r in group}) == len(FLAGS)
        assert len(results) == 192
        assert len(errors) == 12
        return {"reads": results, "errors": errors}


if __name__ == "__main__":
    report = {}
    for engine in ("postgres", "sqlite", *sys.argv[1:]):
        report[engine] = run(engine)
        print(
            engine, len(report[engine]["reads"]), "paired nested policies", flush=True
        )
    if path := os.environ.get("ASQUEEL_NESTED_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2, default=str))
