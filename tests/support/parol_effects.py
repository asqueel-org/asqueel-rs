"""Measure observable effects of structural dispatch and list alternatives."""

import collections
import json
import os
import re
import subprocess
import sys
from pathlib import Path

import psycopg


def pairs(engine="postgres"):
    # Keep one expression per side. Neither plan is replaced by handwritten SQL.
    yield "GroupByList: ;", "group_by", ("$category", "$id"), ([2, 2], [1] * 4)
    yield (
        "GroupByList: GroupByList ',' Expression;",
        "group_by",
        ("$category, $owner", "$category, $id"),
        ([1, 1, 2], [1] * 4),
    )
    yield (
        "OrderByList: ;",
        "order_by",
        ("$id ASC", "$id DESC"),
        ([1, 2, 3, 4], [4, 3, 2, 1]),
    )
    yield (
        "OrderByList: OrderByList ',' Sort;",
        "order_by",
        ("$category, $id ASC", "$category, $id DESC"),
        ([1, 2, 3, 4], [2, 1, 4, 3]),
    )
    yield (
        "Atom: Owner;",
        "where",
        ("$customer_id=#THIS.id", "$customer_id=#THIS.owner"),
        ([0, 1, 1, 2], [1, 2, 2, 2]),
    )
    # SQL Server requires two arguments to CONCAT. Exercise the single
    # placeholder separately, as it fails in the Python adapter.
    prefix = "key-" if engine == "mssql" else ""
    yield (
        "Atom: Template;",
        "formula",
        tuple(
            "#TEMPLATE('" + prefix + "${n}', $" + name + " AS n)"
            for name in ("name", "code")
        ),
        tuple([prefix + v for v in group] for group in ("ABCD", "WXYZ")),
    )
    yield (
        "Atom: Environment;",
        "formula",
        ("#ENV(region)", "#ENV(fallback)"),
        (["IT"] * 4, ["FR"] * 4),
    )
    yield (
        "Atom: NamedQuery;",
        "formula",
        ("COALESCE(#amount,0)", "COALESCE($amount,0)"),
        ([0, 5, 7, 9], [10, 20, 30, 40]),
    )
    yield (
        "Atom: Filter;",
        "where",
        ("#IN_RANGE($id,:low,:high)", "#IN_RANGE($total,:low,:high)"),
        ([1, 2, 3, 4], [2, 3]),
    )
    yield (
        "Atom: Search;",
        "where",
        ("#TSQUERY($title_tsv,:q,:lang)", "#TSQUERY($title_tsv,$text,:lang)"),
        ([1, 3], [2, 3]),
    )


def negative_expressions(engine="postgres"):
    # Keep the same grammar, replacing a single name in the first expression.
    for (rule, role, exprs, _), name in zip(
        pairs(engine),
        (
            "$category",
            "$owner",
            "$id",
            "$id",
            "#THIS.id",
            "$name",
            "region",
            "#amount",
            "$id",
            "$title_tsv",
        ),
        strict=True,
    ):
        prefix = (
            name[: name.rfind(".") + 1]
            if "." in name
            else name[:1]
            if name.startswith(("$", "#"))
            else ""
        )
        assert exprs[0].count(name) == 1
        yield rule, role, exprs[0].replace(name, prefix + "missing_probe_field")


def applicable(engine):
    for case in pairs(engine):
        if engine == "postgres" or case[0] != "Atom: Search;":
            yield case


def errors_for(engine):
    for case in negative_expressions(engine):
        if engine == "postgres" or case[0] != "Atom: Search;":
            yield case


def compile_plans(root, folder_name, probes, engine="postgres"):
    folder = root / folder_name
    folder.mkdir(exist_ok=True)
    data = "".join(f"{role}\teffect\t{expr}\n" for role, expr in probes)
    env = dict(os.environ, ASQUEEL_PAROL_TRACE="1", ASQUEEL_PAROL_BACKEND=engine)
    if engine == "mysql":
        env["ASQUEEL_PAROL_SCHEMA"] = (root / "schema").read_text().strip()
    with (
        (folder / "corpus.jsonl").open("w") as out,
        (folder / "corpus.trace").open("w") as trace,
    ):
        subprocess.run(
            [(root / "binary").read_text(), "--stdin"],
            input=data,
            text=True,
            stdout=out,
            stderr=trace,
            check=True,
            env=env,
        )
    subprocess.run(
        [
            sys.executable,
            str(Path(__file__).with_name("parol_reference.py")),
            str(folder),
        ],
        check=True,
    )
    plans = [
        json.loads(line) for line in (folder / "corpus.jsonl").read_text().splitlines()
    ]
    refs = json.loads((folder / "corpus.python").read_text())
    traces = re.split(
        r"(?m)^probe \d+ \w+ effect\n", (folder / "corpus.trace").read_text()
    )[1:]
    return list(zip(plans, refs, traces, strict=True))


