"""Compare equivalent SQL stages and verify the default PostgreSQL execution too."""
from copy import copy
from decimal import Decimal
import json
import os
from pathlib import Path
import subprocess
import sys
from tempfile import TemporaryDirectory

import psycopg
from psycopg.conninfo import make_conninfo
from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.contracts import UnsupportedFeatureError

PROJECT = Path(__file__).resolve().parents[1]
sys.path.insert(0, str(PROJECT.parent / "asqueel"))
# Re-exported for where_parity and port_review after locating the sibling checkout.
from tests.option_tables_support import migrated_db  # noqa: E402

BUYER = "@invoice_id.@customer_id.name"
PAYER = "@invoice_id.@payer_id.name"
BACKUP = "@backup_id.@customer_id.name"


def declare(pkg):
    customer = pkg.table("customer", pkey="id", sqlname="accounts")
    customer.column("id", dtype="I", sqlname="account_key")
    customer.column("name", dtype="T", sqlname="display_name")
    customer.column("manager_id", dtype="I").relation("app.customer.id")
    invoice = pkg.table("invoice", pkey="id", sqlname="bills", order_by="$id DESC")
    invoice.column("id", dtype="I", sqlname="invoice_key")
    invoice.column("customer_id", dtype="I", sqlname="buyer_ref").relation(
        "app.customer.id", relation_name="invoices")
    invoice.column("payer_id", dtype="I", sqlname="payer_ref").relation("app.customer.id")
    invoice.column("reviewer_id", dtype="I", unique=True).relation(
        "app.customer.id", relation_name="reviewed_invoices")
    invoice.column("auditor_id", dtype="I").relation(
        "app.customer.id", relation_name="audited", join_on="$auditor_id=@auditor_id.id")
    invoice.column("code", dtype="T", sqlname="bill_code")
    invoice.column("amount", dtype="N", size="12,2", sqlname="net_amount")
    invoice.formulaColumn("double_amount", sql_formula="$amount * 2", dtype="N", static=True)
    invoice.aliasColumn("buyer_name", "@customer_id.name")
    profile = pkg.table("profile", pkey="id", sqlname="contacts")
    profile.column("id", dtype="I")
    profile.column("nickname", dtype="T", sqlname="nick")
    profile.column("owner_id", dtype="I", sqlname="owner_ref").relation(
        "app.customer.id", one_one=True, name="owner", relation_name="contact")
    profile.column("reviewer_id", dtype="I").relation("app.customer.id", one_one="*")
    profile.column("editor_id", dtype="I").relation("app.customer.id", one_one=True)
    line = pkg.table("line", pkey="id", sqlname="bill_lines")
    line.column("id", dtype="I", sqlname="line_key")
    line.column("invoice_id", dtype="I", sqlname="bill_ref").relation("app.invoice.id")
    line.column("backup_id", dtype="I", sqlname="backup_ref").relation("app.invoice.id")
    line.aliasColumn("buyer", BUYER)


def invalid_models():
    cases = []
    for conflict in ("explicit inverse", "same column", "generated inverse"):
        config = SqlDatabaseConfig()
        pkg = config.source.db("model", implementation="postgres").packages().package("app")
        pkg.table("customer", pkey="id").column("id", dtype="I")
        table = pkg.table("invoice", pkey="id")
        table.column("id", dtype="I")
        buyer = table.column("buyer_id", dtype="I")
        options = {"one_one": "*"} if conflict == "generated inverse" else {"relation_name": "bills"}
        buyer.relation("app.customer.id", **options)
        payer = buyer if conflict == "same column" else table.column("payer_id", dtype="I")
        payer.relation("app.customer.id", **options)
        wire = config.source.to_tytx()
        try:
            AsqueelDb(config)
        except ValueError as exc:
            cases.append(dict(name=conflict, source=wire, kind=type(exc).__name__, error=str(exc)))
        else:
            raise AssertionError(f"{conflict}: Python accepted the model")
    return cases


