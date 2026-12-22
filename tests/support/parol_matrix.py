"""Join Parol's actual production table with isolated probes and real raw SELECTs."""

import json
import re
import sys
from collections import defaultdict
from pathlib import Path

from asqueel._legacy_sql import split_sql
from bundle_expectations import validate_bundles
from choice_expectations import validate_choices
from collection_expectations import PAIRS, rebindings
from collection_expectations import cases as collection_cases
from list_expectations import validate_lists
from macro_expectations import validate_macros
from parol_effects import validate_effects, validate_negatives
from search_expectations import validate as validate_search

log, build = map(Path, sys.argv[1:])
lexer = (build / "terminals.rs").read_text()
tokens = {
    code: json.loads(label)
    for label, code in re.findall(r'^(".*")=>Some\("(T\d+)"\)', lexer, re.MULTILINE)
}
mapping = dict(re.findall(r'\("(\w+)","(\w+)"\)', lexer))
grammar = (build / "asql_parser.rs").read_text()
rules = {
    int(i): re.sub(r" /\*.*?\*/", "", body)
    for i, body in re.findall(r"^    // (\d+) - (.+;)$", grammar, re.MULTILINE)
}
assert len(mapping) == 57 and len(rules) > len(mapping)
assert len(set(rules.values())) == len(rules)


def check_contract(engine, number, plan, reference):
    if "sql" not in plan or "sql" not in reference:
        return None
    for key in ("metadata", "inputs", "params"):
        # Keep JSON booleans distinct from numbers even inside nested values.
        assert json.dumps(plan[key], sort_keys=True) == json.dumps(
            reference[key], sort_keys=True
        ), ("plan_contract", engine, number, key, plan[key], reference[key])
    return True


def traces(path, expected=None):
    hits = defaultdict(set)
    lowered = defaultdict(set)
    parsed = {}
    actions = defaultdict(lambda: defaultdict(set))
    trees = {}
    kinds = ("projection", "measure", "order", "condition", "implicit", "collection")
    requested = {kind: defaultdict(int) for kind in kinds}
    reused = {kind: defaultdict(int) for kind in kinds}
    pending = None
    for line in path.read_text().splitlines():
        if line.startswith("probe "):
            assert not pending, "unclosed projection reuse"
            index = int(line.split()[1])
            current = []
            stack = []
        elif line.startswith("retain "):
            kind = line.split()[1]
            assert kind in ("condition", "implicit", "collection")
            requested[kind][index] += 1
        elif line.startswith("reuse "):
            _, kind, phase = line.split()
            assert kind in kinds and phase in ("begin", "end")
            if phase == "begin":
                assert not pending, f"nested {kind} reuse"
                pending = kind
            else:
                assert pending == kind, f"missing {kind} reuse"
                reused[kind][index] += 1
                pending = None
        elif line.startswith("branch "):
            assert not pending, "reparsed projection"
            rule = line[7:]
            current.append(rule)
            hits[index].add(rule)
            if rule == ": Entry0;":
                tree = tuple(current)
                if expected is None:
                    trees[index] = tree
                stack.append((tree, []))
                current = []
        elif line.startswith("semantic "):
            _, relation, operation, rule = line.split(" ", 3)
            assert relation in ("direct", "inside")
            assert operation not in ("Native", "Word", "Quoted")
            if relation == "direct" and operation in ("Scalar", "Choice", "Exists"):
                requested["projection"][index] += 1
                requested["order"][index] += operation == "Choice"
            if pending:
                # The child has no new parse tree. Its actions can only refer
                # to previously visited reductions and add no standalone hits.
                assert rule in hits[index], (index, operation, rule)
                continue
            assert rule in stack[-1][0], (index, operation, rule)
            stack[-1][1].append((relation, operation, rule))
        elif line.startswith("parol ") and "nodes=0 " not in line:
            if line.startswith("parol columns "):
                requested["measure"][index] += int(line.split("measures=")[1])
            tree, events = stack.pop()
            # Match the ENTIRE ordered reduction sequence including the entry
            # terminal. A generated child or another clause sharing a single
            # reduction cannot supply the evidence for this probe.
            if expected is not None and tree == expected.get(index):
                lowered[index].update(tree)
                for relation, operation, rule in events:
                    actions[index][rule].add((relation, operation))
        elif line.startswith("accepted "):
            parsed[index] = line == "accepted true"
    assert not pending, "unclosed projection reuse"
    if expected is not None:
        for i, line in enumerate(
            path.with_name("corpus.jsonl").read_text().splitlines(), 1
        ):
            if "sql" in json.loads(line):
                for kind in kinds:
                    assert reused[kind][i] == requested[kind][i], (
                        f"{kind} reuse count",
                        i,
                        reused[kind][i],
                        requested[kind][i],
                    )
    return hits, lowered, parsed, actions, trees, reused


visits, _, accepted, _, isolated, _ = traces(log / "corpus.parse")
_, lowered, _, actions, _, reused = traces(log / "corpus.trace", isolated)


