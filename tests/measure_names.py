"""Public names of explicit measures and generated pivot buckets."""

import json
import os
import sys
import tempfile
import uuid
from contextlib import closing
from pathlib import Path

from bundle_variants import fixtures
from option_parity import compile_plans, database, read
from support.entry_fixture import populate

PREFIX = "measure_" + "x" * 52
BASE = PREFIX + "ab"
RESERVED = PREFIX + "_01"
CASES = {
    "later": (f"count() AS n,sum($amount) AS {RESERVED}", ["n", RESERVED], [(4, 17), (1, None), (0, None)]),
    "outer": (f"sum($amount) AS {RESERVED}", [RESERVED], [(17,), (None,), (None,)]),
    "pivot": (
        f"count() AS {BASE},pivot=($qty,[2,0])",
        [PREFIX + "_02", RESERVED],
        [(2, 0), (0, 1), (0, 0)],
    ),
    "sum_pivot": (
        f"sum($amount) AS {BASE},pivot=($qty,[2,0])",
        [PREFIX + "_02", RESERVED],
        [(12, None), (None, None), (None, None)],
    ),
    "collision": (
        (f"sum($amount) AS {RESERVED}", f"count() AS {BASE},pivot=($qty,[2,0])"),
        [RESERVED, PREFIX + "_03", PREFIX + "_02"],
        [(17, 2, 0), (None, 0, 1), (None, 0, 0)],
    ),
    "duplicate": (
        ("count() AS units,pivot=($qty,[2])", "count() AS units_2"),
        None,
        None,
    ),
    "sharp_s": ("count() AS units,pivot=($tag,['Straße','STRASSE'])", None, None),
    "sigma": ("count() AS units,pivot=($tag,['ΟΣ','οσ'])", None, None),
    "ligature": ("count() AS units,pivot=($tag,['ﬃ','FFI'])", None, None),
    "explicit_conflict": (
        ("count() AS units,pivot=($tag,['ß'])", "sum($amount) AS units_ss"),
        None,
        None,
    ),
    "folded_prefix": (
        f"count() AS {PREFIX[:57]},pivot=($tag,['ßabcd','sswxyz'])",
        [PREFIX[:57] + "_ß_02", PREFIX[:57] + "_ss_01"],
        [(1, 0), (0, 1), (0, 0)],
    ),
    "unicode": (
        f"count() AS {PREFIX[:58]},pivot=($tag,['東京','大阪'])",
        [PREFIX[:58] + "__02", PREFIX[:58] + "__01"],
        [(1, 0), (0, 1), (0, 0)],
    ),
    "mixed": (
        "sum($amount) AS Total,sum($qty) AS Units",
        ["Total", "Units"],
        [(17, 3), (None, 0), (None, None)],
    ),
}


def expressions():
    for label, (body, _, _) in CASES.items():
        groups = (body,) if isinstance(body, str) else body
        yield label, ",".join(f"@items.aggregate({group})" for group in groups)


def run(dialect):
    with tempfile.TemporaryDirectory() as tmp:
        schema = {
            "postgres": "pg_temp",
            "mysql": "asq_" + uuid.uuid4().hex,
            "mssql": "dbo",
        }.get(dialect, "main")
        path = Path(tmp) / "plans.json"
        path.with_name("schema").write_text(schema)
        path.write_text(json.dumps(fixtures(dialect, schema, expressions)))
        plans = compile_plans(path)
        results = []
        with database(dialect, tmp) as db, closing(db.cursor()) as cursor:
            populate(cursor, dialect)
            if dialect == "mssql":
                cursor.execute("ALTER TABLE entries ALTER COLUMN tag nvarchar(12) NULL")
            marker = "%s" if dialect in ("postgres", "mssql", "mysql") else "?"
            for row, tag in [(11, "東京"), (21, "大阪"), (12, "ßabcd")]:
                cursor.execute(
                    f"UPDATE entries SET tag={marker} WHERE id={marker}", (tag, row)
                )
            cursor.execute("SELECT tag FROM entries WHERE id IN (11,21) ORDER BY id")
            assert list(cursor.fetchall()) == [("東京",), ("大阪",)]
            for item in plans:
                for case in item["cases"]:
                    label = case["trace_label"]
                    if label in ("folded_prefix", "unicode"):
                        tag = "sswxyz" if label == "folded_prefix" else "大阪"
                        cursor.execute(
                            f"UPDATE entries SET tag={marker} WHERE id=21", (tag,)
                        )
                    _, names, expected = CASES[label]
                    ref, rust = case["python"], case["rust"]
                    if names is None:
                        assert (
                            ref["error"].startswith(
                                ("Duplicate generated column", "Duplicate pivot column")
                            )
                            and rust == ref
                        ), (label, ref, rust)
                        results.append(
                            {
                                "case": label,
                                "prepared": item["prepared"],
                                "error": ref["error"],
                            }
                        )
                        continue
                    assert "error" not in ref and "error" not in rust, (
                        label,
                        ref.get("error"),
                        rust.get("error"),
                    )
                    for key in ("params", "inputs", "metadata"):
                        assert ref[key] == rust[key], (label, key, ref[key], rust[key])
                    actual = read(cursor, rust, dialect)
                    peer = read(cursor, ref, dialect)
                    assert actual[0] == peer[0], (label, actual, peer)
                    if actual[1] != peer[1]:
                        assert (dialect, label) == ("mssql", "unicode")
                        assert peer[1] == [(1, 0, 0), (2, 0, 0), (3, 0, 0)]
                        assert "N'東京'" in rust["sql"] and "N'東京'" not in ref["sql"]
                    assert (
                        [x[0] for x in actual[0]]
                        == ["id", *names]
                        == [x["name"] for x in rust["metadata"]]
                    ), (label, actual[0])
                    assert actual[1] == [
                        (i, *row) for i, row in enumerate(expected, 1)
                    ], (label, actual[1])
                    results.append(
                        {
                            "case": label,
                            "prepared": item["prepared"],
                            "columns": actual[0],
                            "rows": actual[1],
                            "reference_rows": peer[1],
                            "equal": actual == peer,
                        }
                    )
        assert len(results) == 2 * len(CASES)
        return results


if __name__ == "__main__":
    report = {d: run(d) for d in ("postgres", "sqlite", *sys.argv[1:])}
    if path := os.environ.get("ASQUEEL_NAME_REPORT"):
        Path(path).write_text(json.dumps(report, indent=2, default=str))
    print(
        len(report), "engines", len(CASES), "measure name cases, original and prepared"
    )
