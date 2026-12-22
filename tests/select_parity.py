"""Generate plans and execute the Python reference on the same fixtures as Rust."""

import json
import os
import re
import sqlite3
import subprocess
import tempfile
from pathlib import Path

from asqueel import AsqueelDb, SqlDatabaseConfig

DATA = """
CREATE TABLE person(id INTEGER PRIMARY KEY, parent_id INTEGER, deleted INTEGER, code INTEGER, low INTEGER, high INTEGER);
INSERT INTO person VALUES (1,NULL,NULL,10,5,9),(2,NULL,NULL,11,9,NULL),
    (6,1,NULL,10,100,101),(7,1,NULL,11,100,101),(8,1,NULL,10,100,101),
    (9,1,NULL,11,100,101),(10,1,NULL,10,100,101),(11,1,NULL,10,100,101);
"""
CHILD = {
    "table": "app.person",
    "where": "$parent_id=#THIS.id",
    "columns": "SUM($id*:coef)",
    "sqlparams": {"coef": 5},
}
FILTER = "$parent_id=#THIS.id AND $id>:coef"
FORMULAS = {
    "weighted": {"select": CHILD},
    "filtered": {"select": dict(CHILD, where=FILTER)},
    "qualified": {"select": dict(CHILD, columns="SUM($id)", having="COUNT(*)>:coef")},
    "inherited": {
        "var_coef": 8,
        "select": {"table": "app.person", "columns": "SUM($id)", "where": FILTER},
    },
    "ordered": {
        "select": dict(CHILD, columns="$id", order_by="abs($id-:coef)", limit=1)
    },
    "grouped": {"select": dict(CHILD, columns="SUM($id)", group_by="$parent_id+:coef")},
}
JOINS = {
    "parent_id": {"join_on": "$code = @parent_id.code AND @parent_id.id < :maxid"},
    "low": {"cnd": "$code = @low.code AND @low.id < 3"},
    "high": {"between": "$id;@high.low;@high.high"},
}
CASES = [
    {"columns": "$pkey,$pkey+1 AS next_key", "where": "$pkey>7", "order_by": "$pkey"},
    {"base": "$id,$low,$code", "columns": "$id,@low.id AS owner", "order_by": "$id"},
    {"base": "$id,$high", "columns": "$id,@high.id AS owner", "order_by": "$id"},
    {
        "columns": "$id,@app_person_ref.aggregate(sum($id * 2 + 1) AS score)",
        "order_by": "$id",
    },
    {
        "columns": "$id,$weighted,$filtered,$qualified,$inherited",
        "where": "$id=1",
        "sqlparams": {"coef": 99},
    },
    {
        "columns": "$id AS key_id",
        "order_by": "key_id DESC",
        "rowidx": True,
        "offset": 2,
    },
    {"columns": "$code", "distinct": True, "rowidx": True, "order_by": "$code"},
    {
        "columns": "$code,count(*) AS n",
        "group_by": "$code",
        "rowidx": True,
        "order_by": "n DESC",
    },
    {"columns": '@low.id AS "Owner No",abs(@low.id+1)', "order_by": "$id"},
    {"columns": "$id,@app_person_ref.aggregate(count() AS n)", "order_by": "$id"},
    {"columns": "$id", "order_by": "$id", "offset": 3},
    {"columns": "$id", "order_by": "$id", "limit": 2, "offset": 1},
    {"columns": "$id", "order_by": "$id", "limit": 0, "offset": 0},
    {
        "columns": "$code",
        "distinct": True,
        "order_by": "$code",
        "exclude_logical_deleted": "mark",
    },
    {"columns": "$code", "addPkeyColumn": True, "order_by": "$id"},
    {"columns": "*", "order_by": "$id", "for_update": True},
    {
        "columns": "$id",
        "count": True,
        "exclude_logical_deleted": "mark",
        "order_by": "$id",
    },
    {"columns": "$id", "count": True, "where": "$id>:cut", "sqlparams": {"cut": 6}},
    {"columns": "$id", "count": True, "group_by": "$code", "order_by": "$id"},
    {"columns": "$code", "count": True, "distinct": True, "order_by": "$code"},
    {
        "columns": "$id,@parent_id.id AS owner",
        "sqlparams": {"maxid": 3},
        "order_by": "$id",
    },
    {"columns": "$id,@low.id AS owner", "order_by": "$id"},
    {"columns": "$id,@high.id AS owner", "order_by": "$id"},
    {"columns": "$id,@ref.id AS owner", "order_by": "$id"},
    {"columns": "$id,@low.@high.id AS owner", "order_by": "$id"},
    *(
        {"columns": "$" + name, "where": "$id=1", "sqlparams": {"coef": 99}}
        for name in FORMULAS
    ),
    {
        "columns": "$weighted,$inherited,CAST(:coef AS INTEGER) AS outer_coef",
        "where": "$id=1",
        "sqlparams": {"coef": 99, "s1_coef": 100},
    },
    {
        "columns": "$id",
        "group_by": "$id",
        "exclude_logical_deleted": "mark",
        "order_by": "$id",
    },
    {
        "columns": "$id",
        "group_by": "*",
        "exclude_logical_deleted": "mark",
        "order_by": "$id",
    },
    {"columns": "$id+1 AS plus", "order_by": "abs($id) DESC"},
    {
        "columns": "$id, $id * :v + 1 AS computed",
        "sqlparams": {"v": 2},
        "order_by": "$id DESC NULLS LAST",
    },
    {"columns": "CASE WHEN $id>6 THEN $id ELSE 0 END AS result", "order_by": "$id"},
]