def reuse_counts(counts, i):
    return {f"reused_{kind}s": data[i] for kind, data in counts.items()}


pg = defaultdict(list)
for r in json.loads((log / "corpus.pg").read_text()):
    pg[r["case"]].append(r)
cases = {}
references = json.loads((log / "corpus.python").read_text())
python_only = json.loads((log / "corpus.python_only").read_text())
probes = Path("tests/parol_cases.tsv").read_text().splitlines()
plans = (log / "corpus.jsonl").read_text().splitlines()
assert len(probes) == len(plans) == len(accepted) == len(references)
for i, (probe, plan) in enumerate(zip(probes, plans), 1):
    role, kind, sql = probe.split("\t")
    plan = json.loads(plan)
    ok = "sql" in plan
    assert len(pg[i]) == (3 if ok else 0), i
    if kind in {"invalid", "reject", "semantic"}:
        assert not ok, (i, probe)
    cases[i] = {
        "role": role,
        "kind": kind,
        "expression": sql,
        "parsed": accepted[i],
        "compiled": ok,
        **reuse_counts(reused, i),
        "contract": check_contract("postgres", i, plan, references[i - 1]),
        "same_tree": bool(lowered[i]),
        "logical_action": any(actions[i].values()),
        "python_error": references[i - 1].get("error"),
        "python_only": [r for r in python_only if r["case"] == i],
        "parity": ok
        and all(
            r.get("equal_metadata") and r.get("equal_rows") and r.get("bindings")
            for r in pg[i]
        ),
        "error": plan.get("error"),
        "pg": pg[i],
        "executed": ok and all("rows" in r for r in pg[i]),
    }


def lineage(tree, target):
    """Independently recover the ancestor chain from the postorder trace."""
    stack = []
    for pos, rule in enumerate(tree):
        lhs, rhs = rule[:-1].split(":", 1)
        children = [word for word in rhs.split() if not word.startswith("'")]
        path = [rule] if pos == target else []
        for child in reversed(children):
            actual, subpath = stack.pop()
            assert actual == child, ("mutation child", actual, child)
            if subpath:
                path = subpath + [rule]
        if lhs == "Entry":
            assert not stack and path
            return path[:-1]
        stack.append((lhs, path))
    raise AssertionError("missing entry reduction")


mutants = json.loads((log / "references.json").read_text())
expected_mutations = [
    json.loads(line.split(" ", 1)[1])
    for line in (log / "negative").read_text().splitlines()
    if line.startswith("reference_probe ")
]
expected_mutations = [m for m in expected_mutations if cases[m["case"]]["parity"]]
assert mutants and len(mutants) == len(expected_mutations), (
    "incomplete reference mutations"
)
direct_negative = defaultdict(list)
context_negative = defaultdict(list)
db_negative = defaultdict(list)
for number, (mutation, original) in enumerate(
    zip(mutants, expected_mutations, strict=True), 1
):
    assert all(mutation[k] == v for k, v in original.items()), "mutation identity"
    path = lineage(isolated[mutation["case"]], mutation["node"])
    assert mutation["path"] == path, "mutation ancestry"
    if mutation["status"] == "undefined_column_pg":
        assert (
            not mutation["rust"] and not mutation["python"] and len(mutation["pg"]) == 3
        )
        assert all(
            r["sqlstate"] == r["python"]["sqlstate"] == "42703" for r in mutation["pg"]
        )
        db_negative[path[0]].append(number)
    else:
        assert mutation["rust"] and mutation["python"] and not mutation["pg"], (
            "missing rejection"
        )
        direct_negative[path[0]].append(number)
        for ancestor in set(path[1:]):
            context_negative[ancestor].append(number)

negative = {}
for line in (log / "negative").read_text().splitlines():
    if line.startswith("negative "):
        _, case, pos, op, token, rule = line.split(" ", 5)
        negative[rule] = {
            "case": int(case),
            "index": int(pos),
            "operation": op,
            "terminal": token,
        }
backends = {}
engine_traces = {}
for engine in ("sqlite", "duckdb", "mysql", "mssql"):
    directory = log / (engine + "-parol")
    if not directory.exists():
        continue
    _, _, _, engine_traces[engine], _, child_reuse = traces(
        directory / "corpus.trace", isolated
    )
    result = defaultdict(list)
    compile_only = engine == "mssql" and not (directory / "results.json").exists()
    if not compile_only:
        for row in json.loads((directory / "results.json").read_text()):
            result[row["case"]].append(row)
    engine_plans = [
        json.loads(line)
        for line in (directory / "corpus.jsonl").read_text().splitlines()
    ]
    engine_refs = json.loads((directory / "corpus.python").read_text())
    assert len(engine_plans) == len(engine_refs) == len(cases)
    outcomes = {}
    for i, plan in enumerate(engine_plans, 1):
        if re.search("#(TSQUERY|VECQUERY|TSRANK|TSHEADLINE|VECRANK)", probes[i - 1]):
            status = "postgres_only"
        elif compile_only:
            status = "compile_only" if "sql" in plan else "rejected"
        else:
            assert len(result[i]) == 3 and {r["dataset"] for r in result[i]} == {
                "empty", "ties", "populated"
            }, ("backend datasets", engine, i)
            for run in result[i]:
                if run["status"] == "equal":
                    assert "rows" in run and run["rows"] == run["python"]["rows"], (
                        "backend row count", engine, i, run["dataset"]
                    )
            states = sorted({x["status"] for x in result[i]})
            status = ",".join(states)
        outcomes[i] = {
            "status": status,
            "error": plan.get("error"),
            **reuse_counts(child_reuse, i),
            "contract": check_contract(engine, i, plan, engine_refs[i - 1]),
            "runs": result[i],
        }
    backends[engine] = outcomes
