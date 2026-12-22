"""Independent PostgreSQL search results and binding changes."""

import math


def check(rows):
    assert list(rows["base"]) == [1, 2, 4, 7]
    assert rows["simple"] == {}
    assert rows["english"] == rows["base"]
    assert rows["empty"] == rows["default"] == rows["base"]
    assert rows["weights"] == rows["scaled"]
    for key, (base,) in rows["base"].items():
        assert base > 0
        raw = rows["raw"][key][0]
        assert math.isclose(raw, base * (2 if key in (2, 7) else 1), rel_tol=1e-6)
        assert math.isclose(rows["weights"][key][0], 2 * base, rel_tol=1e-6)
        assert math.isclose(rows["weighted_raw"][key][0], 2 * raw, rel_tol=1e-6)
        marked = rows["headline"][key][0]
        assert "<mark>backup</mark>" in marked
        assert rows["custom"][key][0] == marked.replace("mark>", "b>")
    assert list(rows["channels"]) == [1, 2, 3, 4, 7]
    for key, (a, b, text_a, text_b) in rows["channels"].items():
        assert (a > 0) == ("<mark>backup</mark>" in text_a) == (key != 3)
        assert (b > 0) == ("<mark>news</mark>" in text_b) == (key in (3, 7))
        if key != 3:
            assert a == rows["base"][key][0]
    assert list(rows["vectors"]) == [1, 2, 3, 5, 7]
    for key, actual in rows["vectors"].items():
        expected = {2: (0.8, 0.6), 7: (0, 1)}.get(key, (1, 0))
        assert all(
            math.isclose(x, y, abs_tol=1e-6)
            for x, y in zip(actual, expected, strict=True)
        )


def validate(reports):
    assert [r["prepared"] for r in reports] == [False, True]
    assert reports[0]["cases"] == reports[1]["cases"], "prepared search divergence"
    cases = reports[0]["cases"]
    rows = {}
    evidence = {}
    for label, item in cases.items():
        if label in ("duplicate_vector", "duplicate_text", "wrong_channel"):
            assert item.get("error")
            continue
        result = item["rows"]
        rows[label] = {r[0]: tuple(r[1:]) for r in result}
        assert len(rows[label]) == len(result) and item["columns"]
        for rule, count in item["reductions"].items():
            assert count > 0
            evidence.setdefault(rule, []).append(label)
    assert len(evidence) == 20, "search optional reductions"
    check(rows)
    for label in ("english", "vectors", "channels"):
        rebound = cases[label]["rebound"]
        before = cases[label]["plan"]["params"]
        if label == "english":
            assert rebound["params"] == dict(before, lang="simple")
            assert rebound["rows"] == [], "search language"
        else:
            key = "v" if label == "vectors" else "q"
            assert rebound["params"] == {key: before["other"], "other": before[key]}
            swapped = [
                [i, b, a, *reversed(rest)] for i, a, b, *rest in cases[label]["rows"]
            ]
            assert [list(r) for r in rebound["rows"]] == swapped, "search channel swap"
    for label, item in cases.items():
        if "error" in item:
            continue
        expected = 2 if label in ("channels", "vectors") else 1
        scores = 4 if label == "channels" else expected
        assert item["atoms"] == {"Atom: Search;": expected, "Atom: Score;": scores}, (
            "search atom counts"
        )
        for rule in item["atoms"]:
            evidence.setdefault(rule, []).append(label)
    return evidence
