"""Compare invoice relation and formula queries on the same SQLite rows."""
import json
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from types import MethodType

from asqueel import AsqueelDb, SqlDatabaseConfig

PROJECT = Path(__file__).resolve().parents[1]


def compare(query, database, name, expected, *options, formula_params=None):
    python = {"sql": query.compiled.sql, "params": dict(query.compiled.params),
              "rows": [dict(row) for row in query.fetch()]}
    assert python["sql"].count("LEFT JOIN") == 1
    assert python["params"] == {**({} if name is None else {"who": name}), **(formula_params or {})}
    assert python["rows"] == expected
    args = ["cargo", "run", "--offline", "--quiet", "--example", "invoice_query",
            "--", *options, database]
    if name is not None:
        args.append(name)
    rust = json.loads(subprocess.check_output(args, cwd=PROJECT, text=True))
    assert rust == python, (name, rust, python)


def check(database):
    config = SqlDatabaseConfig()
    root = config.source.db("billing", implementation="sqlite")
    root.connection("main", database=str(database))
    sales = root.packages().package("sales", sqlschema="main", sqlprefix=False)
    customer = sales.table("customer", pkey="id")
    customer.column("id", dtype="I", sqlname="customer_key")
    customer.column("name", sqlname="full_name")
    invoice = sales.table("invoice", pkey="id")
    invoice.column("id", dtype="I")
    invoice.column("amount", dtype="I", sqlname="net_amount")
    invoice.formulaColumn("customer_name", "@customer_id.name", dtype="T")
    invoice.formulaColumn("adjusted_amount", sql_formula=True, dtype="I")
    invoice.formulaColumn("double_amount", "$amount * 2", dtype="I")
    invoice.formulaColumn("quad_amount", "$double_amount * 2", dtype="I")
    invoice.column("customer_id", dtype="I", sqlname="customer_ref").relation("sales.customer.id")

    shared = AsqueelDb(config)
    db = shared.session()
    try:
        db.migrate()
        customers, invoices = db.table("sales.customer"), db.table("sales.invoice")
        method_calls = []

        def sql_formula_adjusted_amount(self, attr):
            assert attr["name"] == "adjusted_amount" and "var_factor" not in attr
            attr["var_factor"] = self.db.currentEnv.get("multiplier", 2)
            method_calls.append(attr["var_factor"])
            return "$amount * :factor"

        invoices.sql_formula_adjusted_amount = MethodType(sql_formula_adjusted_amount, invoices)
        for key, name in [(1, "Ada"), (2, "O'Neil")]:
            customers.insert({"id": key, "name": name})
        for key, owner, amount in [(1, 1, 8), (2, 2, 8), (3, 1, 20), (4, None, None)]:
            invoices.insert({"id": key, "customer_id": owner, "amount": amount})
        db.commit()

        for name, expected in [
            (None, [(4, None), (3, "Ada"), (1, "Ada"), (2, "O'Neil")]),
            ("Ada", [(3, "Ada"), (1, "Ada")]),
            ("O'Neil", [(2, "O'Neil")]),
            ("missing", []),
        ]:
            params = {} if name is None else {"who": name}
            query = invoices.query(
                columns="$id, @customer_id.name AS customer",
                where=None if name is None else "@customer_id.name = :who",
                sqlparams=params, order_by="@customer_id.name ASC, $id DESC",
            )
            compare(query, database, name, [{"id": key, "customer": value} for key, value in expected])

            by_customer_name = invoices.query(
                columns="$id, $customer_name",
                where=None if name is None else "@customer_id.name = :who",
                sqlparams=params, order_by="$customer_name ASC, $id DESC",
            )
            compare(by_customer_name, database, name, [
                {"id": key, "customer_name": value} for key, value in expected
            ], "--customer-name")

        for field, multiple, option in [
            ("double_amount", 2, "--double-amount"),
            ("quad_amount", 4, "--quad-amount"),
        ]:
            for name, ordered_invoices in [
                (None, [(3, "Ada", 20), (1, "Ada", 8), (2, "O'Neil", 8), (4, None, None)]),
                ("Ada", [(3, "Ada", 20), (1, "Ada", 8)]),
                ("missing", []),
            ]:
                query = invoices.query(
                    columns=f"$id, @customer_id.name AS customer, ${field}",
                    where=None if name is None else "@customer_id.name = :who",
                    sqlparams={} if name is None else {"who": name},
                    order_by=f"${field} DESC, $id ASC",
                )
                compare(query, database, name, [
                    {"id": key, "customer": customer, field: None if amount is None else amount * multiple}
                    for key, customer, amount in ordered_invoices
                ], option)

        for name, multiplier, expected in [
            (None, 2, [(3, "Ada", 40), (1, "Ada", 16), (2, "O'Neil", 16), (4, None, None)]),
            ("Ada", 3, [(3, "Ada", 60), (1, "Ada", 24)]),
            ("O'Neil", 3, [(2, "O'Neil", 24)]),
            ("missing", 3, []),
        ]:
            with db.tempEnv(multiplier=multiplier):
                query = invoices.query(
                    columns="$id, @customer_id.name AS customer, $adjusted_amount",
                    where=None if name is None else "@customer_id.name = :who",
                    sqlparams={} if name is None else {"who": name},
                    order_by="$adjusted_amount DESC, $id ASC",
                )
                compare(query, database, name, [
                    {"id": key, "customer": customer, "adjusted_amount": amount}
                    for key, customer, amount in expected
                ], "--adjusted-amount", str(multiplier), formula_params={"f1_factor": multiplier})
        assert method_calls == [2, 3, 3, 3]
    finally:
        db.close()
        shared.close()


if __name__ == "__main__":
    with TemporaryDirectory() as tmp:
        check(Path(tmp) / "invoices.sqlite")
    print("Python and Rust agree on invoice SQL, bindings and ordered SQLite rows in all eighteen relation and formula cases.")
