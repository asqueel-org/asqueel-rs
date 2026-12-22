"""Model schema precedence using homonymous tables with different data."""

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


def models(dialect, default, alternate, physical, *, explicit=False):
    cfg = SqlDatabaseConfig()
    root = cfg.source.db("schemas", implementation=dialect)
    root.connection(
        "main",
        **(
            {"dsn": "application_name=schemas"}
            if dialect == "postgres"
            else {"database": ":memory:"}
        ),
    )
    packages = root.packages()
    app = packages.package(
        "app", sqlprefix=False, **({"sqlschema": default} if explicit else {})
    )
    other = packages.package("other", sqlschema=alternate, sqlprefix=False)
    for pkg, name, options in [
        (app, "items", {}),
        (other, "items", {}),
        (other, "override", {"sqlschema": default}),
    ]:
        table = pkg.table(name, sqlname=physical, pkey="id", **options)
        table.column("id", dtype="L")
        table.column("amount", dtype="L")
        if pkg is app:
            table.column("parent_id", dtype="L").relation("other.items.id")
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = [
            query(
                db,
                table,
                columns,
                where="$id>:cut",
                sqlparams={"cut": 0},
                order_by="$id",
            )
            for table, columns in [
                ("app.items", "$id,$amount,@parent_id.amount AS peer"),
                ("other.items", "$id,$amount"),
                ("other.override", "$id,$amount"),
            ]
        ]
        return [
            {
                "source": m.source.to_tytx(),
                "prepared": bool(i),
                "dialect": dialect,
                "cases": cases,
            }
            for i, m in enumerate((cfg, prepare_source(cfg)))
        ]
    finally:
        db.close()


def run(dialect):
    default = {"sqlite": "main", "mssql": "dbo"}.get(dialect, "public")
    alternate = "asq_" + uuid.uuid4().hex
    physical = "node_" + uuid.uuid4().hex
    results = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "plans.json"
        path.with_name("schema").write_text(alternate)
        path.write_text(json.dumps(models(dialect, default, alternate, physical)))
        plans = compile_plans(path)
        with database(dialect, tmp) as db, closing(db.cursor()) as c:
            if dialect == "sqlite":
                c.execute(f"ATTACH DATABASE ':memory:' AS {alternate}")
            elif dialect != "mysql":
                c.execute(f'CREATE SCHEMA "{alternate}"')
            if dialect == "mssql":
                import pymssql

                c.execute(
                    "SELECT SCHEMA_ID(N'public'), DATABASE_PRINCIPAL_ID(N'public'), SCHEMA_NAME()"
                )
                assert c.fetchone() == (None, 0, "dbo")
                controls = models(dialect, default, alternate, physical, explicit=True)
            if dialect in ("mysql", "duckdb"):
                c.execute('CREATE SCHEMA "public"')
            try:
                for schema, amount in [(default, 7), (alternate, 90)]:
                    name = f'"{schema}"."{physical}"'
                    c.execute(
                        f"CREATE TABLE {name}(id int PRIMARY KEY,amount int NULL,parent_id int NULL)"
                    )
                    c.execute(f"INSERT INTO {name} VALUES(2,NULL,NULL),(1,{amount},1)")
                for model in plans:
                    for case, expected in zip(
                        model["cases"],
                        [
                            [(1, 7, 90), (2, None, None)],
                            [(1, 90), (2, None)],
                            [(1, 7), (2, None)],
                        ],
                        strict=True,
                    ):
                        rust, ref = case["rust"], case["python"]
                        for k in ("inputs", "params", "metadata"):
                            assert rust[k] == ref[k]
                        actual = read(c, rust, dialect)
                        assert actual[1] == expected
                        reference_error = None
                        try:
                            peer = read(c, ref, dialect)
                        except Exception as exc:
                            if (
                                dialect != "mssql"
                                or case["table"] != "app.items"
                                or not isinstance(exc, pymssql.Error)
                            ):
                                raise
                            assert exc.args[0] == 208 and f"public.{physical}" in str(
                                exc
                            )
                            reference_error = 208
                            # Compare with an independent Python compilation declaring
                            # dbo explicitly. Preserve the implicit reference error.
                            ref = controls[int(model["prepared"])]["cases"][0]["python"]
                            for k in ("inputs", "params", "metadata"):
                                assert rust[k] == ref[k]
                            peer = read(c, ref, dialect)
                        assert actual == peer
                        for schema in (default, alternate):
                            name = f'"{schema}"."{physical}"'
                            assert rust["sql"].count(name) == ref["sql"].count(name)
                        results.append(
                            {
                                "table": case["table"],
                                "prepared": model["prepared"],
                                "columns": actual[0],
                                "rows": actual[1],
                                "sql": rust["sql"],
                                "params": rust["params"],
                                "reference_error": reference_error,
                                "reference_sql": case["python"]["sql"],
                            }
                        )
            finally:
                if dialect == "mysql":
                    c.execute('DROP DATABASE "public"')
    assert len(results) == 6
    return results


if __name__ == "__main__":
    report = {d: run(d) for d in ("postgres", "sqlite", *sys.argv[1:])}
    if path := os.getenv("ASQUEEL_SCHEMA_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2))
    print(len(report), "engines, six Rust schema reads each")
