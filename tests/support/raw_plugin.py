"""Opt-in pytest bridge. Use the original test models, expressions and assertions."""

import json
import subprocess
import warnings
from copy import deepcopy
from datetime import date, time
from decimal import Decimal
from pathlib import Path
from types import SimpleNamespace

import asqueel
import pytest
from asqueel._dependencies import (
    Clause,
    FieldUse,
    ManyUse,
    Reference,
    SelectDependencies,
)
from asqueel._sql_parameters import substitute_parameters
from asqueel.application_table import SqlQuery, SqlTable
from asqueel.contracts import CompiledQuery, ResultColumn, UnsupportedFeatureError


def dependencies(tree):
    def reference(data):
        return Reference(
            data["path"],
            tuple(FieldUse(**f) for f in data["fields"]),
            tuple(ManyUse(**{**m, "inputs": tuple(m["inputs"])}) for m in data["many"]),
            tuple(map(dependencies, data["children"])),
            tuple(data["parameters"]),
            data["opaque"],
        )

    return SelectDependencies(
        **{
            **tree,
            "outer_paths": tuple(tree["outer_paths"]),
            "inputs": tuple(map(dependencies, tree["inputs"])),
            "clauses": tuple(
                Clause(
                    c["name"],
                    tuple(map(reference, c["references"])),
                    tuple(c["parameters"]),
                )
                for c in tree["clauses"]
            ),
        }
    )


ROOT = Path(__file__).resolve().parents[2]


@pytest.fixture(scope="session", autouse=True)
def bridge():
    subprocess.run(
        ["cargo", "build", "--locked", "--example", "raw_fixture"], cwd=ROOT, check=True
    )
    with subprocess.Popen(
        [ROOT / "target/debug/examples/raw_fixture"],
        stdin=subprocess.PIPE,
        stdout=subprocess.PIPE,
        text=True,
    ) as child:
        yield child
        child.stdin.close()
        assert child.wait() == 0


