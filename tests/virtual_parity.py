"""Compile one native TYTX model twice, then compare positional results."""

import json
import os
import sqlite3
import subprocess
import tempfile
from pathlib import Path

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.model_source import prepare_source
from support.result_metadata import plan_column

ROOT = Path(__file__).resolve().parents[1]
DATA = [
    "CREATE TABLE chain(id integer,fk integer,small integer,sized text)",
    "INSERT INTO chain VALUES(1,1,7,'ab')",
    "CREATE TABLE keys(id integer,k integer,s text)",
    "INSERT INTO keys VALUES(7,7,'ab')",
    "CREATE TABLE doc(id integer,title text,__del_ts timestamp,__is_draft boolean)",
    "INSERT INTO doc VALUES(1,'deleted','2024-01-01',false),(2,'ok',NULL,false),(3,'draft',NULL,true)",
    "CREATE TABLE sysrow(id text,title text,__ins_ts timestamp,__mod_ts timestamp,__del_ts timestamp,__ins_user text,__mod_user text,__syscode text)",
    "INSERT INTO sysrow(id,title) VALUES('a','hello')",
    "CREATE TABLE customer(id integer primary key, name text, details text, cash numeric, pack text,secret text,other text,token text,hash_value text)",
    """INSERT INTO customer(id,name,details) VALUES
    (1,'Ada','<GenRoBag><specs><color shade="red">rose</color><weight>15</weight></specs></GenRoBag>'),
    (2,'Bea',NULL),(3,'Cal','<GenRoBag/>')""",
    "UPDATE customer SET cash=12.5,secret='opaque-a',other='opaque-b', pack='<GenRoBag/>' WHERE id=1",
    "CREATE TABLE invoice(id integer primary key, customer_id integer, qty integer, copy_id integer, total integer)",
    "INSERT INTO invoice VALUES(10,1,4,10,10),(11,1,2,7,30),(12,2,1,12,40)",
]


