"""Reject incomplete semantic evidence even when all SQL results agree."""

import json
import shutil
import subprocess
import sys
import tempfile
from pathlib import Path

log = Path(sys.argv[1]).resolve()
matrix = Path(__file__).with_name("parol_matrix.py")
build = (log / "out_dir").read_text()
with tempfile.TemporaryDirectory() as tmp:
    scratch = Path(tmp)
    for name in (
        "corpus.parse",
        "corpus.pg",
        "corpus.python",
        "corpus.python_only",
        "corpus.jsonl",
        "negative",
        "references.json",
        "structural-effects.json",
        "structural-negative.json",
        "effects.json",
        "search.json",
        "lists.json",
        "bundles.json",
        "choices.json",
        "macros.json",
    ):
        shutil.copyfile(log / name, scratch / name)
    trace = (log / "corpus.trace").read_text()

    def rejected(mutated, diagnostic):
        assert mutated != trace
        (scratch / "corpus.trace").write_text(mutated)
        result = subprocess.run(
            [sys.executable, str(matrix), str(scratch), build],
            text=True,
            capture_output=True,
            check=False,
        )
        assert result.returncode and diagnostic in result.stderr, result.stderr[-500:]
        assert not (scratch / "parol.json").exists()

    effects = scratch / "structural-effects.json"
    original_effects = effects.read_text()
    for key, diagnostic in (("rows", "structural rows"), ("column", "structural contract"), ("actions", "Atom: Owner;")):
        report = json.loads(original_effects)
        report["Atom: Owner;"][0][key] = []
        effects.write_text(json.dumps(report))
        rejected(trace + "\n", diagnostic)
    effects.write_text(original_effects)
    print("Rejected altered structural rows, metadata and missing owner dispatch")

    negative_effects = scratch / "structural-negative.json"
    original_negative = negative_effects.read_text()
    for key, diagnostic in (("same_tree", "negative shape"), ("python", "structural diagnostic")):
        report = json.loads(original_negative)
        report["Atom: Owner;"][key] = [] if key == "same_tree" else "unexpected"
        negative_effects.write_text(json.dumps(report))
        rejected(trace + "\n", diagnostic)
    negative_effects.write_text(original_negative)
    print("Rejected altered structural negative tree and diagnostic")

    # A missing result or a rejection borrowed from another node must
    # never count as a semantic negative for this production.
    refs = scratch / "references.json"
    baseline = refs.read_text()
    mutations = json.loads(baseline)
    refs.write_text(json.dumps(mutations[:-1]))
    rejected(trace + "\n", "incomplete reference mutations")
    mutations[0]["rust"] = None
    refs.write_text(json.dumps(mutations))
    rejected(trace + "\n", "missing rejection")
    mutations = json.loads(baseline)
    mutations[0]["path"].pop()
    refs.write_text(json.dumps(mutations))
    rejected(trace + "\n", "mutation identity")
    refs.write_text(baseline)
    print("Rejected missing reference probe, diagnostic and ancestor")

    effects = scratch / "effects.json"
    baseline = effects.read_text()
    for field, reason in [
        ("rows", "collection rows"),
        ("bindings", "collection rebinding"),
        ("direct", "collection actions"),
        ("pairs", "collection pair"),
    ]:
        changed = json.loads(baseline)
        row = next(r for r in changed["postgres"] if r.get(field))
        row[field] = []
        effects.write_text(json.dumps(changed))
        rejected(trace + "\n", reason)
    effects.write_text(baseline)
    print("Rejected missing collection rows, bindings, actions and pairs")

    macros = scratch / "macros.json"
    baseline = macros.read_text()
    for reason in ("macro values", "bag alias", "period bounds", "macro alternatives"):
        records = json.loads(baseline)
        pg = {r["case"]: r for r in records["postgres"] if not r["prepared"]}
        if reason == "macro values":
            pg["env"]["rows"][0][2] = "wrong"
        elif reason == "bag alias":
            pg["bag_alias"]["columns"][1][0] = "payload"
            pg["bag_alias"]["plan"]["metadata"][1]["name"] = "payload"
        elif reason == "period bounds":
            pg["range"]["plan"]["params"].pop("__asq_p0_period_to")
        else:
            pg["named"]["reductions"].clear()
        macros.write_text(json.dumps(records))
        rejected(trace + "\n", reason)
    macros.write_text(baseline)
    print("Rejected changed fallback, bag alias, missing period end and named query")

    choices = scratch / "choices.json"
    baseline = choices.read_text()
    for reason in (
        "selector result",
        "selector rebinding result",
        "selector diagnostic",
        "projection alias",
        "selector reductions",
    ):
        records = json.loads(baseline)
        pg = {r["case"]: r for r in records["postgres"] if not r["prepared"]}
        if reason == "selector result":
            pg["mix0"]["rows"] = pg["mix1"]["rows"]
        elif reason == "selector rebinding result":
            pg["named"]["changes"][-1]["rows"] = pg["named"]["rows"]
        elif reason == "selector diagnostic":
            pg["order_empty"]["error"] = pg["condition_empty"]["error"]
        elif reason == "projection alias":
            pg["quoted"]["columns"][0][0] = "wrong"
            pg["quoted"]["plan"]["metadata"][0]["name"] = "wrong"
        else:
            pg["first"]["reductions"].pop("SelectorOpt: ;")
            pg["first"]["reductions"]["SelectorOpt: Options;"] = 1
        choices.write_text(json.dumps(records))
        rejected(trace + "\n", reason)
    choices.write_text(baseline)
    print(
        "Rejected changed tie, NULL binding, selector diagnostic, quoted alias and empty selector reduction"
    )

    bundles = scratch / "bundles.json"
    baseline = bundles.read_text()
    for reason in (
        "bundle JSON",
        "bundle XML null",
        "bundle rows",
        "bundle rejection",
        "bundle names",
    ):
        records = json.loads(baseline)
        pg = {r["case"]: r for r in records["postgres"] if not r["prepared"]}
        if reason == "bundle JSON":
            pg["json"]["rows"][0][1].reverse()
        elif reason == "bundle XML null":
            row = pg["xml"]["rows"][0]
            row[1] = row[1].replace(' _T="NN"', "")
        elif reason == "bundle rows":
            pg["reverse"]["rows"] = pg["replace"]["rows"]
        elif reason == "bundle names":
            pg["values"]["columns"][1][0] = "wrong"
        else:
            pg["invalid_inner"]["error"] = None
        bundles.write_text(json.dumps(records))
        rejected(trace + "\n", reason)
    bundles.write_text(baseline)
    print(
        "Rejected altered JSON order, XML null, join order, pivot diagnostic and measure name"
    )

    lists = scratch / "lists.json"
    baseline = lists.read_text()
    for reason in ("list cases", "list rows", "list reductions"):
        records = json.loads(baseline)
        pg = records["postgres"]
        if reason == "list cases":
            pg.pop()
        elif reason == "list rows":
            pg[1]["rows"].pop()
        else:
            pg[1]["reductions"].pop("GroupByList: ;")
        lists.write_text(json.dumps(records))
        rejected(trace + "\n", reason)
    lists.write_text(baseline)
    print(
        "Rejected missing list case, dropped duplicate row and absent group reduction"
    )

    search = scratch / "search.json"
    baseline = search.read_text()
    for reason in (
        "search optional reductions",
        "search language",
        "search channel swap",
    ):
        reports = json.loads(baseline)
        for report in reports:
            records = report["cases"]
            if reason == "search optional reductions":
                records["empty"]["reductions"].clear()
            elif reason == "search language":
                records["english"]["rebound"]["rows"] = records["english"]["rows"]
            else:
                records["vectors"]["rebound"]["rows"] = records["vectors"]["rows"]
        search.write_text(json.dumps(reports))
        rejected(trace + "\n", reason)
    reports = json.loads(baseline)
    for report in reports:
        report["cases"]["channels"]["atoms"]["Atom: Score;"] -= 1
    search.write_text(json.dumps(reports))
    rejected(trace + "\n", "search atom counts")
    print("Rejected dropped channel score")
    search.write_text(baseline)
    print(
        "Rejected missing search reduction, ignored language and unchanged vector channels"
    )

    for engine in ("sqlite", "duckdb", "mysql", "mssql"):
        folder = engine + "-parol"
        original = log / folder / "results.json"
        if not original.exists():
            continue
        target = scratch / folder
        target.mkdir()
        for name in ("corpus.trace", "corpus.jsonl", "corpus.python"):
            shutil.copyfile(log / folder / name, target / name)
        runs = json.loads(original.read_text())
        run = next(r for r in runs if r["status"] == "equal")
        dataset = run["dataset"]
        run["dataset"] = "ties" if dataset != "ties" else "empty"
        (target / "results.json").write_text(json.dumps(runs))
        rejected(trace + "\n", "backend datasets")
        run["dataset"] = dataset
        run["rows"] += 1
        (target / "results.json").write_text(json.dumps(runs))
        rejected(trace + "\n", "backend row count")
        print(engine, "rejected duplicate dataset and altered row count")
        shutil.copyfile(original, target / "results.json")
        portable = scratch / ("effects-" + engine)
        portable.mkdir()
        for name in ("structural-effects.json", "structural-negative.json", "single-placeholder.json"):
            source = log / portable.name / name
            if source.exists():
                shutil.copyfile(source, portable / name)
        saved = portable / "structural-effects.json"
        baseline = saved.read_text()
        for key, diagnostic in (("params", "structural contract"), ("sql", "structural binding use")):
            damaged = json.loads(baseline)
            side = damaged["Atom: Filter;"][0]
            if key == "sql":
                side[key] = side[key].replace(":low", "1")
            else:
                side[key]["low"] += 1
            saved.write_text(json.dumps(damaged))
            rejected(trace + "\n", diagnostic)
        saved.write_text(baseline)
        print(engine, "rejected changed binding and unused lower bound")
        if engine == "mssql":
            damaged = json.loads(baseline)
            side = damaged["Atom: Template;"][0]
            for field in ("column", "reference_column"):
                side[field][1] = "varchar(9)"
            saved.write_text(json.dumps(damaged))
            rejected(trace + "\n", "native structural type")
            saved.write_text(baseline)
            extra = portable / "single-placeholder.json"
            changed = json.loads(extra.read_text())
            changed[0]["rows"] = []
            extra.write_text(json.dumps(changed))
            rejected(trace + "\n", "single placeholder")
            print("SQL Server rejected incorrect native width and changed single placeholder result")
            (target / "results.json").unlink()
            (scratch / "corpus.trace").write_text(trace)
            (scratch / "docs").mkdir()
            (scratch / "tests").mkdir()
            shutil.copyfile("tests/parol_cases.tsv", scratch / "tests/parol_cases.tsv")
            subprocess.run(
                [sys.executable, str(matrix.resolve()), str(scratch), build],
                cwd=scratch,
                check=True,
                stdout=subprocess.DEVNULL,
            )
            report = scratch / "parol.json"
            branches = json.loads(report.read_text())["branches"]
            stages = [b["backend_evidence"][engine] for b in branches]
            assert any(row["compiled"] for row in stages)
            assert not any(
                row[key] for row in stages for key in ("executed", "paired", "direct")
            )
            assert not any(b["other_backends"][engine] for b in branches)
            assert all(engine not in b["structural_effect_engines"] for b in branches)
            report.unlink()
            print(
                "SQL Server compile-only excludes execution, parity and direct parity"
            )
        shutil.rmtree(portable)
        shutil.rmtree(target)

    # Retain all grammar visits and successful executions, but remove a
    # handler's actual events. An enclosing operation cannot substitute for it.
    for handler in (
        "Ordering",
        "OrderingGroup",
        "BundleName",
        "NamedQuery",
        "Simple",
        "Bound",
        "Channel",
        "Input",
        "RankArgs",
        "Weights",
        "Reference",
        "Related",
        "Path",
        "Edge",
        "Field",
        "Parameter",
        "Projection",
        "Sort",
        "ChoiceResult",
        "ChoiceOption",
        "Selector",
        "SelectorGroup",
        "Terms",
        "Options",
        "Measure",
        "Value",
        "Pivot",
        "Dimension",
        "Part",
        "Domain",
        "Integer",
        "ScalarCall",
        "Numeric",
        "Operand",
    ):
        rejected(
            "".join(
                line
                for line in trace.splitlines(keepends=True)
                if not line.startswith(f"semantic direct {handler} ")
            ),
            f"{handler}:",
        )
    for kind in ("projection", "measure", "order", "condition", "collection"):
        marker = f"reuse {kind} begin\n"
        rejected(
            trace.replace(marker, marker + "branch unexpected\n", 1),
            "reparsed projection",
        )
        first = trace.index(marker)
        end = f"reuse {kind} end\n"
        last = trace.index(end, first)
        rejected(trace[:first] + trace[last:], f"missing {kind} reuse")
        rejected(trace[:first] + trace[last + len(end) :], f"{kind} reuse count")
        print(f"Rejected a second {kind} parse and two missing {kind} reuse records")
    # Change just the entry reduction: all other reductions still coincide.
    rejected(trace.replace("branch Entry: ", "branch Entry: wrong ", 1), "same_tree")
    print("Rejected 34 missing direct actions and one mismatched entry reduction")
    # Test the structural evidence independently of action traces. Remove one
    # term from the saved plan only, keeping the real execution record intact.
    plans = (log / "corpus.jsonl").read_text().splitlines()
    for role, clause in (("order_by", "ORDER BY"), ("group_by", "GROUP BY")):
        damaged = plans.copy()
        for i, probe in enumerate(
            Path("tests/parol_cases.tsv").read_text().splitlines()
        ):
            if probe.startswith(role + "\t"):
                plan = json.loads(plans[i])
                sql = plan.get("sql", "")
                if "," in sql.partition("\n" + clause)[2]:
                    plan["sql"] = sql.rsplit(",", 1)[0]
                    damaged[i] = json.dumps(plan)
                    break
        assert damaged != plans
        (scratch / "corpus.jsonl").write_text("\n".join(damaged) + "\n")
        rejected(trace + "\n", "clause_arity")
    print("Rejected an omitted ORDER BY term and an omitted GROUP BY term")

    damaged = plans.copy()
    for i, line in enumerate(plans):
        plan = json.loads(line)
        if plan.get("inputs") == ["minimum"] and ":minimum" in plan["sql"]:
            plan["sql"] = plan["sql"].replace(":minimum", "0")
            damaged[i] = json.dumps(plan)
            break
    assert damaged != plans
    (scratch / "corpus.jsonl").write_text("\n".join(damaged) + "\n")
    rejected(trace + "\n", "parameter_use")
    print("Rejected unused input despite intact metadata and bindings")

    for key in ("metadata", "inputs", "params"):
        damaged = plans.copy()
        for i, line in enumerate(plans):
            plan = json.loads(line)
            if plan.get(key):
                plan[key] = {} if key == "params" else []
                damaged[i] = json.dumps(plan)
                break
        assert damaged != plans
        (scratch / "corpus.jsonl").write_text("\n".join(damaged) + "\n")
        rejected(trace + "\n", "plan_contract")
    print("Rejected missing column metadata, inputs and bindings")


