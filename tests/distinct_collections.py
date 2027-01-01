"""DISTINCT must exclude the hidden ordering rank before child pagination."""

import json
import os
import sys
import tempfile
from collections import Counter
from contextlib import closing
from itertools import product
from pathlib import Path

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from field_semantics import populate
from option_parity import compile_plans, database, read
from support.option_reads import query


def specs(dialect):
    modes = ["json", "pair"]
    if dialect != "sqlite":
        modes.append("legacy")
    if dialect == "duckdb":
        modes.append("join")
    for mode, desc, distinct, page in product(
        modes,
        (False, True),
        (False, True),
        ({}, {"limit": 3}, {"offset": 2, "limit": 1}),
    ):
        for hidden in (False, True):
            if hidden and dialect != "duckdb" or not hidden and mode == "join":
                continue
            order = ("$id" if hidden else "$amount") + (" DESC" if desc else " ASC")
            if not hidden:
                order += " NULLS LAST"
            yield mode, desc, dict(order_by=order, distinct=distinct, **page)


def fixtures(dialect):
    cfg = SqlDatabaseConfig()
    root = cfg.source.db("distinct_rows", implementation=dialect)
    root.connection(
        "main",
        **(
            {"dsn": "application_name=distinct_rows"}
            if dialect == "postgres"
            else {"database": ":memory:"}
        ),
    )
    pkg = root.packages().package(
        "app", sqlschema="pg_temp" if dialect == "postgres" else "main", sqlprefix=False
    )
    t = pkg.table("items", pkey="id")
    t.column("id", dtype="L")
    for i, (mode, _, opts) in enumerate(specs(dialect)):
        child = dict(table="app.sale", where="$owner=#THIS.id", **opts)
        if mode == "legacy":
            t.subQueryColumn(
                f"ordered{i}", query=dict(child, columns="$amount"), mode="json"
            )
        else:
            measure = {
                "pair": "to_json($owner AS client, $amount AS value)",
                "json": "to_json($amount)",
                "join": "sum(COALESCE(CAST($amount AS text),'-'),',')",
            }[mode]
            t.subQueryColumn(f"ordered{i}", query=child, aggr=measure)
    child = pkg.table("sale", pkey="id")
    for name in ("id", "owner", "amount"):
        child.column(name, dtype="L")
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = [
            query(db, "items", f"$id,$ordered{i}", order_by="$id")
            for i, _ in enumerate(specs(dialect))
        ]
    finally:
        db.close()
    return [
        {
            "source": m.source.to_tytx(),
            "dialect": dialect,
            "cases": cases,
            "prepared": bool(i),
        }
        for i, m in enumerate((cfg, prepare_source(cfg)))
    ]


def expected(mode, desc, opts):
    def group(owner, values):
        if desc:
            values.reverse()
            if opts["order_by"].startswith("$amount"):
                values.sort(key=lambda v: v is None)
        if opts["distinct"]:
            values = list(dict.fromkeys(values))
        values = values[opts.get("offset", 0) :][: opts.get("limit")]
        if mode == "join":
            return ",".join("-" if v is None else str(v) for v in values)
        if mode == "legacy" and not values:
            return None
        return [
            {"value": v, "client": owner} if mode == "pair" else {"amount": v}
            for v in values
        ]

    return [
        (1, group(1, [4, 7, 7, None, None])),
        (2, group(2, [None])),
        (3, group(3, [])),
    ]


def fetch(cur, plan, dialect, mode):
    cols, rows = read(cur, plan, dialect)
    if mode != "join":
        rows = [(i, json.loads(v) if isinstance(v, str) else v) for i, v in rows]
    return cols, rows


def run(dialect):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "queries.json"
        path.write_text(json.dumps(fixtures(dialect)))
        plans = compile_plans(path)
        results = []
        with database(dialect, tmp) as db, closing(db.cursor()) as cur:
            populate(cur, dialect)
            cur.execute("INSERT INTO sale VALUES (15,1,NULL),(16,1,NULL)")
            for f in plans:
                for case, (mode, desc, opts) in zip(
                    f["cases"], specs(dialect), strict=True
                ):
                    rust, ref = case["rust"], case["python"]
                    for key in ("params", "inputs", "metadata"):
                        assert rust[key] == ref[key], (key, rust, ref)
                    data = fetch(cur, rust, dialect, mode)
                    compare = fetch(cur, ref, dialect, mode)
                    assert data[0] == compare[0] and data[1] == expected(
                        mode, desc, opts
                    ), (mode, opts, data, compare)
                    if data != compare:
                        # The Python DuckDB wrapper sometimes loses ordering
                        # after a correlated LIMIT. Keep the discrepancy visible.
                        assert (
                            dialect == "duckdb"
                            and mode == "pair"
                            and not opts["distinct"]
                            and opts.get("limit") == 3
                            and data[1][1:] == compare[1][1:]
                        ), (mode, opts, data, compare)
                        assert Counter(
                            json.dumps(v, sort_keys=True) for v in data[1][0][1]
                        ) == Counter(
                            json.dumps(v, sort_keys=True) for v in compare[1][0][1]
                        )
                    if dialect == "duckdb":
                        hidden = opts["order_by"].startswith("$id")
                        assert ("DISTINCT ON (" in rust["sql"]) == (
                            hidden and opts["distinct"]
                        )

                    results.append(
                        {
                            "mode": mode,
                            "options": opts,
                            "prepared": f["prepared"],
                            "columns": data[0],
                            "rows": data[1],
                            "python_rows": compare[1],
                            "equal": data == compare,
                            "sql": rust["sql"],
                            "python": ref["sql"],
                        }
                    )
        return results


if __name__ == "__main__":
    report = {}
    for engine in sys.argv[1:] or ("postgres", "sqlite", "duckdb"):
        report[engine] = run(engine)
        print(
            engine,
            len(report[engine]),
            "collection reads",
            sum(r["equal"] for r in report[engine]),
            "matching Python",
        )
    if path := os.getenv("ASQUEEL_DISTINCT_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2))
