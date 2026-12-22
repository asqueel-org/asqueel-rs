"""Generate fresh SQLite and PostgreSQL macro plans from the sibling Python compiler."""

import json
import os
import re
import subprocess
from pathlib import Path
from tempfile import TemporaryDirectory

from asqueel import AsqueelDb, SqlDatabaseConfig

ROOT = Path(__file__).resolve().parents[1]
LABEL = "#TEMPLATE('${n} - ${s}', $name AS n, @parent_id.name AS s)"
DATA = """CREATE TABLE person(id INTEGER PRIMARY KEY, name TEXT, parent_id INTEGER, payload TEXT)"""
VALUES = """INSERT INTO person VALUES
(1,'Ada',NULL,'<GenRoBag><value>hello</value><sub><x>one</x></sub></GenRoBag>'),
(2,'Bea',1,NULL),(3,NULL,1,'<a>first</a><b>second</b>')"""


def model(dialect):
    config = SqlDatabaseConfig()
    root = config.source.db("macros", implementation=dialect)
    if dialect == "postgres":
        root.connection("main", dsn="application_name=macro_parity")
    else:
        root.connection("main", database=":memory:")
    pkg = root.packages().package(
        "app", sqlschema="main" if dialect == "sqlite" else "pg_temp", sqlprefix=False
    )
    t = pkg.table("person", pkey="id")
    t.column("id", dtype="I")
    t.column("name", dtype="T")
    t.column("parent_id", dtype="I").relation("app.person.id")
    t.column("payload", dtype="X")
    t.formulaColumn("successor", "$id+1")
    t.formulaColumn("indirect", "#THIS.successor")
    t.formulaColumn("double_id", "$id * 2", dtype="I")
    t.formulaColumn("parent_name", "#THIS.@parent_id.name", dtype="T")
    t.formulaColumn("computed", "#THIS.double_id + #THIS.id", dtype="I")
    t.formulaColumn("label", LABEL, dtype="T")
    t.formulaColumn("who", "#ENV(user)", dtype="T")
    t.formulaColumn("nick", "#ENV(nick,user)", dtype="T")
    t.formulaColumn("tags", "#ENV(tags)", dtype="T")
    child = dict(table="app.person", where="$parent_id=#THIS.id")
    t.formulaColumn("present", exists=child, dtype="B")
    t.formulaColumn(
        "both",
        "#big AND #total > 1",
        exists_big=child,
        select_total=dict(child, columns="SUM($id)"),
        dtype="B",
    )
    t.formulaColumn(
        "ranked", select=dict(child, columns="$name", order_by="$id", limit=1)
    )
    t.formulaColumn(
        "correlated",
        select=dict(child, columns="COUNT(*)", where="$id=#THIS.double_id"),
    )
    t.formulaColumn(
        "scoped",
        "COALESCE(#a,0)+COALESCE(#b,0)",
        **{
            "select_" + key: dict(
                child,
                columns="SUM($id)",
                where="$parent_id=#THIS.id AND $id>:cut",
                sqlparams={"cut": cut},
            )
            for key, cut in [("a", 1), ("b", 2)]
        },
    )
    db = AsqueelDb(config)
    if dialect == "sqlite":
        db = db.open()
    db.currentEnv.update(user="O'Neil", tags=["a", True, None])
    return db


def reference(dialect):
    db = model(dialect)
    try:
        table = db.table("app.person")
        cases = []
        for columns, opts in [
            ("$parent_name,$computed,$correlated", {}),
            ("@parent_id.computed,@parent_id.parent_name", {}),
            ("$who,$nick,$tags", {}),
            ("$label", {}),
            ("$indirect", {}),
            ("#BAG(payload)", {}),
            ("#BAG($payload) as doc", {}),
            ("#TEMPLATE('${n}', $name AS n)", {}),
            ("$id,#TEMPLATE('a ${x}', $name AS x) as tag", {}),
            (
                "#TEMPLATE('${i}: ${n}', $id AS i, $name AS n) AS tag",
                dict(
                    where="#TEMPLATE('${n}!', $name AS n) = :value",
                    sqlparams={"value": "Ada!"},
                    order_by="#TEMPLATE('${s}', $name AS s)",
                ),
            ),
            ("#TEMPLATE('$$ it''s ${n}', $name AS n) AS tag", {}),
            ("#TEMPLATE('${n}', COALESCE($name,'(none)') AS n) AS tag", {}),
            (
                "#TEMPLATE('${n}', $name AS n) AS name_label,COUNT(*) AS n",
                dict(
                    group_by="#TEMPLATE('${n}', $name AS n)",
                    having="#TEMPLATE('${n}', $name AS n) IS NOT NULL",
                ),
            ),
            ("$present,$both,$ranked", {}),
            ("$scoped", dict(where="$id>=:s1_cut", sqlparams={"s1_cut": 1})),
            ("$id,#BAG($payload) AS doc", dict(order_by="$id")),
            ("$id,#BAGCOLS($payload)", dict(order_by="$id")),
        ]:
            plan = table.query(columns, **opts).compiled
            sql = (
                re.sub(r"%\((\w+)\)s", r":\1", plan.sql)
                if dialect == "postgres"
                else plan.sql
            )
            cases.append(
                dict(
                    columns=columns,
                    **opts,
                    sql=sql,
                    params=dict(plan.params),
                    inputs=plan.input_parameters,
                    keys=plan.environment_keys,
                    bags=plan.evaluateBagColumns,
                )
            )
        if dialect == "sqlite":
            db.execute(DATA).close()
            db.execute(VALUES).close()
            db.commit()
            for case in cases[-2:]:
                rows = table.query(case["columns"], order_by="$id").fetch()
                field, spread = case["bags"][0]
                case["rows"] = [
                    {key: row[key] for key in row.keys() if key != "id"}
                    if spread
                    else dict(row[field].get_leaves())
                    for row in rows
                ]
        for columns, where in [
            ("#TEMPLATE('${a}', $id AS b)", None),
            ("#TEMPLATE('${a}', $id AS a, $name AS b)", None),
            ("#TEMPLATE('${a}', $name)", None),
            ("#TEMPLATE('${a}', $name AS a, $id AS a)", None),
            ("#TEMPLATE($name AS a)", None),
            ("#TEMPLATE('${a}', $name AS a", None),
            ("#TEMPLATE('$', $name AS n)", None),
            ("#BAG(@parent_id.payload)", None),
            ("$id", "#PREF(company)"),
            ("$id", "#BAG($payload)"),
            ("$id", "#BAGCOLS($payload)"),
            ("$id", "#ENV(user)"),
        ]:
            try:
                table.query(columns, where=where).compiled
            except ValueError as exc:
                cases.append(dict(columns=columns, where=where, error=str(exc)))
            else:
                raise AssertionError((columns, where))
        return cases
    finally:
        db.close()


if __name__ == "__main__":
    with TemporaryDirectory() as tmp:
        path = Path(tmp) / "macros.json"
        path.write_text(json.dumps({d: reference(d) for d in ("sqlite", "postgres")}))
        subprocess.run(
            [
                "cargo",
                "test",
                "--offline",
                "--test",
                "macros",
                "python_macro_plans",
                "--",
                "--ignored",
            ],
            cwd=ROOT,
            check=True,
            env={**os.environ, "ASQUEEL_MACROS": str(path)},
        )
