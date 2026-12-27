"""Inspect native SQL Server types of the exact batches sent by pymssql."""

from pymssql._mssql import substitute_params


def describe(cursor, bound, params):
    statement = substitute_params(bound, params).decode("utf-8") if params else bound
    cursor.execute(
        """SELECT column_ordinal, name, system_type_name, is_nullable, error_number
           FROM sys.dm_exec_describe_first_result_set(%s, NULL, 0)
           WHERE is_hidden = 0 OR error_number IS NOT NULL
           ORDER BY column_ordinal""",
        (statement,),
    )
    return list(cursor.fetchall())


def contract(cursor, bound, params, metadata):
    rows = describe(cursor, bound, params)
    assert [(ordinal, name, error) for ordinal, name, _, _, error in rows] == [
        (i, name, None) for i, (name, _) in enumerate(metadata, 1)
    ], rows
    assert all(typ for _, _, typ, _, _ in rows)
    return [(name, typ, nullable) for _, name, typ, nullable, _ in rows]


def validate(contracts):
    # Python cannot execute these seven statements. Use fixture DDL and
    # SQL Server's CONCAT, SUM and AVG result types as independent checks.
    reference_errors = {
        24: [("id", "int", False)],
        27: [("computed", "varchar(81)", False)],
        30: [("computed", "decimal(38,6)", True)],
        62: [("mean", "decimal(38,6)", True)],
        79: [
            ("key", "int", False),
            ("client", "varchar(80)", True),
            ("date", "date", True),
        ],
        83: [("id", "int", False)],
        137: [("avg_lines", "decimal(38,6)", True)],
    }
    for dataset in ("empty", "populated", "ties"):
        rows = [r for r in contracts if r["dataset"] == dataset]
        assert len(rows) == len({r["case"] for r in rows}) == 93, [
            r["case"] for r in rows
        ]
        assert {r["case"] for r in rows if r["python"] is None} == set(reference_errors)
        for row in rows:
            expected = reference_errors.get(row["case"], row["python"])
            assert row["rust"] == expected, row
