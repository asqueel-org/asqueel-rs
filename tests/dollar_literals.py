"""Preserve opaque SQL literals while compiling adjacent Asqueel syntax."""

import json
import os
import sys
import tempfile
from contextlib import closing
from pathlib import Path

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from option_parity import database, read
from support.option_reads import query
from support.traced_plans import compile_traced

LITERALS = {
    "plain": ("", "Hello"),
    "tag": ("tag", "abc"),
    "field": ("", "price $missing"),
    "relation": ("", "@ghost.field"),
    "macro": ("tag", "#ENV(missing), ( :hidden"),
    "quoted": ("tag", "it's ' AS test, $$ end"),
    "predicate": ("", "x = y"),
    "opaque": ("q2", "Δ $id, @ghost.aggr(count()) /* :hidden */ -- )"),
    "newline": ("A_1", "a\n) AS x, \" $untagged$ '"),
}


def native_literals():
    for label, (name, text) in LITERALS.items():
        tag = f"${name}$"
        yield label, f"{tag}{text}{tag} AS txt", {}, text
    yield "alias", '$$a$$ AS "a$$b"', {}, "a"
    yield "formula", "$literal", {}, "#ENV(missing), :hidden"
    yield (
        "where",
        "$id",
        {
            "where": "$id>=:start AND $$:hidden$$=$q$:hidden$q$",
            "sqlparams": {"start": 2},
        },
        None,
    )
    yield (
        "mixed",
        "COALESCE(NULL, $q$@fake.field$q$) AS txt",
        {"where": "$id>=:start", "sqlparams": {"start": 2}},
        "@fake.field",
    )
    yield "escape", r"E'it\'s, Δ AS txt' AS txt", {}, "it's, Δ AS txt"
    yield "etemplate", "e'$id' AS txt", {}, '"t0"."id"'
    yield (
        "emacro",
        r"E'it\'s #ENV(missing) :hidden )' AS txt",
        {},
        "it's #ENV(missing) :hidden )",
    )
    yield "edoubled", r"E'it''s \\ $id' AS txt", {}, 'it\'s \\ "t0"."id"'
    yield "epredicate", "e'a = :hidden' AS txt", {}, "a = :hidden"
    yield (
        "eparam",
        r"E'it\'s :start' AS txt",
        {"where": "$id>=:start", "sqlparams": {"start": 2}},
        "it's :start",
    )


def probes(dialect):
    if dialect in ("postgres", "duckdb"):
        yield from native_literals()
    yield (
        "block",
        "'safe' /* Δ /* x */ @ghost.id ) #ENV(no) , :hidden */ AS txt",
        {},
        "safe",
    )
    yield "deep", "'ok' /* /* /* inner */ , */ ' -- AS x $missing */ AS txt", {}, "ok"
    yield "quotedblock", "'/* a /* b */ c */' AS txt", {}, "/* a /* b */ c */"
    yield (
        "condition",
        "'kept' AS txt",
        {
            "where": "$id /* /* inner */ , :hidden $missing */ >= :start",
            "sqlparams": {"start": 2},
        },
        "kept",
    )
    yield "commentformula", "$commented AS txt", {}, "formula"
    comment = "/* Δ /* inner */ @ghost.id $missing, :hidden */"
    yield (
        "grouped",
        "'group' AS txt",
        {
            "group_by": f"$id {comment}",
            "having": f"$id {comment} >= :start",
            "order_by": f"$id {comment} DESC",
            "sqlparams": {"start": 2},
        },
        "group",
    )
    yield "control", "'ordinary' AS txt", {}, "ordinary"