def fixture(dialect, prepared=False):
    cfg = SqlDatabaseConfig()
    root = cfg.source.db("virtuals", implementation=dialect)
    if dialect == "sqlite":
        root.connection("main", database=":memory:")
    else:
        root.connection("main", dsn="application_name=virtual_parity")
    if dialect == "postgres":
        root.extensions().extension("pg_trgm")
    root.packages().package("core")
    pkg = root.packages().package(
        "app", sqlprefix=False, sqlschema="main" if dialect == "sqlite" else "pg_temp"
    )
    pkg.options().requires("core")
    pkg.options().type("money", dtype="N", size="14,2", name_long="Amount")
    pkg.options().type("xmlbag", dtype="X")
    a = pkg.table("customer", pkey="id")
    a.column("id", dtype="L")
    a.column("name", dtype="T")
    a.column("details", dtype="X")
    chain = pkg.table("chain", pkey="id")
    chain.column("id", dtype="L")
    chain.column("fk").relation("app.invoice.customer_id", foreign_key=False)
    chain.column("small").relation("app.keys")
    chain.column("sized").relation("app.keys.s", foreign_key=False)
    chain.compositeColumn("triple", columns="fk,small,sized")
    chain.constraints().constraint(name="unique_pair", constraint_type="UNIQUE", columns="small,sized")
    chain.constraints().constraint(name="positive", constraint_type="CHECK", check_clause="id > 0")
    chain.indexes().index(name="sorted", columns={"small": None, "fk": "DESC"})
    keys = pkg.table("keys", pkey="id")
    keys.column("id", dtype="serial4")
    keys.column("s", size="8")
    b = pkg.table("invoice", pkey="id")
    b.column("id", dtype="L")
    b.column("customer_id").relation("app.customer.id", relation_name="invoices")
    for field in ("qty", "copy_id", "total"):
        b.column(field, dtype="L")
    child = {"table": "app.invoice", "where": "$customer_id=#THIS.id"}
    a.formulaColumn(
        "matched",
        select=dict(
            child,
            columns="COUNT(*)",
            where="$customer_id=#THIS.id AND $id=:other",
            sqlparams={"other": "$copy_id"},
        ),
    )
    cases = []

    def add(columns, table="invoice", **opts):
        cases.append(
            {"columns": columns, "table": "app." + table, "order_by": "$id", **opts}
        )

    add("$id,$matched", "customer")
    add("$id AS x,$qty AS x,$id AS x")
    add('$id AS x,$qty AS "x"')
    add("1 AS a,2 AS a,1 AS a")
    add("$id,")
    add("COALESCE($id,0 AS k")
    add("COALESCE($id,0] AS k")
    add("CASE WHEN $id>10 THEN 'a, AS b' ELSE 'c' END AS val,$id")
    add("ARRAY[$id,$qty] AS pair" if dialect == "postgres" else "1 AS [a,b]")
    b.aliasColumn("client2", "$client")
    b.aliasColumn("client", "$customer_id")
    b.aliasColumn("client_name", "@client2.name")
    a.aliasColumn("other_id", "$id")
    add("$client,$client2,@client.name AS n,@client2.name AS n2,$client_name")
    add("$id,@app_invoice_client.aggregate(count() AS n)", "customer")
    add("$id,@app_invoice_client2.aggregate(sum($qty) AS n)", "customer")
    a.formulaColumn("threshold", "$id * :factor", var_factor=15, dtype="N")
    a.virtualRelation("large_invoices", relation="@invoices", condition="$total>15")
    a.virtualRelation(
        "above_customer",
        relation="@invoices",
        condition="$total>:var_minimum",
        var_minimum="$id * 15",
    )
    a.virtualRelation(
        "direct",
        table="app.invoice",
        condition="$customer_id=:var_customer",
        var_customer="$id",
    )
    a.virtualRelation(
        "direct_lower",
        table="app.invoice",
        condition="$customer_id=:var_customer AND $total>:var_limit",
        var_customer="$id",
        var_limit="$threshold",
    )
    a.virtualRelation(
        "direct_window",
        relation="@direct_lower",
        condition="$total<:var_limit",
        var_limit="$id * :upper",
    )
    a.virtualRelation(
        "direct_third", relation="@direct_window", condition="@customer_id.name='Ada'"
    )
    a.virtualRelation(
        "direct_or",
        table="app.invoice",
        condition="$customer_id=:var_customer AND ($total=10 OR $total=30)",
        var_customer="$id",
    )
    a.virtualRelation(
        "direct_derived", relation="@direct_or", condition="$qty=1 OR $qty=2"
    )
    a.virtualRelation(
        "interactive",
        relation="@invoices",
        condition="$qty>:ask_min",
        ask={"fields": [{"name": "min", "dtype": "N"}]},
    )
    b.virtualRelation(
        "siblings",
        relation="@client.@large_invoices",
        condition="$qty>:var_min",
        var_min="$qty - 2",
    )
    for rel in (
        "large_invoices",
        "above_customer",
        "direct",
        "direct_lower",
        "direct_window",
        "direct_third",
        "direct_derived",
        "interactive",
    ):
        args = (
            {"sqlparams": {"upper": 35}}
            if rel in ("direct_window", "direct_third")
            else {}
        )
        add(f"$id,@{rel}.aggregate(count() AS n,sum($total) AS total)", "customer", **args)
    add("$id,@direct.aggregate(to_json($id,$qty) AS items, order_by='$id DESC')", "customer")
    add(
        "$id,@direct_lower.aggregate(sum($total) AS amount),$threshold",
        "customer",
        sqlparams={"v1_var_limit": 100},
    )
    add("$id,@siblings.aggregate(count() AS n)")
    add("$id,@client.@direct.aggregate(sum($qty) AS qty)")
    a.compositeColumn("pair", columns="name,id")
    b.compositeColumn("pair", columns="customer_id,qty")
    add("$id,$pair,@client.pair AS customer_key")
    add("$id,$pair", "customer")
    a.subQueryColumn("maximum", query=dict(child, columns="MAX($total)"))
    a.subQueryColumn("peak", query=child, aggr="max($total)")
    a.subQueryColumn(
        "twice", query=dict(child, columns="SUM($qty * :factor)"), var_factor=2
    )
    a.subQueryColumn(
        "filtered",
        query=dict(child, columns="SUM($qty * :factor)", sqlparams={"factor": 5}),
        var_factor=2,
    )
    a.subQueryColumn("missing")
    a.subQueryColumn("invalid", query=child, aggr="count(),max($id)")
    a.subQueryColumn("invalid_mode", query=child, aggr="count()", mode="xml")
    a.aliasColumn("copy", "$maximum")
    a.formulaColumn("dependent", "$maximum+$twice")
    for columns in (
        "$maximum,$peak",
        "$twice,$filtered",
        "$copy,$dependent",
        "$missing",
        "$invalid",
        "$invalid_mode",
    ):
        add(columns, "customer")
    for mode in ("xml", "json"):
        a.subQueryColumn(
            "legacy_" + mode,
            query=dict(child, columns="$id,$qty", order_by="$id DESC", limit=2),
            mode=mode,
        )
        a.subQueryColumn(
            "items_" + mode,
            query=dict(child, order_by="$id"),
            aggr=f"to_{mode}($id,$qty)",
        )
        add("$id,$legacy_" + mode, "customer")
        add("$id,$items_" + mode, "customer")
    a.subQueryColumn("numbers", query=dict(child, order_by="$id"), aggr="sum($id,',')")
    add("$id,$numbers", "customer")
    add(
        "$id,@invoices.aggregate(to_xml($id,$qty AS quantity) AS records, order_by='$id')",
        "customer",
    )
    for name, itempath, dtype in (
        ("price", "specs.weight", "money"),
        ("color", "specs.color", "T"),
        ("weight", "specs.weight", "N"),
        ("shade", "specs.color?shade", "T"),
        ("ordinal", "#0.#1", "I"),
        ("absent", "unknown", "T"),
    ):
        a.bagItemColumn(name, bagcolumn="$details", itempath=itempath, dtype=dtype)
    b.bagItemColumn(
        "related", bagcolumn="@client.details", itempath="specs.weight", dtype="L"
    )
    a.formulaColumn("adjusted", "$weight+:calculated_path", var_calculated_path=3)
    add("$id,$color,$weight,$shade,$ordinal,$absent", "customer")
    add("$id,$price", "customer")
    add("$id,$adjusted", "customer")
    add("$id,$related")
    a.virtualRelation("cycle_a", relation="@cycle_b")
    a.virtualRelation("cycle_b", relation="@cycle_a")
    a.virtualRelation("unknown_base", relation="@absent")
    for relation in ("cycle_a", "unknown_base"):
        add(f"@{relation}.aggregate(count())", "customer")
    add("$id AS n,@direct.aggregate(count() AS n)", "customer")
    add('$id AS "n",@direct.aggregate(count() AS n)', "customer")
    add("COALESCE(@invoices.aggregate(count()),0) AS n", "customer")
    a.column("cash", dtype="money")
    a.column("pack", dtype="xmlbag")
    a.compositeColumn("cashpair", columns="id,cash")
    add("$cashpair", "customer")
    add("*", "customer")
    add("$pack,$cash", "customer")
    add("'a$zzz' AS label,$id")
    add("'a$id' AS label,$id")
    add("$id", where="$id=10 AND '$' = '$'")
    add("$id", where="'a$id'='a$id'")
    add("$id", where="'a$zzz'='x'")
    add("$id", where="$id>1\nAND '$'='x'")
    add("$id", where="1=1 ${AND $id>10}")
    add("$id", where="1=1 ${AND 1=2}")
    add('$id AS "a$$b"')
    add("'$' AS currency,$id")
    add("'a$$id' AS label,$id")
    a.formulaColumn("template", "'a$zzz' || CAST($id AS TEXT)")
    add("$template", "customer")
    a.column("secret", dtype="T", encrypted=True, name_long="Secret")
    a.column("other", dtype="T", encrypted="R")
    a.column("token", dtype="T", encrypted="X")
    a.column("hash_value", dtype="T", encrypted="Q")
    add("$hash_value,$token", "customer")
    a.aliasColumn("private", "$secret", name_short="S")
    b.aliasColumn("private", "@client.private", name_long="Client secret")
    add("$secret,$private,$cash", "customer")
    add("$private,@client.secret AS related_secret")
    add("$secret,1 AS [alias]", "customer")
    add("$private,1 AS [alias]")
    add("$secret,1 AS value", "customer")
    for left, right in (
        ("secret", "name"),
        ("secret", "token"),
        ("hash_value", "token"),
        ("private", "name"),
        ("secret", "other"),
        ("secret", "secret"),
    ):
        cases.append(
            {
                "table": "app.customer",
                "columns": f"${left} AS value",
                "union": f"${right} AS value",
            }
        )
    for label in ("id+1", "id-1", "id * 2", "two words", "id,id", 'a""b'):
        cases.append(
            {
                "table": "app.invoice",
                "columns": f'$id,$qty AS "{label}"',
                "derived": True,
            }
        )
    doc = pkg.table("doc", pkey="id")
    doc.column("id", dtype="L")
    doc.column("title", dtype="T")
    doc.options().sysFields(
        id=False,
        ins=False,
        upd=False,
        user_ins=False,
        user_upd=False,
        ldel={"name_long": "Deleted"},
        draft=True,
    )
    doc.formulaColumn("__invalid_by_missing", "$title IS NULL")
    sysrow = pkg.table("sysrow")
    sysrow.column("title", dtype="T")
    sysrow.options().sysFields(syscode=True)
    for table in ("doc", "sysrow"):
        add("*", table)
        add("$id,$title", table)
        add("$__record_pointer,$__invalid_reasons,$__protecting_reasons", table)
    add("$id,$customer_id,$pair")
    add("$id,$fk,$small,$sized,$triple", "chain")
    add("*", "chain")
    add("$id,@invoices.aggregate(count() AS n,sum($total) AS s)", "customer")
    for i, index in enumerate(
        (" 1", "+1", "0_1", "١", "-1", "999999999999999999999999", "oops", "1__0", "")
    ):
        a.bagItemColumn(
            f"indexed{i}", bagcolumn="$details", itempath=f"specs.#{index}", dtype="T"
        )
        add(f"$id,$indexed{i}", "customer")
    for i, opts in enumerate(
        [
            {"subtable": "abc"},
            {"addPkeyColumn": True},
            {"unknown": True},
            {"ignoreTableOrderBy": False},
            {"zzz": 1, "aaa": 2},
            {"unknown": True, "subtable": "abc"},
            {"subtable": "*", "ignoreTableOrderBy": True, "addPkeyColumn": False},
        ]
    ):
        a.subQueryColumn(f"probe{i}", query={**child, "columns": "MAX($qty)", **opts})
        add(f"$probe{i}", "customer")
    a.formulaColumn("wrong", "1", select_test={**child, "columns": "$qty"})
    add("$wrong", "customer")
    a.formulaColumn("wrong_child", "#test", select_test={"table": "app.invoice"})
    add("$wrong_child", "customer")
    a.formulaColumn("bad_select", select={"where": "1=1"})
    add("$bad_select", "customer")
    # Driver-only comparisons cover SQL use. Application-level projections
    # with method dispatch are exercised in computed_columns_are_session_bound
    # and the three-language run in cross/extended.py.
    chain.computedColumn("computed", method="compute", depends_on="fk,small", dtype="L")
    chain.computedColumn("other", method="other_method", depends_on=("fk",), dtype="T")
    add("$id,$computed", "chain")
    add("$other", "chain")
    add("$id", "chain", order_by="$computed")
    add("SUM($other) AS invalid", "chain")
    add("$id", "chain", where="$computed > 0")
    chain.aliasColumn("missing_alias", "$missing")
    add("$missing_alias", "chain")
    a.bagItemColumn("bad_bag", bagcolumn="$unknown_bag_data", itempath="specs.color", dtype="T")
    add("$bad_bag", "customer")
    source = (
        prepare_source(cfg) if prepared else cfg
    ).source.to_tytx()
    db = AsqueelDb(cfg)
    from copy import copy

    from asqueel.compiler import _TreeContext

    reference = copy(db.compiler)
    reference.context_class = _TreeContext
    if os.getenv("ASQUEEL_RAW_SQL") == "1":
        db.compiler.context_class = _TreeContext
    try:
        for case in cases:
            try:
                if "derived" in case:
                    plan = (
                        db.table(case["table"])
                        .query(case["columns"])
                        .query("*", order_by="$id")
                        .compiled
                    )
                    sql, metadata = plan.sql, plan.columns
                elif "union" in case:
                    table = db.table(case["table"])
                    query = table.query(case["columns"], where="$id=1") | table.query(
                        case["union"], where="$id=1"
                    )
                    plan = query.compiled
                    sql, metadata = plan.sql, plan.columns
                else:
                    plan = reference.plan_select(**case)
                    if db.compiler.context_class is not _TreeContext:
                        optimized = db.compiler.plan_select(**case)
                        if optimized.get_sqltext(db.adapter) != plan.get_sqltext(db.adapter):
                            assert optimized.result_columns == plan.result_columns
                            assert optimized.input_parameters == plan.input_parameters
                            case["optimized"] = {
                                "sql": optimized.get_sqltext(db.adapter),
                                "params": dict(optimized.params),
                            }
                    sql, metadata = plan.get_sqltext(db.adapter), plan.result_columns
                case["python"] = {
                    "sql": sql,
                    "metadata": [plan_column(field) for field in metadata],
                    "params": dict(plan.params),
                    "inputs": list(plan.input_parameters),
                }
            except (ValueError, NotImplementedError, KeyError) as error:
                case["python"] = {"error": str(error)}
    finally:
        db.close()
    return {"dialect": dialect, "prepared": prepared, "source": source, "cases": cases}