def check_trace(rule, trace, comma):
    # The wrapper remains structural. Require the exact reduction plus
    # a real typed action in the same isolated plan.
    if rule.startswith("Atom:"):
        child = rule[6:-1]
        assert f"branch {rule}\n" in trace, rule
        assert re.search(rf"(?m)^semantic inside (Where|Formula) {rule}$", trace), rule
        assert re.search(rf"(?m)^semantic direct \w+ {child}:", trace), rule
    else:
        clause = rule.split("List:")[0]
        branch = re.escape(rule).replace("','", f"'{comma}'")
        assert re.search(rf"(?m)^semantic inside {clause} {branch}$", trace), rule
        assert f"semantic direct {clause} {clause}:" in trace, rule


def execute(cur, plan, ordered, engine):
    sql = plan["sql"]
    assert sql.startswith("SELECT ") and ";" not in sql
    if engine == "postgres":
        assert '"pg_temp".' in sql
    marker = {
        "postgres": r"%(\1)s",
        "sqlite": r":\1",
        "duckdb": r"$\1",
        "mssql": r"%(\1)s",
        "mysql": r"%(\1)s",
    }[engine]
    names = set(re.findall(r"(?<!:):(\w+)", sql))
    params = {k: plan["params"][k] for k in names}
    bound = re.sub(r"(?<!:):(\w+)", marker, sql)
    if engine == "postgres":
        cur.execute(bound, params, prepare=False)
    elif params:
        cur.execute(bound, params)
    else:
        cur.execute(bound)
    assert len(cur.description) == 1
    values = [v for (v,) in cur.fetchall()]
    col = cur.description[0]
    if engine == "mssql":
        from parol_mssql_types import contract

        (native,) = contract(cur, bound, params, [col[:2]])
        return native, values if ordered else sorted(values)
    return (
        col[0],
        str(col[1]) if engine != "postgres" else col.type_code,
    ), values if ordered else sorted(values)


def populate_postgres(cur):
    cur.execute("SET LOCAL search_path = pg_temp, pg_catalog, public")
    cur.execute("""CREATE TEMP TABLE app_customer(id int primary key, owner int, category text, name text, code text,
        amount numeric, total numeric, title_tsv tsvector, text text) ON COMMIT DROP""")
    cur.execute("""INSERT INTO pg_temp.app_customer VALUES
        (1,1,'A','A','W',10,NULL,'test','absent'),
        (2,1,'A','B','X',20,30,'other','other'),
        (3,1,'B','C','Y',30,100,'test','test'),
        (4,2,'B','D','Z',40,300,NULL,'other')""")
    cur.execute(
        "CREATE TEMP TABLE app_invoice(id int primary key,customer_id int,amount numeric) ON COMMIT DROP"
    )
    cur.execute(
        "INSERT INTO pg_temp.app_invoice VALUES (1,1,2),(2,1,3),(3,2,7),(4,3,9)"
    )


