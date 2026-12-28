"""Execute internal typed probes on isolated SQLite, DuckDB and loopback MySQL."""

import datetime
import json
import os
import re
import sqlite3
import sys
from collections import Counter
from decimal import ROUND_DOWN, Decimal
from pathlib import Path

from isolated_backend import connection


def populate(c, engine):
    stamp = "DATETIME2" if engine == "mssql" else "TIMESTAMP"
    for table in ("customer", "invoice", "line"):
        c.execute(
            f"""CREATE TABLE app_{table}(id INTEGER PRIMARY KEY,name VARCHAR(80),category VARCHAR(8),date DATE,amount DECIMAL(12,2),qty INTEGER,total DECIMAL(12,2),code VARCHAR(32),details VARCHAR(32),text VARCHAR(255),sum DECIMAL(12,2),region VARCHAR(8),_id INTEGER,customer_id INTEGER,owner INTEGER,invoice_id INTEGER,stamp {stamp} NULL)"""
        )
    marker = "%s" if engine in ("mysql", "mssql") else "?"

    def insert(table, fields, rows):
        c.executemany(
            f"INSERT INTO app_{table} ({fields}) VALUES ({','.join([marker] * len(rows[0]))})",
            rows,
        )

    insert(
        "customer",
        "id,name,category,date,amount,qty,total,code,details,text,sum,region,_id,customer_id,owner",
        [
            (
                i,
                f"Caffè {i}",
                "A",
                (datetime.date(2023, 6, 1) + datetime.timedelta(i)).isoformat(),
                i * 10,
                i,
                100 + i,
                f"id{i}",
                "<x/>",
                "test parole",
                0,
                "IT",
                i,
                1,
                1,
            )
            for i in range(1, 9)
        ],
    )
    yield "empty"
    insert(
        "invoice",
        "id,customer_id,qty,category,total,amount,date,code",
        [
            (
                i,
                i % 6 + 1,
                i % 5,
                "AB"[i % 2],
                i * 19.5 if i % 5 else None,
                i * 3,
                (datetime.date(2022, 1, 1) + datetime.timedelta(i * 39)).isoformat(),
                f"a,{i % 4}" if i % 7 else None,
            )
            for i in range(1, 37)
        ],
    )
    insert(
        "line",
        "id,invoice_id,amount,qty",
        [(i, i % 32 + 1, i * 5, i % 7) for i in range(1, 91)],
    )
    yield "populated"
    c.execute("UPDATE app_invoice SET date='2024-01-01',total=222 WHERE id%3=0")
    yield "ties"


def execute(c, engine, plan, native=None):
    sql = plan["sql"]
    assert sql.startswith("SELECT ") and ";" not in sql
    marker = {
        "mssql": r"%(\1)s",
        "duckdb": r"$\1",
        "mysql": r"%(\1)s",
        "sqlite": r":\1",
    }[engine]
    names = set(re.findall(r"(?<!:):(\w+)", sql))
    params = {k: plan["params"][k] for k in names}
    bound = re.sub(r"(?<!:):(\w+)", marker, sql)
    try:
        if params:
            c.execute(bound, params)
        else:
            c.execute(bound)
        metadata = [(x[0], str(x[1])) for x in c.description]
        rows = list(c.fetchall())
    except database_error as e:
        return {"error": str(e).splitlines()[0][:240], "kind": type(e).__name__}, None

    if native is not None:
        from parol_mssql_types import contract

        native.append(contract(c, bound, params, metadata))
    return {"rows": len(rows), "metadata": metadata}, rows


def check_nested_mean(dataset, rows):
    """Independent expected values for AVG(SUM(amount)) on DECIMAL(12,2)."""
    sums = Counter()
    if dataset != "empty":
        for line in range(1, 91):
            sums[line % 32 + 1] += line * 5
    expected = []
    for customer in range(1, 9):
        amounts = [sums[i] for i in range(1, 37) if i % 6 + 1 == customer and i in sums]
        if not amounts:
            expected.append(None)
        else:
            mean = Decimal(sum(amounts)) / len(amounts)
            expected.append(mean.quantize(Decimal("0.000001"), rounding=ROUND_DOWN))
    values = [value for (value,) in rows]
    assert all(
        v is None or (isinstance(v, Decimal) and v.as_tuple().exponent == -6)
        for v in values
    )
    assert Counter(expected) == Counter(values), (expected, values)
    return [str(v) if v is not None else None for v in expected]


def portable_result(result, rows, plan):
    """Cross-check names and values only. SQLite exposes dates as strings."""
    ordered = "order_by" in plan["options"]
    values = [
        tuple(v.isoformat() if isinstance(v, datetime.date) else v for v in row)
        for row in rows
    ]
    return (
        [name for name, _ in result["metadata"]],
        ordered,
        values if ordered else Counter(values),
        plan["params"],
    )