def execute(connection, plan, dialect):
    sql, params = plan["sql"], plan["params"]
    if dialect == "postgres":
        from asqueel._sql_parameters import substitute_parameters

        sql = substitute_parameters(
            sql, lambda m: "%(" + m["parameter"] + ")s", dialect
        )
    cursor = connection.execute(sql, params)
    return [(d[0], d[1]) for d in cursor.description], cursor.fetchall()


def inferred_reference(case, dialect):
    """0.12.1 supplies SQL and origin. 0.13 infers omitted dtypes."""
    ref = case["python"]
    columns = case["columns"]
    if columns in ("COALESCE($id,0 AS k", "COALESCE($id,0] AS k"):
        assert ref == {"error": "wrong level: missing :)"}
        return {"error": "wrong level: missing :) (missing closing parenthesis)"}
    if "metadata" not in ref:
        return ref
    total = "N" if dialect == "postgres" else "L"
    expected = {
        "$id,$matched": {"matched": "L"},
        "1 AS a,2 AS a,1 AS a": {"a": "I"},
        "$maximum,$peak": {"maximum": "L", "peak": "L"},
        "$twice,$filtered": {"twice": total, "filtered": total},
        "$copy,$dependent": {"copy": "L", "dependent": total},
        "$id,$adjusted": {"adjusted": "N"},
        "$template": {"template": "T"},
        "$probe6": {"probe6": "L"},
        "$secret,1 AS value": {"value": "I"},
        "CASE WHEN $id>10 THEN 'a, AS b' ELSE 'c' END AS val,$id": {"val": "T"},
    }.get(columns, {})
    if ".aggregate(" in columns:
        if "count() AS n" in columns:
            expected["n"] = "L"
        for label in ("n", "s", "amount", "total", "qty"):
            if any(f"sum(${field}) AS {label}" in columns for field in ("qty", "total")):
                expected[label] = total
    return dict(
        ref,
        metadata=[
            dict(field, dtype=expected[field["name"]])
            if field["name"] in expected and field.get("source") != "app.customer.id"
            else field
            for field in ref["metadata"]
        ],
    )


