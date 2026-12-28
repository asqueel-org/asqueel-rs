"""Cross-check interacting table options on disposable databases, without DDL generation."""

import difflib
import itertools
import json
import os
import re
import subprocess
import sys
import tempfile
import uuid
from contextlib import closing
from pathlib import Path

import psycopg
from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel._sql_parameters import substitute_parameters
from asqueel.compiler import _TreeContext
from asqueel.contracts import UnsupportedFeatureError
from asqueel.model_source import prepare_source
from support import option_types, relative_index, system_fields
from support.isolated_backend import connection
from support.result_metadata import plan_column
from virtual_parity import execute

ROOT = Path(__file__).resolve().parents[1]
TABLE_FLAGS = ("sysFields", "hierarchical", "counter", "df", "fullUpd")
FLAGS = (*TABLE_FLAGS, "cachedFetch", "package_type")
DDL = """CREATE TEMP TABLE node(
    id text PRIMARY KEY, title text,
    alt_id text, alt_ins timestamp, alt_upd timestamp, alt_ldel timestamp,
    alt_user_ins text, alt_user_upd text, alt_draft boolean, alt_syscode text, __ins_ts timestamp, __mod_ts timestamp,
    __ins_user text, __mod_user text, __del_ts timestamp, __is_draft boolean,
    __syscode text, seq integer, edited timestamp, df_fields text,
    df_custom_templates text, df_fbcolumns integer, df_colswidth text,
    ancestor text, root_id text, _virtual_node boolean,
    hierarchical_title text, _parent_h_title text,
    hierarchical_pkey text, _parent_h_pkey text, _h_count text, _parent_h_count text
)"""
ROWS = """INSERT INTO node(id,title,__del_ts,__is_draft,seq,ancestor,root_id,
    _virtual_node,hierarchical_title,hierarchical_pkey,_h_count,df_fbcolumns)
    VALUES ('b','Beta',NULL,false,4,'a','a',false,'Root/Beta','a/b','02',4),
           ('a','Root',NULL,false,3,NULL,'a',true,'Root','a','01',NULL),
           ('c','Gamma','2024-01-01',false,2,'a','a',false,'Root/Gamma','a/c','03',7),
           ('d','Delta',NULL,true,1,'b','a',false,'Root/Beta/Delta','a/b/d',NULL,0)"""


def compile_case(db, dialect, **args):
    q = dict(table="app.node", **args)
    plan = db.compiler.plan_select(**q)
    q["python"] = {
        "sql": plan.get_sqltext(db.adapter),
        "metadata": [plan_column(c) for c in plan.result_columns],
        "params": dict(plan.params),
        "inputs": list(plan.input_parameters),
    }
    if dialect == "mssql":
        # Preserve raw SQL as the primary reference, and also exercise
        # the Python driver's statement preparation independently.
        try:
            q["driver"] = db.adapter.prepareSqlText(
                q["python"]["sql"], dict(plan.params)
            )
        except UnsupportedFeatureError as exc:
            q["driver_error"] = str(exc)
    return q