# These supplemental probes have independent row expectations, including
# dispatch evidence recorded before the first generated child clause.
effects = json.loads((log / "effects.json").read_text())
assert "postgres" in effects
for engine, outcomes in backends.items():
    if any(v["status"] == "equal" for v in outcomes.values()):
        assert engine in effects, ("missing effects backend", engine)
effect_actions = defaultdict(list)
effect_context = defaultdict(list)
effect_changes = defaultdict(list)
for engine, records in effects.items():
    index = {r["key"]: r for r in records}
    for record, (key, expr, expected), base in zip(
        records, collection_cases(), effects["postgres"], strict=True
    ):
        assert record["key"] == key and record["expr"] == expr
        assert record["rows"] == record["expected"] == [list(r) for r in expected], (
            "collection rows",
            engine,
            key,
        )
        assert record["bindings"] == [
            {"value": v, "rows": [[i, x] for i, x in enumerate(values, 1)]}
            for v, values in rebindings(key)
        ], ("collection rebinding", engine, key)
        assert (
            record["direct"]
            and record["direct"] == base["direct"]
            and record["inside"] == base["inside"]
        ), ("collection actions", engine, key)
        if engine == "postgres":
            for ev, entries in [("direct", effect_actions), ("inside", effect_context)]:
                for rule in record[ev]:
                    assert rule in rules.values(), (
                        "unknown collection reduction",
                        rule,
                    )
                    entries[rule].append(key)
    for left, right, equal in PAIRS:
        a, b = index[left], index[right]
        assert {"other": left, "same_rows": equal} in b.get("pairs", []), (
            "collection pair"
        )
        assert (a["rows"] == b["rows"]) == equal and a["columns"] == b["columns"]
        if engine == "postgres" and not equal:
            # One pair may change several reductions. Record the association
            # without interpreting it as proof for every enclosing node.
            for rule in set(a["direct"] + a["inside"]) ^ set(b["direct"] + b["inside"]):
                effect_changes[rule].append([left, right])

def backend_evidence(engine, rule, hit):
    # A missing or failing reference cannot establish paired execution.
    stages = {key: [] for key in ("compiled", "executed", "paired", "direct")}
    for i in hit:
        events = engine_traces[engine][i].get(rule)
        outcome = backends[engine][i]
        if not events or outcome["error"] or outcome["status"] == "postgres_only":
            continue
        stages["compiled"].append(i)
        runs = outcome["runs"]
        if not runs or not all("rows" in r and "error" not in r for r in runs):
            continue
        stages["executed"].append(i)
        if outcome["status"] == "equal":
            stages["paired"].append(i)
            if any(k == "direct" for k, _ in events):
                stages["direct"].append(i)
    return stages


search_reports = json.loads((log / "search.json").read_text())
search_cases = validate_search(search_reports)
assert set(search_cases) == {
    rule for rule in rules.values() if re.match(r"(Search|Score|RankArgs)Opt\d*:", rule)
    or rule in ("Atom: Search;", "Atom: Score;")
}, "search grammar alternatives"

list_reports = json.loads((log / "lists.json").read_text())
list_cases = validate_lists(list_reports)
assert set(list_cases) == {
    rule for rule in rules.values()
    if re.match(r"((OrderBy|GroupBy)List|(Sort|Term)Opt(Group)?):", rule)
}, "list grammar alternatives"
assert all("postgres" in dialects for dialects in list_cases.values())

bundle_reports = json.loads((log / "bundles.json").read_text())
bundle_cases = validate_bundles(bundle_reports)
assert set(bundle_cases) == {
    rule for rule in rules.values()
    if re.match(r"(Bundle(List|Opt)|Measure(List|Group|Opt\d*)|ValueOpt|DomainGroup|IntegersList|IntegerOpt|LabelsList):", rule)
}, "bundle grammar alternatives"
assert all("postgres" in dialects for dialects in bundle_cases.values())
assert set(bundle_reports) == set(effects), "missing bundle backend"

