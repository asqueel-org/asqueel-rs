"""Semantic witnesses for the optional search arguments on PostgreSQL."""

import json
import os
import re
import tempfile
from collections import Counter
from pathlib import Path

from search_parity import connection, execute, fixtures
from support.search_expectations import check, validate
from support.traced_plans import compile_traced


def probes():
    ts = "#TSQUERY($body_tsv,:q)"
    alt = "#TSQUERY_b($body_tsv,:other)"
    vec = "#VECQUERY($body_emb,:v)"
    cases = {}

    def add(label, columns, where=ts, **params):
        cases[label] = {
            "table": "app.doc",
            "columns": "$id," + columns,
            "order_by": "$id",
            "where": where,
            "sqlparams": params or {"q": "backup"},
        }

    for label, args in (
        ("base", ""),
        ("empty", "()"),
        ("default", "(8)"),
        ("raw", "(0)"),
        ("weights", "([0.2,0.2,0.4,1])"),
        ("scaled", "([0.2,0.2,0.4,1],8)"),
        ("weighted_raw", "([0.2,0.2,0.4,1],0)"),
    ):
        add(label, "#TSRANK" + args + " AS score")
    add("simple", "#TSRANK AS score", q="backups")
    add("english", "#TSRANK AS score", ts[:-1] + ",:lang)", q="backups", lang="english")
    add("headline", "#TSHEADLINE($body) AS preview")
    add("custom", "#TSHEADLINE($body,'StartSel=<b>, StopSel=</b>') AS preview")
    add(
        "channels",
        "#TSRANK AS ra,#TSRANK_b AS rb,"
        "#TSHEADLINE($body) AS ha,#TSHEADLINE_b($body) AS hb",
        ts + " OR " + alt,
        q="backup",
        other="news",
    )
    add(
        "vectors",
        "#VECRANK AS va,#VECRANK_b AS vb",
        vec + " AND #VECQUERY_b($body_emb,:other)",
        v=[1, 0, 0],
        other=[0, 1, 0],
    )
    add("duplicate_text", "#TSRANK AS score", ts + " OR " + ts)
    add("duplicate_vector", "#VECRANK AS score", vec + " AND " + vec, v=[1, 0, 0])
    add("wrong_channel", "#VECRANK_b AS score", vec, v=[1, 0, 0])
    return cases


def compile_probes(path):
    queries = probes()
    data = fixtures("postgres", queries=queries.values())
    for item in data:
        for name, case in zip(queries, item["cases"], strict=True):
            case["trace_label"] = name
    return compile_traced(path, data)


def actions(trace):
    visits = Counter(re.findall(r"^branch (.+)$", trace, re.MULTILINE))
    proof = {}
    for handler in ("Search", "Score", "RankArgs"):
        pattern = rf"^semantic inside {handler} ({handler}Opt\d*: .*)$"
        reductions = Counter(re.findall(pattern, trace, re.MULTILINE))
        if reductions:
            assert re.search(
                rf"^semantic direct {handler} {handler}:", trace, re.MULTILINE
            )
            assert not reductions - visits, reductions - visits
            proof.update(reductions)
    atoms = {}
    for handler, parent in (("Search", "Where"), ("Score", "Columns")):
        rule = f"Atom: {handler};"
        count = trace.splitlines().count(f"semantic inside {parent} {rule}")
        direct = len(
            re.findall(rf"^semantic direct {handler} {handler}:", trace, re.MULTILINE)
        )
        assert count == direct == visits[rule] and count, (
            rule,
            count,
            direct,
            visits[rule],
        )
        atoms[rule] = count
    return proof, atoms


def rebindings(label, plan):
    params = plan["params"]
    if label == "english":
        yield dict(params, lang="simple")
    elif label in ("vectors", "channels"):
        key = "q" if label == "channels" else "v"
        yield {key: params["other"], "other": params[key]}


def run():
    os.environ["ASQUEEL_RAW_SQL"] = "1"
    with tempfile.TemporaryDirectory() as tmp:
        data, traces = compile_probes(Path(tmp) / "plans.json")
    reports = []
    for item in data:
        records = {}
        rows = {}
        with connection(item) as db:
            for case in item["cases"]:
                label = case["trace_label"]
                trace = next(traces)
                rust, ref = case["rust"], case["python"]
                assert rust == ref, (label, rust, ref)
                if label in ("duplicate_vector", "duplicate_text", "wrong_channel"):
                    assert rust.get("error"), label
                    records[label] = rust
                    continue
                assert "error" not in rust, (label, rust)
                actual = execute(db, rust, "postgres")
                assert actual == execute(db, ref, "postgres")
                columns, result = actual
                rows[label] = {r[0]: r[1:] for r in result}
                assert len(rows[label]) == len(result)
                changes = {}
                for params in rebindings(label, rust):
                    peer = execute(db, dict(ref, params=params), "postgres")
                    changed = execute(db, dict(rust, params=params), "postgres")
                    assert changed == peer and changed[0] == columns
                    changes = {"params": params, "rows": changed[1]}
                proof, atoms = actions(trace)
                assert proof, label
                records[label] = {
                    "plan": rust,
                    "rebound": changes,
                    "columns": columns,
                    "rows": result,
                    "reductions": proof,
                    "atoms": atoms,
                }
        check(rows)
        variants = {
            k for record in records.values() for k in record.get("reductions", {})
        }
        assert len(variants) == 20, sorted(variants)
        reports.append({"prepared": item["prepared"], "cases": records})
        print(
            item["prepared"],
            len(rows),
            "reads",
            sum(map(len, rows.values())),
            "rows",
            len(records) - len(rows),
            "rejected",
            len(variants),
            "optional branches",
        )
    validate(reports)
    if path := os.environ.get("ASQUEEL_SEARCH_VARIANTS"):
        Path(path).write_text(json.dumps(reports, indent=2))


if __name__ == "__main__":
    run()
