"""Physical naming and cross-package reads on disposable databases."""

import hashlib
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
from option_parity import compile_case, compile_plans, database, read


def profiles():
    for prefix, flags in itertools.product(
        (True, False, "custom"), itertools.product((False, True), repeat=7)
    ):
        yield prefix, flags, None
    # Hold the non-structural options fixed so container choices and group
    # inheritance are independent of naming, archive and broadcast settings.
    for renamed, *shape in itertools.product((False, True), repeat=5):
        yield "custom", (False, False, renamed, False, False, False, False), shape


def fixtures(dialect, schema):
    for prefix, flags, shape in profiles():
        tables, columns, virtual, grouped = shape or (False,) * 4
        explicit, override, renamed, archive, broadcast, retention, conditional = flags
        cfg = SqlDatabaseConfig()
        root = cfg.source.db("reads", implementation=dialect)
        root.connection(
            "main",
            **(
                {"dsn": "application_name=model_reads"}
                if dialect == "postgres"
                else {"database": ":memory:"}
            ),
        )
        packages = root.packages()
        app = packages.package(
            "app", sqlprefix=prefix, sqlschema="absent" if override else schema
        )
        attrs = {}
        if explicit:
            attrs["sqlname"] = "records"
        if override:
            attrs["sqlschema"] = schema
        table = (app.tables() if tables else app).table("node", pkey="id", **attrs)
        physical_columns = table.columns() if columns else table

        def physical(name, renamed=renamed):
            return {"sqlname": "db_" + name} if renamed else {}

        physical_columns.column("id", dtype="L", **physical("id"))
        physical_columns.column(
            "title",
            dtype="T",
            name_long="Titolo",
            name_short="Tit",
            name_full="Titolo completo",
            print_width=20,
            group="general",
            **physical("title"),
        )
        physical_columns.column("owner", **physical("owner")).relation(
            "aux.person.id", relation_name="nodes"
        )
        virtual_columns = table.virtual_columns() if virtual else table
        virtual_columns.aliasColumn("caption", "@owner.name", name_short="Nome")
        virtual_columns.formulaColumn(
            "double_id", sql_formula="$id * 2", dtype="L", name_long="Doppio"
        )
        if shape is not None:
            virtual_columns.formulaColumn(
                "owner_count",
                sql_formula="#matching + #THIS.id",
                select_matching={
                    "table": "aux.person",
                    "columns": "COUNT(*)",
                    "where": "$id=#THIS.@owner.id",
                },
                dtype="L",
            )
        options = table.options()
        options.archive(enabled=archive)
        options.broadcast("owner", enabled=broadcast)
        options.retention(field="id", days=60, enabled=retention)
        options.enabled_when(preference="app.flag", enabled=conditional)
        person = packages.package("aux", sqlschema=schema).table("person", pkey="id")
        person.column("id", dtype="L", sqlname="person_id")
        if grouped:
            group = person.colgroup(
                "identity",
                name_long="Identità",
                name_short="ID",
                comment="Dati persona",
                col_dtype="T",
                col_size=":40",
            )
            field = group.column(
                "name", sqlname="display_name", name_long="Persona", size=":25"
            )
            assert field.get_attr("dtype") == "T" and field.get_attr("size") == ":25"
            assert field.get_attr("group") == "identity.001"
        else:
            person.column(
                "name", dtype="T", sqlname="display_name", name_long="Persona"
            )
        raw, prepared = cfg.source.to_tytx(), prepare_source(cfg).source.to_tytx()
        db = AsqueelDb(cfg)
        db.compiler.context_class = _TreeContext
        try:
            cases = [
                compile_case(db, dialect, columns="*", order_by="$id"),
                compile_case(
                    db,
                    dialect,
                    columns="$id,$title AS label,$caption,$double_id",
                    where="$id > :minimum",
                    sqlparams={"minimum": 1},
                    order_by="$id DESC",
                ),
                compile_case(
                    db, dialect, columns="@owner.name AS who,$title", order_by="$id"
                ),
            ]
            if shape is not None:
                cases.append(
                    compile_case(
                        db, dialect, columns="$id,$owner_count", order_by="$id"
                    )
                )
            try:
                compile_case(db, dialect, columns="$db_title")
            except ValueError as exc:
                assert str(exc) == "Unknown column app.node.db_title"
                cases.append(
                    {
                        "table": "app.node",
                        "columns": "$db_title",
                        "python": {"error": str(exc)},
                    }
                )
            else:
                raise AssertionError("Unexpected logical column db_title")
        finally:
            db.close()
        for i, source in enumerate((raw, prepared)):
            yield {
                "source": source,
                "dialect": dialect,
                "prepared": bool(i),
                "cases": cases,
                "containers": None
                if shape is None
                else {
                    "tables": tables,
                    "columns": columns,
                    "virtual_columns": virtual,
                    "colgroup": grouped,
                },
                "prefix": prefix,
                "explicit": explicit,
                "override": override,
                "renamed": renamed,
                "archive": archive,
                "broadcast": broadcast,
                "retention": retention,
                "enabled_when": conditional,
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
        inputs = list(fixtures(dialect, schema))
        # The Python builder canonicalizes implicit and explicit containers.
        # Keep their construction coverage distinct from Rust input diversity.
        hashes = {}
        for profile in inputs:
            shape = profile["containers"]
            if shape is None:
                continue
            source = profile["source"]
            rows = json.JSONDecoder().raw_decode(source)[0]["rows"]
            assert {"tables", "columns", "virtual_columns"} <= {row[2] for row in rows}
            (field,) = [r[4] for r in rows if r[2] == "column" and r[1] == "name"]
            assert (field.get("group") == "identity.001") == shape["colgroup"]
            if shape["colgroup"]:
                assert field["dtype"] == "T" and field["size"] == ":25"
            key = (profile["prepared"], profile["renamed"], shape["colgroup"])
            digest = hashlib.sha256(source.encode()).hexdigest()
            assert hashes.setdefault(key, digest) == digest
            profile["source_sha256"] = digest
        for prepared in (False, True):
            assert len({v for k, v in hashes.items() if k[0] == prepared}) == 4
        path.write_text(json.dumps(inputs))
        plans = compile_plans(path)
        with database(dialect, tmp) as db, closing(db.cursor()) as cursor:
            return compare(plans, dialect, cursor)


def compare(plans, dialect, cursor):
    create = "CREATE TEMP TABLE" if dialect == "postgres" else "CREATE TABLE"
    cursor.execute(
        f"{create} aux_person(person_id int primary key, display_name varchar(25))"
    )
    cursor.execute("INSERT INTO aux_person VALUES(5,'Leo'),(7,'Ada')")
    results = []
    for renamed in (False, True):
        prefix = "db_" if renamed else ""
        for name in ("app_node", "custom_node", "node", "records"):
            cursor.execute(
                f"{create} {name}({prefix}id int primary key, {prefix}title varchar(25), {prefix}owner int)"
            )
            cursor.execute(
                f"INSERT INTO {name} VALUES (3,'B',5),(1,'{name}',7),(2,NULL,NULL),(4,'B',5)"
            )
        for f in plans:
            if f["renamed"] != renamed:
                continue
            profile = {k: v for k, v in f.items() if k not in ("source", "cases")}
            target = (
                "records"
                if f["explicit"]
                else {True: "app_node", False: "node", "custom": "custom_node"}[
                    f["prefix"]
                ]
            )
            for i, case in enumerate(f["cases"]):
                ref, rust = case["python"], case["rust"]
                if "error" in ref:
                    assert ref == rust, (profile, ref, rust)
                    results.append({**profile, "error": ref["error"]})
                    continue
                for key in ("params", "inputs", "metadata"):
                    assert ref[key] == rust.get(key), (profile, i, key, ref[key], rust)
                expected = read(cursor, ref, dialect)
                actual = read(cursor, rust, dialect)
                assert actual == expected, (profile, i, actual, expected)
                rows = [
                    [(1, target, 7), (2, None, None), (3, "B", 5), (4, "B", 5)],
                    [(4, "B", "Leo", 8), (3, "B", "Leo", 6), (2, None, None, 4)],
                    [("Ada", target), (None, None), ("Leo", "B"), ("Leo", "B")],
                    [(1, 2), (2, 2), (3, 4), (4, 5)],
                ][i]
                assert actual[1] == rows, (profile, i, actual)
                results.append(
                    dict(
                        profile,
                        case=i,
                        columns=actual[0],
                        rows=rows,
                        metadata=rust["metadata"],
                        params=rust["params"],
                    )
                )
        for name in ("app_node", "custom_node", "node", "records"):
            cursor.execute(f"DROP TABLE {name}")
    for containers, count in ((False, 384), (True, 32)):
        subset = [r for r in results if (r["containers"] is not None) == containers]
        assert (
            len(subset) == count * (10 if containers else 8)
            and sum("error" in r for r in subset) == count * 2
        )
    return results


if __name__ == "__main__":
    report = {}
    for engine in ("postgres", "sqlite", *sys.argv[1:]):
        report[engine] = run(engine)
        print(engine, "2560 matching model reads, 832 matching rejections", flush=True)
        if path := os.environ.get("ASQUEEL_MODEL_REPORT"):
            Path(path).write_text(json.dumps(report, indent=2))