choice_reports = json.loads((log / "choices.json").read_text())
choice_cases = validate_choices(choice_reports)
assert set(choice_cases) == {
    rule for rule in rules.values()
    if re.match(
        r"(SelectorOpt|ChoiceOption(?:Opt|Group0?)|TermsList|OptionsList|ExistsOpt|ScalarCallOpt|OperandOpt|ColumnsList|ProjectionOpt|AliasGroup|Expression|ExpressionList|AtomOpt|Arguments|ArgumentsList|OwnerGroup):",
        rule,
    )
    or re.fullmatch(r"Atom: (?:Choice|Exists|Scalar|Owner|Parameter|Reference|.* AtomOpt .*);", rule)
}, "selector and projection alternatives"
assert all(set(engines) == set(effects) for engines in choice_cases.values())

macro_reports = json.loads((log / "macros.json").read_text())
macro_cases = validate_macros(macro_reports)
assert set(macro_cases) == {
    rule for rule in rules.values()
    if re.match(r"(TemplateList|EnvironmentOpt|BagGroup|BagOpt|FilterOpt):", rule)
    or re.fullmatch(r"Atom: (Template|Environment|NamedQuery|Filter);", rule)
} and all(set(engines) == set(effects) for engines in macro_cases.values()), "macro alternatives"

branches = []
for num, rule in rules.items():
    lhs = rule.split(":")[0]
    if lhs.startswith("Entry"):
        continue
    parent = max((name for name in mapping if lhs.startswith(name)), key=len)
    decoded = re.sub(r"'(T\d+)'", lambda m: repr(tokens[m[1]]), rule)
    hit = [i for i in cases if rule in visits[i]]
    native = "SQL_TOKEN" in decoded
    # Require the same branch on the real compiler path with successful lowering.
    # A query that merely contains this rule is not a negative test of the rule.
    semantic = [
        i for i in hit if not native and cases[i]["compiled"] and actions[i].get(rule)
    ]
    # A direct action requires a successful operation on the exact AST node.
    # A containing operation proves only that the subtree was its input.
    evidence = {i: sorted(actions[i][rule]) for i in semantic if actions[i][rule]}
    # A clause includes unrelated siblings. Its mere presence is not
    # evidence that a nested expression was interpreted.
    clauses = {"Columns", "Where", "OrderBy", "GroupBy", "Formula", "Having"}
    context = [
        i
        for i, events in evidence.items()
        if cases[i]["parity"]
        and any(
            relation == "direct" or operation not in clauses
            for relation, operation in events
        )
    ]
    direct = [
        i for i, events in evidence.items() if any(k == "direct" for k, _ in events)
    ]
    real = [i for i in semantic if cases[i]["executed"]]
    failed = [i for i in semantic if any("error" in r for r in pg[i])]
    rejected = [i for i in hit if not cases[i]["compiled"]]
    stages = {
        engine: backend_evidence(engine, rule, [] if native else hit)
        for engine in backends
    }
    branches.append(
        {
            "id": num,
            "production": mapping[parent],
            "alternative": decoded,
            "generated": True,
            "native": native,
            "mutation": negative.get(rule),
            "search_variants": search_cases.get(rule, []),
            "list_variants": list_cases.get(rule, {}),
            "bundle_variants": bundle_cases.get(rule, {}),
            "choice_variants": choice_cases.get(rule, {}),
            "macro_variants": macro_cases.get(rule, {}),
            "collection_direct": [] if native else effect_actions[rule],
            "collection_context": [] if native else effect_context[rule],
            "collection_changes": [] if native else effect_changes[rule],
            "reference_negative": direct_negative[rule],
            "ancestor_negative": context_negative[rule],
            "native_negative_pg": db_negative[rule],
            "visits": hit,
            "lowered_plan": semantic,
            "semantic_events": evidence,
            "direct": direct,
            "direct_parity": [i for i in direct if cases[i]["parity"]],
            "context_parity": context,
            "clause_parity": [
                i
                for i, events in evidence.items()
                if cases[i]["parity"] and any(op in clauses for _, op in events)
            ],
            "postgres": real,
            "backend_evidence": stages,
            "other_backends": {e: v["paired"] for e, v in stages.items()},
            "parity": [i for i in real if cases[i]["parity"]],
            "rejected_context": rejected,
            "postgres_error_context": failed,
        }
    )
assert set(mapping.values()) == {b["production"] for b in branches}
assert all(b["visits"] for b in branches)
assert all(b["mutation"] and (b["native"] or b["parity"]) for b in branches)
# Only operations consumed directly by a typed handler belong here. Structural
# helpers must never be promoted from enclosing or query-level evidence.
handlers = {
    "Ordering",
    "OrderingGroup",
    "BundleName",
    "Alias",
    "Owner",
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
    "Exists",
    "Scalar",
    "Choice",
    "Bundle",
    "Filter",
    "Bag",
    "Environment",
    "Template",
    "Search",
    "Score",
    "Sort",
    "Term",
    "ChoiceResult",
    "ChoiceOption",
    "Selector",
    "SelectorGroup",
    "Terms",
    "Options",
    "Projection",
    "Item",
    "Measure",
    "Value",
    "Pivot",
    "Dimension",
    "Part",
    "Domain",
    "Integer",
    "Integers",
    "Labels",
    "Numeric",
    "Operand",
    "ScalarCall",
    "Columns",
    "Where",
    "OrderBy",
    "GroupBy",
    "Formula",
    "Having",
}
for branch in branches:
    if branch["alternative"].split(":")[0] in handlers:
        assert branch["direct_parity"], branch["alternative"]
    if branch["native"]:
        assert not branch["semantic_events"] and not branch["lowered_plan"]