def fixtures(dialect, flags, schema):
    system, tree, counter, df, update, cache, typed = flags
    cfg = SqlDatabaseConfig()
    root = cfg.source.db("options", implementation=dialect)
    pg = dialect == "postgres"
    root.connection(
        "main",
        **(
            {"dsn": "application_name=option_parity"}
            if pg
            else {"database": ":memory:"}
        ),
    )
    if cache:
        root.options().cachedFetch()
    root.packages().package("core")
    pkg = root.packages().package("app", sqlprefix=False, sqlschema=schema)
    if typed:
        pkg.options().requires("core")
        pkg.options().type("caption", dtype="T", name_long="Heading")
    table = pkg.table("node", pkey="id")
    if not system:
        table.column("id", dtype="A", size="22")
    table.column("title", dtype="caption" if typed else "T")
    opts = table.options()
    opts.sysFields(
        enabled=system,
        id={"type": "uuid"},
        ins=False,
        draft={"indexed": False, "name_long": "Draft"},
        syscode=True,
    )
    opts.hierarchical(
        enabled=tree,
        parent="ancestor",
        root_id=True,
        virtual_roots=True,
        columns=[{"name": "title", "unique": True}],
        caption_field="title",
    )
    opts.counter(enabled=counter, field="seq")
    opts.df(enabled=df, templates="compact")
    opts.fullUpd(enabled=update, field="edited")
    raw = cfg.source.to_tytx()
    prepared = prepare_source(cfg).source.to_tytx()
    db = AsqueelDb(cfg)
    db.compiler.context_class = _TreeContext
    cases = []
    fields = ["$id", "$title"]
    if system:
        fields.extend(["$__record_pointer", "$__syscode"])
    if tree:
        fields.extend(
            [
                "$hlevel",
                "$child_count",
                "$_virtual_node",
                "@ancestor.title AS parent_title",
            ]
        )
    if counter:
        fields.append("$seq")
        if tree:
            fields.append("$_h_sortcol")
    if df:
        fields.extend(["$df_fbcolumns", "$df_colswidth"])
    if update:
        fields.append("$edited")
    explicit = ",".join(fields)
    try:
        # Check catalog availability separately from the four executed reads.
        cache_sql = None
        try:
            catalog = db.compiler.plan_select(
                table="_asql_._asql_cached_fetch", columns="$id,$rowcount,$created"
            )
            cache_sql = catalog.get_sqltext(db.adapter)
        except ValueError as exc:
            if cache or "Unknown package" not in str(exc):
                raise
        assert bool(cache_sql) == cache
        for args in [
            {"columns": "*", "order_by": "$id"},
            {"columns": explicit, **({} if tree or counter else {"order_by": "$id"})},
            {
                "columns": explicit,
                "order_by": "$id DESC",
                "exclude_draft": False,
                "exclude_logical_deleted": False,
            },
            {
                "columns": "$id,$title",
                "order_by": "$id",
                "exclude_logical_deleted": "mark",
                "where": "$id <> :skip",
                "sqlparams": {"skip": "b"},
            },
        ]:
            q = compile_case(db, dialect, **args)
            column = next(c for c in q["python"]["metadata"] if c["name"] == "title")
            assert column["dtype"] == "T"
            assert ((column.get("ui") or {}).get("name_long") == "Heading") == typed
            cases.append(q)
    finally:
        db.close()
    return [
        {
            "source": src,
            "cache_sql": cache_sql,
            "prepared": bool(i),
            "dialect": dialect,
            "options": dict(zip(FLAGS, flags)),
            "cases": cases,
        }
        for i, src in enumerate((raw, prepared))
    ]


def check_rows(result, options, case):
    names = [name for name, _ in result[0]]
    ids = [row[names.index("id")] for row in result[1]]
    system, tree, counter, df, update = (options[key] for key in TABLE_FLAGS)
    order = "abcd"
    if case == 1:
        if tree and not counter:
            order = "abdc"  # hierarchy title path
        elif counter and not tree:
            order = "dcab"  # sequence
    if case == 2:
        order = "dcba"
    elif case == 3:
        order = "ac" if system else "acd"
        if system:
            assert [bool(r[names.index("_isdeleted")]) for r in result[1]] == [
                False,
                True,
            ]
    elif system:
        order = "".join(x for x in order if x in "ab")
    assert ids == list(order), (options, case, ids, order)
    if case == 0:
        for name, present in (
            ("__syscode", system),
            ("ancestor", tree),
            ("seq", counter),
            ("edited", update),
            ("df_fbcolumns", df),
        ):
            assert (name in names) == present, (name, names)
        assert "__ins_ts" not in names
    if case in (1, 2):
        for row, key in zip(result[1], ids, strict=True):
            fields = dict(zip(names, row, strict=True))
            if system:
                assert fields["__record_pointer"] == f"app.node.{key}"
                assert fields["__syscode"] is None
            if tree:
                assert fields["hlevel"] == {"a": 1, "b": 2, "c": 2, "d": 3}[key]
                assert fields["child_count"] == {"a": 2, "b": 1, "c": 0, "d": 0}[key]
                assert (
                    fields["parent_title"]
                    == {"a": None, "b": "Root", "c": "Root", "d": "Beta"}[key]
                )
                assert bool(fields["_virtual_node"]) == (key == "a")
                if counter:
                    assert (
                        fields["_h_sortcol"]
                        == {"a": "01", "b": "02", "c": "03", "d": "Delta"}[key]
                    )
            if counter:
                assert fields["seq"] == {"a": 3, "b": 4, "c": 2, "d": 1}[key]
            if df:
                assert (
                    fields["df_fbcolumns"] == {"a": None, "b": 4, "c": 7, "d": 0}[key]
                )
                assert fields["df_colswidth"] is None
            if update:
                assert fields["edited"] is None
    return ids


