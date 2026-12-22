"""Independent row choices in the entries fixture, ordered by client id."""

from itertools import product


def probes():
    yield "first", "@().id", [11, 21, None]
    yield "limit", "@(limit=1).id", [11, 21, None]
    yield "back", "@(order_by=$id DESC).id", [14, 21, None]
    yield "maximum", "@max($amount).id", [13, 21, None]
    yield "minimum", "@min($amount).id", [11, 21, None]
    yield "early", "@max($amount,$id ASC).id", [12, 21, None]
    yield "late", "@max($amount,$id DESC).id", [13, 21, None]
    yield "exists", "exists()", [True, True, False]
    yield "owner", "exists($qty>=#THIS.minimum)", [True, False, False]
    yield "peer", "exists($qty>=#THIS.@peer_id.minimum)", [False, True, False]
    yield "filtered", "exists($qty>=:cut)", [True, False, False]
    yield "all", "count()", [4, 1, 0]
    yield "present", "count($amount)", [3, 0, 0]
    yield "unique", "count(DISTINCT $amount)", [2, 0, 0]
    yield "nested", "sum(COALESCE($amount,0)+ABS($qty))", [22, 0, None]
    yield "calculated", "sum(($amount+1)*2)", [40, None, None]
    yield "positional", "@($qty>=:cut).id", [12, None, None]
    yield "named", "@(condition=$qty>=:cut).id", [12, None, None]
    for i, (cond, order, direction) in enumerate(
        product(("", "'", '"'), ("", "'", '"'), ("ASC", "DESC"))
    ):
        condition = cond + "$qty>=:cut" + cond
        terms = order + "$amount DESC,$id " + direction + order
        yield (
            f"mix{i}",
            f"@(condition={condition},order_by={terms},limit=1).id",
            [12 if direction == "ASC" else 13, None, None],
        )


def changes(name):
    if name == "filtered":
        yield 0, [True, True, False]
        yield 3, [False] * 3
        yield None, [False] * 3
    elif name in ("positional", "named") or name.startswith("mix"):
        chosen = 11
        if name.startswith("mix"):
            chosen = 12 if int(name[3:]) % 2 == 0 else 13
        yield -1, [chosen, 21, None]
        yield 3, [None] * 3
        yield None, [None] * 3


INVALID = {
    "order_twice": "@(order_by=$id,order_by=$qty).id",
    "condition_twice": "@($qty>0,condition=$id>0).id",
    "limit_twice": "@(limit=1,limit=1).id",
    "condition_empty": "@(condition='').id",
    "order_empty": '@(order_by="").id',
}


def projections():
    yield "single", "$id", [(1,), (2,), (3,)]
    yield "alias", "$id AS owner_number", [(1,), (2,), (3,)]
    yield "quoted", '$id AS "Owner Number"', [(1,), (2,), (3,)]
    yield "escaped", '$id AS "Owner ""Number"""', [(1,), (2,), (3,)]
    yield "brackets", "$id,($id+1)*2 AS result", [(1, 4), (2, 6), (3, 8)]
    yield "precedence", "$id,$id+1*2 AS result", [(1, 3), (2, 4), (3, 5)]
    yield (
        "arguments",
        "$id,COALESCE(NULLIF($id,1),ABS(-9)) AS result",
        [(1, 9), (2, 2), (3, 3)],
    )
    yield (
        "window",
        "$id,ROW_NUMBER() OVER (ORDER BY $id DESC) AS position_no",
        [(1, 3), (2, 2), (3, 1)],
    )


def inputs():
    for name, expr, values in probes():
        yield name, "$id,@items." + expr + " AS outcome", list(enumerate(values, 1))
    yield from projections()
    for name, expr in INVALID.items():
        yield name, "$id,@items." + expr + " AS outcome", None


def validate_choices(reports):
    witnesses = {}
    baseline = {}
    aliases = {
        "single": "id",
        "alias": "owner_number",
        "quoted": "Owner Number",
        "escaped": 'Owner "Number"',
    }
    for dialect, records in reports.items():
        expected = [
            (prepared, *case) for prepared in (False, True) for case in inputs()
        ]
        assert len(expected) == len(records), "selector cases"
        for record, (prepared, name, expr, rows) in zip(records, expected, strict=True):
            assert (record["case"], record["prepared"], record["expr"]) == (
                name,
                prepared,
                expr,
            )
            if rows is None:
                assert (
                    record["error"] and record["error"] == record["reference_error"]
                ), "selector diagnostic"
                assert not any(
                    key in record
                    for key in ("plan", "rows", "reductions", "projection")
                )
                continue
            assert [tuple(row) for row in record["rows"]] == rows, "selector result"
            plan = record["plan"]
            names = [col[0] for col in record["columns"]]
            assert names == [m["name"] for m in plan["metadata"]], "projection metadata"
            if name in aliases:
                assert names == [aliases[name]], "projection alias"
            if ":cut" in expr:
                assert plan["inputs"] == ["cut"] and plan["params"] == {"cut": 1}
            expected_changes = list(changes(name))
            assert len(record["changes"]) == len(expected_changes), (
                "selector rebindings"
            )
            for run, (cut, values) in zip(
                record["changes"], expected_changes, strict=True
            ):
                assert run["cut"] == cut and [tuple(r) for r in run["rows"]] == list(
                    enumerate(values, 1)
                ), "selector rebinding result"
            assert bool(record["reductions"]) == ("@items." in expr)
            assert record["projection"]
            for key in ("reductions", "projection"):
                proof = record[key]
                assert proof == baseline.setdefault((name, key), proof), (
                    "selector reductions"
                )
                if not prepared:
                    for rule, n in proof.items():
                        assert n > 0
                        witnesses.setdefault(rule, {}).setdefault(dialect, []).append(
                            name
                        )
    return witnesses
