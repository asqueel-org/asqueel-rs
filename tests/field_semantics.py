"""Model attributes that affect field resolution, values and output columns."""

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

FLAGS = ("descriptive", "custom", "unique")


def source(dialect, schema, bits, folder, *, collections=()):
    descriptive, custom, unique = bits
    cfg = SqlDatabaseConfig()
    labels = (
        {"name_long": "Records", "name_short": "Rec", "comment": "Field check"}
        if descriptive
        else {}
    )
    db = cfg.source.db("fields", implementation=dialect, **labels)
    main = db.connection(
        "main",
        **(
            {"dsn": "application_name=fields"}
            if dialect == "postgres"
            else {"database": ":memory:"}
        ),
    )
    if descriptive and dialect == "postgres":
        main.options().driver(
            application_name="field_reads",
            connect_timeout=3,
            sslmode="prefer",
            options="-c timezone=UTC",
        )
        db.extensions().extension("pg_trgm", **labels)
    if descriptive and dialect == "sqlite":
        main.options().driver(timeout=2, cached_statements=32, foreignKeys=True)
    package = db.packages(**({"path": folder} if descriptive else {})).package(
        "app", sqlschema=schema, sqlprefix=False, **labels
    )
    t = package.table("items", pkey="id")
    t.column("id", dtype="L")
    t.column("title", dtype="T")
    t.column("details", dtype="X")
    meta = dict(labels, group="summary") if descriptive else {}
    t.compositeColumn("pair", columns="title,id", unique=unique, **meta)
    t.pyColumn(
        "computed",
        required_columns=["id", "title"] if custom else "id,title",
        static=False,
        dtype="T",
        **({"method": "calc"} if custom else {"py_method": "calc"}),
        **meta,
    )
    t.bagItemColumn(
        "shade", bagcolumn="$details", itempath="color?shade", dtype="T", **meta
    )
    child = {"table": "app.sale", "where": "$owner=#THIS.id"}
    t.subQueryColumn("maximum", query=child, aggr="max($amount)", dtype="L", **meta)
    t.subQueryColumn(
        "scaled",
        query=dict(child, columns="SUM($amount * :factor)"),
        var_factor=3,
        dtype="L",
        **meta,
    )
    t.subQueryColumn(
        "entries",
        query=dict(child, columns="$id,$amount", order_by="$id DESC", limit=2),
        mode="json",
        **meta,
    )
    for name, columns, order in collections:
        t.subQueryColumn(
            name,
            query=dict(child, columns=columns, order_by=order, limit=2),
            mode="json",
        )
    t.virtualRelation(
        "chosen", relation="@sales", order_by="$amount DESC", limit=1, **labels
    )
    t.virtualRelation(
        "single",
        table="app.sale",
        condition="$owner=:var_owner AND $id=10",
        var_owner="$id",
        one_one=True,
        **labels,
    )
    t.virtualRelation(
        "filtered",
        relation="@sales",
        condition="$amount>:ask_min",
        ask={"fields": [{"name": "min", "dtype": "N"}]},
        **labels,
    )
    if custom:
        t.constraints().constraint(
            name="positive", constraint_type="CHECK", check_clause="id > 0"
        )
        t.constraints().constraint(
            name="distinct_title", constraint_type="UNIQUE", columns="title"
        )
        t.indexes().index(
            columns={"title": "DESC", "id": None},
            name="idx_title",
            unique=False,
            method="btree",
            where="id > 0",
            tablespace="pg_default",
            with_options={"fillfactor": 80},
            opclasses={"title": "text_pattern_ops"},
        )
    sale = package.table("sale", pkey="id")
    sale.column("id", dtype="L")
    sale.column("owner", dtype="L").relation(
        "app.items.id",
        relation_name="sales",
        **(
            {
                "foreign_key": True,
                "deferred": True,
                "indexed": False,
                "onDelete_sql": "cascade",
                "onUpdate_sql": "cascade",
                "constraint_name": "sale_fk",
                "one_name": "Item",
                "many_name": "Sales",
                "one_group": "item",
                "many_group": "sales",
                "many_order_by": "$id DESC",
                "eager_one": False,
                "eager_many": False,
            }
            if custom
            else {}
        ),
    )
    sale.column("amount", dtype="L")
    return cfg


def fixtures(dialect, schema):
    for bits in itertools.product((False, True), repeat=len(FLAGS)):
        with tempfile.TemporaryDirectory() as folder:
            cfg = source(dialect, schema, bits, folder)
            db = AsqueelDb(cfg)
        sources = cfg.source.to_tytx(), prepare_source(cfg).source.to_tytx()
        db.compiler.context_class = _TreeContext
        try:
            cases = []
            for key, table, columns in [
                ("physical", "items", "*"),
                ("subqueries", "items", "$id,$maximum,$scaled"),
                (
                    "selection",
                    "items",
                    "$id,@chosen.id AS chosen_id,@single.amount AS single_amount",
                ),
                ("composite", "items", "$id,$pair"),
                ("related", "sale", "$id,@owner.pair AS item_pair"),
                ("bag", "items", "$id,$shade"),
                ("legacy", "items", "$id,$entries"),
                (
                    "ordered_json",
                    "items",
                    "$id,@sales.order_by('$amount DESC,$id DESC').aggregate(to_json($id AS __asqueel_order) AS ordered_ids)",
                ),
                (
                    "ordered_join",
                    "items",
                    "$id,@sales.order_by('$amount DESC,$id DESC').aggregate(join($id,',') AS joined_ids)",
                ),
                ("computed", "items", "$computed"),
                ("interactive", "items", "$id,@filtered.count() AS n"),
                ("unknown", "items", "$missing"),
            ]:
                try:
                    case = query(db, table, columns, order_by="$id")
                except (ValueError, NotImplementedError) as exc:
                    case = {
                        "table": "app." + table,
                        "columns": columns,
                        "order_by": "$id",
                        "python": {"error": str(exc)},
                    }
                case["key"] = key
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