def check_new_aggregate(con, case, dialect):
    """Independent expected values for syntax introduced after Python 0.12.1."""
    from xml.etree import ElementTree

    actual = case["rust"]
    columns = case["columns"]
    assert "error" in case["python"]
    if "to_xml(" in columns and dialect == "sqlite":
        assert actual == {"error": "SQLite does not support to_xml (Bag XML)"}
        return
    assert actual["params"] == {} and not actual["inputs"]
    assert con is not None, "requires a live fixture"
    description, rows = execute(con, actual, dialect)
    assert [r[0] for r in rows] == [1, 2, 3]
    if columns == "$id,$numbers":
        label = "numbers"
        assert rows == [(1, "10,11"), (2, "12"), (3, "")]
    elif "to_json(" in columns:
        label = "items"
        assert [json.loads(v) if isinstance(v, str) else v for _, v in rows] == [
            [{"id": 11, "qty": 2}, {"id": 10, "qty": 4}],
            [{"id": 12, "qty": 1}],
            [],
        ]
    else:
        label = "records"
        assert [
            [
                (int(r.findtext("id")), int(r.findtext("quantity")))
                for r in ElementTree.fromstring(v)
            ]
            for _, v in rows
        ] == [[(10, 4), (11, 2)], [(12, 1)], []]
    assert [c[0] for c in description] == ["id", label]
    assert [c["name"] for c in actual["metadata"]] == ["id", label]