def reference(dialect):
    cfg = SqlDatabaseConfig()
    root = cfg.source.db("parity", implementation=dialect)
    if dialect == "postgres":
        root.connection("main", dsn="application_name=select_parity")
    else:
        root.connection("main", database=":memory:")
    pkg = root.packages().package(
        "app", sqlschema="main" if dialect == "sqlite" else "pg_temp", sqlprefix=False
    )
    t = pkg.table("person", pkey="id", logicalDeletionField="deleted")
    for field in ("id", "parent_id", "deleted", "code", "low", "high"):
        col = t.column(field, dtype="I")
        if field in JOINS:
            col.relation("app.person.id", **JOINS[field])
    t.compositeColumn("pair", columns="id,code")
    t.compositeColumn("ref", columns="parent_id,code").relation("app.person.pair")
    for name, attrs in FORMULAS.items():
        t.formulaColumn(name, **attrs)
    db = AsqueelDb(cfg)
    if os.getenv("ASQUEEL_RAW_SQL") == "1":
        from asqueel.compiler import _TreeContext
        db.compiler.context_class = _TreeContext
    table = db.table("app.person")
    con = sqlite3.connect(":memory:")
    con.executescript(DATA)
    pg = None
    if dialect == "postgres" and os.getenv("ASQUEEL_TEST_DSN"):
        import psycopg

        pg = psycopg.connect(os.environ["ASQUEEL_TEST_DSN"])
        pg.execute(
            DATA.replace("CREATE TABLE", "CREATE TEMP TABLE").replace(
                "INSERT INTO person", "INSERT INTO pg_temp.person"
            )
        )
    cases = []
    cases_for_dialect = CASES.copy()
    if dialect == "postgres":
        cases_for_dialect.extend(
            {
                "columns": "$id",
                "for_update": mode,
                "order_by": "$id",
                "limit": 2,
                "offset": 1,
            }
            for mode in ("NOWAIT", "SKIP LOCKED")
        )
    errors = [
        {"columns": "$id", "distinct": True, "for_update": True},
        {"columns": "$id", "group_by": "$id", "for_update": True},
        {"columns": "$id", "for_update": "UNKNOWN"},
        {"columns": "$id", "offset": -1},
        # 0.10.12: a flattened relation token is not a column name.
        {"columns": "$id,$_low_id AS other", "order_by": "@low.id,$id"},
    ]
    if dialect == "sqlite":
        errors.append({"columns": "$id", "for_update": "NOWAIT"})
    errors.extend(opts for opts in cases_for_dialect if opts.get("rowidx"))
    cases_for_dialect = [opts for opts in cases_for_dialect if not opts.get("rowidx")]
    for opts in errors:
        try:
            db.compiler.select("app.person", **opts)
        except (ValueError, NotImplementedError) as error:
            cases.append({"options": opts, "error": str(error)})
        else:
            raise AssertionError(opts)
    for opts in cases_for_dialect:
        params = opts.copy()
        count = params.pop("count", False)
        if count:
            plan = db.compiler.count("app.person", **params)
        elif base := params.pop("base", None):
            plan = table.query(base).query(**params).compiled
        else:
            plan = table.query(**params).compiled
        case = {
            "options": opts,
            "sql": re.sub(r"%\((\w+)\)s", r":\1", plan.sql),
            "params": dict(plan.params),
            "inputs": plan.input_parameters,
        }
        if dialect == "sqlite":
            case["rows"] = con.execute(plan.sql, dict(plan.params)).fetchall()
        elif pg:
            case["rows"] = pg.execute(plan.sql, dict(plan.params)).fetchall()
        cases.append(case)
    if pg:
        pg.close()
    con.close()
    db.close()
    print(
        dialect,
        len(cases) - len(errors),
        "plans,",
        len(errors),
        "errors,",
        sum("rows" in c for c in cases),
        "result sets",
        flush=True,
    )
    return cases


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "plans.json"
        path.write_text(
            json.dumps(
                {
                    "data": DATA,
                    "formulas": FORMULAS,
                    "joins": JOINS,
                    "sqlite": reference("sqlite"),
                    "postgres": reference("postgres"),
                }
            )
        )
        subprocess.run(
            [
                "cargo",
                "test",
                "--offline",
                "--test",
                "select_parity",
                "--",
                "--ignored",
            ],
            cwd=Path(__file__).resolve().parents[1],
            env=dict(os.environ, ASQUEEL_SELECT=str(path)),
            check=True,
        )