def run(cur, plans, comma, engine="postgres"):
    if engine == "postgres":
        populate_postgres(cur)
    else:
        cur.execute(
            """CREATE TABLE app_customer(id INTEGER PRIMARY KEY, owner INTEGER, category VARCHAR(8), name VARCHAR(8), code VARCHAR(8), amount INTEGER, total INTEGER NULL)"""
        )
        cur.execute("""INSERT INTO app_customer VALUES
        (1,1,'A','A','W',10,NULL),(2,1,'A','B','X',20,30),
        (3,1,'B','C','Y',30,100),(4,2,'B','D','Z',40,300)""")
        cur.execute(
            "CREATE TABLE app_invoice(id INTEGER PRIMARY KEY, customer_id INTEGER, amount INTEGER)"
        )
        cur.execute("INSERT INTO app_invoice VALUES (1,1,2),(2,1,3),(3,2,7),(4,3,9)")
    assert len(plans) == 2 * len(list(applicable(engine)))
    evidence = {}
    for i, (rule, role, exprs, expected) in enumerate(applicable(engine)):
        sides = []
        for (rust, ref, trace), expr, values in zip(
            plans[2 * i : 2 * i + 2], exprs, expected, strict=True
        ):
            assert "sql" in rust and "sql" in ref, (
                expr,
                rust.get("error"),
                ref.get("error"),
            )
            if rule != "Atom: NamedQuery;" or "#amount" in expr:
                check_trace(rule, trace, comma)
            for key in ("metadata", "params", "inputs"):
                assert json.dumps(rust[key], sort_keys=True) == json.dumps(
                    ref[key], sort_keys=True
                ), (expr, key, rust[key], ref[key])
            result = execute(cur, rust, role == "order_by", engine)
            comparison = execute(cur, ref, role == "order_by", engine)
            assert result == comparison and result[1] == values, (
                expr,
                result,
                comparison,
                values,
            )
            sides.append(
                {
                    "expression": expr,
                    "sql": rust["sql"],
                    "python": ref["sql"],
                    "params": rust["params"],
                    "inputs": rust["inputs"],
                    "metadata": rust["metadata"],
                    "reference_params": ref["params"],
                    "reference_inputs": ref["inputs"],
                    "reference_metadata": ref["metadata"],
                    "column": result[0],
                    "rows": result[1],
                    "reference_rows": comparison[1],
                    "reference_column": comparison[0],
                    "actions": [
                        line
                        for line in trace.splitlines()
                        if line.startswith(
                            ("semantic direct ", "semantic inside ", "branch ")
                        )
                    ],
                }
            )
        assert sides[0]["rows"] != sides[1]["rows"], rule
        evidence[rule] = sides
    return evidence


def validate_effects(report, comma, engine="postgres"):
    assert set(report) == {rule for rule, *_ in applicable(engine)}, "structural keys"
    for rule, _, exprs, expected in applicable(engine):
        for side, expr, values in zip(report[rule], exprs, expected, strict=True):
            assert (
                side["expression"] == expr
                and side["column"] == side["reference_column"]
                and all(
                    side[k] == side["reference_" + k]
                    for k in ("params", "inputs", "metadata")
                )
            ), ("structural contract", rule)
            if engine == "mssql":
                # These contracts follow the fixture DDL. SQL Server describes
                # COUNT as nullable, even for an actual nonempty group.
                expected_column = {
                    "GroupByList": ("n", "int", True),
                    "OrderByList": ("id", "int", False),
                    "Atom: Owner;": ("correlated", "int", True),
                    "Atom: Template;": ("computed", "varchar(12)", False),
                    "Atom: Environment;": ("computed", "varchar(2)", False),
                    "Atom: NamedQuery;": ("computed", "int", True),
                    "Atom: Filter;": ("id", "int", False),
                }[rule.split(":")[0] if "List:" in rule else rule]
                assert tuple(side["column"]) == expected_column, (
                    "native structural type",
                    rule,
                )
            if rule == "Atom: Filter;":
                assert side["params"] == {"low": 1, "high": 200}
                assert side["inputs"] == ["high", "low"]
                for sql in (side["sql"], side["python"]):
                    assert set(re.findall(r"(?<!:):(\w+)", sql)) == {"low", "high"}, (
                        "structural binding use"
                    )
            if rule == "Atom: NamedQuery;" and (
                engine == "postgres" or (engine == "mysql" and "#amount" in expr)
            ):
                values = list(map(str, values))
            assert side["rows"] == side["reference_rows"] == values, (
                "structural rows",
                rule,
            )
            if rule != "Atom: NamedQuery;" or "#amount" in expr:
                check_trace(rule, "\n".join(side["actions"]) + "\n", comma)


def trees(text, label):
    result = []
    tree = []
    for line in text.splitlines():
        if line.startswith("branch "):
            tree.append(line[7:])
            if tree[-1] == ": Entry0;":
                if label in tree:
                    result.append(tuple(tree))
                tree = []
    return collections.Counter(result)


