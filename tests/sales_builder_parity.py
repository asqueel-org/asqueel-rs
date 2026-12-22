"""Compare the imperative sales model and query with Asqueel Python for PostgreSQL."""
import argparse
from decimal import Decimal
import json
import os
from pathlib import Path
import subprocess

import psycopg
from asqueel import AsqueelDb, SqlDatabaseConfig

PROJECT = Path(__file__).resolve().parents[1]


def check(schema, dsn=None):
    rust = json.loads(subprocess.check_output(
        ["cargo", "run", "--offline", "--quiet", "--example", "sales_query", "--", schema],
        cwd=PROJECT, text=True))
    config = SqlDatabaseConfig()
    root = config.source.db("billing", implementation="postgres")
    sales = root.packages().package("sales", sqlschema=schema, sqlprefix=False)
    customer = sales.table("customer", pkey="id")
    customer.column("id", dtype="I", sqlname="customer_key")
    customer.column("name", dtype="T", sqlname="full_name")
    cc = customer.colgroup("address", name_long="Indirizzo", col_dtype="T")
    cc.column("street")
    cc.column("city")
    cc.column("postal_code", dtype="A", size="10")
    customer.column("email", dtype="T", unique=True)
    customer.column("created_by", dtype="T", onInserting="setCurrentUser")
    invoice = sales.table("invoice", pkey="id")
    invoice.column("id", dtype="I")
    invoice.column("issued_on", dtype="D")
    invoice.column("paid", dtype="B")
    invoice.column("amount", dtype="N", size="12,2", sqlname="net_amount")
    invoice.column("customer_id", dtype="I", sqlname="customer_ref").relation("sales.customer.id")
    invoice.index("customer_id")
    invoice.aliasColumn("client", "@customer_id.name")
    invoice.formulaColumn("customer_name", "@customer_id.name", dtype="T")
    invoice.formulaColumn("adjusted_amount", "$amount * :env_multiplier", dtype="N")
    invoice.formulaColumn("double_amount", "$amount * 2", dtype="N")
    invoice.formulaColumn("quad_amount", "$double_amount * 2", dtype="N")

    def payload(wire):
        data, suffix = wire.rsplit("::", 1)
        assert suffix == "X"
        return json.loads(data)

    assert payload(rust["source"]) == payload(config.source.to_tytx())
    if dsn:
        root.connection("main", dsn=dsn)
    db = AsqueelDb(config)
    try:
        options = dict(columns="$id, $client, $amount", where="$customer_id = :customer",
                       sqlparams={"customer": 1}, order_by="$amount DESC, $id ASC")
        plan = db.compiler.plan_select("sales.invoice", **options)
        query = rust["query"]
        assert query == {"sql": plan.get_sqltext(db.adapter), "params": dict(plan.params)}
        if dsn:
            session = db.open()
            try:
                check_fetch(session, dsn)
            finally:
                session.rollback()
                session.close()
    finally:
        db.close()


def check_fetch(db, dsn):
    for statement in (PROJECT / "tests/fixtures/sales-review.sql").read_text().split(";"):
        if statement.strip():
            db.execute(statement).close()
    # libpq resolves omitted socket/host, port and user locally. Pass those same
    # settings to the native Rust driver, which requires an explicit host.
    with psycopg.connect(dsn) as conn:
        rust_dsn = psycopg.conninfo.make_conninfo(
            dsn, host=conn.info.host, port=conn.info.port, user=conn.info.user, dbname=conn.info.dbname)

    table = db.table("sales.invoice")
    for customer, ids in [(1, [4, 1, 2]), (2, [3]), (404, []), (None, [3, 4, 1, 2, 5])]:
        options = dict(columns="$id, $client, $amount", order_by="$amount DESC, $id ASC")
        args = ["cargo", "run", "--offline", "--quiet", "--example", "sales_query", "--", "--fetch-pg"]
        if customer is not None:
            options.update(where="$customer_id = :customer", sqlparams={"customer": customer})
            args.append(str(customer))
        plan = db.compiler.plan_select("sales.invoice", **options)
        rows = [dict(row) for row in table.query(**options).fetch()]
        assert [row["id"] for row in rows] == ids
        if customer is None:
            assert rows[-1]["client"] is None
        for row in rows:
            assert isinstance(row["amount"], Decimal)
            row["amount"] = str(row["amount"])  # Preserve NUMERIC scale across JSON.
        rust = json.loads(subprocess.check_output(args, cwd=PROJECT, text=True,
                              env={**os.environ, "ASQUEEL_PG_DSN": rust_dsn}))
        assert rust["query"] == {"sql": plan.get_sqltext(db.adapter), "params": dict(plan.params)}
        assert rust["rows"] == rows, (customer, rust["rows"], rows)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--dsn", help="also execute both queries on temporary PostgreSQL tables")
    args = parser.parse_args()
    check("sales")
    check("")  # PostgreSQL resolves an unspecified package schema to public.
    if args.dsn:
        check("pg_temp", args.dsn)
        print("Native PostgreSQL fetch parity: ordered ties, second customer, empty result and NULL customer.")
    print("Python and Rust agree on the ordered SqlSourceBag, SELECT and named parameters.")
