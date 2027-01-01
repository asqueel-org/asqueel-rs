"""Small ordered collections with NULLs, duplicates and a missing owner."""

import json
from xml.etree import ElementTree

ITEMS = [
    (11, 1, -1, 5, "A&B"),
    (12, 1, 2, 6, ""),
    (13, 1, 2, 6, None),
    (14, 1, None, None, "<Z>"),
    (21, 2, 0, None, None),
    (31, None, 2, 90, "orphan"),
]


ITEMS = [
    (*item, tag)
    for item, tag in zip(ITEMS, ("B", "A", "A", None, "B", "A"), strict=True)
]


def expressions():
    for name, body in (
        ("count", "count()"),
        ("named_count", "count() AS units"),
        ("numeric", "sum($amount)"),
        ("named_numeric", "sum($amount) AS subtotal"),
        ("values", "sum($amount) AS subtotal,sum($qty) AS pieces"),
        ("multiple", "count() AS units,sum($amount) AS subtotal,sum($qty) AS pieces"),
        (
            "statistics",
            "avg($qty) AS mean,min($qty) AS low,max($qty) AS high",
        ),
        ("quoted", 'count() AS "Order Count"'),
        ("inner_quoted", 'sum($amount) AS "Order Total"'),
        ("escaped", 'count() AS "Order ""Count"""'),
        ("interval", "count() AS units,pivot=($qty,[-1:3])"),
        ("signed", "count() AS units,pivot=($qty,[-1,0,1,2])"),
        ("singleton", "count() AS units,pivot=($qty,[2])"),
        ("labels", "count() AS units,pivot=($tag,['B','A'])"),
        ("invalid_name", 'count() AS "Order Count",pivot=($qty,[1])'),
        ("invalid_inner", 'sum($amount) AS "Order Total",pivot=($qty,[1])'),
        ("invalid_range", "count(),pivot=($qty,[2:2])"),
        ("invalid_size", "count(),pivot=($qty,[1:1026])"),
        ("invalid_columns", "count() AS n,sum($amount) AS s,pivot=($qty,[0:513])"),
        ("invalid_duplicate", "count() AS n,pivot=($qty,[1,1])"),
        ("invalid_case", "count() AS n,sum($amount) AS N,pivot=($qty,[1])"),
        ("invalid_double", "count(),pivot=($qty,[1]),pivot=($qty,[2])"),
        ("invalid_part", "count(),pivot=(EXTRACT(MONTH FROM $qty),['A'])"),
        ("invalid_label", "count() AS units,pivot=($code,['A&B'])"),
        ("label", "count() AS units,pivot=($tag,['A'])"),
    ):
        yield name, f"@items.aggregate({body})"
    yield "filtered", "@items.@($qty>0).aggregate(count() AS units)"
    for name, body in (
        ("text", "sum($code,'|')"),
        ("replace", "sum(COALESCE(NULLIF($code,''),'-'),'|') AS codes"),
        ("reverse", "sum(COALESCE(NULLIF($code,''),'-'),'|') AS codes"),
        ("json", "to_json($id AS num,$code) AS entries"),
        ("json_all", "to_json()"),
        ("xml", "to_xml($id AS num,$code) AS entries"),
        ("xml_all", "to_xml()"),
    ):
        order = {"reverse": '"$id DESC"', "text": "$id", "replace": "$client_id,$id"}.get(
            name, "'$id'"
        )
        yield name, f"@items.aggregate({body},order_by={order})"


QUOTED = {
    "quoted": "Order Count",
    "inner_quoted": "Order Total",
    "escaped": 'Order "Count"',
}


def rejected(dialect, label):
    if label.startswith("invalid_"):
        return True
    if label.startswith("xml"):
        return dialect != "postgres"
    return dialect in ("mysql", "mssql") and label in (
        "text",
        "replace",
        "reverse",
        "json",
        "json_all",
    )


