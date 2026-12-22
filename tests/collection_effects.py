"""Independent expected results for selectors, aggregates and pivot domains."""

import json
import os
import subprocess
import sys
import tempfile
import uuid
from contextlib import closing
from decimal import Decimal
from pathlib import Path

from option_parity import database, read
from support.collection_expectations import INVOICES, LINES, PAIRS, cases, rebindings

ROOT = Path(__file__).resolve().parents[1]


def populate(cur, engine):
    ddl = "CREATE TEMP TABLE" if engine == "postgres" else "CREATE TABLE"
    stamp = "DATETIME2" if engine == "mssql" else "TIMESTAMP"
    cur.execute(f"{ddl} app_customer(id INTEGER PRIMARY KEY)")
    cur.execute(
        f"{ddl} app_invoice(id INTEGER PRIMARY KEY,customer_id INTEGER,qty INTEGER,total DECIMAL(12,2),category VARCHAR(8),stamp {stamp} NULL)"
    )
    cur.execute(
        f"{ddl} app_line(id INTEGER PRIMARY KEY,invoice_id INTEGER,amount DECIMAL(12,2))"
    )
    marker = "%s" if engine in ("postgres", "mysql", "mssql") else "?"
    for name, rows in [
        ("customer", [(1,), (2,), (3,), (4,)]),
        ("invoice", INVOICES),
        ("line", LINES),
    ]:
        cur.executemany(
            f"INSERT INTO app_{name} VALUES ({','.join([marker] * len(rows[0]))})", rows
        )


# Require a semantic action on the actual projection. Generated child filters
# and native SQL words do not count as evidence for the parent.
def actions(path):
    active = False
    events = []
    for line in path.read_text().splitlines():
        if line.startswith("probe "):
            active = True
            direct = set()
            inside = set()
        elif active and line.startswith("semantic "):
            _, relation, kind, rule = line.split(" ", 3)
            if kind not in {"Projection", "Columns", "Native", "Word", "Quoted"}:
                (direct if relation == "direct" else inside).add(rule)
        elif active and line.startswith("parol columns "):
            active = False
            events.append((sorted(direct), sorted(inside - direct)))
    return events


def run(engine, binary):
    probes = list(cases())
    with tempfile.TemporaryDirectory() as tmp:
        log = Path(tmp)
        schema = "asq_" + uuid.uuid4().hex
        (log / "schema").write_text(schema)
        data = "".join(f"columns\tvalid\t{expr}\n" for _, expr, _ in probes)
        with (
            (log / "corpus.jsonl").open("w") as out,
            (log / "corpus.trace").open("w") as trace,
        ):
            subprocess.run(
                [binary, "--stdin"],
                env=dict(
                    os.environ,
                    ASQUEEL_PAROL_BACKEND=engine,
                    ASQUEEL_PAROL_SCHEMA=schema,
                    ASQUEEL_PAROL_TRACE="1",
                ),
                input=data,
                text=True,
                stdout=out,
                stderr=trace,
                check=True,
            )
        subprocess.run(
            [sys.executable, str(ROOT / "tests/support/parol_reference.py"), tmp],
            check=True,
        )
        rust = [
            json.loads(line) for line in (log / "corpus.jsonl").read_text().splitlines()
        ]
        reference = json.loads((log / "corpus.python").read_text())
        results = []
        with database(engine, tmp) as db, closing(db.cursor()) as cur:
            populate(cur, engine)
            for (key, expr, expected), plan, ref, (direct, inside) in zip(
                probes, rust, reference, actions(log / "corpus.trace"), strict=True
            ):
                assert "sql" in plan and "sql" in ref, (
                    key,
                    plan.get("error"),
                    ref.get("error"),
                )
                for item in ("metadata", "params", "inputs"):
                    assert plan[item] == ref[item], (key, item, plan[item], ref[item])
                cols, rows = read(cur, plan, engine)
                assert sorted(rows) == expected, (key, rows, expected, plan["sql"])
                other, paired = read(cur, ref, engine)
                assert cols == other and sorted(rows) == sorted(paired), (
                    key,
                    cols,
                    other,
                    rows,
                    paired,
                )
                assert any(
                    r.split(":")[0] in {"Choice", "Scalar", "Exists", "Bundle"}
                    for r in direct
                ), (key, direct)
                bound = []
                for value, values in rebindings(key):
                    assert plan["inputs"] == ["minimum"] and plan["params"] == {
                        "minimum": 100
                    }
                    params = {"minimum": value}
                    changed = read(cur, {**plan, "params": params}, engine)
                    reference_changed = read(cur, {**ref, "params": params}, engine)
                    assert changed[0] == reference_changed[0] == cols
                    expected_bound = list(enumerate(values, 1))
                    assert (
                        sorted(changed[1])
                        == sorted(reference_changed[1])
                        == expected_bound
                    ), (key, value, changed)
                    bound.append({"value": value, "rows": sorted(changed[1])})
                results.append(
                    {
                        "key": key,
                        "direct": direct,
                        "inside": inside,
                        "bindings": bound,
                        "expr": expr,
                        "expected": expected,
                        "columns": cols,
                        "rows": sorted(rows),
                        "metadata": plan["metadata"],
                        "params": plan["params"],
                        "inputs": plan["inputs"],
                    }
                )
            if engine == "postgres":
                db.rollback()
        index = {r["key"]: r for r in results}
        for left, right, equal in PAIRS:
            a, b = index[left], index[right]
            assert (a["rows"] == b["rows"]) == equal, (left, right)
            assert a["columns"] == b["columns"], (left, right)
            b.setdefault("pairs", []).append({"other": left, "same_rows": equal})
        return results


def exact_integer(value):
    # All numeric expectations in this fixture are exact integers.
    if isinstance(value, Decimal) and value == int(value):
        return int(value)
    raise TypeError(repr(value))


if __name__ == "__main__":
    subprocess.run(
        ["cargo", "build", "--locked", "--example", "parol_cases"], cwd=ROOT, check=True
    )
    binary = (
        Path(os.environ.get("CARGO_TARGET_DIR", ROOT / "target"))
        / "debug/examples/parol_cases"
    )
    report = {}
    engines = sys.argv[1:] or ["sqlite", "duckdb"]
    if engines == ["--postgres-only"]:
        engines = []
    for engine in ("postgres", *engines):
        report[engine] = run(engine, binary)
        print(engine, len(report[engine]), "collection effects", flush=True)
        if path := os.environ.get("ASQUEEL_EFFECTS_REPORT"):
            Path(path).write_text(json.dumps(report, indent=2, default=exact_integer))
