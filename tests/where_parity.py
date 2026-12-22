"""Compare model-aware WHERE compilation and native fetch on the same two databases."""
import argparse
import json
import os
from pathlib import Path
import subprocess
from tempfile import TemporaryDirectory
from types import SimpleNamespace

from asqueel import SqlDatabaseConfig
from asqueel._legacy_sql import embed_field_parameters
from multihop_parity import PROJECT, migrated_db


def check_embed_oracle():
    oracle = PROJECT.parent / "asqueel/tests/oracles/legacy_r2.json"
    model = SimpleNamespace(columns={"id", "total"}, virtual_columns={"double_total"},
                            relations={"@customer_id"})
    vectors = []
    for row in json.loads(oracle.read_text())["records"]:
        if row["kind"] != "embed":
            continue
        if any(isinstance(v, dict) and "bytes_hex" in v for v in row["params"].values()):
            continue  # kw! currently exposes JSON bindings, without a Python bytes type.
        text, used = embed_field_parameters(row["where"], row["params"], model)
        assert text == row["legacy"]["value"]
        vectors.append(dict(name=row["name"], where=row["where"], params=row["params"],
                            text=text, used=sorted(used)))
    with TemporaryDirectory() as tmp:
        fixture = Path(tmp) / "embed.json"
        fixture.write_text(json.dumps(vectors))
        subprocess.run(["cargo", "test", "--offline", "--quiet", "--lib", "python_embed_oracle",
                        "--", "--ignored"], cwd=PROJECT, check=True,
                       env={**os.environ, "ASQUEEL_EMBED_ORACLE": str(fixture)})
    print(f"{len(vectors)} Python embedding vectors match, including consumed names.")


def declare(pkg):
    t = pkg.table("customer", pkey="id", sqlname="clients")
    t.column("id", dtype="I", sqlname="client_key")
    t.column("name", dtype="T", sqlname="caption")
    for name in ("expr", "escaped", "literal", "pkey_text"):
        t.column(name, dtype="T")
    t.column("parent_id", dtype="I").relation("app.customer.id", relation_name="children")
    t.formulaColumn("twice", "$id * 2", dtype="I")