def models(dialect):
    cfg = SqlDatabaseConfig()
    root = cfg.source.db("quoted", implementation=dialect)
    root.connection(
        "main",
        **(
            {"dsn": "application_name=quoted"}
            if dialect == "postgres"
            else {"database": ":memory:"}
        ),
    )
    table = (
        root.packages()
        .package(
            "app",
            sqlschema={"postgres": "pg_temp", "duckdb": "main", "mssql": "dbo"}[
                dialect
            ],
            sqlprefix=False,
        )
        .table("t", pkey="id")
    )
    table.column("id", dtype="I")
    if dialect != "mssql":
        table.formulaColumn("literal", "$x$#ENV(missing), :hidden$x$", dtype="T")
    table.formulaColumn(
        "commented", "'formula' /* x /* inner */ $missing */", dtype="T"
    )
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    cases = []
    try:
        for label, field, opts, _ in probes(dialect):
            columns = "$id" if label == "where" else "$id," + field
            args = {"columns": columns, "order_by": "$id", **opts}
            try:
                case = query(db, "t", **args)
            except (ValueError, NotImplementedError, KeyError, IndexError) as err:
                case = {"table": "app.t", **args, "python": {"error": str(err)}}
            cases.append({**case, "trace_label": label})
    finally:
        db.close()
    return [
        {
            "source": model.source.to_tytx(),
            "dialect": dialect,
            "prepared": bool(i),
            "cases": cases,
        }
        for i, model in enumerate((cfg, prepare_source(cfg)))
    ]


def run(dialect):
    results = []
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "queries.json"
        plans, traces = compile_traced(path, models(dialect))
        with database(dialect, tmp) as db, closing(db.cursor()) as cur:
            create = "CREATE TABLE" if dialect == "mssql" else "CREATE TEMP TABLE"
            cur.execute(create + " t(id integer PRIMARY KEY)")
            cur.execute("INSERT INTO t VALUES (1),(2),(3)")
            for model in plans:
                for case, (label, _, opts, value) in zip(
                    model["cases"], probes(dialect), strict=True
                ):
                    trace = next(traces)
                    rust, ref = case["rust"], case["python"]
                    assert "sql" in rust, (label, rust)
                    assert rust["params"] == opts.get("sqlparams", {}) and rust[
                        "inputs"
                    ] == list(rust["params"]), (label, rust)
                    assert "branch Field:" in trace and not any(
                        "branch " + node + ":" in trace
                        for node in ("Environment", "Related", "Bundle", "NamedQuery")
                    ), label
                    ids = [2, 3] if opts else [1, 2, 3]
                    if label == "grouped":
                        ids.reverse()
                    expected = [(i,) if label == "where" else (i, value) for i in ids]
                    observed = read(cur, rust, dialect)
                    names = ["id"] + (
                        []
                        if label == "where"
                        else [{"alias": "a$$b", "formula": "literal"}.get(label, "txt")]
                    )
                    assert observed[1] == expected and [
                        x[0] for x in observed[0]
                    ] == names == [c["name"] for c in rust["metadata"]], (
                        label,
                        observed,
                        rust,
                    )
                    types = {
                        "postgres": [23, 25],
                        "duckdb": ["INTEGER", "VARCHAR"],
                        "mssql": ["3", "1"],
                    }[dialect]
                    assert observed[0] == list(
                        zip(names, types[: len(names)], strict=True)
                    ), (label, observed)
                    if label == "control":
                        assert "sql" in ref, ref
                    if "error" not in ref:
                        for key in ("params", "inputs", "metadata"):
                            assert rust[key] == ref[key], (label, key, rust, ref)
                        assert observed == read(cur, ref, dialect), (label, ref)
                    results.append(
                        {
                            "case": label,
                            "prepared": model["prepared"],
                            "sql": rust["sql"],
                            "params": rust["params"],
                            "rows": observed[1],
                            "cursor": observed[0],
                            "python_error": ref.get("error"),
                        }
                    )
    return results


if __name__ == "__main__":
    report = {}
    for engine in sys.argv[1:] or ("postgres", "duckdb"):
        report[engine] = run(engine)
        print(
            engine,
            len(report[engine]),
            "reads",
            sum(r["python_error"] is None for r in report[engine]),
            "direct matches",
        )
    if target := os.getenv("ASQUEEL_DOLLAR_REPORT"):
        Path(target).write_text(json.dumps(report, indent=2, ensure_ascii=False))
