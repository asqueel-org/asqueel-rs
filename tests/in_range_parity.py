"""Use current Asqueel Python as the oracle for #IN_RANGE."""

import json
import os
import subprocess
from datetime import date
from pathlib import Path
from tempfile import TemporaryDirectory

from asqueel import AsqueelDb, SqlDatabaseConfig

ROOT = Path(__file__).resolve().parents[1]


def cases():
    config = SqlDatabaseConfig()
    source = config.source.db("bounds", implementation="sqlite")
    source.connection("main", database=":memory:")
    pkg = source.packages().package("app", sqlprefix=False)
    invoice = pkg.table("invoice", pkey="id")
    invoice.column("id", dtype="I")
    invoice.column("total", dtype="I")
    invoice.column("issued", dtype="D")
    invoice.column("parent_id", dtype="I").relation("app.invoice.id")
    invoice.formulaColumn(
        "within", "#IN_RANGE($total,:low,:high)", var_low=0, var_high=9, dtype="B"
    )
    db = AsqueelDb(config)
    try:
        db.currentEnv.update(locale="it", workdate=date(2026, 10, 14))
        table = db.table("app.invoice")
        base = "#IN_RANGE($total,:low,:high)"
        for columns, where, values in [
            *(
                ("$id", base, dict(low=a, high=b))
                for a, b in [
                    (None, None),
                    (None, 9),
                    (0, None),
                    (0, 9),
                    (9, 9),
                    (10, 9),
                ]
            ),
            ("$id", "#IN_RANGE(NULL,low_bound,high_bound)", {}),
            ("$id", "#IN_RANGE ( :value , $id , $total ) ", dict(value=3)),
            ("$id", "#IN_RANGE(@parent_id.total,:low,:high)", dict(low=1, high=2)),
            ("$id", base + " AND #IN_RANGE($id,:low,:high)", dict(low=0, high=9)),
            (
                "$id",
                base + " AND #PERIOD($issued,:period)",
                dict(low=0, high=9, period="oggi"),
            ),
            ("$within", None, {}),
            ("$within", "$within AND $id>=:f1_low", dict(f1_low=1)),
            ("$id", "@parent_id.within", {}),
        ]:
            plan = table.query(columns, where=where, **values).compiled
            yield dict(
                columns=columns,
                where=where,
                values=values,
                sql=plan.sql,
                params=dict(plan.params),
                keys=plan.environment_keys,
                inputs=plan.input_parameters,
            )
    finally:
        db.close()


if __name__ == "__main__":
    with TemporaryDirectory() as tmp:
        path = Path(tmp) / "plans.json"
        plans = list(cases())
        path.write_text(json.dumps(plans, default=str))
        print(len(plans), "Python plans", flush=True)
        subprocess.run(
            [
                "cargo",
                "test",
                "--offline",
                "--test",
                "in_range",
                "python_range_plans",
                "--",
                "--ignored",
            ],
            cwd=ROOT,
            check=True,
            env={**os.environ, "ASQUEEL_RANGE_PLANS": str(path)},
        )