def check_computed(con, case, dialect):
    """The legacy compiler rejects even valid projections. Use contract 113."""
    plan = case["rust"]
    cols = case["columns"]
    if cols in ("$id,$computed", "$other"):
        if cols == "$other":
            field, method, hidden, expected = "other", "other_method", ["fk"], (0, 1)
            names = ["other", "fk"]
        else:
            field, method, hidden, expected = "computed", "compute", ["fk", "small"], (1, 0, 1, 7)
            names = ["id", "computed", "fk", "small"]
        assert [c["name"] for c in plan["metadata"]] == names, plan
        task = plan["metadata"][0]["computed"]
        assert task["hidden"] == hidden
        assert task["steps"] == [{"field": field, "method": method, "outputs": [field]}]
        if con:
            desc, rows = execute(con, plan, dialect)
            assert [c[0] for c in desc] == names and rows == [expected]
    else:
        reason = "SQL expression" if "SUM(" in cols else "WHERE" if "where" in case else "ORDER BY"
        assert "computedColumn" in plan["error"] and reason in plan["error"], plan


def compare(fixture):
    dialect = fixture["dialect"]
    con = None
    if dialect == "sqlite":
        con = sqlite3.connect(":memory:")
    elif os.getenv("ASQUEEL_TEST_DSN"):
        import psycopg

        con = psycopg.connect(os.environ["ASQUEEL_TEST_DSN"])
    failures = []
    rows = errors = 0
    try:
        if con:
            for sql in DATA:
                con.execute(
                    sql
                    if dialect == "sqlite"
                    else sql.replace("CREATE TABLE", "CREATE TEMP TABLE").replace(
                        "INSERT INTO ", "INSERT INTO pg_temp."
                    )
                )
        for case in fixture["cases"]:
            ref, actual = inferred_reference(case, dialect), case["rust"]
            if case["table"] == "app.chain" and (
                case["columns"] in ("$id,$computed", "$other", "SUM($other) AS invalid")
                or case.get("order_by") == "$computed" or case.get("where") == "$computed > 0"
            ):
                check_computed(con, case, dialect)
                continue
            if case["columns"] == "$id,$numbers" or "order_by=" in case["columns"] and (
                "to_json(" in case["columns"] or "to_xml(" in case["columns"]
            ):
                check_new_aggregate(con, case, dialect)
                continue
            if con and case["columns"] == '$id AS "a$$b"':
                assert "sql" in actual and "sql" in ref, (ref, actual)
                description, values = execute(con, actual, dialect)
                assert description == [("a$$b", 23 if dialect == "postgres" else None)]
                assert values == [(10,), (11,), (12,)]
                assert [col["name"] for col in actual["metadata"]] == ["a$$b"]
                print(dialect, "literal alias verified", description, values)
            if ref != actual:
                failures.append((case["columns"], ref, actual))
                continue
            if "error" in ref:
                errors += 1
                continue
            if "optimized" in case:
                for key in ("metadata", "inputs"):
                    assert case["rust_optimized"][key] == ref[key], (case["columns"], key)
            if con:
                expected = execute(con, ref, dialect)
                observed = execute(con, actual, dialect)
                if expected != observed:
                    failures.append((case["columns"], expected, observed))
                for key in ("optimized", "rust_optimized"):
                    if key in case:
                        optimized = execute(con, case[key], dialect)
                        if optimized != observed:
                            failures.append((case["columns"], key, optimized, observed))
                rows += 1
    finally:
        if con:
            con.close()
    print(
        dialect,
        "prepared" if fixture["prepared"] else "raw",
        len(fixture["cases"]),
        "cases,",
        errors,
        "matching errors,",
        rows,
        "result sets,",
        len(failures),
        "differences",
    )
    for failure in failures:
        print(failure)
    return failures


