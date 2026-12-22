"""Cross-table hierarchy expansion and owner-relative reads on disposable databases."""

import itertools
import json
import os
import sys
from pathlib import Path

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from support.option_reads import compare, query

FLAGS = ("qualified", "reverse", "root", "counter")
TYPES = ("serial", "serial4", "A")


def fixtures(dialect, schema):
    for dtype, bits in itertools.product(
        TYPES, itertools.product((False, True), repeat=len(FLAGS))
    ):
        qualified, reverse, root, counter = bits
        cfg = SqlDatabaseConfig()
        source = cfg.source.db("linked", implementation=dialect)
        source.connection(
            "main",
            **(
                {"dsn": "application_name=linked"}
                if dialect == "postgres"
                else {"database": ":memory:"}
            ),
        )
        app = source.packages().package("app", sqlschema=schema, sqlprefix=False)
        suffix = dtype.lower()
        for name in ("twig", "folder") if reverse else ("folder", "twig"):
            if name == "folder":
                master = app.table(
                    name, pkey="code", name_long="Folder", sqlname="folder_" + suffix
                )
                master.column(
                    "code", dtype=dtype, **({"size": "12"} if dtype == "A" else {})
                )
                master.column("title", dtype="T")
            else:
                tree = app.table(
                    name, pkey="id", name_long="Twig", sqlname="twig_" + suffix
                )
                tree.column("id", dtype="A", size="22")
                tree.column("title", dtype="T")
                opts = tree.options()
                opts.hierarchical(
                    columns="title,pkey" if root else "pkey",
                    linked_to="app.folder" if qualified else "folder",
                    root_id=root,
                    virtual_roots=root,
                    caption_field="title",
                )
                if counter:
                    opts.counter(field="position_no")
        sources = cfg.source.to_tytx(), prepare_source(cfg).source.to_tytx()
        db = AsqueelDb(cfg)
        db.compiler.context_class = _TreeContext
        try:
            cases = [
                query(db, "twig", "*", order_by="$id"),
                query(db, "folder", "*", order_by="$code"),
                query(
                    db,
                    "twig",
                    "$id,$folder_code,@folder_code.title AS folder_title,$child_count,@parent_id.title AS parent_title",
                ),
                query(
                    db,
                    "folder",
                    "$code,$root_twig_id,@root_twig_id.title AS root_title,@twigs.count() AS members",
                    order_by="$code",
                ),
                query(
                    db,
                    "twig",
                    "$id,@folder_code.@root_twig_id.title AS first_title",
                    where="$id<>:omit",
                    sqlparams={"omit": "a"},
                    order_by="$id DESC",
                ),
            ]
        finally:
            db.close()
        for prepared, src in enumerate(sources):
            yield {
                "source": src,
                "prepared": bool(prepared),
                "dtype": dtype,
                "dialect": dialect,
                "options": dict(zip(FLAGS, bits, strict=True)),
                "cases": cases,
            }


def invalid_models(dialect):
    for variant in ("absent", "virtual", "no_key"):
        cfg = SqlDatabaseConfig()
        app = cfg.source.db("invalid", implementation=dialect).packages().package("app")
        items = app.table("items", pkey="id")
        items.column("id", dtype="A", size="22")
        items.options().hierarchical(linked_to="folder")
        if variant != "absent":
            folder = app.table(
                "folder", **({"pkey": "code"} if variant == "virtual" else {})
            )
            folder.column("title", dtype="T")
            if variant == "virtual":
                folder.formulaColumn("code", sql_formula="1")
        try:
            prepare_source(cfg)
        except ValueError as exc:
            yield {"source": cfg.source.to_tytx(), "errors": [str(exc)]}
        else:
            raise AssertionError(variant)


def populate(cur, dialect):
    create = "CREATE TEMP TABLE" if dialect == "postgres" else "CREATE TABLE"
    for dtype in TYPES:
        key = {"A": "varchar(12)", "serial": "bigint", "serial4": "int"}[dtype]
        suffix = dtype.lower()
        cur.execute(
            f"{create} folder_{suffix}(code {key} primary key,title varchar(12),root_twig_id varchar(22))"
        )
        cur.execute(
            f"INSERT INTO folder_{suffix} VALUES ('3','Empty',NULL),('1','Documents','a'),('2','Spare',NULL)"
        )
        cur.execute(f"""{create} twig_{suffix}(id varchar(22) primary key,title varchar(12),parent_id varchar(22),root_id varchar(22),_virtual_node int,folder_code {key},
           hierarchical_pkey varchar(22),_parent_h_pkey varchar(22),hierarchical_title varchar(22),_parent_h_title varchar(22),
           position_no int,_h_count varchar(8),_parent_h_count varchar(8))""")
        cur.execute(f"""INSERT INTO twig_{suffix} VALUES
           ('b','Apple','a','a',0,'1','a/b','a','Z/A','Z',2,'3','4'),
           ('a','Zebra',NULL,'a',0,'1','a',NULL,'Z',NULL,1,'4',NULL),
           ('d','Pear',NULL,NULL,1,NULL,'d',NULL,'P',NULL,3,'1',NULL),
           ('c','Banana',NULL,'c',0,'2','c',NULL,'B',NULL,4,'2',NULL)""")


def check(fixture, i, result):
    cols, rows = result

    def key(n):
        return str(n) if fixture["dtype"] == "A" else n

    if i < 2:
        names = [name for name, _ in cols]
        field = "folder_code" if i == 0 else "root_twig_id"
        assert names.count(field) == 1
        values = [r[names.index(field)] for r in rows]
        assert values == (
            [key(1), key(1), key(2), None] if i == 0 else ["a", None, None]
        )
    elif i == 2:
        records = {
            "a": ("a", key(1), "Documents", 1, None),
            "b": ("b", key(1), "Documents", 0, "Zebra"),
            "c": ("c", key(2), "Spare", 0, None),
            "d": ("d", None, None, 0, None),
        }
        order = (
            "dcba"
            if fixture["options"]["counter"]
            else ("cdab" if fixture["options"]["root"] else "abcd")
        )
        assert rows == [records[k] for k in order], (fixture["options"], rows)
    elif i == 3:
        assert rows == [
            (key(1), "a", "Zebra", 2),
            (key(2), None, None, 1),
            (key(3), None, None, 0),
        ]
    else:
        assert rows == [("d", None), ("c", None), ("b", "Zebra")]


def run(dialect):
    return compare(dialect, fixtures, invalid_models, populate, check, (480, 3))


if __name__ == "__main__":
    report = {}
    for engine in ("postgres", "sqlite", *sys.argv[1:]):
        report[engine] = run(engine)
        print(engine, "480 linked hierarchy reads, 3 rejected models", flush=True)
        if path := os.environ.get("ASQUEEL_LINK_REPORT"):
            Path(path).write_text(json.dumps(report, indent=2))
