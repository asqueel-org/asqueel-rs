"""Verify SELECT behavior for numbering rules without allocating any numbers."""

import itertools
import json
import os
import sys
from pathlib import Path

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from support.option_reads import compare, query


def model(dialect, schema, attrs, kind="T", reserve=None):
    cfg = SqlDatabaseConfig()
    root = cfg.source.db("docs", implementation=dialect)
    root.connection(
        "main",
        **(
            {"dsn": "application_name=docs"}
            if dialect == "postgres"
            else {"database": ":memory:"}
        ),
    )
    app = root.packages().package("app", sqlschema=schema, sqlprefix=False)
    t = app.table("items", pkey="id")
    t.column("id", dtype="L")
    t.column("series", dtype="T")
    t.column("issued", dtype="D")
    t.column("modified", dtype="DH")
    if kind:
        t.column("num", dtype=kind)
    t.options().numbering("num", **attrs)
    if reserve:
        pkg = root.packages().package(
            "_asql_", sqlprefix=reserve == "schema", sqlschema="_asql_"
        )
        pkg.table(reserve, pkey="id").column("id")
    return cfg


def rules():
    for monthly, relative, recycle, draft in itertools.product((False, True), repeat=4):
        yield {
            "format": "$K-$YYYY$MM-$NNN" if monthly else "$K-$NNN",
            "parameters": {"period": "YYMM"} if monthly else {},
            "starting_value": 999,
            "date_field": "issued",
            "date_tolerant": True,
            "order_field": "modified",
            "recycle": recycle,
            "assignIfDraft": draft,
            "releaseOnDraft": draft,
            "showOnLoad": draft,
            **({"code_field": "series"} if relative else {"code": "INV"}),
        }
    yield {"method": "counter_num"}
    yield {"enabled": False}


def fixtures(dialect, schema):
    for attrs in rules():
        cfg = model(dialect, schema, attrs)
        sources = cfg.source.to_tytx(), prepare_source(cfg).source.to_tytx()
        db = AsqueelDb(cfg)
        db.compiler.context_class = _TreeContext
        try:
            cases = [
                query(
                    db,
                    "items",
                    "$id,$num,$series",
                    where="$id>:cut",
                    sqlparams={"cut": 0},
                    order_by="$id",
                )
            ]
            catalog = dialect == "postgres" and attrs.get("enabled", True)
            if catalog:
                cases.extend(
                    [
                        query(
                            db,
                            "_asql_.counter",
                            "$codekey,@blocks.count() AS n",
                            order_by="$codekey",
                        ),
                        query(
                            db,
                            "_asql_.counter_block",
                            "$id,$block_start,$block_end,$occupied,@counter_codekey.code AS series_code",
                            order_by="$id",
                        ),
                    ]
                )
            else:
                assert "_asql_.counter" not in db.model.tables
        finally:
            db.close()
        for i, src in enumerate(sources):
            yield {
                "source": src,
                "prepared": bool(i),
                "dialect": dialect,
                "options": attrs,
                "cases": cases,
                "no_catalog": not catalog,
            }


def invalid_models(dialect):
    if dialect != "postgres":
        return
    for attrs in [
        {"format": "$MM-$NN", "date_field": "issued"},
        {"format": "$YYYY$NN"},
        {"format": "$NN", "code": "A", "code_field": "series"},
        {"format": "$NN", "recycle": True},
        {"format": "$NN", "starting_value": -1},
        {"format": "$NN", "parameters": {"format": "$NNN"}},
        {"format": "$XX-$N"},
        {"format": "constant"},
        {"format": "$N", "order_field": "missing"},
        {"format": "$YY$N", "date_field": "issued", "parameters": {"period": "YYMM"}},
        {"format": "$N", "starting_value": 10},
        {"format": "$NN", "date_field": "series"},
        {"format": "$NN", "parameters": {"recycle": 3}},
        {"format": "$NN", "parameters": {"bad": 1}},
        {"method": "wrong"},
        {"format": "$NN", "code_field": "missing"},
        {
            "format": "$NN",
            "date_field": "issued",
            "date_tolerant": True,
            "recycle": True,
        },
        {"format": "$YY$YYYY$N", "date_field": "issued"},
        {"format": "$NN", "parameters": {"order_field": " "}},
        {"format": "$NN", "kind": "I"},
        {"format": "$NN", "kind": None},
        {"format": "$NN", "reserve": "schema"},
        {"format": "$NN", "reserve": "counter"},
        {"format": "$NN", "reserve": "counter_block"},
    ]:
        cfg = model(
            "postgres",
            "pg_temp",
            attrs,
            attrs.pop("kind", "T"),
            attrs.pop("reserve", None),
        )
        try:
            prepare_source(cfg)
        except ValueError as exc:
            yield {"source": cfg.source.to_tytx(), "errors": [str(exc)]}
        else:
            raise AssertionError(attrs)


def populate(cursor, dialect):
    if dialect == "postgres":
        cursor.execute("""CREATE SCHEMA IF NOT EXISTS _asql_;
        CREATE TABLE _asql_.counter(codekey text, code text);
        CREATE TABLE _asql_.counter_block(id bigint,counter_codekey text,block_start bigint,block_end bigint,occupied boolean);
        INSERT INTO _asql_.counter VALUES ('sales','INV'),('other','NONE');
        INSERT INTO _asql_.counter_block VALUES (2,'sales',3,6,false),(1,'sales',1,2,true)""")
    create = "CREATE TEMP TABLE" if dialect == "postgres" else "CREATE TABLE"
    cursor.execute(create + " items(id int,num varchar(25),series varchar(25))")
    cursor.execute("INSERT INTO items VALUES (2,NULL,'X'),(1,'A-003','A')")


def check(fixture, i, result):
    assert (
        result[1]
        == [
            [(1, "A-003", "A"), (2, None, "X")],
            [("other", 0), ("sales", 2)],
            [(1, 1, 2, True, "INV"), (2, 3, 6, False, "INV")],
        ][i]
    )


def run(dialect):
    counts = (104, 24) if dialect == "postgres" else (36, 0)
    return compare(dialect, fixtures, invalid_models, populate, check, counts)


if __name__ == "__main__":
    report = {}
    for engine in ("postgres", "sqlite", *sys.argv[1:]):
        report[engine] = run(engine)
        print(
            engine,
            len(report[engine]["reads"]),
            "numbering reads",
            len(report[engine]["rejected"]),
            "rejected models",
            flush=True,
        )
        if path := os.environ.get("ASQUEEL_NUMBER_REPORT"):
            Path(path).write_text(json.dumps(report, indent=2))