def check_negatives(root, positive, comma, engine="postgres"):
    bad = compile_plans(
        root,
        "structural-negative",
        [(role, expr) for _, role, expr in errors_for(engine)],
        engine,
    )
    outcomes = {}
    for (rule, _, expr), (rust, ref, trace), (_, _, base) in zip(
        errors_for(engine), bad, positive[::2], strict=True
    ):
        # A failure before the requested production is reached is no proof.
        label = rule.replace("','", f"'{comma}'")

        common = trees(base, label) & trees(trace, label)
        assert common, ("negative shape", rule, expr)
        assert (
            "sql" not in rust
            and "sql" not in ref
            and rust["error"].removeprefix("query: ") == ref["error"]
        ), (expr, rust.get("error"), ref.get("error"))
        if rule == "Atom: Search;":
            assert "#TSQUERY" in rust["error"]
        else:
            assert "missing_probe_field" in rust["error"]
        outcomes[rule] = {
            "expression": expr,
            "rust": rust["error"],
            "python": ref["error"],
            "same_tree": list(next(iter(common))),
        }
    return outcomes


def validate_negatives(report, negatives, comma, engine="postgres"):
    assert set(negatives) == set(report), "structural negatives"
    for rule, _, expr in errors_for(engine):
        row = negatives[rule]
        label = rule.replace("','", f"'{comma}'")
        positive = trees("\n".join(report[rule][0]["actions"]), label)
        assert tuple(row["same_tree"]) in positive, ("negative shape", rule)
        assert (
            row["expression"] == expr
            and row["rust"].removeprefix("query: ") == row["python"]
            and ("#TSQUERY" if rule == "Atom: Search;" else "missing_probe_field")
            in row["rust"]
        ), ("structural diagnostic", rule)


def single_placeholder(root, cur, comma):
    from pymssql import OperationalError

    rule, role, exprs, expected = next(
        case for case in pairs() if case[0] == "Atom: Template;"
    )
    plans = compile_plans(
        root, "single-placeholder", [(role, e) for e in exprs], "mssql"
    )
    evidence = []
    for (rust, ref, trace), expr, values in zip(plans, exprs, expected, strict=True):
        check_trace(rule, trace, comma)
        assert all(rust[k] == ref[k] for k in ("params", "inputs", "metadata"))
        column, rows = execute(cur, rust, False, "mssql")
        assert rows == values and column == ("computed", "varchar(9)", False), column
        try:
            py_column, py_rows = execute(cur, ref, False, "mssql")
        except OperationalError as e:
            assert e.args[0] == 189 and "concat" in str(e).lower()
            outcome = {"python_error": str(e)}
        else:
            assert (column, rows) == (py_column, py_rows)
            outcome = {"reference_rows": py_rows, "reference_column": py_column}
        evidence.append(
            dict(
                expression=expr,
                sql=rust["sql"],
                python=ref["sql"],
                rows=rows,
                column=column,
                **outcome,
            )
        )
    (root / "single-placeholder.json").write_text(json.dumps(evidence, indent=2))


def measure(root, engine):
    import uuid

    from isolated_backend import connection

    if engine != "postgres":
        parent = root
        root = parent / ("effects-" + engine)
        root.mkdir(exist_ok=True)
        for key in ("binary", "out_dir"):
            (root / key).write_text((parent / key).read_text())
        if engine == "mysql":
            (root / "schema").write_text("asq_" + uuid.uuid4().hex)
    plans = compile_plans(
        root,
        "structural",
        [(role, expr) for _, role, exprs, _ in applicable(engine) for expr in exprs],
        engine,
    )
    lexer = (Path((root / "out_dir").read_text()) / "terminals.rs").read_text()
    comma = re.search(r'^","=>Some\("(T\d+)"\)', lexer, re.MULTILINE)[1]
    manager = (
        psycopg.connect(os.environ["ASQUEEL_TEST_DSN"])
        if engine == "postgres"
        else connection(engine, root)
    )
    with manager as db:
        cur = db.cursor()
        try:
            report = run(cur, plans, comma, engine)
            if engine == "mssql":
                single_placeholder(root, cur, comma)
        finally:
            cur.close()
    negatives = check_negatives(root, plans, comma, engine)
    (root / "structural-negative.json").write_text(json.dumps(negatives, indent=2))
    validate_negatives(report, negatives, comma, engine)
    (root / "structural-effects.json").write_text(
        json.dumps(report, indent=2, default=str)
    )
    validate_effects(
        json.loads((root / "structural-effects.json").read_text()), comma, engine
    )
    print(
        engine, len(report), "structural pairs", len(negatives), "same-tree rejections"
    )


if __name__ == "__main__":
    for backend in sys.argv[2:] or ["postgres"]:
        if backend != "mssql" or os.getenv("ASQUEEL_TEST_MSSQL") == "1":
            measure(Path(sys.argv[1]), backend)
