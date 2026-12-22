"""Resolve sort positions and output aliases before ordering a correlated collection."""

import json
import os
import tempfile
from contextlib import closing
from pathlib import Path

from asqueel import AsqueelDb
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from field_semantics import populate, source
from option_parity import compile_plans, database, read
from support.option_reads import query

# "amount" is deliberately the alias of id and also an input column.
COLUMNS = "$id AS amount,$amount AS total"
SORTS = [
    ("1 DESC", [15, 12, 11, 10]),
    ("(1) ASC", [10, 11, 12, 15]),
    ("amount ASC", [10, 11, 12, 15]),
    ('"amount" DESC', [15, 12, 11, 10]),
    ("2 DESC NULLS LAST,1 DESC", [12, 11, 10, 15]),
    ("total ASC NULLS FIRST,amount DESC", [15, 10, 12, 11]),
    ("$amount DESC NULLS LAST,1 DESC", [12, 11, 10, 15]),
    ("COALESCE($amount,0) DESC,1 DESC", [12, 11, 10, 15]),
    ("COALESCE($amount,0) DESC,amount ASC", [11, 12, 10, 15]),
]
INVALID = ["0 DESC", "3 DESC", "(3) ASC", "COALESCE($amount,0),3 DESC"]
VALUES = {10: 4, 11: 7, 12: 7, 13: None, 15: None}


def expected(ids, limited):
    def item(i):
        return {"amount": i, "total": VALUES[i]}

    return [
        (1, [item(i) for i in (ids[:2] if limited else ids)]),
        (2, [item(13)]),
        (3, None if limited else []),
    ]


def fixtures(dialect, tmp):
    specs = [(f"records{i}", COLUMNS, order) for i, (order, _) in enumerate(SORTS)]
    cfg = source(
        dialect,
        "pg_temp" if dialect == "postgres" else "main",
        (False, False, False),
        tmp,
        collections=specs if dialect != "sqlite" else (),
    )
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = []
        for i, (order, _) in enumerate(SORTS + [(s, None) for s in INVALID]):
            for limited in (False, True):
                if limited and (dialect == "sqlite" or i >= len(SORTS)):
                    continue
                columns = (
                    f"$id,$records{i}"
                    if limited
                    else f"$id,@sales.order_by('{order}').aggregate(to_json({COLUMNS}) AS entries)"
                )
                cases.append(
                    dict(
                        query(db, "items", columns, order_by="$id"),
                        sort=i,
                        limited=limited,
                    )
                )
        for prepared, model in enumerate([cfg, prepare_source(cfg)]):
            yield {
                "source": model.source.to_tytx(),
                "dialect": dialect,
                "prepared": bool(prepared),
                "cases": cases,
            }
    finally:
        db.close()


def execute(cur, plan, dialect):
    cols, rows = read(cur, plan, dialect)
    return cols, [(i, json.loads(v) if isinstance(v, str) else v) for i, v in rows]


def reject(cur, plan, dialect, *, allow_reference=False):
    import sqlite3

    import duckdb
    import psycopg

    if dialect == "postgres":
        cur.execute("SAVEPOINT sort_position")
    try:
        read(cur, plan, dialect)
    except (psycopg.Error, sqlite3.Error, duckdb.Error) as exc:
        assert {
            "postgres": "is not in select list",
            "duckdb": "ORDER term out of range",
            "sqlite": "ORDER BY term out of range",
        }[dialect] in str(exc), exc
        return str(exc).splitlines()[0]
    finally:
        if dialect == "postgres":
            cur.execute("ROLLBACK TO SAVEPOINT sort_position")
            cur.execute("RELEASE SAVEPOINT sort_position")
    if allow_reference:
        return None
    raise AssertionError((dialect, plan["sql"]))


def run(dialect):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "queries.json"
        path.write_text(json.dumps(list(fixtures(dialect, tmp))))
        plans = compile_plans(path)
        results = []
        with database(dialect, tmp) as con, closing(con.cursor()) as cur:
            populate(cur, dialect)
            cur.execute("INSERT INTO sale VALUES (15,1,NULL)")
            for f in plans:
                for case in f["cases"]:
                    i, limited = case["sort"], case["limited"]
                    rust, ref = case["rust"], case["python"]
                    info = {"prepared": f["prepared"], "limited": limited}
                    if i >= len(SORTS):
                        order = INVALID[i - len(SORTS)]
                        info.update(
                            order=order,
                            python_error=reject(
                                cur,
                                ref,
                                dialect,
                                allow_reference=dialect == "duckdb"
                                and order == "COALESCE($amount,0),3 DESC",
                            ),
                        )
                        if dialect == "duckdb":
                            assert rust == {
                                "error": "Invalid sort position "
                                + ("0" if i == len(SORTS) else "3")
                            }, rust
                            info["compile_error"] = rust["error"]
                        else:
                            info["execution_error"] = reject(cur, rust, dialect)
                        results.append(info)
                        continue
                    order, ids = SORTS[i]
                    for key in ("params", "inputs", "metadata"):
                        assert rust[key] == ref[key], (order, key, rust, ref)
                    cols, rows = execute(cur, rust, dialect)
                    assert rows == expected(ids, limited), (
                        dialect,
                        order,
                        limited,
                        rows,
                        rust["sql"],
                    )
                    refcols, refrows = execute(cur, ref, dialect)
                    assert cols == refcols
                    if rows != refrows:
                        assert (
                            dialect == "duckdb"
                            and limited
                            and refrows == expected(ids[:2][::-1], True)
                        ), (order, rows, refrows)
                    results.append(
                        dict(
                            info,
                            order=order,
                            columns=cols,
                            rows=rows,
                            python_rows=refrows,
                            equal=rows == refrows,
                        )
                    )
            if dialect == "postgres":
                con.rollback()
        assert len(results) == 2 * (
            len(SORTS) * (1 if dialect == "sqlite" else 2) + len(INVALID)
        )
        return results


if __name__ == "__main__":
    report = {}
    for engine in ("postgres", "sqlite", "duckdb"):
        rows = report[engine] = run(engine)
        print(
            engine,
            sum("rows" in r for r in rows),
            "ordered reads",
            sum(r.get("equal") is True for r in rows),
            "paired",
            sum("python_error" in r for r in rows),
            "rejections",
            flush=True,
        )
    if path := os.environ.get("ASQUEEL_COLLECTION_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2))
