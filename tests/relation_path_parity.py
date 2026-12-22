"""Related fields and a correlated aggregate with NULL and dangling owner keys."""

import json
import os
import sys
from pathlib import Path

from asqueel import AsqueelDb
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from nested_policy_parity import populate as populate_base
from nested_policy_parity import source
from support.option_reads import compare, query

AMOUNTS = (1, 4, 0)


def fixtures(dialect, schema):
    cfg = source(dialect, schema)
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = [
            query(
                db,
                "sales",
                "$id,@owner_id.tenant AS buyer,"
                "@owner_id.@sales.aggregate(count() AS n,sum($amount) AS total)",
                where="$amount=:amount",
                order_by="$id",
                exclude_draft=False,
                exclude_logical_deleted=False,
                sqlparams={"amount": amount},
            )
            for amount in AMOUNTS
        ]
        for prepared, model in enumerate((cfg, prepare_source(cfg))):
            yield {
                "source": model.source.to_tytx(),
                "dialect": dialect,
                "prepared": bool(prepared),
                "cases": cases,
            }
    finally:
        db.close()


def populate(cur, dialect):
    populate_base(cur, dialect)
    cur.execute("INSERT INTO sales(id,owner_id,amount) VALUES (901,NULL,1),(904,99,4)")


def check(profile, index, actual):
    amount = AMOUNTS[index]
    expected = []
    if amount:
        expected = [
            (key * 100 + amount, "B" if key in (2, 3, 6) else "A", 5, 31)
            for key in (1, 2, 3, 4, 6, 7, 8)
        ]
        expected.append((900 + amount, None, 0, None))
    assert actual[1] == expected, (profile["dialect"], amount, actual, expected)


if __name__ == "__main__":
    report = {}
    for engine in ("postgres", "sqlite", *sys.argv[1:]):
        report[engine] = compare(engine, fixtures, lambda _: [], populate, check, (6, 0))
        print(engine, len(report[engine]["reads"]), "paired relation paths", flush=True)
    if path := os.environ.get("ASQUEEL_PATHS_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2, default=str))