def run(db, tmp):
    from asqueel.compiler import _TreeContext

    # Rust emits correlated subqueries here. Count joins and compare SQL at
    # that same stage, before PostgreSQL folds measures into a shared join.
    reference = copy(db.compiler)
    reference.context_class = _TreeContext
    if os.getenv("ASQUEEL_RAW_SQL") == "1":
        db.compiler.context_class = _TreeContext
    customers, invoices, lines = (db.table("app." + name) for name in ("customer", "invoice", "line"))
    for key, name, manager in [(1, "Ada", None), (2, "O'Neil", 1), (3, None, 2), (4, "No bills", None)]:
        customers.insert(dict(id=key, name=name, manager_id=manager))
    codes = {1: "A", 2: "", 3: "unassigned", 4: None, 5: "B,5", 6: None}
    for key, buyer, payer, amount in [(1, 1, 2, Decimal("90.50")), (2, 2, 1, 0), (3, None, 1, 999),
                                      (4, 3, 2, None), (5, 1, 2, Decimal("-10.25")), (6, 1, 1, None)]:
        invoices.insert(dict(id=key, customer_id=buyer, payer_id=payer, amount=amount, code=codes[key],
                             reviewer_id=1 if key == 1 else None))
    for key, invoice, backup in [(2, 1, 2), (1, 1, 3), (3, 2, 1), (4, 3, 1),
                                  (5, None, 2), (6, 4, 1)]:
        lines.insert(dict(id=key, invoice_id=invoice, backup_id=backup))
    profiles = db.table("app.profile")
    profiles.insert(dict(id=10, owner_id=2, reviewer_id=1, editor_id=2, nickname="O'Neil"))
    profiles.insert(dict(id=20, owner_id=1, reviewer_id=3, editor_id=1, nickname=None))
    db.commit()

    source = SqlDatabaseConfig()
    pkg = source.source.db("model", implementation="postgres").packages().package(
        "app", sqlschema=lines.model.sqlschema, sqlprefix=False)
    declare(pkg)
    cases = []

    def case(name, fields, order, joins, predicate=None, params=None, table="app.line", *, oracle=None):
        # Python 0.12 cannot express the new ordered string bundles. For those
        # only, keep independent expected rows, parameter and join assertions.
        if oracle is not None:
            labels, values = oracle
            rows = [dict(zip(labels, row, strict=True)) for row in values]
            cases.append(dict(name=name, table=table, columns=fields, order_by=order,
                              predicate=predicate, params=params or {}, joins=joins, rows=rows))
            return
        options = dict(columns=fields, order_by=order, where=predicate, sqlparams=params or {})
        plan = reference.plan_select(table, **options)
        assert dict(plan.params) == (params or {})
        sql = plan.get_sqltext(db.adapter)
        assert sql.count("LEFT JOIN") == joins, (name, sql)
        # Keep the normal Python execution path as the independent row oracle.
        # Rust executes the exact reference SQL and checks every ordered row.
        rows = [dict(row) for row in db.table(table).query(**options).fetch()]
        # Fixed-point text preserves PostgreSQL NUMERIC scale, including for Decimal("0E-20").
        cases.append(dict(name=name, table=table, columns=fields, order_by=order, predicate=predicate,
                          params=dict(plan.params), sql=sql, rows=[
                              {k: format(v, "f") if isinstance(v, Decimal) else v for k, v in r.items()}
                              for r in rows]))
        return rows

    fields, order = "$id, " + BUYER, BUYER + ", $id"
    all_rows = case("unfiltered", fields, order, 2)
    label = "_at_invoice_id_at_customer_id_name"
    assert [(row["id"], row[label]) for row in all_rows] == [
        (1, "Ada"), (2, "Ada"), (3, "O'Neil"), (4, None), (5, None), (6, None)]
    for who, ids in [("Ada", [1, 2]), ("O'Neil", [3]), ("missing", []), (None, [])]:
        rows = case(f"equality {who!r}", fields, order, 2, BUYER + " = :who", {"who": who})
        assert [r["id"] for r in rows] == ids

    case("shared stem and different parents", f"$id, {BUYER} AS buyer, {PAYER} AS payer, {BACKUP} AS backup",
         PAYER + ", $id", 5)
    case("self-relation at third hop", "$id, @invoice_id.@customer_id.@manager_id.name AS manager",
         "$id", 3)
    case("dollar references before explicit paths", f"$id, {BACKUP} AS backup, $buyer AS buyer",
         "$id", 4)
    case("alias expansion from intermediate table", "$id, @invoice_id.buyer_name AS buyer", "$id", 2)

    contact = "@contact.nickname"
    fields, order = f"$id, @contact.id AS profile_id, {contact} AS nick", contact + ", $id"
    rows = case("inverse including absent profile and null nickname", fields, order, 1,
                table="app.customer")
    assert [(r["id"], r["profile_id"], r["nick"]) for r in rows] == [
        (2, 10, "O'Neil"), (1, 20, None), (3, None, None), (4, None, None)]
    for nickname, ids in [("O'Neil", [2]), ("missing", []), (None, [])]:
        rows = case(f"inverse equality {nickname!r}", fields, order, 1,
                    contact + " = :nick", {"nick": nickname}, table="app.customer")
        assert [r["id"] for r in rows] == ids
    case("distinct inverse names to same table",
         "$id, @profile.id AS reviewed, @app_profile_editor_id.id AS edited",
         "@profile.id, $id", 2, table="app.customer")
    case("inverse then named forward on same edge", "$id, @contact.@owner.name AS owner",
         "@contact.@owner.name, $id", 2, table="app.customer")
    case("forward then inverse", "$id, @customer_id.@contact.nickname AS nick",
         "$id", 2, table="app.invoice")

    aggregate = "@invoices.aggregate(sum($amount))"
    totals = [(1, Decimal("80.25")), (2, Decimal("0.00")), (3, None), (4, None)]
    rows = case("correlated sum", "$id, " + aggregate, "$id", 0, table="app.customer")
    assert [(r["id"], r["_at_invoices_amount_sum"]) for r in rows] == totals
    for key, total in totals:
        rows = case(f"bound sum for customer {key}", "$id, @invoices.aggregate(sum(amount) AS total)",
                    "$id", 0, "$id = :customer", {"customer": key}, table="app.customer")
        assert rows == [{"id": key, "total": total}]
    case("formula and related field in independent child scopes",
         "$id, @invoices.aggregate(sum($double_amount) AS doubled, sum(@customer_id.id) AS owners)",
         "$id", 1, table="app.customer")
    case("last sum with the same result name wins", "$id, @invoices.aggregate(sum(id) AS n, sum(amount) AS n)",
         "$id", 0, table="app.customer")
    case("sum after a scalar prefix reused in outer ordering",
         "$id, @customer_id.@invoices.aggregate(sum($amount) AS total)",
         "@customer_id.name, $id", 1, table="app.invoice")

    case("ordered bundle after a nullable scalar prefix",
                 "$id, @customer_id.@invoices.aggregate("
                 "sum($id, :sep) AS ids, count() AS n, order_by='$id DESC')",
                 "$id", 1, params={"sep": "|"}, table="app.invoice",
                oracle=("id ids n".split(), [(1,"6|5|1",3),(2,"2",1),(3,"",0),(4,"4",1),(5,"6|5|1",3),(6,"6|5|1",3)]))

    stats = "$id, @invoices.aggregate(count(), avg($amount), min($amount), max($amount))"
    rows = case("inverse statistics in descending customer order", stats, "$id DESC", 0,
                table="app.customer")
    keys = ("id", "_at_invoices_count", "_at_invoices_amount_avg", "_at_invoices_amount_min", "_at_invoices_amount_max")
    assert [tuple(row[key] for key in keys) for row in rows] == [
        (4, 0, None, None, None),  # No matching invoices
        (3, 1, None, None, None),  # One invoice with a NULL amount
        (2, 1, 0, 0, 0),
        (1, 3, Decimal("40.125"), Decimal("-10.25"), Decimal("90.50")),
    ]
    for key in (1, 2, 3, 4, 99):
        filtered = case(f"bound inverse statistics for {key}", stats, "$id DESC", 0,
                        "$id = :customer", {"customer": key}, table="app.customer")
        assert filtered == [r for r in rows if r["id"] == key]

    case("multiple fields, formula and related field",
         "$id, @invoices.aggregate(CoUnT() AS n, AVG(amount) AS mean, avg($double_amount) AS doubled, "
         "min(@customer_id.id) AS owner, max(amount))", "$id", 1, table="app.customer")
    case("inverse statistics after a shared scalar prefix",
         "$id, @customer_id.@invoices.aggregate(count(), max($amount))",
         "@customer_id.name, $id", 1, table="app.invoice")

    case("join in invoice table order", "$id, @invoices.aggregate(sum(code, ', '))",
                "$id DESC", 0, table="app.customer",
                oracle=("id _at_invoices_code_sum".split(), [(4,""),(3,""),(2,""),(1,", B,5, A")]))
    codes = ("$id, @invoices.aggregate(sum(COALESCE(NULLIF($code, ''), :missing), "
             ":separator) AS codes, count() AS n, order_by=$id ASC)")
    params = {"separator": " | ", "missing": "(vuoto)"}
    case("ordered join with bound separator and placeholder", codes, "$id DESC", 0,
                params=params, table="app.customer",
                oracle=("id codes n".split(), [(4,"",0),(3,"(vuoto)",1),(2,"(vuoto)",1),(1,"A | B,5 | (vuoto)",3)]))
    for customer in (1, 4):
        case(f"join with outer and child bindings for {customer}", codes, "$id DESC", 0,
                        "$id = :customer", dict(params, customer=customer), table="app.customer",
                oracle=("id codes n".split(), [(customer,"A | B,5 | (vuoto)",3)] if customer == 1 else [(4,"",0)]))
    case("compound child order uses a relation and a formula",
                """$id, @invoices.aggregate(sum(COALESCE(NULLIF(lower($code), ''), 'it''s empty'), ';') AS codes, """
                """order_by=@payer_id.name DESC, $double_amount DESC, $id)""",
                "$id", 1, table="app.customer",
                oracle=("id codes".split(), [(1,"a;b,5;it's empty"),(2,"it's empty"),(3,"it's empty"),(4,"")]))
    case("child expression and outer equality share a binding",
                "$id, @invoices.aggregate(sum($id+:customer, ',') AS seq)",
                "$id", 0, "$id = :customer", {"customer": 1}, table="app.customer",
                oracle=("id seq".split(), [(1,"7,6,2")]))
    case("spaces and separators inside a quoted literal",
                "$id, @invoices.aggregate(sum(COALESCE(NULLIF(CASE WHEN $id=1 THEN ' ' ELSE $code END, ''), '-'), '),(') AS codes)",
                "$id", 0, table="app.customer",
                oracle=("id codes".split(), [(1,"-),(B,5),( "),(2,"-"),(3,"-"),(4,"")]))
    case("two joins keep their own ordering and row separators",
                "$id, @invoices.aggregate(sum(code, ',') AS newest), "
                "@invoices.aggregate(sum(COALESCE(NULLIF($code, ''), '-'), CASE WHEN $id=5 THEN '/' ELSE '|' END) AS oldest, order_by='$id')",
                "$id", 0, "$id = :customer", {"customer": 1}, table="app.customer",
                oracle=("id newest oldest".split(), [(1,",B,5,A","A/B,5|-")]))
    case("join after scalar prefix", "$id, @invoice_id.@customer_id.@invoices.aggregate(sum($code, '|') AS codes)",
         "$id", 2, table="app.line",
                oracle=("id codes".split(), [(1,"|B,5|A"),(2,"|B,5|A"),(3,""),(4,""),(5,""),(6,"")]))
    case("join without declared or explicit child order",
         "$id, @app_customer_manager_id.aggregate(sum($name, '|') AS team)", "$id", 0, table="app.customer",
                oracle=("id team".split(), [(1,"O'Neil"),(2,""),(3,""),(4,"")]))

    collection = "$id, @invoices.aggregate(to_json($id, $code, $amount AS net) AS invoices)"
    rows = case("JSON collection in invoice table order", collection, "$id DESC", 0, table="app.customer")
    assert rows == [
        {"id": 4, "invoices": []},
        {"id": 3, "invoices": [{"id": 4, "code": None, "net": None}]},
        {"id": 2, "invoices": [{"id": 2, "code": "", "net": 0}]},
        {"id": 1, "invoices": [{"id": 6, "code": None, "net": None},
                               {"id": 5, "code": "B,5", "net": -10.25},
                               {"id": 1, "code": "A", "net": 90.5}]},
    ]
    for key in (1, 3, 4, 99):
        selected = case(f"bound JSON collection for customer {key}", collection, "$id DESC", 0,
                        "$id = :customer", {"customer": key}, table="app.customer")
        assert selected == [r for r in rows if r["id"] == key]

    case("JSON default versus explicit composite child order",
                "$id, @invoices.aggregate(to_json($id) AS newest), "
                "@invoices.aggregate(to_json($id) AS by_payer, count() AS n, order_by='@payer_id.name DESC, $id')",
                "$id", 1, "$id = :customer", {"customer": 1}, table="app.customer",
                oracle=("id newest by_payer n".split(), [(1,[{"id":6},{"id":5},{"id":1}],[{"id":1},{"id":5},{"id":6}],3)]))
    rows = case("JSON wildcard includes static virtual columns in declaration order",
                "@invoices.aggregate(to_json(), to_json(*) AS explicit)", "$id", 0,
                "$id = :customer", {"customer": 1}, table="app.customer")
    assert rows[0]["_at_invoices_json"] == rows[0]["explicit"]
    assert rows[0]["explicit"][1]["double_amount"] == -20.5
    assert "buyer_name" not in rows[0]["explicit"][1]
    note = 'Città "A"\nvia \\ Roma'
    rows = case("JSON parameter types and escaping", "@invoices.aggregate(to_json("
                "$id, :note AS note, :rate AS rate, :active AS active, :missing AS absent, "
                "$id+:customer AS adjusted) AS invoices)",
                "$id", 0, "$id = :customer", {"customer": 2, "note": note, "rate": 1.25,
                                               "active": True, "missing": None}, table="app.customer")
    assert rows == [{"invoices": [{"id": 2, "note": note, "rate": 1.25, "active": True,
                                    "absent": None, "adjusted": 4}]}]
    rows = case("JSON child keys from casts, aliases and repeated names",
                '@invoices.aggregate(to_json(CAST($amount AS NUMERIC), @payer_id.name, '
                '$id AS "Invoice No", $id AS value, $code AS value, $id AS CamelCase) AS bills)',
                "$id", 1, "$id = :customer", {"customer": 2}, table="app.customer")
    assert rows[0]["bills"] == [{"CAST__amount_AS_NUMERIC_": 0, "_at_payer_id_name": "Ada",
                                 "Invoice No": 2, "value": "", "CamelCase": 2}]
    rows = case("repeated outer JSON label keeps last projection",
                "@invoices.aggregate(to_json($id) AS bills, to_json($code) AS bills)",
                "$id", 0, "$id = :customer", {"customer": 3}, table="app.customer")
    assert rows == [{"bills": [{"code": None}]}]
    case("JSON after scalar prefix", "$id, @invoice_id.@customer_id.@invoices.aggregate(to_json($double_amount))",
         "$id", 2, table="app.line")
    case("JSON without default child order", "$id, @app_customer_manager_id.aggregate(to_json($id))",
         "$id", 0, table="app.customer")

    def rejected(name, fields, order="$id", predicate=None, params=None,
                 table="app.customer", expected=UnsupportedFeatureError):
        if name.startswith(("invalid sum arguments", "removed ", "empty child", "repeated child")):
            cases.append(dict(name=name, table=table, columns=fields, order_by=order,
                              predicate=predicate, params=params or {}, invalid_aggregate=True))
            return
        try:
            db.compiler.plan_select(table, columns=fields, order_by=order, where=predicate,
                                    sqlparams=params or {})
        except ValueError as exc:
            assert type(exc) is expected, (name, exc)
            cases.append(dict(name=name, table=table, columns=fields, order_by=order,
                              predicate=predicate, params=params or {},
                              kind=type(exc).__name__, error=str(exc)))
        else:
            raise AssertionError(f"{name}: Python accepted a scalar path")

    rejected("many in projection despite unique reviewer", "$id, @reviewed_invoices.id")
    case("direct sum", "$id, @invoices.sum($amount)", "$id", 0, table="app.customer")
    case("direct sum in ordering", "$id", "@invoices.sum($amount), $id", 0, table="app.customer")
    case("direct sum in filter", "$id", "$id", 0, "@invoices.sum($amount) = :n", {"n": 80}, table="app.customer")
    rejected("aggr outside projection", "$id", aggregate)
    rejected("custom join cannot be used for correlation", "@audited.aggregate(sum($amount))")
    rejected("unclosed sum call", "$id, @invoices.aggregate(sum($amount)", expected=ValueError)
    rejected("many in filter", "$id", predicate="@invoices.id = :bill", params={"bill": 1})
    rejected("many in ordering with default inverse name", "$id", "@app_invoice_payer_id.id")
    rejected("many after a forward hop", "$id, @owner.@invoices.id", table="app.profile")
    rejected("missing edge after selector", "@invoices.@max($id).@missing.sum($amount)",
             expected=ValueError)
    rejected("missing prefix after selector", "@invoices.@max($id).@missing.@invoices.sum($amount)")
    rejected("many prefix after selector",
             "@invoices.@max($id).@customer_id.@invoices.@invoices.sum($amount)")
    rejected("unknown inverse after scalar prefix", "@customer_id.@missing.aggregate(count())",
             table="app.invoice", expected=ValueError)
    rejected("unknown inverse name", "$id, @missing.id", expected=ValueError)
    for operand in ("$amount", "*"):
        rejected(f"count rejects {operand}", f"@invoices.aggregate(count({operand}))")
    for function in ("avg", "min", "max"):
        rejected(f"{function} requires an operand", f"@invoices.aggregate({function}())", expected=ValueError)
    for args in ("", "$code, ',', '-'", "$amount, $amount", "$amount AS total"):
        rejected(f"invalid sum arguments {args!r}", f"@invoices.aggregate(sum({args}))", expected=ValueError)
    rejected("removed text aggregate", "@invoices.aggregate(join($code, ','))", expected=ValueError)
    rejected("removed child order", "@invoices.order_by('$id').aggregate(sum($code, ','))", expected=ValueError)
    rejected("empty child order", "@invoices.aggregate(count(), order_by='')", expected=ValueError)
    rejected("repeated child order", "@invoices.aggregate(count(), order_by=$id, order_by=$id)", expected=ValueError)
    successful = sum("rows" in case for case in cases)

    fixture = tmp / "oracle.json"
    invalid = invalid_models()
    fixture.write_text(json.dumps(dict(source=source.source.to_tytx(), cases=cases, invalid=invalid)))
    with psycopg.connect(db.conninfo) as conn:
        info = conn.info
        dsn = make_conninfo(db.conninfo, host=info.host, port=info.port, user=info.user)
    command = ["cargo", "test", "--offline", "--test", "multihop_postgres", "--", "--ignored"]
    env = {**os.environ, "ASQUEEL_TEST_DSN": dsn, "ASQUEEL_RELATION_CASES": str(fixture)}
    if report := os.environ.get("ASQUEEL_PATH_REPORT"):
        assert env.get("ASQUEEL_RAW_SQL") == "1"
        trace = tmp / "relations.trace"
        with trace.open("w") as out:
            result = subprocess.run([*command, "--nocapture"], cwd=PROJECT,
                                    env=dict(env, ASQUEEL_PAROL_TRACE="1"),
                                    stdout=out, stderr=subprocess.STDOUT, check=False)
        text = trace.read_text()
        if result.returncode:
            raise AssertionError("\n".join(text.splitlines()[-22:]))
        i = next(i for i, c in enumerate(cases) if c["name"] == "ordered bundle after a nullable scalar prefix")
        # Inspect the command that actually executed, independently of plan_query.
        block = text.split(f"relation-bind {i}\n")[1].split(f"relation-executed {i}\n")
        assert len(block) == 2 and "relation-plan " not in block[0]
        events = block[0].splitlines()
        # Parol assigns the dot a generated token number.
        paths = [e for e in events if e.startswith("semantic direct Path ")]
        assert len(paths) == 2 and paths[0] == "semantic direct Path Path: Edge;", paths
        assert paths[1].startswith("semantic direct Path Path: Path ") and paths[1].endswith(" Edge;"), paths
        assert sum(e.startswith("semantic direct Edge ") for e in events) == 2
        for prefix in ("semantic direct BundleName ",
                       "semantic direct Ordering ", "reuse collection begin", "reuse collection end"):
            assert sum(e.startswith(prefix) for e in events) == 1, prefix
        proof = {**cases[i], "events": [e for e in events if e.startswith(("semantic direct ", "reuse ", "parol "))]}
        Path(report).write_text(json.dumps(proof, indent=2))
    else:
        subprocess.run(command, cwd=PROJECT, env=env, check=True)
    ordered = sum("joins" in c for c in cases)
    native_errors = sum("invalid_aggregate" in c for c in cases)
    print(f"{successful - ordered} PostgreSQL plans match Python SQL and rows, "
          f"{ordered} ordered aggregates match independent rows and join counts, "
          f"{native_errors} invalid native aggregates rejected, "
          f"{len(cases) - successful - native_errors} compiler and {len(invalid)} model errors match Python.")


if __name__ == "__main__":
    with TemporaryDirectory() as directory:
        tmp = Path(directory)
        with migrated_db("postgres", tmp, declare) as db:
            run(db, tmp)