for i, c in cases.items():
    if c["compiled"]:
        assert c["same_tree"], i
    if c["executed"]:
        assert c["parity"], i
    if c["python_only"]:
        assert all(r.get("sqlstate") == "42601" for r in c["python_only"]), i
    for result in c["pg"]:
        if "error" in result:
            assert result["sqlstate"] == result["python"].get("sqlstate"), i

# For structural wrappers, a unique immediate child in the same postorder
# trace can prove dispatch. This never counts as a direct handler action.
for branch in branches:
    alternative = branch["alternative"]
    dispatch = re.fullmatch(r"Atom: ([A-Za-z]+);", alternative)
    witnesses = {}
    if dispatch:
        child = dispatch[1]
        for i in branch["parity"]:
            tree = isolated[i]
            positions = [
                pos for pos, rule in enumerate(tree) if rule.startswith(child + ":")
            ]
            if len(positions) != 1:
                continue
            j = positions[0]
            if j + 1 >= len(tree) or tree[j + 1] != alternative:
                continue
            if child == "Parameter":
                # Single input probes only. Confirm that the actual SQL still
                # consumes the named input even if the contract is unchanged.
                plan = json.loads(plans[i - 1])
                names = re.findall(r"(?<!:):(\w+)", cases[i]["expression"])
                if len(names) != 1:
                    continue
                assert (
                    names == plan["inputs"]
                    and names[0] in plan["params"]
                    and names == re.findall(r"(?<!:):(\w+)", plan["sql"])
                ), ("parameter_use", i)
                witnesses[i] = ":" + names[0]
            elif any(
                relation == "direct" for relation, _ in actions[i][tree[j]]
            ):
                witnesses[i] = child
    elif alternative.startswith(("GroupByList:", "OrderByList:")):
        name = alternative.split("List:")[0]
        clause = "GROUP BY" if name == "GroupBy" else "ORDER BY"
        for i in branch["parity"]:
            tree = isolated[i]
            # Count the empty base plus every recursive list extension.
            arity = sum(r.startswith(name + "List:") for r in tree)
            sql = json.loads(plans[i - 1])["sql"]
            pieces = split_sql(sql, "\n" + clause)
            assert len(pieces) == 2 and len(split_sql(pieces[1])) == arity, (
                "clause_arity",
                i,
                arity,
            )
            witnesses[i] = f"{clause} × {arity}"
    branch["structural_witness"] = witnesses
    if dispatch or (not branch["native"] and not branch["context_parity"]):
        assert witnesses, alternative

structural = json.loads((log / "structural-effects.json").read_text())
comma = next(k for k, v in tokens.items() if v == ",")
validate_effects(structural, comma)
structural_negative = json.loads((log / "structural-negative.json").read_text())
validate_negatives(structural, structural_negative, comma)
assert set(structural) == {
    b["alternative"] for b in branches if not b["context_parity"] and not b["native"]
}
portable_effects = {}
for engine in backends:
    if not (log / (engine + "-parol") / "results.json").exists():
        assert engine == "mssql"
        continue
    folder = log / ("effects-" + engine)
    verified = json.loads((folder / "structural-effects.json").read_text())
    invalid = json.loads((folder / "structural-negative.json").read_text())
    validate_effects(verified, comma, engine)
    validate_negatives(verified, invalid, comma, engine)
    assert set(verified) == set(structural) - {"Atom: Search;"}
    portable_effects[engine] = {"positive": verified, "negative": invalid}
    if engine == "mssql":
        extra = json.loads((folder / "single-placeholder.json").read_text())
        for result, side in zip(extra, structural["Atom: Template;"], strict=True):
            assert result["rows"] == side["rows"] and result["expression"] == side["expression"], "single placeholder"
            assert result["column"] == [side["column"][0], "varchar(9)", False]
            if "python_error" in result:
                assert "189" in result["python_error"] and "concat" in result["python_error"].lower()
            else:
                assert result["rows"] == result["reference_rows"]
                assert result["column"] == result["reference_column"]
        portable_effects[engine]["single_placeholder"] = extra
for branch in branches:
    branch["structural_effect_engines"] = [
        engine for engine, data in portable_effects.items()
        if branch["alternative"] in data["positive"]
    ]
    branch["structural_effect"] = branch["alternative"] in structural

