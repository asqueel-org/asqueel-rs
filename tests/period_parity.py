"""Replay the shared Toolbox corpus through both Asqueel compilers, executing valid plans on SQLite."""

import json
import os
import sqlite3
import subprocess
from datetime import date, timedelta
from pathlib import Path
from tempfile import TemporaryDirectory

from asqueel import AsqueelDb, SqlDatabaseConfig
from genro_toolbox.dates import PeriodError, PeriodLocaleError

ROOT = Path(__file__).resolve().parents[1]
CORPUS = (
    ROOT.parent.parent / "genro-org/genro-toolbox/tests/data/period_parser_corpus.json"
)


def cases():
    config = SqlDatabaseConfig()
    source = config.source.db("dates", implementation="sqlite")
    source.connection("main", database=":memory:")
    pkg = source.packages().package("app", sqlprefix=False)
    invoice = pkg.table("invoice", pkey="id")
    invoice.column("id", dtype="I")
    invoice.column("issued", dtype="D")
    con = sqlite3.connect(":memory:")
    con.execute("CREATE TABLE invoice(id INTEGER PRIMARY KEY,issued TEXT)")
    db = AsqueelDb(config)
    try:
        table = db.table("app.invoice")
        for env in ({}, {"locale": "it"}, {"workdate": date(2026, 10, 14)}):
            compiler = type(db.compiler)(db.model, db.adapter, environment=env)
            try:
                compiler.plan_select(
                    "app.invoice",
                    columns="$id",
                    where="#PERIOD($issued,p)",
                    sqlparams={"p": "oggi"},
                )
            except ValueError as exc:
                assert (
                    str(exc)
                    == "#PERIOD requires workdate and locale in the compilation environment"
                )
            else:
                raise AssertionError(f"accepted incomplete standalone snapshot {env}")
        for item in json.loads(CORPUS.read_text())["cases"]:
            case = {k: item[k] for k in ("text", "locale", "workdate")}
            db.currentEnv.update(
                locale=case["locale"], workdate=date.fromisoformat(case["workdate"])
            )
            try:
                plan = table.query(
                    "$id",
                    where="#PERIOD($issued,:period)",
                    period=case["text"],
                    order_by="$id",
                ).compiled
            except (PeriodError, PeriodLocaleError):
                case["error"] = True
            else:
                dates = {case["workdate"]}
                for key in ("period_from", "period_to"):
                    if key in plan.params:
                        bound = date.fromisoformat(str(plan.params[key]))
                        dates.add(bound.isoformat())
                        if bound > date.min:
                            dates.add((bound - timedelta(days=1)).isoformat())
                        if bound < date.max:
                            dates.add((bound + timedelta(days=1)).isoformat())
                case["dates"] = [None, *sorted(dates)]
                con.execute("DELETE FROM invoice")
                con.executemany(
                    "INSERT INTO invoice VALUES (?,?)", enumerate(case["dates"])
                )
                values = {
                    k: str(v) if isinstance(v, date) else v
                    for k, v in plan.params.items()
                }
                case["ids"] = [row[0] for row in con.execute(plan.sql, values)]
                case.update(
                    sql=plan.sql,
                    params=dict(plan.params),
                    keys=plan.environment_keys,
                    inputs=plan.input_parameters,
                )
            yield case
    finally:
        con.close()
        db.close()


if __name__ == "__main__":
    with TemporaryDirectory() as tmp:
        path = Path(tmp) / "plans.json"
        plans = list(cases())
        path.write_text(json.dumps(plans, default=str))
        print(
            len(plans),
            "Python plans including",
            sum("error" in p for p in plans),
            "errors",
            flush=True,
        )
        subprocess.run(
            [
                "cargo",
                "test",
                "--offline",
                "--test",
                "period",
                "python_period_plans",
                "--",
                "--ignored",
            ],
            cwd=ROOT,
            check=True,
            env={**os.environ, "ASQUEEL_PERIOD_PLANS": str(path)},
        )