def populate(cur, dialect):
    create = "CREATE TEMP TABLE" if dialect == "postgres" else "CREATE TABLE"
    cur.execute(
        create + " items(id int primary key,title varchar(50),details varchar(120))"
    )
    cur.execute(create + " sale(id int primary key,owner int,amount int)")
    cur.execute(
        """INSERT INTO items VALUES (1,'Ada','<GenRoBag><color shade="red">R</color></GenRoBag>'),(2,NULL,NULL),(3,'Zoë','<GenRoBag/>')"""
    )
    cur.execute(
        "INSERT INTO sale VALUES (11,1,7),(10,1,4),(12,1,7),(13,2,NULL),(14,NULL,8)"
    )


EXPECTED = {
    "ordered_json": [
        (1, [{"__asqueel_order": i} for i in [12, 11, 10]]),
        (2, [{"__asqueel_order": 13}]),
        (3, []),
    ],
    "ordered_join": [(1, "12,11,10"), (2, "13"), (3, "")],
    "physical": [(1, "Ada"), (2, None), (3, "Zoë")],
    "subqueries": [(1, 7, 54), (2, None, None), (3, None, None)],
    "selection": [(1, 12, 4), (2, 13, None), (3, None, None)],
    "composite": [(1, '["Ada", 1]'), (2, None), (3, '["Zoë", 3]')],
    "related": [(i, '["Ada", 1]') for i in (10, 11, 12)] + [(13, None), (14, None)],
    "bag": [(1, "red"), (2, None), (3, None)],
    "legacy": [
        (1, [{"id": 12, "amount": 7}, {"id": 11, "amount": 7}]),
        (2, [{"id": 13, "amount": None}]),
        (3, None),
    ],
}


def run(dialect):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "plans.json"
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        (path.parent / "schema").write_text(schema)
        path.write_text(json.dumps(list(fixtures(dialect, schema))))
        plans = compile_plans(path)
        results = []
        with database(dialect, tmp) as db, closing(db.cursor()) as cursor:
            populate(cursor, dialect)
            for f in plans:
                profile = {k: v for k, v in f.items() if k not in ("source", "cases")}
                for case in f["cases"]:
                    key = case["key"]
                    ref, rust = case["python"], case["rust"]
                    supported = (
                        key in EXPECTED
                        and (key != "bag" or dialect == "postgres")
                        and (key != "legacy" or dialect in ("postgres", "duckdb"))
                    )
                    if key.startswith("ordered_"):
                        supported = dialect not in ("mysql", "mssql")
                    assert supported == ("error" not in ref), (key, ref)
                    if "error" in ref:
                        assert rust == ref, (key, ref, rust)
                        results.append(dict(profile, case=key, error=ref["error"]))
                        continue
                    for k in ("metadata", "inputs", "params"):
                        assert ref[k] == rust.get(k), (profile, key, k, ref[k], rust)
                    actual = read(cursor, rust, dialect)
                    rows = [tuple(row) for row in actual[1]]
                    if key in ("legacy", "ordered_json") and dialect in (
                        "duckdb",
                        "sqlite",
                    ):
                        rows = [
                            (i, json.loads(v) if isinstance(v, str) else v)
                            for i, v in rows
                        ]
                    assert rows == EXPECTED[key], (profile, key, rows)
                    reference_error = None
                    try:
                        expected = read(cursor, ref, dialect)
                    except Exception as exc:
                        if (
                            dialect != "mssql"
                            or key not in ("composite", "related")
                            or "||" not in ref["sql"]
                        ):
                            raise
                        import pymssql

                        if (
                            not isinstance(exc, pymssql.ProgrammingError)
                            or exc.args[0] != 102
                            or "near '|'" not in str(exc)
                        ):
                            raise
                        assert [c[0] for c in actual[0]] == [
                            "id",
                            "pair" if key == "composite" else "item_pair",
                        ]
                        reference_error = "102: incorrect syntax near '|'"
                    else:
                        if (
                            dialect == "duckdb"
                            and key == "legacy"
                            and actual != expected
                        ):
                            assert actual[0] == expected[0]
                            assert actual[1][1:] == expected[1][1:]
                            owner, payload = expected[1][0]
                            assert owner == 1 and json.loads(payload) == list(
                                reversed(EXPECTED[key][0][1])
                            )
                            reference_error = (
                                "Python list order [11,12] instead of [12,11]"
                            )
                        else:
                            assert actual == expected, (profile, key, actual, expected)
                    results.append(
                        dict(
                            profile,
                            case=key,
                            reference_error=reference_error,
                            columns=actual[0],
                            rows=actual[1],
                            metadata=rust["metadata"],
                            inputs=rust["inputs"],
                            params=rust["params"],
                        )
                    )
            if dialect == "postgres":
                db.rollback()
        assert len(results) == 192
        return results


if __name__ == "__main__":
    report = {}
    for engine in ("postgres", "sqlite", *sys.argv[1:]):
        report[engine] = run(engine)
        print(engine, len(report[engine]), "field cases", flush=True)
        if path := os.environ.get("ASQUEEL_FIELD_REPORT"):
            Path(path).write_text(json.dumps(report, indent=2, default=str))