summary = {
    key: sum(bool(b[key]) for b in branches)
    for key in (
        "generated",
        "visits",
        "lowered_plan",
        "postgres",
        "mutation",
        "parity",
        "direct",
        "direct_parity",
        "context_parity",
        "clause_parity",
        "structural_witness",
        "structural_effect",
    )
}
# Count only separate probes of branches without a direct handler.
# Native tokens and the empty argument list of ROW_NUMBER() never prove an
# Asqueel operation. Record the latter explicitly as a syntax-only witness.
for b in branches:
    b["supplemental"] = [
        name for name in ("search_variants", "list_variants", "bundle_variants",
                          "choice_variants", "macro_variants") if b[name]
    ]
    if not b["native"] and not b["direct_parity"]:
        assert b["supplemental"], ("missing variant", b["alternative"])
    if b["native"]:
        assert not b["supplemental"]
    b["native_call_structure"] = b["alternative"] == "AtomOpt: ;"
summary.update(
    supplemental_without_direct=sum(
        bool(b["supplemental"]) and not b["direct_parity"] for b in branches
    ),
    native_call_structure=sum(b["native_call_structure"] for b in branches),
    productions=len(mapping),
    cases=len(cases),
    compiled=sum(c["compiled"] for c in cases.values()),
    executed=sum(c["executed"] for c in cases.values()),
    compared=sum(c["parity"] for c in cases.values()),
    both_rejected=sum(
        not c["compiled"] and c["python_error"] is not None for c in cases.values()
    ),
)
print(summary)
print(
    "No positive PG witness:",
    [b["alternative"] for b in branches if not b["postgres"]][:12],
)
(log / "parol.json").write_text(
    json.dumps(
        {
            "summary": summary,
            "reference_mutations": mutants,
            "collection_effects": effects,
            "structural_effects": structural,
            "portable_structural_effects": portable_effects,
            "structural_negative": structural_negative,
            "search_variants": search_reports,
            "list_variants": list_reports,
            "bundle_variants": bundle_reports,
            "choice_variants": choice_reports,
            "macro_variants": macro_reports,
            "branches": branches,
            "cases": cases,
            "backends": backends,
        },
        indent=2,
        ensure_ascii=False,
    )
)
lines = [
    "# Espressioni Asqueel e Parol",
    "",
    "Ogni riga corrisponde a una riduzione del parser generato, inclusi i rami vuoti e le ripetizioni. I numeri delle prove corrispondono alle righe di `tests/parol_cases.tsv`.",
    "",
    "Visita indica una riduzione osservata con il parser isolato. Piano richiede la stessa sequenza completa di riduzioni, inclusi clausola e ordine, durante la compilazione Rust con esito positivo e un evento semantico diretto o contenitore sulla riduzione. PG richiede esecuzione su tre configurazioni di dati. Parità richiede anche il confronto con Python di valori e tipi dei parametri, nomi, OID e righe ordinate con duplicati e NULL sullo stesso modello TYTX. Questi controlli non certificano la correttezza semantica di ogni nodo. SQL_TOKEN resta escluso dai conteggi di piano e PG. Un rifiuto o errore di esecuzione riguarda l’intero caso, la causa può risiedere in un altro nodo.",
    "",
    "La mutazione sostituisce un terminale all’inizio della riduzione o ne inserisce uno nel ramo vuoto. Il numero identifica il caso di partenza. Un rifiuto del parser su questo flusso di token non verifica il lexer né il messaggio diagnostico del compilatore.",
    "",
    "Azione conta i casi compilati in cui il traduttore ha interpretato direttamente il nodo indicato. Azione PG richiede anche parità con Python. Contesto PG include anche i sottoalberi di operazioni interpretate diverse dalla clausola radice. Clausola PG registra separatamente le riduzioni comprese in una clausola interpretata. Uno zero indica assenza di prova diretta, anche per produzioni strutturali o riferimenti risolti successivamente. Gli eventi sono associati al sottoalbero con gli indici di riduzione di Parol.",
    "",
    "Nome errato conta i rifiuti di Rust e Python dopo la sostituzione di un solo nome in una prova positiva, senza variazione dei terminali o delle riduzioni. Antenato conta separatamente le mutazioni in un discendente verificato. Il rifiuto non prova che l’antenato abbia effettuato il controllo. Nome PG indica un identificatore SQL nativo rifiutato dal database. I numeri delle mutazioni sono in parol.json.",
    "",
    "Raccolte indica le prove aggiuntive con azione diretta, risultati attesi indipendenti e confronto con Python. Coppie indica le coppie con risultati diversi in cui la riduzione è presente solo da un lato, anche in un sottoalbero. Una coppia può variare più riduzioni. Le due colonne non modificano i conteggi del corpus principale. I dettagli per motore sono in collection_effects in parol.json.",
    "",
    "|Produzione|Alternativa generata|Visite|Piano|PG|Parità|Azione|Azione PG|Contesto PG|Clausola PG|Nome errato|Antenato|Nome PG|Raccolte|Coppie|Mutazione respinta|Caso respinto|Errore PG|",
    "|---|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|---|---|",
]
for b in branches:
    lines.append(
        "|{production}|`{alternative}`|".format(**b)
        + "|".join(
            str(len(b[k]))
            for k in (
                "visits",
                "lowered_plan",
                "postgres",
                "parity",
                "direct",
                "direct_parity",
                "context_parity",
                "clause_parity",
                "reference_negative",
                "ancestor_negative",
                "native_negative_pg",
                "collection_direct",
                "collection_changes",
            )
        )
        + "|"
        + (str(b["mutation"]["case"]) if b["mutation"] else "—")
        + "|"
        + "|".join(
            ", ".join(map(str, b[k])) or "—"
            for k in ("rejected_context", "postgres_error_context")
        )
        + "|"
    )