def reference_errors():
    """Compare complete validation diagnostics before either compiler can emit SQL."""
    from asqueel.validators import SqlModelValidationError

    samples = []
    for kind in ("pkey", "composite", "constraints", "indexes", "duplicates"):
        cfg = SqlDatabaseConfig()
        pkg = cfg.source.db("refs", implementation="sqlite").packages().package("app")
        table = pkg.table("items", pkey="id,ghost,id" if kind == "pkey" else "id")
        table.column("id", dtype="L")
        table.column("code", dtype="T")
        if kind == "composite":
            table.compositeColumn("pair", columns="code,ghost,code")
        elif kind == "constraints":
            c = table.constraints()
            c.constraint(name="empty_check", constraint_type="CHECK")
            c.constraint(name="empty_unique", constraint_type="UNIQUE")
            c.constraint(name="bad", constraint_type="UNIQUE", columns="code,code,ghost")
        elif kind == "indexes":
            table.column("value", indexed={"unknown": True, "with_fillfactor": 90})
            indexes = table.indexes()
            indexes.index(name="wrong_order", columns={"code": "ASC"})
            indexes.index(name="bad", columns="id,ghost,id")
        elif kind == "duplicates":
            table.constraints().constraint(name="uk", constraint_type="UNIQUE", columns="code,id")
            table.compositeColumn("same", columns="code,id", unique=True)
            indexes = table.indexes()
            indexes.index(name="first", columns="code,id")
            indexes.index(name="different", columns="id,code")
            indexes.index(name="again", columns={"code": "DESC", "id": None})
        try:
            cfg.validate_model()
        except SqlModelValidationError as exc:
            samples.append({"source": cfg.source.to_tytx(), "errors": str(exc).splitlines()})
        else:
            raise AssertionError(kind)
    return samples


if __name__ == "__main__":
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "fixtures.json"
        path.write_text(
            json.dumps(
                [
                    fixture(d, prepared)
                    for d in ("sqlite", "postgres")
                    for prepared in (False, True)
                ]
            )
        )
        checks = reference_errors()
        path.with_suffix(".errors").write_text(json.dumps(checks))
        subprocess.run(
            [
                "cargo",
                "test",
                "--offline",
                "--test",
                "virtual_parity",
                "--",
                "--ignored",
            ],
            cwd=ROOT,
            env=dict(os.environ, ASQUEEL_VIRTUAL=str(path)),
            check=True,
        )
        print(len(checks), "invalid models,", sum(len(c["errors"]) for c in checks), "matching diagnostics")
        results = [compare(f) for f in json.loads(path.read_text())]
        if any(results):
            raise SystemExit(1)