def invalid_models(dialect):
    # The Python builder rejects these dictionaries before serialization.
    # Inject each rejected value into a fresh source to exercise Rust import.
    for field in ("id", "ins", "upd", "user_ins", "user_upd", "ldel", "draft"):
        for bad in (
            {"type": "custom"},
            {"size": "36"},
            {"indexed": "yes"},
            {"name_long": 17},
            {"sqlname": "replacement"},
        ):
            cfg = SqlDatabaseConfig()
            table = (
                cfg.source.db("bad", implementation=dialect)
                .packages()
                .package("app")
                .table("items")
            )
            try:
                table.options().sysFields(**{field: bad})
            except ValueError as exc:
                message = str(exc)
            else:
                raise AssertionError((field, bad))
            table.options().sysFields().attr.update({field: bad})
            yield {"source": cfg.source.to_tytx(), "errors": [message]}

    for variant in ("size", "missing", "scope", "depth", "conflict", "kind"):
        cfg = SqlDatabaseConfig()
        table = (
            cfg.source.db("bad", implementation=dialect)
            .packages()
            .package("app")
            .table("items", pkey="id")
        )
        table.column(
            "id", dtype="A", size="33" if variant in ("size", "conflict") else "22"
        )
        opts = table.options()
        if variant == "kind":
            table.formulaColumn("__mod_ts", "1")
        if variant in ("conflict", "kind"):
            opts.sysFields()
        else:
            opts.hierarchical(
                **{"missing": {"columns": "absent"}, "depth": {"depth": 1}}.get(
                    variant, {}
                )
            )
        if variant == "scope":
            opts.counter(scope="id")
        try:
            prepare_source(cfg)
        except (ValueError, NotImplementedError) as exc:
            yield {
                "source": cfg.source.to_tytx(),
                "errors": [str(exc)],
                "unsupported": variant == "depth",
            }
        else:
            raise AssertionError(variant)


def read(cursor, plan, dialect):
    if dialect in ("sqlite", "postgres"):
        return execute(cursor, plan, dialect)
    # The plan retains logical inputs such as a period expression as well
    # as the generated date bounds. DuckDB rejects unused driver bindings.
    params = {} if dialect == "duckdb" else plan["params"]

    def bind(match):
        name = match["parameter"]
        if dialect == "duckdb":
            params[name] = plan["params"][name]
            return "$" + name
        return "%(" + name + ")s"

    sql = substitute_parameters(plan["sql"], bind, dialect)
    if params:
        cursor.execute(sql, params)
    else:
        cursor.execute(sql)
    return [(d[0], str(d[1])) for d in cursor.description], list(cursor.fetchall())


def compile_plans(path):
    subprocess.run(
        [
            "cargo",
            "test",
            "--locked",
            "--test",
            "virtual_parity",
            "python_virtual_plans",
            "--",
            "--ignored",
        ],
        cwd=ROOT,
        check=True,
        env=dict(os.environ, ASQUEEL_RAW_SQL="1", ASQUEEL_VIRTUAL=str(path)),
    )
    plans = json.loads(path.read_text())
    return plans


def database(dialect, tmp):
    return (
        closing(psycopg.connect(os.environ["ASQUEEL_TEST_DSN"]))
        if dialect == "postgres"
        else connection(dialect, Path(tmp))
    )


