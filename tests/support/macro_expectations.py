"""Expected raw values before application-side Bag conversion."""

DATA = [
    (1, "Ada", None, "2026-03-01", "<GenRoBag><n>Uno</n></GenRoBag>"),
    (2, "Bea", 1, "2026-03-02", None),
    (3, None, 1, "2026-03-03", "<GenRoBag/>"),
    (4, "Leo", 2, None, None),
]
ENV = {
    "locale": "it",
    "workdate": "2026-03-02",
    "region": "O'Neil",
    "alternate": "south",
}
CASES = {
    "env": ("$id,$direct,$fallback,$priority", {}),
    "template": ("$id,$label", {}),
    "named": ("$id,$child_sum", {}),
    "bag": ("$id,#BAG($payload)", {}),
    "bag_alias": ("$id,#BAG($payload) AS document", {}),
    "flatten": ("$id,#BAGCOLS($payload)", {}),
    "flatten_alias": ("$id,#BAGCOLS($payload) AS document", {}),
    "day": (
        "$id",
        {"where": "#PERIOD($issued,:period)", "sqlparams": {"period": "oggi"}},
    ),
    "bare": (
        "$id",
        {"where": "#PERIOD($issued,period)", "sqlparams": {"period": "oggi"}},
    ),
    "range": (
        "$id",
        {
            "where": "#PERIOD($issued,:period)",
            "sqlparams": {"period": "2026-03-01;2026-03-02"},
        },
    ),
}


def validate_macros(reports):
    witnesses = {}
    expected = {
        "env": [(i, "O'Neil", "south", "O'Neil") for i in range(1, 5)],
        "named": [(1, 5), (2, 4), (3, 0), (4, 0)],
        "template": [(1, "Ada: 1"), (2, "Bea: 2"), (3, ": 3"), (4, "Leo: 4")],
        "day": [(2,)],
        "bare": [(2,)],
        "range": [(1,), (2,)],
    }
    bag = [(r[0], r[4]) for r in DATA]
    for dialect, records in reports.items():
        keys = [(prepared, name) for prepared in (False, True) for name in CASES]
        assert [(r["prepared"], r["case"]) for r in records] == keys
        for record in records:
            name = record["case"]
            plan = record["plan"]
            assert [tuple(r) for r in record["rows"]] == expected.get(name, bag), (
                "macro values"
            )
            columns = [c[0] for c in record["columns"]]
            assert columns == [m["name"] for m in plan["metadata"]], "macro columns"
            if name.startswith(("bag", "flatten")):
                assert columns == [
                    "id",
                    "document" if name.endswith("_alias") else "payload",
                ], "bag alias"
                assert plan["metadata"][1]["dtype"] == "X"
            if name in ("day", "bare", "range"):
                params = plan["params"]
                assert (
                    plan["inputs"] == ["period"]
                    and params["period"] == CASES[name][1]["sqlparams"]["period"]
                )
                dates = sorted(v for k, v in params.items() if k != "period")
                assert dates == (
                    ["2026-03-01", "2026-03-02"] if name == "range" else ["2026-03-02"]
                ), "period bounds"
            for rule, count in record["reductions"].items():
                assert count > 0
                if not record["prepared"]:
                    witnesses.setdefault(rule, {}).setdefault(dialect, []).append(name)
    return witnesses
