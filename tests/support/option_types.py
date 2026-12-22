"""SQL Server result contracts when the Python adapter rejects its own SQL."""

from asqueel._sql_parameters import substitute_parameters

# Exact fixture DDL types and the results of COUNT, LEN and Unicode concatenation.
# Also check the type family actually returned by FreeTDS through pymssql.
TYPES = {
    **dict.fromkeys(
        ("id", "title", "__syscode", "parent_title", "_h_sortcol", "df_colswidth"),
        ("varchar(80)", "1"),
    ),
    "__record_pointer": ("nvarchar(max)", "1"),
    **dict.fromkeys(("hlevel", "child_count", "seq", "df_fbcolumns"), ("int", "3")),
    "_virtual_node": ("bit", "3"),
    "edited": ("datetime2(7)", "2"),
}


def validate(names, native, observed):
    expected = [(i, name, TYPES[name][0], None) for i, name in enumerate(names, 1)]
    assert native == expected, (native, expected)
    assert observed == [(name, TYPES[name][1]) for name in names], observed


def describe(cursor, cache, plan, observed):
    params = set(plan["params"])
    assert not params or params == {"skip"}
    used = set()

    def bind(match):
        name = match["parameter"]
        used.add(name)
        return "@" + name

    statement = substitute_parameters(plan["sql"], bind, "mssql")
    assert used == params
    declaration = "@skip varchar(80)" if params else None
    key = statement, declaration
    if key not in cache:
        cursor.execute(
            """SELECT column_ordinal, name, system_type_name, error_number
               FROM sys.dm_exec_describe_first_result_set(%s, %s, 0)
               WHERE is_hidden = 0 OR error_number IS NOT NULL
               ORDER BY column_ordinal""",
            key,
        )
        cache[key] = list(cursor.fetchall())
    native = cache[key]
    validate([c["name"] for c in plan["metadata"]], native, observed)
    return [(name, typ) for _, name, typ, _ in native]


def check_mutations():
    names = ["title", "__record_pointer", "_virtual_node"]
    native = [
        (1, "title", "varchar(80)", None),
        (2, "__record_pointer", "nvarchar(max)", None),
        (3, "_virtual_node", "bit", None),
    ]
    observed = [("title", "1"), ("__record_pointer", "1"), ("_virtual_node", "3")]
    validate(names, native, observed)
    for description, returned in (
        ([native[0], (2, names[1], "varchar(max)", None), native[2]], observed),
        ([*native[:2], (3, names[2], "int", None)], observed),
        (native[:-1], observed),
        (native, [observed[1], observed[0], observed[2]]),
        (native, [*observed[:2], (names[2], "1")]),
    ):
        try:
            validate(names, description, returned)
        except AssertionError:
            continue
        raise AssertionError("altered SQL Server result contract accepted")