def run(dialect, pg_refs):
    with tempfile.TemporaryDirectory() as tmp:
        path = Path(tmp) / "plans.json"
        schema = {
            "postgres": "pg_temp",
            "mssql": "dbo",
            "mysql": "asq_" + uuid.uuid4().hex,
        }.get(dialect, "main")
        (Path(tmp) / "schema").write_text(schema)
        path.write_text(
            json.dumps(
                [
                    f
                    for bits in itertools.product((False, True), repeat=len(FLAGS))
                    for f in fixtures(dialect, bits, schema)
                ]
                + list(relative_index.fixtures(dialect, schema))
                + list(system_fields.fixtures(dialect, schema, compile_case))
            )
        )
        rejected = list(invalid_models(dialect)) + list(
            system_fields.conflicts(dialect)
        )
        path.with_suffix(".errors").write_text(json.dumps(rejected))
        plans = compile_plans(path)
        print(dialect, len(rejected), "matching invalid TYTX diagnostics", flush=True)
        handle = database(dialect, tmp)
        with handle as db:
            return compare(plans, db, dialect, pg_refs), [
                case["errors"] for case in rejected
            ]


def compare(plans, db, dialect, pg_refs):
    results = []
    descriptions = {}
    with closing(db.cursor()) as cursor:
        ddl = DDL if dialect == "postgres" else DDL.replace("TEMP ", "")
        if dialect == "mysql":
            ddl = ddl.replace("id text PRIMARY KEY", "id varchar(22) PRIMARY KEY")
        rows = ROWS
        if dialect == "mssql":
            import pymssql

            ddl = (
                ddl.replace("text", "varchar(80)")
                .replace("boolean", "bit")
                .replace("timestamp", "datetime2")
            )
            rows = rows.replace("false", "0").replace("true", "1")
        cursor.execute(ddl)
        cursor.execute(rows)
        cursor.execute("UPDATE node SET __ins_user='creator', __mod_user='editor'")
        cursor.execute("""UPDATE node SET alt_id=CASE id WHEN 'a' THEN 'alta' WHEN 'b' THEN 'altb'
            WHEN 'c' THEN 'altc' ELSE 'altd' END,alt_ins='2025-03-04',alt_upd='2025-03-04',
            alt_user_ins='other',alt_user_upd='other',alt_syscode='replacement'""")
        cursor.execute("UPDATE node SET alt_ldel='2025-03-04' WHERE id='a'")
        cursor.execute(
            "UPDATE node SET alt_draft="
            + ("1" if dialect == "mssql" else "true")
            + " WHERE id='b'"
        )
        relative_index.populate(cursor, dialect)
        for f in plans:
            if "relidx" in f["options"]:
                check = relative_index.check
            elif "user_ins" in f["options"]:
                check = system_fields.check
            else:
                check = check_rows
            for index, case in enumerate(f["cases"]):
                ref, actual = case["python"], case["rust"]
                diff = [
                    k
                    for k in sorted(set(ref) | set(actual))
                    if ref.get(k) != actual.get(k)
                ]
                record = {
                    "options": f["options"],
                    "prepared": f["prepared"],
                    "case": index,
                    "same_sql": ref["sql"] == actual.get("sql"),
                    "differences": [k for k in diff if k != "sql"],
                    "dialect": dialect,
                }
                if record["differences"]:
                    record["plans"] = {"python": ref, "rust": actual}
                if not record["same_sql"]:
                    record["sql_diff"] = [
                        line
                        for line in difflib.ndiff(
                            ref["sql"].splitlines(), actual.get("sql", "").splitlines()
                        )
                        if line.startswith(("- ", "+ "))
                    ]
                key = (tuple(f["options"].items()), f["prepared"], index)
                if dialect == "mssql":
                    try:
                        expected = read(cursor, ref, dialect)
                    except pymssql.Error as exc:
                        if not any(
                            reason in str(exc)
                            for reason in (
                                "Incorrect syntax near 'TRUE'",
                                "Incorrect syntax near '|'",
                                "'length' is not a recognized built-in function",
                            )
                        ):
                            raise
                        record["python_error"] = str(exc)[:155]
                        expected = None
                else:
                    expected = read(cursor, ref, dialect)
                if dialect == "postgres":
                    pg_refs[key] = expected
                if "sql" in actual:
                    try:
                        observed = read(cursor, actual, dialect)
                    except Exception:
                        print(
                            "Rust execution error",
                            f["options"],
                            f["prepared"],
                            index,
                            actual["sql"],
                            flush=True,
                        )
                        raise
                    if dialect == "mssql":
                        if "driver_error" in case:
                            assert "no || concatenation" in case["driver_error"]
                            record["driver_error"] = case["driver_error"]
                        elif "driver" in case:
                            sql, bindings = case["driver"]
                            assert bindings == actual["params"]
                            try:
                                cursor.execute(sql, bindings)
                                prepared = (
                                    [(d[0], str(d[1])) for d in cursor.description],
                                    list(cursor.fetchall()),
                                )
                            except pymssql.Error as exc:
                                if "'length' is not a recognized" not in str(exc):
                                    raise
                                record["driver_error"] = str(exc)[:155]
                            else:
                                assert prepared == observed
                                record["driver_equal"] = True
                        if "driver_error" in record:
                            record["server_types"] = option_types.describe(
                                cursor, descriptions, actual, observed[0]
                            )
                        names, values = pg_refs[key]
                        record["pg_equal"] = [c[0] for c in names] == [
                            c[0] for c in observed[0]
                        ] and values == observed[1]
                        if not record["pg_equal"]:
                            record["cross_difference"] = [
                                repr(values),
                                repr(observed[1]),
                            ]
                    record.update(
                        metadata=observed[0],
                        ids=check(observed, f["options"], index),
                        equal=None if expected is None else expected == observed,
                    )
                results.append(record)
    return results