def check_collections(lines):
    assert "test result: ok. 1 passed" in lines
    assert lines.count("nested order begin") == lines.count("nested order end") == 1
    nested = lines.split("nested order begin")[1].split("nested order end")[0]
    assert nested.count("parol selector_order ") == 1
    assert nested.count("semantic direct ChoiceResult ") == 2
    for phase in ("begin", "end"):
        assert nested.count(f"reuse order {phase}") == 2
    # One syntax tree for each relation, shared by join and to_json.
    assert lines.count("parol bundle_order ") == 2
    assert lines.count("retain collection\n") == 4
    for kind in ("implicit", "condition", "collection"):
        pending = False
        count = 0
        for line in lines.splitlines():
            if line == f"reuse {kind} begin":
                assert not pending
                pending = True
            elif line == f"reuse {kind} end":
                assert pending
                pending = False
                count += 1
            elif pending:
                assert not line.startswith("branch ")
        assert not pending and count == lines.count(f"retain {kind}\n") > 0


collections = (log / "collections.trace").read_text()
check_collections(collections)
begin = "reuse implicit begin\n"
for change in (
    collections.replace(begin, begin + "branch unexpected\n", 1),
    collections.replace(begin, "", 1),
    collections.replace(begin + "reuse implicit end\n", "", 1),
):
    try:
        check_collections(change)
    except AssertionError:
        continue
    raise AssertionError("altered implicit reference trace accepted")
print("Rejected a second implicit parse and two missing implicit reuse records")


for change in (
    collections + "parol bundle_order nodes=1\n",
    collections.replace("retain collection\n", "", 1),
):
    try:
        check_collections(change)
    except AssertionError:
        continue
    raise AssertionError("altered shared collection ordering accepted")
print("Rejected an extra bundle order parse and a missing retained order")

for change in (
    collections.replace(
        "nested order begin", "nested order begin\nparol selector_order extra", 1
    ),
    collections.replace("semantic direct ChoiceResult ChoiceResult: Choice;", "", 1),
):
    try:
        check_collections(change)
    except AssertionError:
        continue
    raise AssertionError("altered nested selector result accepted")
print("Rejected a duplicate nested order parse and a missing result action")