lines += [
    "",
    "## Prove senza piano o con errore PostgreSQL",
    "",
    "|Caso|Clausola|Gruppo|Esito|",
    "|---|---|---|---|",
]
for i, c in cases.items():
    if not c["executed"]:
        reason = c["error"] or next(
            (r.get("error") or r.get("skip") for r in pg[i] if "rows" not in r), ""
        )
        if c["python_only"]:
            reason += " · Python compila, PostgreSQL " + str(
                c["python_only"][0].get("sqlstate", "esegue")
            )
        elif c["python_error"] is not None:
            reason += " · anche Python rifiuta"
        lines.append(f"|{i}|{c['role']}|{c['kind']}|{reason}|")
lines += [
    "",
    "### Macro e formule",
    "",
    "I controlli verificano valori e nomi prima della conversione applicativa delle Bag, date generate con e senza prefisso del parametro, valore di riserva dell’ambiente e sottoquery correlata. Gli eventi del nodo figlio sono richiesti per gli Atom nelle formule e nei filtri.",
    "",
    "|Alternativa|Casi PostgreSQL|Motori con prova|",
    "|---|---|---|",
    *[
        f"|{b['alternative']}|{', '.join(b['macro_variants']['postgres'])}|{', '.join(b['macro_variants'])}|"
        for b in branches
        if b["macro_variants"]
    ],
    "",
    "### Selettori ed espressioni nelle proiezioni",
    "",
    "Ogni caso confronta modello originale e preparato, metadati, ingressi, valori attesi e risultati Python. Le 18 combinazioni di condizione e ordine alternano testo diretto, apici singoli e doppi e due direzioni di spareggio. Le espressioni delle proiezioni hanno evidenza nella clausola originale. La lista vuota di argomenti della funzione SQL ROW_NUMBER è una verifica strutturale. SQL_TOKEN non contribuisce ai conteggi.",
    "",
    "|Alternativa|Casi PostgreSQL|Motori con prova|",
    "|---|---|---|",
    *[
        f"|{b['alternative']}|{', '.join(b['choice_variants']['postgres'])}|{', '.join(b['choice_variants'])}|"
        for b in branches
        if b["choice_variants"]
    ],
    "",
    "### Misure, formati e domini pivot",
    "",
    "I casi richiedono risultati attesi e parità con Python. I casi con divergenze sui nomi e i rifiuti del dialetto restano nel registro bundle_variants senza contribuire alle celle. Le prove verificano anche valori NULL, stringhe vuote, ordine e caratteri speciali nel contenuto di JSON e XML.",
    "",
    "|Alternativa|Casi PostgreSQL|Motori con prova|",
    "|---|---|---|",
    *[
        f"|{b['alternative']}|{', '.join(b['bundle_variants']['postgres'])}|{', '.join(b['bundle_variants'])}|"
        for b in branches
        if b["bundle_variants"]
    ],
    "",
    "### Effetti delle liste di raggruppamento e ordinamento",
    "",
    "I casi verificano risultati attesi e parità con Python con modello originale e preparato. La seconda e terza chiave dividono i gruppi o invertono gli spareggi. Due gruppi diversi producono righe identiche con somma NULL. I dettagli per motore sono in list_variants.",
    "",
    "|Alternativa|Casi PostgreSQL|Motori con prova|",
    "|---|---|---|",
    *[
        f"|{b['alternative']}|{', '.join(b['list_variants']['postgres'])}|{', '.join(b['list_variants'])}|"
        for b in branches
        if b["list_variants"]
    ],
    "",
    "### Opzioni della ricerca PostgreSQL",
    "",
    "Ciascun caso richiede visita e interpretazione del nodo contenitore, parità con Python e controllo dei risultati attesi nei due modelli. Il riuso dello stesso piano con parametri diversi verifica lingua e scambio dei canali. Queste prove aggiuntive restano separate dai conteggi di azione diretta.",
    "",
    "|Alternativa|Casi eseguiti|",
    "|---|---|",
    *[
        f"|{b['alternative']}|{', '.join(b['search_variants'])}|"
        for b in branches
        if b["search_variants"]
    ],
    "",
    "### Verifiche strutturali aggiuntive",
    "",
    "Per undici alternative Atom si controlla l’azione diretta del figlio univoco nella stessa sequenza di riduzioni. Per Atom con parametro si confrontano il nome nell’espressione, l’ingresso dichiarato, il valore associato e il segnaposto nel SQL. Per le liste si confronta il numero degli elementi della grammatica con quello degli elementi nel SQL eseguito. Questi controlli strutturali restano distinti dalle azioni semantiche dirette.",
    "",
    "|Alternativa|Caso e controllo|",
    "|---|---|",
]
for branch in branches:
    if branch["structural_witness"]:
        details = ", ".join(
            f"{i} · {label}" for i, label in branch["structural_witness"].items()
        )
        lines.append(f"|`{branch['alternative']}`|{details}|")
