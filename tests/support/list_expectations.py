"""Expected groups, duplicates and tie breaks on the internal pieces fixture."""


def cases(dialect):
    one = "$bucket"
    two = "$bucket,$part"
    three = "$bucket,$part,$amount"
    yield "bucket", one, one, [(1, 4, 17), (2, 2, None)]
    yield "part", two, two, [(1, 2, 8), (1, 2, 9), (2, 1, None), (2, 1, None)]
    yield (
        "reverse_part",
        two,
        "$bucket ASC,$part DESC",
        [(1, 2, 9), (1, 2, 8), (2, 1, None), (2, 1, None)],
    )
    yield (
        "amount",
        three,
        three,
        [(1, 2, 8), (1, 1, 3), (1, 1, 6), (2, 1, None), (2, 1, None)],
    )
    yield (
        "reverse_amount",
        three,
        two + ",$amount DESC",
        [(1, 2, 8), (1, 1, 6), (1, 1, 3), (2, 1, None), (2, 1, None)],
    )
    if dialect in ("postgres", "sqlite", "duckdb"):
        nulls = [(2, 1, None), (2, 1, None)]
        amounts = [(1, 1, 6), (1, 2, 8), (1, 1, 3)]
        yield "first", three, "$amount DESC NULLS FIRST,$part", nulls + amounts
        yield "last", three, "$amount DESC NULLS LAST,$part", amounts + nulls


def validate_lists(reports):
    witnesses = {}
    for dialect, records in reports.items():
        expected = [
            (prepared, *item) for prepared in (False, True) for item in cases(dialect)
        ]
        assert len(records) == len(expected), "list cases"
        for record, (prepared, label, group, order, rows) in zip(
            records, expected, strict=True
        ):
            assert (record["prepared"], record["case"]) == (prepared, label)
            assert [tuple(r) for r in record["rows"]] == rows, "list rows"
            reductions = record["reductions"]
            for name, field in (("OrderBy", order), ("GroupBy", group)):
                counts = [
                    n for k, n in reductions.items() if k.startswith(name + "List:")
                ]
                assert (
                    reductions.get(name + "List: ;") == 1
                    and sum(counts) == field.count(",") + 1
                ), "list reductions"
            if not prepared:
                for rule, n in reductions.items():
                    assert n > 0
                    witnesses.setdefault(rule, {}).setdefault(dialect, []).append(label)
    return witnesses
