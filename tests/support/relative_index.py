"""Read the detail index and the counter projected on the master extension."""

import itertools

if __package__:
    from .result_metadata import plan_column
else:
    from result_metadata import plan_column

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source

FLAGS = ("relidx", "custom", "qualified", "reverse", "declarative")


def fixtures(dialect, schema):
    for bits in itertools.product((False, True), repeat=len(FLAGS)):
        enabled, custom, qualified, reverse, declarative = bits
        cfg = SqlDatabaseConfig()
        root = cfg.source.db("relative", implementation=dialect)
        root.connection(
            "main",
            **(
                {"dsn": "application_name=relative"}
                if dialect == "postgres"
                else {"database": ":memory:"}
            ),
        )
        pkg = root.packages().package("app", sqlprefix=False, sqlschema=schema)
        tables = ["master", "master_xtd", "detail"]
        for name in reversed(tables) if reverse else tables:
            t = pkg.table(name, pkey="id", name_long=name)
            t.column("id", dtype="L")
            if name == "detail":
                t.column("master_id", dtype="L").relation(
                    "app.master.id" if qualified else "master.id"
                )
                opts = t.options()
                opts.relidx(
                    "master_id",
                    enabled=enabled,
                    **({"field": "position_no"} if custom else {}),
                )
                if declarative:
                    opts.archive()
                    opts.retention(field="id", days=60)
                    opts.broadcast("master_id")
        sources = cfg.source.to_tytx(), prepare_source(cfg).source.to_tytx()
        db = AsqueelDb(cfg)
        db.compiler.context_class = _TreeContext
        cases = []
        try:
            for name in ("detail", "master_xtd"):
                case = {"table": "app." + name, "columns": "*", "order_by": "$id"}
                plan = db.compiler.plan_select(**case)
                case["python"] = {
                    "sql": plan.get_sqltext(db.adapter),
                    "metadata": [plan_column(c) for c in plan.result_columns],
                    "params": dict(plan.params),
                    "inputs": list(plan.input_parameters),
                }
                cases.append(case)
        finally:
            db.close()
        for i, src in enumerate(sources):
            yield {
                "source": src,
                "prepared": bool(i),
                "dialect": dialect,
                "options": dict(zip(FLAGS, bits, strict=True)),
                "cases": cases,
            }


def populate(cursor, dialect):
    create = "CREATE TEMP TABLE" if dialect == "postgres" else "CREATE TABLE"
    cursor.execute(
        create
        + " detail(id integer, master_id integer, _relidx integer, position_no integer)"
    )
    cursor.execute(create + " master_xtd(id integer, app_detail_relidx integer)")
    cursor.execute("INSERT INTO detail VALUES (3,2,NULL,0),(2,1,7,9),(1,1,3,NULL)")
    cursor.execute("INSERT INTO master_xtd VALUES (2,NULL),(1,7)")


def check(result, options, case):
    metadata, rows = result
    expected = (
        {"app_detail_relidx": [7, None], "id": [1, 2]}
        if case
        else {
            "_relidx": [3, 7, None],
            "position_no": [None, 9, 0],
            "id": [1, 2, 3],
            "master_id": [1, 1, 2],
        }
    )
    if not case:
        del expected["_relidx" if options["custom"] else "position_no"]
    if not options["relidx"]:
        expected = {k: v for k, v in expected.items() if k in {"id", "master_id"}}
    assert [name for name, _ in metadata] == list(expected), (options, metadata)
    assert [tuple(row) for row in rows] == list(zip(*expected.values(), strict=True)), (
        options,
        rows,
    )
    return expected["id"]