def check_document(label, owner, raw):
    source = [item for item in ITEMS if item[1] == owner]
    if label.endswith("_all"):
        fields = ("id", "client_id", "qty", "amount", "code", "tag")
        expected = [dict(zip(fields, item, strict=True)) for item in source]
    else:
        expected = [{"num": item[0], "code": item[4]} for item in source]
    if label.startswith("json"):
        assert (json.loads(raw) if isinstance(raw, str) else raw) == expected, (
            "bundle JSON"
        )
        return
    root = ElementTree.fromstring(raw)
    assert root.tag == "GenRoBag" and len(root) == len(expected), "bundle XML"
    for i, (row, fields) in enumerate(zip(root, expected, strict=True)):
        assert row.tag == f"r_{i}"
        assert [node.tag for node in row] == list(fields)
        for node in row:
            value = fields[node.tag]
            if value is None:
                assert node.get("_T") == "NN" and node.text is None, "bundle XML null"
            elif isinstance(value, int):
                assert node.get("_T") == "L" and node.text == str(value)
            else:
                assert not node.attrib and (node.text or "") == value


def check_rows(label, rows):
    assert [r[0] for r in rows] == [1, 2, 3], "bundle owners"
    if label.startswith(("json", "xml")):
        for owner, raw in rows:
            check_document(label, owner, raw)
        return
    counts = [(4,), (1,), (0,)]
    amounts = [(17,), (None,), (None,)]
    domain = [(1, 0, 0, 2), (0, 1, 0, 0), (0, 0, 0, 0)]
    expected = {
        "count": counts,
        "named_count": counts,
        "quoted": counts,
        "escaped": counts,
        "numeric": amounts,
        "named_numeric": amounts,
        "inner_quoted": amounts,
        "values": [(17, 3), (None, 0), (None, None)],
        "multiple": [(4, 17, 3), (1, None, 0), (0, None, None)],
        "statistics": [(1, -1, 2), (0, 0, 0), (None, None, None)],
        "filtered": [(2,), (0,), (0,)],
        "interval": domain,
        "signed": domain,
        "singleton": [(2,), (0,), (0,)],
        "labels": [(1, 2), (1, 0), (0, 0)],
        "label": [(2,), (0,), (0,)],
        "text": [("A&B|||<Z>",), ("",), ("",)],
        "replace": [("A&B|-|-|<Z>",), ("-",), ("",)],
        "reverse": [("<Z>|-|-|A&B",), ("-",), ("",)],
    }
    assert [tuple(r[1:]) for r in rows] == expected[label], ("bundle rows", label, rows)


def validate_bundles(reports):
    witnesses = {}
    for dialect, records in reports.items():
        expected = [
            (prepared, *item) for prepared in (False, True) for item in expressions()
        ]
        assert len(records) == len(expected), "bundle cases"
        for record, (prepared, label, expr) in zip(records, expected, strict=True):
            assert (record["prepared"], record["case"], record["expr"]) == (
                prepared,
                label,
                "$id," + expr,
            )
            if rejected(dialect, label):
                assert (
                    record.get("error") and record["error"] == record["reference_error"]
                ), "bundle rejection"
                assert not any(key in record for key in ("plan", "rows", "reductions"))
                continue
            check_rows(label, record["rows"])
            names = [col[0] for col in record["columns"]]
            assert names == [col["name"] for col in record["plan"]["metadata"]], (
                "bundle names"
            )
            if label in QUOTED:
                assert names == ["id", QUOTED[label]]
            if record.get("difference"):
                assert label in QUOTED and record["difference"] == "quoted_alias"
                assert record["reference_columns"][1][0] != names[1]
                continue
            assert "reference_columns" not in record, "bundle parity"
            assert record["reductions"]
            if not prepared:
                for rule, n in record["reductions"].items():
                    assert n > 0
                    witnesses.setdefault(rule, {}).setdefault(dialect, []).append(label)
    return witnesses