references = {}
differences = []
reports = {}
for engine in sys.argv[2:]:
    if engine == "mssql" and os.getenv("ASQUEEL_TEST_MSSQL") != "1":
        continue
    root = Path(sys.argv[1]) / (engine + "-parol")
    plans = [
        json.loads(line) for line in (root / "corpus.jsonl").read_text().splitlines()
    ]
    refs = json.loads((root / "corpus.python").read_text())
    cases = Path("tests/parol_cases.tsv").read_text().splitlines()
    assert len(plans) == len(refs) == len(cases)
    outcomes = []
    contracts = []
    if engine == "duckdb":
        from duckdb import Error as database_error
    elif engine == "mssql":
        from pymssql import Error as database_error
    elif engine == "mysql":
        from pymysql import MySQLError as database_error
    else:
        database_error = sqlite3.Error
    with connection(engine, root) as db:
        cursor = db.cursor()
        if engine == "duckdb":
            cursor.execute("SET threads=1")
        for dataset in populate(cursor, engine):
            for i, (plan, ref, probe) in enumerate(zip(plans, refs, cases), 1):
                r = {"case": i, "dataset": dataset}
                outcomes.append(r)
                if re.search("#(TSQUERY|VECQUERY|TSRANK|TSHEADLINE|VECRANK)", probe):
                    r.update(status="postgres_only")
                    continue
                if "error" in plan:
                    r.update(
                        status="both_rejected" if "error" in ref else "rust_rejected",
                        error=plan["error"],
                    )
                    continue
                # Keep transaction-stable functions at the same instant.
                shared_time = (
                    engine == "duckdb" and "NOW()" in probe and "error" not in ref
                )
                if shared_time:
                    cursor.execute("BEGIN")
                native = [] if engine == "mssql" else None
                result, actual = execute(cursor, engine, plan, native)
                r.update(result)
                if engine == "mssql" and "@invoices.avg(@lines.sum($amount))" in probe:
                    assert actual is not None, result
                    r["decimal_expected"] = check_nested_mean(dataset, actual)
                if "error" in ref:
                    r.update(status="python_rejected", python_error=ref["error"])
                    continue
                py, expected = execute(cursor, engine, ref, native)
                if native is not None and actual is not None:
                    contracts.append(
                        {
                            "case": i,
                            "dataset": dataset,
                            "rust": native[0],
                            "python": native[1] if expected is not None else None,
                        }
                    )
                if shared_time:
                    cursor.execute("ROLLBACK")
                r.update(
                    python=py,
                    bindings=plan["params"] == ref["params"]
                    and all(
                        type(v) is type(ref["params"][k])
                        for k, v in plan["params"].items()
                    ),
                )
                if actual is None or expected is None:
                    r["status"] = (
                        "both_errors"
                        if actual is None and expected is None
                        else "execution_difference"
                    )
                    if actual is not None:
                        differences.append(
                            (r, engine, portable_result(result, actual, plan))
                        )
                else:
                    r["order_required"] = "order_by" in plan["options"]
                    r["same_order"] = actual == expected

                    # Compare multisets for unordered SELECTs, preserving duplicates.
                    def multiset(rows):
                        return Counter(
                            json.dumps(row, sort_keys=True, default=str) for row in rows
                        )

                    same_rows = r["same_order"] or (
                        not r["order_required"]
                        and multiset(actual) == multiset(expected)
                    )
                    r["status"] = (
                        "equal"
                        if result == py and same_rows and r["bindings"]
                        else "different"
                    )
                    if r["status"] == "equal":
                        references.setdefault((dataset, i), {})[engine] = (
                            portable_result(py, expected, plan)
                        )
        cursor.close()
    if engine == "mssql":
        (root / "native-types.json").write_text(json.dumps(contracts, indent=2))
        from parol_mssql_types import validate

        validate(contracts)
    reports[engine] = root, outcomes

# Preserve local execution differences even when another engine agrees.
for row, engine, actual in differences:
    row["cross_engine"] = {
        other: actual == expected
        for other, expected in references.get((row["dataset"], row["case"]), {}).items()
        if other != engine
    }
    for other, equal in row["cross_engine"].items():
        if not equal:
            expected = references[row["dataset"], row["case"]][other]
            row.setdefault("cross_difference", {})[other] = {
                "observed": repr(actual),
                "expected": repr(expected),
            }

for engine, (root, outcomes) in reports.items():
    (root / "results.json").write_text(
        json.dumps(outcomes, indent=2, ensure_ascii=False)
    )
    print(engine, Counter(x["status"] for x in outcomes if x["dataset"] == "populated"))
    if engine == "mssql":
        for dataset in ("empty", "populated", "ties"):
            runs = [r for r in outcomes if r["dataset"] == dataset and "python" in r]
            failures = {r["case"] for r in runs if "error" in r}
            assert {38, 39} <= failures, failures
            # SQL Server 17 supports the native || concatenation operator.
            assert failures - {38, 39} == {40, 116}, failures
            assert next(r for r in runs if r["case"] == 90)["status"] == "equal"
            assert all(r["bindings"] and r["status"] != "different" for r in runs)

for row, engine, _ in differences:
    assert row["bindings"], (engine, row)
    if not all(row["cross_engine"].values()):
        # Preserve the exact differences. Only a separate, exact decimal
        # fixture check can account for an engine-specific AVG scale.
        assert "decimal_expected" in row, (engine, row)
        for other in row["cross_difference"]:
            expected = references[row["dataset"], row["case"]][other]
            assert expected[0] == [name for name, _ in row["metadata"]]
            assert not expected[1] and sum(expected[2].values()) == row["rows"]
