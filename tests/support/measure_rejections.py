"""Check that invalid measure plans fail before SQL. Run with PYTHONPATH=tests."""

import json
import os
import tempfile
from collections import Counter
from pathlib import Path

import psycopg
from subquery_measures import compile_plans, database, fixtures, populate, read

INVALID = {
    "double": "@sales.sum(DISTINCT DISTINCT $amount) AS result",
    "mixed": "@sales.sum(DISTINCT ALL $amount) AS result",
    "all_star": "@sales.sum(ALL *) AS result",
    "second_mixed": "@sales.aggregate(sum($amount) AS n, sum(ALL DISTINCT $amount) AS s)",
    "bundle_all_star": "@sales.aggregate(sum(ALL *) AS s)",
    "count_double": "@sales.count(DISTINCT DISTINCT $amount) AS result",
    "star": "@sales.aggregate(sum(*) AS s)",
    "distinct_star": "@sales.aggregate(sum(DISTINCT *) AS s)",
    "first_double": "@sales.aggregate(sum(DISTINCT DISTINCT $amount) AS s)",
    "second_star": "@sales.aggregate(sum($amount) AS n, sum(DISTINCT *) AS s)",
    "second_double": "@sales.aggregate(sum($amount) AS n, sum(DISTINCT DISTINCT $amount) AS s)",
    "missing": "@sales.aggregate(sum($amount) AS n, sum(DISTINCT) AS s)",
}


def run():
    report = []
    with (
        tempfile.TemporaryDirectory() as tmp,
        database("postgres", tmp) as db,
        db.cursor() as cursor,
    ):
        path = Path(tmp) / "plans.json"
        path.write_text(json.dumps(fixtures("postgres", "pg_temp", INVALID)))
        populate(cursor, "postgres")
        for model in compile_plans(path):
            for case in model["cases"]:
                label = case["label"]
                rust, ref = case["rust"], case["python"]
                assert rust.get("error", "").endswith(
                    (
                        "requires one scalar expression",
                        "An aggregate argument requires one expression",
                    )
                ), (label, rust)
                record = {
                    "case": label,
                    "prepared": model["prepared"],
                    "rust": rust["error"],
                    "expression": INVALID[label],
                }
                if ref.get("error"):
                    record.update(stage="python", error=ref["error"])
                else:
                    try:
                        with db.transaction():
                            read(cursor, ref, "postgres")
                    except psycopg.Error as error:
                        assert error.sqlstate == (
                            "42883" if label == "star" else "42601"
                        ), (label, error)
                        record.update(
                            stage="postgres",
                            sqlstate=error.sqlstate,
                            error=error.diag.message_primary,
                            sql=ref["sql"],
                        )
                    else:
                        raise AssertionError((label, ref))
                report.append(record)
    assert len(report) == 2 * len(INVALID)
    assert {(r["case"], r["prepared"]) for r in report} == {
        (k, v) for k in INVALID for v in (False, True)
    }
    if path := os.getenv("ASQUEEL_INVALID_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2))
    print(len(report), "Rust rejections", Counter(r["stage"] for r in report))


if __name__ == "__main__":
    run()
