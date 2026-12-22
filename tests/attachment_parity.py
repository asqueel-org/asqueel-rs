"""Read-only attachment projections on an isolated PostgreSQL schema."""

import itertools
import json
import os
from pathlib import Path

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from support.option_reads import compare, query

FLAGS = ("types", "download", "custom", "counter")


def source(dialect="postgres"):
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
    return (
        cfg,
        root,
        root.packages().package("app", sqlschema="pg_temp", sqlprefix=False),
    )


def fixtures(dialect, schema):
    for bits in itertools.product((False, True), repeat=len(FLAGS)):
        types, download, custom, counter = bits
        cfg, _, app = source()
        t = app.table("items", pkey="id")
        t.column("id", dtype="serial")
        t.options().attachments(
            download=download, **({"types": "PDF:Pdf,TXT:Text"} if types else {})
        )
        if custom or counter:
            link = app.table("items_atc", pkey="id")
            if custom:
                link.column("internal", dtype="B")
            if counter:
                link.options().counter("maintable_id")
        columns = [
            "$id",
            "$maintable_id",
            "$description",
            "@file_id.filepath AS path",
            "$_row_count",
        ]
        if types:
            columns.append("$atc_type")
        if download:
            columns.append("$atc_download")
        if custom:
            columns.append("$internal")
        sources = cfg.source.to_tytx(), prepare_source(cfg).source.to_tytx()
        db = AsqueelDb(cfg)
        db.compiler.context_class = _TreeContext
        try:
            cases = [
                query(
                    db, "items", "$id,@atc_attachments.count() AS links", order_by="$id"
                ),
                query(
                    db,
                    "items_atc",
                    ",".join(columns),
                    where="$maintable_id=:owner",
                    sqlparams={"owner": 7},
                ),
                query(
                    db,
                    "items_atc",
                    "$id,@maintable_id.id AS owner_id,@file_id.mimetype AS mime",
                    order_by="$id",
                    exclude_logical_deleted=False,
                ),
                query(db, "items_atc", "$id,$maintable_id", order_by="$id"),
            ]
        finally:
            db.close()
        for i, src in enumerate(sources):
            yield {
                "source": src,
                "prepared": bool(i),
                "dialect": "postgres",
                "options": dict(zip(FLAGS, bits, strict=True)),
                "cases": cases,
            }


def invalid_models(engine):
    for reason in (
        "absent",
        "child_key",
        "recursive",
        "scope",
        "field",
        "sys",
        "size",
        "sqlname",
        "nullable",
        "owner_null",
        "registry",
        "schema",
        "sqlite",
        "mysql",
        "duckdb",
        "mssql",
    ):
        dialect = (
            reason if reason in ("sqlite", "mysql", "duckdb", "mssql") else "postgres"
        )
        cfg, root, app = source(dialect)
        parent = app.table("items", **({"pkey": "id"} if reason != "absent" else {}))
        parent.column("id", dtype="L")
        parent.options().attachments()
        if reason in ("size", "sqlname", "nullable", "owner_null"):
            link = app.table("items_atc", pkey="id")
            if reason == "owner_null":
                link.column("maintable_id", dtype="L", notnull=False)
            else:
                link.column(
                    "file_id",
                    dtype="A",
                    **{
                        "size": {"size": "11"},
                        "sqlname": {"sqlname": "renamed"},
                        "nullable": {"notnull": False},
                    }[reason],
                )
        if reason in ("registry", "schema"):
            pkg = root.packages().package(
                "_asql_", sqlprefix=reason == "schema", sqlschema="_asql_"
            )
            pkg.table("attachment_file", pkey="id").column("id")
        if reason in ("child_key", "recursive", "scope", "field", "sys"):
            child = app.table(
                "items_atc", pkey="code" if reason == "child_key" else "id"
            )
            if reason == "recursive":
                child.options().attachments()
            if reason == "scope":
                child.options().counter("id")
            if reason == "field":
                child.options().counter("maintable_id", field="seq")
            if reason == "sys":
                child.options().sysFields(id=False)
        try:
            prepare_source(cfg)
        except (ValueError, NotImplementedError) as exc:
            yield {
                "source": cfg.source.to_tytx(),
                "errors": [str(exc)],
                "unsupported": dialect != "postgres",
            }
        else:
            raise AssertionError(reason)


def check(fixture, i, result):
    opts = fixture["options"]
    rows = result[1]
    if i == 0:
        # Python does not apply the child deletion policy to a collection count.
        assert rows == [(7, 2), (9, 1), (10, 0)], rows
    elif i == 1:
        expected = []
        for key, label, path, pos, kind, download, internal in [
            ("b", None, "b.txt", 1, "TXT", False, True),
            ("a", "first", "a.pdf", 2, "PDF", True, None),
        ]:
            row = [key, 7, label, path, pos]
            if opts["types"]:
                row.append(kind)
            if opts["download"]:
                row.append(download)
            if opts["custom"]:
                row.append(internal)
            expected.append(tuple(row))
        assert rows == expected, rows
    elif i == 3:
        assert rows == [("a", 7), ("b", 7)], rows
    else:
        assert rows == [("a", 7, "pdf"), ("b", 7, "txt"), ("c", 9, "pdf")], rows


def populate(cursor, dialect):
    cursor.execute("""CREATE SCHEMA IF NOT EXISTS _asql_;
        CREATE TEMP TABLE items(id bigint);
        CREATE TEMP TABLE items_atc(id text,maintable_id bigint,description text,
        atc_type text,atc_download boolean,file_id text,_row_count integer,__del_ts timestamptz,internal boolean);
        CREATE TABLE _asql_.attachment_file(id text,filepath text,mimetype text);
        INSERT INTO items VALUES (7),(9),(10);
        INSERT INTO items_atc VALUES ('a',7,'first','PDF',true,'f',2,NULL,NULL),
            ('b',7,NULL,'TXT',false,'g',1,NULL,true),('c',9,'old','PDF',true,'f',1,'2024-01-01',false);
        INSERT INTO _asql_.attachment_file VALUES ('f','a.pdf','pdf'),('g','b.txt','txt')""")


def run():
    return compare("postgres", fixtures, invalid_models, populate, check, (128, 16))


if __name__ == "__main__":
    report = run()
    print("postgres 128 attachment reads, 16 rejected models")
    if path := os.environ.get("ASQUEEL_ATTACHMENT_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2))
