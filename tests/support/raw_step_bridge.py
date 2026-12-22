"""Run with ASQUEEL_RAW_LIBRARY set to the current native build."""

from contextlib import nullcontext
from unittest.mock import patch

from asqueel import AsqueelDb, SqlDatabaseConfig
from asqueel.compiler import QueryCompiler


def exercise(native):
    cfg = SqlDatabaseConfig()
    source = cfg.source.db("steps", implementation="sqlite")
    source.connection("main", database=":memory:")
    table = (
        source.packages().package("app", sqlprefix=False).table("invoice", pkey="id")
    )
    table.column("id", dtype="L")
    table.column("amount", dtype="L")
    owner = AsqueelDb(cfg, **({"read_compiler": "rust_raw"} if native else {}))
    guard = (
        patch.object(QueryCompiler, "_context", side_effect=AssertionError("fallback"))
        if native
        else nullcontext()
    )
    results = []
    try:
        with owner.open() as db, guard:
            db.execute(
                "CREATE TABLE invoice(id INTEGER PRIMARY KEY,amount INTEGER)"
            ).close()
            db.execute("INSERT INTO invoice VALUES(3,8),(2,NULL),(1,4),(4,2)").close()
            if native:
                base = {
                    "kind": "table",
                    "table": "app.invoice",
                    "options": {"columns": "$id"},
                }
                unused = {"kind": "cte", "parent": 0, "name": "unreachable"}
                for operation in ("select", "count"):
                    try:
                        db.compiler._request(operation, steps=[base, unused, base])
                    except ValueError as error:
                        assert "Unused composition operand" in str(error), error
                    else:
                        raise AssertionError("unreferenced CTE accepted")
            for cut, expected in [
                (2, [(3,), (3,), (1,), (1,)]),
                (5, [(3,), (3,)]),
                (10, []),
            ]:
                q = db.table("app.invoice").query("$id", where="$amount>:cut", cut=cut)
                filtered = q.cte("filtered")
                combined = filtered.unionAll(filtered.cte("nested")).query(
                    "$id", order_by="$id DESC"
                )
                before = getattr(db.compiler, "native_calls", 0)
                rows = combined.fetch(row_factory=tuple)
                count = combined.count()
                assert rows == expected and count == len(expected), (rows, count)
                if native:
                    assert db.compiler.native_calls == before + 2
                results.append((rows, count))
            db.abort()
    finally:
        owner.close()
    return results


if __name__ == "__main__":
    if not __debug__:
        raise RuntimeError("Enable assertions for parity checks")
    assert exercise(False) == exercise(True)
    print(
        "SQLite shared CTE: three fetches and three counts match Python, six successful native calls and two rejected requests"
    )
