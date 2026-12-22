"""Expected effects of modifying collection expressions, independent of SQL."""

from datetime import datetime

# Include duplicate quantities, an unowned invoice, ties, NULL keys and a parent
# without children. Each timestamp part has different values on these rows.
INVOICES = [
    (11, 1, -1, 120, "B", "2024-12-31 23:59:58"),
    (12, 1, 2, 60, "A", "2025-01-02 03:04:05"),
    (13, 1, 2, 120, "A", "2024-01-31 03:59:06"),
    (14, 1, None, None, None, None),
    (21, 2, 3, 80, "C", "2025-11-02 23:07:58"),
    (22, 2, 1, 100, "B", "2023-01-07 10:04:06"),
    (31, 3, None, None, None, None),
    (41, None, 2, 120, "A", "2024-01-02 03:04:05"),
]
LINES = [
    (112, 11, 8),
    (111, 11, 3),
    (121, 12, 6),
    (131, 13, 7),
    (132, 13, 8),
    (133, 13, 7),
    (141, 14, 9),
    (221, 22, 10),
    (411, 41, 20),
]


def cases():
    # Results for owners 1..4. Outer result order is irrelevant, but the
    # row chosen by each nested ORDER BY is part of the contract.
    singles = [
        ("first", "@().id", [11, 21, 31, None]),
        ("lowest", "@min($total).id", [12, 21, 31, None]),
        ("highest", "@max($total).id", [13, 22, 31, None]),
        ("explicit_high", "@max($total,$id DESC).id", [13, 22, 31, None]),
        ("low_tie", "@max($total,$id ASC).id", [11, 22, 31, None]),
        ("high_tie", "@min($qty DESC,$id DESC).id", [13, 21, 31, None]),
        (
            "named_condition",
            "@(condition=$total>:minimum,order_by=$id).id",
            [11, None, None, None],
        ),
        (
            "forward",
            "@(condition=$total>:minimum,order_by=$id,limit=1).id",
            [11, None, None, None],
        ),
        ("condition", "@($total>:minimum,order_by=$id).id", [11, None, None, None]),
        (
            "reverse",
            "@(condition=$total>:minimum,order_by=$id DESC,limit=1).id",
            [13, None, None, None],
        ),
        (
            "single_quote",
            "@(condition='$qty>0',order_by='$id DESC').id",
            [13, 22, None, None],
        ),
        (
            "double_quote",
            '@(condition="$qty>0",order_by="$id").id',
            [12, 21, None, None],
        ),
        (
            "nested_choice",
            "@max($total).@lines.@min($amount).id",
            [131, 221, None, None],
        ),
        ("nested_last", "@max($total).@lines.@max($amount).id", [132, 221, None, None]),
        ("nested_sum", "@max($total).@lines.sum($amount)", [22, 10, None, None]),
        ("nested_path", "@max($id).@customer_id.id", [1, 2, 3, None]),
        ("exists", "exists()", [True, True, True, False]),
        ("bound", "exists($total>:minimum)", [True, False, False, False]),
        ("count", "count()", [4, 2, 1, 0]),
        ("present", "count($total)", [3, 2, 0, 0]),
        ("unique_count", "count(DISTINCT $total)", [2, 2, 0, 0]),
        ("sum", "sum($total)", [300, 180, None, None]),
        ("distinct_sum", "sum(DISTINCT $total)", [180, 180, None, None]),
        ("distinct_mean", "avg(DISTINCT $total)", [90, 90, None, None]),
        ("mean", "avg($total)", [100, 90, None, None]),
        ("min", "min($total)", [60, 80, None, None]),
        ("max", "max($total)", [120, 100, None, None]),
    ]
    for key, body, values in singles:
        yield (
            key,
            f"$id,@invoices.{body} AS outcome",
            [(i, v) for i, v in enumerate(values, 1)],
        )
    yield (
        "measures",
        "$id,@invoices.aggregate(count() AS n,sum($total) AS s,avg($total) AS a,min($total) AS lo,max($total) AS hi)",
        [
            (1, 4, 300, 100, 60, 120),
            (2, 2, 180, 90, 80, 100),
            (3, 1, None, None, None, None),
            (4, 0, None, None, None, None),
        ],
    )
    for key, expr, domain, col, keys in [
        ("labels", "$category", "['B','A','C']", 4, ["B", "A", "C"]),
        ("signed", "$qty", "[-1,1,2,3]", 2, [-1, 1, 2, 3]),
        ("interval", "$qty", "[-1:3]", 2, range(-1, 3)),
        ("year", "EXTRACT(YEAR FROM $stamp)", "[2023:2026]", 5, range(2023, 2026)),
        ("month", "EXTRACT(MONTH FROM $stamp)", "[1,11,12]", 5, [1, 11, 12]),
        ("day", "EXTRACT(DAY FROM $stamp)", "[2,7,31]", 5, [2, 7, 31]),
        ("hour", "EXTRACT(HOUR FROM $stamp)", "[3,10,23]", 5, [3, 10, 23]),
        ("minute", "EXTRACT(MINUTE FROM $stamp)", "[4,7,59]", 5, [4, 7, 59]),
        ("second", "EXTRACT(SECOND FROM $stamp)", "[5,6,58]", 5, [5, 6, 58]),
    ]:
        rows = []
        for owner in range(1, 5):
            values = [r[col] for r in INVOICES if r[1] == owner and r[col] is not None]
            if col == 5:
                values = [getattr(datetime.fromisoformat(v), key) for v in values]
            rows.append((owner, *(values.count(v) for v in keys)))
        yield (
            key,
            f"$id,@invoices.aggregate(count() AS n,pivot=({expr},{domain}))",
            rows,
        )


def rebindings(key):
    if key == "bound":
        yield 70, [True, True, False, False]
        yield 120, [False] * 4
        yield None, [False] * 4
    elif key in ("condition", "named_condition", "forward", "reverse"):
        yield 70, [13, 22, None, None] if key == "reverse" else [11, 21, None, None]
        yield 120, [None] * 4
        yield None, [None] * 4


PAIRS = [
    ("lowest", "highest", False),
    ("low_tie", "explicit_high", False),
    ("explicit_high", "highest", True),
    ("condition", "named_condition", True),
    ("named_condition", "forward", True),
    ("forward", "reverse", False),
    ("nested_choice", "nested_last", False),
    ("exists", "bound", False),
    ("count", "present", False),
    ("present", "unique_count", False),
    ("sum", "distinct_sum", False),
    ("mean", "distinct_mean", False),
    ("min", "max", False),
]