def compare(db, tmp, backend):
    if os.getenv("ASQUEEL_RAW_SQL") == "1":
        from asqueel.compiler import _TreeContext
        db.compiler.context_class = _TreeContext
    table = db.table("app.customer")
    table.insert(dict(id=1, name="$absent", literal="@absent.name", expr="$id + 1",
                      escaped=r"\$id", pkey_text="$pkey"))
    table.insert(dict(id=2, name="O'Neil", parent_id=1, escaped=r"\@parent_id.name"))
    db.commit()
    source = SqlDatabaseConfig()
    declare(source.source.db("parity", implementation=backend).packages().package(
        "app", sqlschema=table.model.sqlschema, sqlprefix=False))
    cases = []

    def case(name, predicate, params, ids, columns="$id", order="$id"):
        options = dict(columns=columns, where=predicate, sqlparams=params, order_by=order)
        plan = db.compiler.plan_select("app.customer", **options)
        query = table.query(**options)
        rows = [dict(row) for row in query.fetch()]
        assert [r["id"] for r in rows] == ids, (name, rows)
        assert dict(plan.params) == params, (name, plan.params)
        cases.append(dict(name=name, table="app.customer", columns=columns, order_by=order,
                          predicate=predicate, params=dict(plan.params), prepared_params=dict(query.compiled.params),
                          input_parameters=list(plan.input_parameters),
                          sql=plan.get_sqltext(db.adapter), rows=rows))
        if backend == "postgres":
            # Inspect psycopg's actual protocol conversion, including reused positional slots.
            from psycopg._queries import PostgresQuery
            from psycopg.adapt import Transformer
            native = PostgresQuery(Transformer())
            native.convert(query.compiled.sql, query.compiled.params)
            cases[-1]["native_sql"] = native.query.decode()
            cases[-1]["native_values"] = [query.compiled.params[k] for k in native._order or ()]
        else:
            assert query.compiled.sql == cases[-1]["sql"]
        return rows

    case("original audit", "$id=:other", {"other": "$id"}, [1, 2])
    case("unused explicit sqlparam", "$id=:active", {"other": "$id", "active": 1}, [1])
    try:
        table.query("$id", where="$name=:other").fetch()
    except ValueError as exc:
        assert str(exc) == "Missing query parameters: other"
    else:
        raise AssertionError("Missing query binding accepted")
    case("explicit NULL", "$name=:other", {"other":None}, [])
    case("virtual column", "$id<:other", {"other": "$twice"}, [1, 2])
    case("relation on right", "$parent_id=:other", {"other": "@parent_id.id"}, [2])
    case("relation checked on first segment", "$id=:other", {"other": "@parent_id.id + 1"}, [2])
    case("multi-hop null", ":other IS NULL", {"other": "@parent_id.@parent_id.name"}, [1, 2])
    case("two comparisons with shared prefix", "$id>=:p AND $id<=:p2",
         {"p": "$id", "p2": 1}, [1])
    case("repeated embedded input", ":other=$id AND :other>:minimum", {"other": "$id", "minimum": 1}, [2])
    # One replacement introduces a new placeholder. Python visits inputs in caller order.
    fragment = "@parent_id.id IS NOT NULL AND :later = :later"
    case("introduced placeholder visited", ":fragment",
         {"fragment": fragment, "later": "$id"}, [2])
    case("introduced placeholder already visited", ":fragment",
         {"later": "$id", "fragment": fragment}, [2])
    case("unicode word boundary", "$id=:soglia_è AND $id=:soglia_è2",
         {"soglia_è": "$id", "soglia_è2": 1}, [1])
    case("legacy replacement inside quotes", "':other' = ':other'", {"other": "$id"}, [1, 2])
    case("conditional template with symbolic input", "$id=:other ${AND $id>1}", {"other": "$id"}, [2])
    case("preserve clause spacing", "$id  =  :other", {"other": "$id"}, [1, 2])
    assert case("same input stays bound outside WHERE", "$id=:other", {"other": "$id"}, [1, 2],
                "$id, :other AS original", ":other, $id")[0]["original"] == "$id"
    for field, value, ids in [
            ("name", "$absent", [1]), ("literal", "@absent.name", [1]),
            ("name", "O'Neil", [2]), ("escaped", r"\$id", [1]),
            ("escaped", r"\@parent_id.name", [2]), ("expr", "$id + 1", [1]),
            ("pkey_text", "$pkey", [1]), ("id", 2, [2]), ("name", None, [])]:
        case(f"literal {value!r}", f"${field}=:other", {"other": value}, ids)
    rows = case("duplicate aliases in scalar projection", "$id=:other", {"other": "$id"},
                [1, 2], "$id AS dup,$id,$name AS dup")
    assert rows[0] == {"dup": "$absent", "id": 1}
    valid = len(cases)
    for name, value in [("unknown relation tail", "@parent_id.absent"),
                        ("inverse collection as scalar", "@children.id"),
                        ("aggregate in WHERE", "@children.aggregate(sum($id))")]:
        opts = dict(columns="$id", where="$id=:other", sqlparams={"other": value}, order_by="$id")
        try:
            db.compiler.plan_select("app.customer", **opts)
        except (ValueError, NotImplementedError) as error:
            cases.append(dict(name=name, table="app.customer", columns="$id", order_by="$id",
                              predicate=opts["where"], params=opts["sqlparams"],
                              kind=type(error).__name__, error=str(error)))
        else:
            raise AssertionError(f"Python accepted {name}")
    fixture = tmp / "oracle.json"
    fixture.write_text(json.dumps(dict(cases=cases, source=source.source.to_tytx(), invalid=[],
                                       sqlite=str(tmp / "options.sqlite") if backend == "sqlite" else None)))
    subprocess.run(["cargo", "test", "--offline", "--quiet", "--test", "multihop_postgres", "--", "--ignored"],
                   cwd=PROJECT, env={**os.environ, "ASQUEEL_RELATION_CASES": str(fixture)}, check=True)
    if backend == "postgres":
        subprocess.run(["cargo", "test", "--offline", "--quiet", "--lib", "python_native_bindings",
                        "--", "--ignored"], cwd=PROJECT, check=True,
                       env={**os.environ, "ASQUEEL_RELATION_CASES": str(fixture)})
    print(f"{backend}: {valid} identical plans, parameter maps and ordered results; {len(cases) - valid} identical compilation errors.")


if __name__ == "__main__":
    parser = argparse.ArgumentParser()
    parser.add_argument("backends", choices=("postgres", "sqlite"), nargs="+")
    backends = parser.parse_args().backends
    check_embed_oracle()
    for backend in backends:
        with TemporaryDirectory() as tmp:
            with migrated_db(backend, Path(tmp), declare) as db:
                compare(db, Path(tmp), backend)