lines += [
    "",
    "## Effetti osservati su PostgreSQL",
    "",
    "Venti query confrontate con Python e con risultati attesi indipendenti. Ogni coppia cambia le righe o il loro ordine. I dieci rami restano strutturali e non aumentano il conteggio delle azioni dirette.",
    "",
    "Per ogni coppia un terzo caso con riferimento inesistente conserva le stesse riduzioni del primo. Entrambi i compilatori lo rifiutano prima del database. Per TSQUERY la diagnosi indica la macro, senza il nome del campo.",
    "",
    "|Alternativa|Prima espressione|Seconda espressione|Risultati|Negativo respinto|",
    "|---|---|---|---|---|",
]
for rule, (left, right) in structural.items():
    lines.append(f"|`{rule}`|`{left['expression']}`|`{right['expression']}`|`{left['rows']}` → `{right['rows']}`|`{structural_negative[rule]['expression']}`|")
if portable_effects:
    lines += [
        "",
        "### Risultati delle varianti strutturali sugli altri motori",
        "",
        "Ogni cella indica due letture confrontate con Python e un rifiuto con la stessa struttura sintattica. TSQUERY richiede PostgreSQL. Su SQL Server la coppia TEMPLATE include un prefisso letterale.",
        "",
        "|Alternativa|" + "|".join(portable_effects) + "|",
        "|---|" + "---|" * len(portable_effects),
    ]
    for rule in structural:
        cells = []
        for data in portable_effects.values():
            if rule not in data["positive"]:
                cells.append("Non applicabile")
                continue
            left, right = data["positive"][rule]
            cells.append(f"`{left['rows']}` → `{right['rows']}`, negativo respinto")
        lines.append(f"|`{rule}`|" + "|".join(cells) + "|")
    if "mssql" in portable_effects:
        extra = portable_effects["mssql"]["single_placeholder"]
        failures = sum("python_error" in item for item in extra)
        lines += ["", f"SQL Server, TEMPLATE senza prefisso. Due letture Rust verificate separatamente, {failures} errori 189 del riferimento Python."]
if backends:
    lines += [
        "",
        "## Altri dialetti",
        "",
        "Ogni cella indica i casi compilati / eseguiti da Rust / concordi con Python / concordi con azione diretta. Serve la stessa riduzione con un evento semantico diretto o contenitore. Per l’esecuzione servono risultati in tutte e tre le configurazioni, anche quando il riferimento fallisce. La sola compilazione contribuisce solo al primo conteggio. Le righe prive di ordine esplicito sono confrontate come multinsiemi. SQLite non fornisce OID nel cursore. Le macro di ricerca PostgreSQL sono escluse dagli altri dialetti.",
        "",
        "|Produzione|Alternativa|" + "|".join(backends) + "|",
        "|---|---|" + "---:|" * len(backends),
    ]
    for b in branches:
        lines.append(
            f"|{b['production']}|`{b['alternative']}`|"
            + "|".join(
                "/".join(str(len(ids)) for ids in stages.values())
                for stages in b["backend_evidence"].values()
            )
            + "|"
        )
    lines += [
        "",
        "### Esiti per caso",
        "",
        "|Caso|" + "|".join(backends) + "|",
        "|---|" + "---|" * len(backends),
    ]
    for i in cases:
        lines.append(
            f"|{i}|" + "|".join(data[i]["status"] for data in backends.values()) + "|"
        )
    cross = [
        (engine, i, run)
        for engine, data in backends.items()
        for i, outcome in data.items()
        for run in outcome["runs"]
        if run.get("cross_engine")
    ]
    if cross:
        lines += [
            "",
            "### Confronti aggiuntivi tra motori",
            "",
            (
                "Quando il database respinge il SQL Python ma esegue quello Rust, "
                "il confronto aggiuntivo usa i risultati Python verificati su altri motori. "
                "Controlla nomi, valori, parametri, molteplicità e ordine se richiesto. "
                "Le date sono espresse in formato ISO. I tipi dei cursori restano specifici "
                "del motore. L’esito locale rimane invariato."
            ),
            "",
            "|Motore Rust|Caso|Dati|Riferimenti concordi|Discordi|",
            "|---|---|---|---|---|",
        ]
        for engine, i, run in cross:
            checks = run["cross_engine"]
            ok = ", ".join(k for k, v in checks.items() if v)
            failed = ", ".join(k for k, v in checks.items() if not v)
            lines.append(f"|{engine}|{i}|{run['dataset']}|{ok or '—'}|{failed or '—'}|")
Path("docs/parol-coverage.md").write_text("\n".join(lines) + "\n")