if __name__ == "__main__":
    option_types.check_mutations()
    report = os.environ.get("ASQUEEL_OPTION_REPORT")
    diagnostics = {}
    all_cases = []
    engines = ["postgres", "sqlite", *sys.argv[1:]]
    if any(x not in {"duckdb", "mysql", "mssql"} for x in sys.argv[1:]):
        raise SystemExit("Optional engines: duckdb mysql mssql")
    pg_refs = {}
    for engine in engines:
        rows, diagnostics[engine] = run(engine, pg_refs)
        all_cases.extend(rows)
        if report:
            Path(report).write_text(
                json.dumps(
                    {"executions": all_cases, "diagnostics": diagnostics}, indent=2
                )
            )
        failed = [
            r
            for r in rows
            if r.get("equal") is False
            or r["differences"]
            or not r.get("pg_equal", True)
        ]
        if engine == "mssql":
            assert sum("server_types" in r for r in rows) == 928
            print(
                "SQL Server Python execution errors",
                sum("python_error" in r for r in rows),
            )
        print(
            engine,
            len(rows),
            "comparisons,",
            len(failed),
            "semantic differences,",
            sum(not r["same_sql"] for r in rows),
            "SQL text differences",
            flush=True,
        )
    assert len(all_cases) == (
        2 ** len(FLAGS) * 2 * 4
        + 2 ** len(relative_index.FLAGS) * 2 * 2
        + len(list(system_fields.profiles())) * 2 * 2
    ) * len(engines)
    assert all(
        (r["equal"] or (r["equal"] is None and "python_error" in r))
        and not r["differences"]
        and r.get("pg_equal", True)
        for r in all_cases
    )

    assert all(len(messages) == 52 for messages in diagnostics.values())
    # Only the existing MySQL protection of unquoted AS identifiers is
    # expected here. Keep the actual differences visible in the report.
    for row in all_cases:
        if not row["same_sql"] and row["dialect"] != "mssql":
            assert row["dialect"] == "mysql", row
            before, after = row["sql_diff"]
            assert before.startswith("- ") and after.startswith("+ ")
            assert (
                re.sub(r' AS "([a-zA-Z_]\w*)"(,?)$', r" AS \1\2", after[2:])
                == before[2:]
            ), row
