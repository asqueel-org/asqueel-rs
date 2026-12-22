"""Cross-check tenant lists on both sides of correlated subqueries."""

import itertools
import json
import os
import sys
import tempfile
import uuid
from contextlib import closing
from pathlib import Path

from asqueel import AsqueelDb
from asqueel.compiler import _TreeContext
from asqueel.model_source import prepare_source
from nested_policy_parity import FLAGS, OWNERS, SALES, populate, source
from option_parity import compile_plans, database, read
from support.option_reads import query

ENVIRONMENTS = [
    {"allowed_tenant": ["A"]},
    {"allowed_tenant": ["B"]},
    {"allowed_tenant": ["B", "A", "B"]},
    {"allowed_tenant": ["C"]},
    {"allowed_tenant": []},
    {"current_tenant": "B", "allowed_tenant": ["A"]},
    {"allowed_tenant": ["O'Neil"]},
]
BOOL = (False, True)
INVALID = [(False, True), (True, False), (False, False)]
SCOPES = list(itertools.product(ENVIRONMENTS, BOOL, BOOL, BOOL))
PARENTS = {1: "A", 2: "B", 3: "B", 4: "A", 5: None, 6: "B", 7: "A", 8: "A"}
CHILDREN = {1: "A", 2: "A", 4: None, 8: "B", 16: "B"}


def fixtures(dialect, schema):
    cfg = source(dialect, schema)
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    try:
        cases = []
        for env, outer, inner, hide in SCOPES:
            i = FLAGS.index((hide, False, inner))
            opts = {
                "columns": f"$id,$total{i},$peak{i}",
                "order_by": "$id",
                "exclude_draft": hide,
                "exclude_logical_deleted": False,
                "ignore_partition": outer,
            }
            with db.tempEnv(**env):
                case = query(db, "owners", **opts)
                compiled = db.table("app.owners").query(**opts).compiled
                case.update(
                    policy_env=env,
                    check_bindings=True,
                    reference={
                        "sql": compiled.sql,
                        "params": dict(compiled.params),
                        "inputs": list(compiled.input_parameters),
                        "values": list(compiled.value_parameters),
                        "collections": list(compiled.collection_parameters),
                    },
                )
                cases.append(case)
        # Planning can succeed before list validation. Check the actual
        # preparation boundary with a scalar at just one or both levels.
        for outer, inner in INVALID:
            env = {"allowed_tenant": "A"}
            i = FLAGS.index((False, False, inner))
            opts = {"columns": f"$id,$total{i}", "ignore_partition": outer}
            with db.tempEnv(**env):
                case = query(db, "owners", **opts)
                try:
                    _ = db.table("app.owners").query(**opts).compiled
                except ValueError as exc:
                    assert str(exc) == "Expected a collection for env_allowed_tenant"
                    case.update(
                        policy_env=env,
                        check_bindings=True,
                        reference={"error": str(exc)},
                    )
                    cases.append(case)
                else:
                    raise AssertionError((outer, inner))
        for prepared, model in enumerate((cfg, prepare_source(cfg))):
            yield {
                "source": model.source.to_tytx(),
                "dialect": dialect,
                "prepared": bool(prepared),
                "cases": cases,
            }
    finally:
        db.close()


def expected(env, outer, inner, hide):
    def visible(tenant, ignore):
        if ignore:
            return True
        if env.get("current_tenant"):
            return tenant == env["current_tenant"]
        return (
            not env["allowed_tenant"]
            or tenant is None
            or tenant in env["allowed_tenant"]
        )

    amounts = [
        v for v, d, _ in SALES if visible(CHILDREN[v], inner) and not (hide and d)
    ]
    return [
        (
            k,
            sum(amounts) if amounts and k != 5 else None,
            max((v for v in amounts if v >= 2 and k != 5), default=None),
        )
        for k, d, _ in OWNERS
        if visible(PARENTS[k], outer) and not (hide and d)
    ]


def run(dialect):
    with tempfile.TemporaryDirectory() as tmp:
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        path = Path(tmp) / "queries.json"
        path.with_name("schema").write_text(schema)
        path.write_text(json.dumps(list(fixtures(dialect, schema))))
        plans = compile_plans(path)
        results = []
        errors = []
        with database(dialect, tmp) as db, closing(db.cursor()) as cur:
            populate(cur, dialect)
            cur.execute("UPDATE owners SET tenant=NULL WHERE id=5")
            cur.execute("UPDATE sales SET tenant=NULL WHERE amount=4")
            for f in plans:
                for q, scope in zip(f["cases"][-len(INVALID) :], INVALID, strict=True):
                    assert "sql" in q["rust"] and "sql" in q["python"]
                    assert q["bound"] == q["reference"], (scope, q["bound"])
                    errors.append(
                        {
                            "prepared": f["prepared"],
                            "ignore": scope,
                            "message": q["bound"]["error"],
                        }
                    )
                for q, scope in zip(f["cases"][: -len(INVALID)], SCOPES, strict=True):
                    for key in ("params", "metadata", "inputs"):
                        assert q["rust"].get(key) == q["python"][key], (
                            scope,
                            key,
                            q["rust"],
                            q["python"],
                        )
                    bound, ref = q["bound"], q["reference"]
                    for key in ("params", "inputs", "collections", "values"):
                        value = bound.get(key)
                        if dialect == "duckdb" and key == "params":
                            value = {
                                (
                                    "__asq_" + k.encode().hex()
                                    if k.startswith("__asq_")
                                    else k
                                ): v
                                for k, v in value.items()
                            }
                        assert value == ref[key], (scope, key, value, ref[key], bound)
                    env, outer, inner, _ = scope
                    has_list = bool(
                        env["allowed_tenant"]
                        and not env.get("current_tenant")
                        and not (outer and inner)
                    )
                    assert bound["collections"] == (
                        ["env_allowed_tenant"] if has_list else []
                    )
                    assert "O'Neil" not in bound["sql"]
                    columns, rows = read(cur, bound, dialect)
                    assert rows == expected(*scope), (
                        scope,
                        rows,
                        expected(*scope),
                        bound,
                    )
                    cur.execute(ref["sql"], ref["params"])
                    python_columns = [
                        (d[0], d[1] if dialect in ("postgres", "sqlite") else str(d[1]))
                        for d in cur.description
                    ]
                    python_rows = list(cur.fetchall())
                    assert columns == python_columns and rows == python_rows, (
                        scope,
                        columns,
                        python_columns,
                        rows,
                        python_rows,
                    )
                    results.append(
                        {
                            "prepared": f["prepared"],
                            "scope": scope,
                            "params": bound["params"],
                            "collections": bound["collections"],
                            "rows": rows,
                            "columns": columns,
                        }
                    )
            if dialect == "postgres":
                db.rollback()
        assert len(results) == 112
        assert len(errors) == 6
        return {"reads": results, "errors": errors}


if __name__ == "__main__":
    report = {}
    for engine in ("postgres", "sqlite", *sys.argv[1:]):
        report[engine] = run(engine)
        print(
            engine,
            len(report[engine]["reads"]),
            "paired tenant list reads",
            len(report[engine]["errors"]),
            "binding errors",
            flush=True,
        )
    if path := os.environ.get("ASQUEEL_TENANT_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2, default=str))