@pytest.fixture(autouse=True)
def native(bridge, monkeypatch, request):
    from dataclasses import replace

    statements = {}

    def rust(payload):
        bridge.stdin.write(json.dumps(payload) + "\n")
        bridge.stdin.flush()
        result = json.loads(bridge.stdout.readline())
        if "error" in result:
            raise (
                UnsupportedFeatureError if result.get("unsupported") else ValueError
            )(result["error"])
        return result

    def driver(query, result):
        dialect = query.db.adapter.dialect
        sql = result["sql"]
        params = result["params"]
        if dialect in ("postgres", "mysql"):
            sql = substitute_parameters(
                sql.replace("%", "%%"), lambda m: "%(" + m["parameter"] + ")s", dialect
            )
        elif dialect == "mssql":
            # Bind names only. The Python adapter would also rewrite the SQL,
            # masking dialect errors in the Rust compiler.
            sql = substitute_parameters(
                sql, lambda m: "%(" + m["parameter"] + ")s", dialect
            )
        elif dialect == "duckdb":
            rename = query.db.adapter.parameter_name
            used = {}

            def bind(m):
                k = m["parameter"]
                used[rename(k)] = params[k]
                return "$" + rename(k)

            sql = substitute_parameters(sql, bind, dialect)
            params = used
        return sql, params

    def model_inputs(db, payload):
        # Application declarations only. Rust requests each table method by
        # its scoped name and parses its result as an Asqueel declaration.
        columns = {}
        methods = {}
        payload["application"] = {"columns": columns, "methods": methods}
        with db._as_current():
            for table in db.model.tables.values():
                if any(k.startswith("formulaColumn_") for k in dir(table.dbtable)):
                    columns[table.fullname] = [
                        dict(col.attributes, name=name)
                        for name, col in table.dynamic_columns.items()
                    ]
            while True:
                result = rust(payload)
                if "required" not in result:
                    return result
                owner, method = result["required"]
                if not method.startswith(("sql_formula_", "subquery_", "env_")):
                    raise ValueError(f"Unknown declaration method {method}")
                table = db.table(owner)
                resolver = getattr(table, method, None)
                if not callable(resolver):
                    error = (
                        UnsupportedFeatureError if result["unsupported"] else ValueError
                    )
                    raise error(result["message"])
                values = methods.setdefault(owner, {})
                if method in values:
                    raise RuntimeError(f"Repeated model request for {owner}.{method}")
                if method.startswith("sql_formula_"):
                    key = method.removeprefix("sql_formula_")
                    attrs = deepcopy(table.model.virtual_columns[key].attributes)
                    attrs["sql_formula"] = resolver(attrs)
                    values[method] = attrs
                else:
                    values[method] = resolver()

    def compile_query(query, terminal, options=None, *, validate=False):
        dialect = query.db.adapter.dialect
        nodes = []
        indices = {}
        typed = {}

        def add(q):
            if id(q) in indices:
                return indices[id(q)]
            params = dict(q._params)
            for k, v in params.items():
                if isinstance(v, (Decimal, date, time)):
                    typed[k] = v
                    params[k] = str(v)
            opts = dict(options if q is query and options is not None else q._options)
            if params:
                opts["sqlparams"] = params
            node = {"table": q.table.fullname, "options": opts}
            if hasattr(q, "_rust_search"):
                node.update(q._rust_search)
            elif isinstance(q._source, tuple):
                op, left, right = q._source
                node.update(op=op, left=add(left), right=add(right))
            elif q._source is not None:
                node.update(source=add(q._source), cte=q._cte)
            indices[id(q)] = len(nodes)
            nodes.append(node)
            return indices[id(q)]

        add(query)
        env = {}
        for key, value in query.db.currentEnv.items():
            try:
                json.dumps(value)
            except TypeError:
                continue
            env[key] = value
        payload = {
            "source": query.db.config.builder.source.to_tytx(),
            "nodes": nodes,
            "validate": validate,
            "key_plan": terminal == query.db.compiler.plan_select,
            "count": terminal == query.db.compiler.count,
            "environment": env,
        }
        request.node.user_properties.append(("rust", dialect))
        result = model_inputs(query.db, payload)
        if validate:
            return result
        for key, value in typed.items():
            assert result["params"][key] == str(value)
            result["params"][key] = value
        if payload["key_plan"]:
            # The write driver needs the unformatted key SELECT and its own
            # copy of the input parameters before merging assignments.
            return SimpleNamespace(
                params=result["params"],
                environment_keys=result["environment_keys"],
                local_parameters=result["local_parameters"],
                get_sqltext=lambda adapter: result["sql"],
            )
        sql, params = driver(query, result)
        if query._source is None:
            # The bridge adds a frame outside the package. Forward warnings
            # to the application caller, preserving category and message.
            with warnings.catch_warnings(record=True) as captured:
                warnings.simplefilter("always")
                query._warn_unused(result["input_parameters"])
            for warning in captured:
                warnings.warn(
                    warning.message,
                    skip_file_prefixes=(str(Path(asqueel.__file__).parent), __file__),
                )
        mode = result["for_update"]
        lock_table, lock_column = result["lock_target"] or (None, None)
        compiled = CompiledQuery(
            for_update=(mode if mode else mode is not None),
            lock_table=lock_table,
            lock_column=lock_column,
            dependencies=dependencies(result["dependencies"]),
            parameter_targets={k: tuple(v) for k, v in result["targets"].items()},
            sql=sql,
            params=params,
            dialect=dialect,
            binding=query.db.adapter.binding,
            value_parameters=tuple(result["value_parameters"]),
            missing_parameters=tuple(result["missing_parameters"]),
            collection_parameters=tuple(result["collection_parameters"]),
            columns=tuple(ResultColumn(**f) for f in result["columns"]),
            evaluateBagColumns=tuple(map(tuple, result["bags"])),
            environment_keys=tuple(result["environment_keys"]),
            input_parameters=tuple(result["input_parameters"]),
        )

        statements[id(compiled)] = result["id"]
        return compiled

    def statement(query, compiled, sqlparams, bindings):
        values = query._values(
            sqlparams,
            bindings,
            compiled.value_parameters,
            compiled.collection_parameters,
        )
        compiled.require_parameters(values)
        if not values:
            return compiled
        result = rust({"rebind": statements[id(compiled)], "values": values})
        sql, params = driver(query, result)
        return replace(compiled, sql=sql, params=params, missing_parameters=())

    def search(table, action, options, *, field=None, vector=None, text=None):
        # Keep the application query as a lazy terminal and let Rust build
        # the lexical/vector branches, their local parameters and fusion.
        args = dict(options)
        special = {
            key: args.pop(key)
            for key in (
                "field",
                "mode",
                "candidates",
                "language",
                "condition",
                "snippet",
                "rank",
            )
            if key in args
        }
        columns = args.pop("columns", None)
        q = table.query(columns="*" if columns is None else columns, **args)
        if q._options.pop("where", None) is not None:
            raise ValueError("Search predicates use condition")
        q._options.update(special, columns=columns)
        q._rust_search = {
            "search": action,
            "field": field,
            "vector": vector,
            "text": text,
        }
        compile_query(q, None, validate=True)
        return q

    def text_search(
        table,
        querystring=None,
        language=None,
        columns=None,
        condition=None,
        rank=True,
        snippet=True,
        *,
        field=None,
        **kwargs,
    ):
        kwargs.update(
            columns=columns,
            condition=condition,
            rank=rank,
            snippet=snippet,
            field=field,
            language=language,
        )
        return search(table, "text", kwargs, text=querystring)

    def vector_search(table, field, vector, **kwargs):
        return search(table, "vector", kwargs, field=field, vector=vector)

    def hybrid_search(table, querystring, *, field, vector=None, **kwargs):
        return search(
            table, "hybrid", kwargs, field=field, vector=vector, text=querystring
        )

    monkeypatch.setattr(SqlTable, "tsQuery", text_search)
    monkeypatch.setattr(SqlTable, "vectorQuery", vector_search)
    monkeypatch.setattr(SqlTable, "hybridQuery", hybrid_search)
    monkeypatch.setattr(SqlQuery, "_statement", statement)
    monkeypatch.setattr(SqlQuery, "_compile", compile_query)


def pytest_terminal_summary(terminalreporter):
    from collections import Counter

    counts = Counter()
    for status, reports in terminalreporter.stats.items():
        for report in reports:
            if getattr(report, "when", None) == "call":
                counts[
                    dict(report.user_properties).get("rust", "no Rust call"), status
                ] += 1
    terminalreporter.write_line("Rust fixture calls per test " + str(dict(counts)))
